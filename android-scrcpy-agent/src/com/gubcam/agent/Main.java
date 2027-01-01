package com.gubcam.agent;

import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Build;
import android.os.Looper;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.security.SecureRandom;
import java.util.UUID;

/**
 * Entry point for {@code android-scrcpy-agent} launched via:
 * {@code adb shell CLASSPATH=/data/local/tmp/gubcam-agent.jar app_process / com.gubcam.agent.Main}
 */
public final class Main {
    private static final String DEFAULT_SOCKET = "gubcam_scrcpy";

    private Main() {}

    public static void main(String[] args) {
        int maxSize = 1920;
        int bitrateBps = 8_000_000;
        int fps = 60;
        boolean useHevc = false;
        boolean enableAudio = true;
        boolean stayAwake = false;
        boolean turnScreenOff = false;
        String socketName = DEFAULT_SOCKET;

        for (String arg : args) {
            if (arg.startsWith("--max-size=")) {
                maxSize = parseIntSafe(arg.substring(11), maxSize);
            } else if (arg.startsWith("--bitrate=")) {
                bitrateBps = parseIntSafe(arg.substring(10), bitrateBps);
            } else if (arg.startsWith("--fps=")) {
                fps = parseIntSafe(arg.substring(6), fps);
            } else if (arg.startsWith("--codec=")) {
                String c = arg.substring(8).trim().toLowerCase();
                useHevc = c.equals("hevc") || c.equals("h265") || c.equals("265");
            } else if (arg.startsWith("--audio=")) {
                enableAudio = !arg.substring(8).equals("0") && !arg.substring(8).equalsIgnoreCase("false");
            } else if (arg.startsWith("--socket=")) {
                socketName = arg.substring(9);
            } else if (arg.equals("--stay-awake")) {
                stayAwake = true;
            } else if (arg.equals("--turn-screen-off")) {
                turnScreenOff = true;
            }
        }

        if (Looper.myLooper() == null) {
            Looper.prepareMainLooper();
        }

        DeviceController deviceController = new DeviceController();
        ScreenEncoder encoder = null;
        InputInjector injector = null;
        AudioCapture audioCapture = null;
        LocalServerSocket server = null;
        java.net.ServerSocket ctrlServer = null;
        LocalSocket client = null;
        Thread videoThread = null;
        Thread audioThread = null;
        Thread clipThread = null;
        Thread ctrlThread = null;

        try {
            Runtime.getRuntime().addShutdownHook(
                    new Thread(deviceController::cleanup, "gubcam-shutdown"));
            server = new LocalServerSocket(socketName);
            System.out.println("[gubcam-agent] Listening on localabstract:" + socketName);
            client = server.accept();
            System.out.println("[gubcam-agent] Host connected");

            InputStream in = client.getInputStream();
            OutputStream out = client.getOutputStream();
            Object writeLock = new Object();

            if (!performHandshake(in, out, writeLock)) {
                System.err.println("[gubcam-agent] Handshake failed; exiting");
                return;
            }

            final LocalSocket clientRef = client;
            final java.util.concurrent.atomic.AtomicReference<ScreenEncoder> encoderHolder =
                    new java.util.concurrent.atomic.AtomicReference<>();
            try {
                final java.net.ServerSocket ctrlSrv = new java.net.ServerSocket();
                ctrlSrv.setReuseAddress(true);
                ctrlSrv.bind(new java.net.InetSocketAddress(java.net.InetAddress.getByName("127.0.0.1"), 51749), 4);
                ctrlServer = ctrlSrv;
                ctrlThread = new Thread(() -> {
                    while (!Thread.currentThread().isInterrupted() && !ctrlSrv.isClosed()) {
                        java.net.Socket ctrlConn;
                        try {
                            ctrlConn = ctrlSrv.accept();
                        } catch (IOException e) {
                            if (ctrlSrv.isClosed() || Thread.currentThread().isInterrupted()) {
                                return;
                            }
                            continue;
                        }
                        try (java.net.Socket conn = ctrlConn) {
                            conn.setSoTimeout(2000);
                            int b = conn.getInputStream().read();
                            if (b == 'C' || b == 'A') {
                                int modeVariant = (b == 'A') ? 1 : 0;
                                byte[] req = ProtoCodec.encodeSetOperatingModeReq(modeVariant);
                                synchronized (writeLock) {
                                    ProtoCodec.writeFrame(out, ProtoCodec.CH_CONTROL,
                                            ProtoCodec.FLAG_NONE, ProtoCodec.MSG_SET_OPERATING_MODE_REQ,
                                            999, req);
                                }
                                try { Thread.sleep(60); } catch (InterruptedException ignored) {}
                                try { clientRef.close(); } catch (Throwable ignored) {}
                                return;
                            } else if (b == 'S') {
                                try { clientRef.close(); } catch (Throwable ignored) {}
                                return;
                            } else if (b == '3' || b == '6') {
                                ScreenEncoder enc = encoderHolder.get();
                                if (enc != null) {
                                    enc.setTargetFps((b == '3') ? 30 : 60);
                                }
                            }
                        } catch (IOException ignored) {
                            // Isolate per-client errors so port 51749 remains alive.
                        } catch (Throwable ignored) {}
                    }
                }, "gubcam-scrcpy-ctrl");
                ctrlThread.setDaemon(true);
                ctrlThread.start();
            } catch (IOException e) {
                System.err.println("[gubcam-agent] Optional loopback ctrl port 51749 unavailable: " + e.getMessage());
            }

            final long sessionStartNs = System.nanoTime();
            encoder = new ScreenEncoder(maxSize, bitrateBps, fps, useHevc, sessionStartNs, out, writeLock,
                    () -> {
                        try { clientRef.close(); } catch (Throwable ignored) {}
                    });
            encoderHolder.set(encoder);
            injector = new InputInjector(encoder, deviceController);
            deviceController.setInputInjector(injector);

            if (stayAwake) {
                deviceController.setStayAwake(true);
            }
            if (turnScreenOff) {
                deviceController.setScreenPowerMode(true);
            }

            final ScreenEncoder encRef = encoder;
            videoThread = new Thread(encRef::runLoop, "gubcam-scrcpy-video");
            videoThread.setDaemon(true);
            videoThread.start();

            if (enableAudio) {
                final AudioCapture audRef = new AudioCapture(sessionStartNs, out, writeLock);
                audioCapture = audRef;
                audioThread = new Thread(audRef::runLoop, "gubcam-scrcpy-audio");
                audioThread.setDaemon(true);
                audioThread.start();
            }

            final DeviceController dcRef = deviceController;
            clipThread = new Thread(() -> {
                while (!Thread.currentThread().isInterrupted()) {
                    try {
                        Thread.sleep(400);
                        String changed = dcRef.pollClipboardChange();
                        if (changed != null) {
                            byte[] payload = ProtoCodec.encodeClipboardSet(
                                    dcRef.nextClipboardSeq(),
                                    ProtoCodec.CLIPBOARD_ORIGIN_ANDROID,
                                    false,
                                    changed);
                            synchronized (writeLock) {
                                ProtoCodec.writeFrame(out, ProtoCodec.CH_CLIPBOARD_FILE,
                                        ProtoCodec.FLAG_NONE, ProtoCodec.MSG_CLIPBOARD_SET,
                                        (int) dcRef.nextClipboardSeq(), payload);
                            }
                        }
                    } catch (InterruptedException e) {
                        return;
                    } catch (Throwable ignored) {}
                }
            }, "gubcam-scrcpy-clip");
            clipThread.setDaemon(true);
            clipThread.start();

            int pongSeq = 1;
            while (true) {
                ProtoCodec.Frame frame = ProtoCodec.readFrame(in);
                if (frame.channel == ProtoCodec.CH_HANDSHAKE && frame.msgType == ProtoCodec.MSG_PING) {
                    synchronized (writeLock) {
                        ProtoCodec.writeFrame(out, ProtoCodec.CH_HANDSHAKE, ProtoCodec.FLAG_NONE,
                                ProtoCodec.MSG_PONG, pongSeq++, frame.payload);
                    }
                } else if (frame.channel == ProtoCodec.CH_VIDEO && frame.msgType == ProtoCodec.MSG_VIDEO_FEEDBACK) {
                    if (ProtoCodec.isRequestKeyframeFeedback(frame.payload)) {
                        encoder.requestKeyframe();
                    }
                } else if (frame.channel == ProtoCodec.CH_SCRCPY_INPUT) {
                    switch (frame.msgType) {
                        case ProtoCodec.MSG_TOUCH_POINTER:
                            injector.injectTouch(ProtoCodec.decodeTouchPointer(frame.payload));
                            break;
                        case ProtoCodec.MSG_SCROLL:
                            injector.injectScroll(ProtoCodec.decodeScroll(frame.payload));
                            break;
                        case ProtoCodec.MSG_KEY_CODE:
                            injector.injectKeyCode(ProtoCodec.decodeKeyCode(frame.payload));
                            break;
                        case ProtoCodec.MSG_TEXT_INJECT:
                            injector.injectText(ProtoCodec.decodeTextInject(frame.payload));
                            break;
                        case ProtoCodec.MSG_SYSTEM_CONTROL: {
                            ProtoCodec.SystemControlMsg sys = ProtoCodec.decodeSystemControl(frame.payload);
                            if (sys != null && sys.opcode == 13) {
                                // RemoteDisconnect: exit cleanly so finally runs deviceController.cleanup()
                                throw new IOException("RemoteDisconnect requested");
                            }
                            deviceController.handleSystemControl(sys);
                            break;
                        }
                        default:
                            break;
                    }
                } else if (frame.channel == ProtoCodec.CH_CLIPBOARD_FILE
                        && frame.msgType == ProtoCodec.MSG_CLIPBOARD_SET) {
                    ProtoCodec.ClipboardMsg msg = ProtoCodec.decodeClipboardSet(frame.payload);
                    if (msg != null && msg.origin == ProtoCodec.CLIPBOARD_ORIGIN_PC) {
                        if (deviceController.setClipboardText(msg.text) && msg.autoPaste) {
                            injector.injectKeyTap(android.view.KeyEvent.KEYCODE_PASTE);
                        }
                    }
                }
            }
        } catch (IOException e) {
            System.out.println("[gubcam-agent] Session closed: " + e.getMessage());
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] Fatal error: " + t.getMessage());
        } finally {
            if (ctrlThread != null) ctrlThread.interrupt();
            if (clipThread != null) clipThread.interrupt();
            if (encoder != null) encoder.stop();
            if (injector != null) injector.close();
            if (audioCapture != null) audioCapture.stop();
            deviceController.cleanup();
            try { if (ctrlServer != null) ctrlServer.close(); } catch (Throwable ignored) {}
            try { if (client != null) client.close(); } catch (Throwable ignored) {}
            try { if (server != null) server.close(); } catch (Throwable ignored) {}
            try { if (videoThread != null) videoThread.join(1000); } catch (Throwable ignored) {}
            try { if (audioThread != null) audioThread.join(500); } catch (Throwable ignored) {}
            System.exit(0);
        }
    }

    private static boolean performHandshake(InputStream in, OutputStream out, Object writeLock)
            throws IOException {
        SecureRandom rng = new SecureRandom();
        byte[] pk = new byte[32];
        byte[] nonce = new byte[16];
        rng.nextBytes(pk);
        rng.nextBytes(nonce);
        String manufacturer = Build.MANUFACTURER != null ? Build.MANUFACTURER.trim() : "";
        String model = Build.MODEL != null ? Build.MODEL.trim() : "";
        String combined = (manufacturer + " " + model).trim();
        String name = !combined.isEmpty() ? combined : "Android scrcpy";
        byte[] hello = ProtoCodec.encodeClientHello(UUID.randomUUID().toString(), name, pk, nonce);

        synchronized (writeLock) {
            ProtoCodec.writeFrame(out, ProtoCodec.CH_HANDSHAKE, ProtoCodec.FLAG_NONE,
                    ProtoCodec.MSG_CLIENT_HELLO, 1, hello);
        }

        ProtoCodec.Frame sh = ProtoCodec.readFrame(in);
        if (sh.channel != ProtoCodec.CH_HANDSHAKE || sh.msgType != ProtoCodec.MSG_SERVER_HELLO) {
            return false;
        }

        byte[] auth = ProtoCodec.encodeClientAuth("screen,audio,input,clipboard");
        synchronized (writeLock) {
            ProtoCodec.writeFrame(out, ProtoCodec.CH_HANDSHAKE, ProtoCodec.FLAG_NONE,
                    ProtoCodec.MSG_CLIENT_AUTH, 2, auth);
        }

        ProtoCodec.Frame ack = ProtoCodec.readFrame(in);
        return ack.channel == ProtoCodec.CH_HANDSHAKE
                && ack.msgType == ProtoCodec.MSG_SERVER_AUTH_ACK
                && ack.payload.length >= 1
                && (ack.payload[0] & 0xFF) == 0; // HandshakeStatus::Ok == variant 0
    }

    private static int parseIntSafe(String s, int fallback) {
        try {
            return Integer.parseInt(s.trim());
        } catch (NumberFormatException ignored) {
            return fallback;
        }
    }
}
