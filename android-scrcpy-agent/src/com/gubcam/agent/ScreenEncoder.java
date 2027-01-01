package com.gubcam.agent;

import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Bundle;
import android.os.IBinder;
import android.graphics.Rect;
import android.view.Surface;

import java.io.IOException;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.nio.ByteBuffer;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Hardware H.264 screen encoder for {@code android-scrcpy-agent} (Mode 3A).
 *
 * Uses {@code SurfaceControl} virtual display mirroring on Android 11-13 and falls back
 * to {@code DisplayManager} / {@code DisplayManagerGlobal} virtual display creation on
 * Android 14-15 where {@code SurfaceControl.createDisplay} is restricted.
 */
final class ScreenEncoder {
    private static final String MIME_AVC = "video/avc";
    private static final String MIME_HEVC = "video/hevc";
    private final int maxSize;
    private final int bitrateBps;
    private volatile int fps;
    private final boolean useHevc;
    private final long sessionStartNs;
    private boolean activeHevc = false;
    private final OutputStream out;
    private final Object writeLock;
    private final Runnable onFatalError;
    private final AtomicBoolean stopped = new AtomicBoolean(false);
    private final AtomicBoolean keyframeRequested = new AtomicBoolean(false);
    private final AtomicInteger pendingFps = new AtomicInteger(0);

    private volatile int displayWidth = 1080;
    private volatile int displayHeight = 1920;
    private volatile int displayRotation = 0;

    private MediaCodec codec;
    private Surface inputSurface;
    private IBinder scDisplayToken;
    private Object virtualDisplayObj;
    private int videoSeq = 1;

    ScreenEncoder(int maxSize, int bitrateBps, int fps, boolean useHevc, long sessionStartNs, OutputStream out, Object writeLock, Runnable onFatalError) {
        this.maxSize = maxSize;
        this.bitrateBps = bitrateBps;
        this.fps = fps;
        this.useHevc = useHevc;
        this.sessionStartNs = sessionStartNs;
        this.out = out;
        this.writeLock = writeLock;
        this.onFatalError = onFatalError;
        refreshDisplayInfo();
    }

    int getDisplayWidth() {
        return displayWidth;
    }

    int getDisplayHeight() {
        return displayHeight;
    }

    void requestKeyframe() {
        keyframeRequested.set(true);
    }

    void setTargetFps(int targetFps) {
        int clamped = (targetFps <= 45) ? 30 : 60;
        if (clamped != fps) {
            pendingFps.set(clamped);
        }
    }

    void refreshDisplayInfo() {
        try {
            Class<?> dmgClass = Class.forName("android.hardware.display.DisplayManagerGlobal");
            Object dmg = dmgClass.getMethod("getInstance").invoke(null);
            Object info = dmgClass.getMethod("getDisplayInfo", int.class).invoke(dmg, 0);
            if (info != null) {
                int w = info.getClass().getField("logicalWidth").getInt(info);
                int h = info.getClass().getField("logicalHeight").getInt(info);
                int rot = info.getClass().getField("rotation").getInt(info);
                if (w > 0 && h > 0) {
                    displayWidth = w;
                    displayHeight = h;
                    displayRotation = rot;
                }
            }
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] DisplayInfo reflection fallback: " + t.getMessage());
        }
    }

    private int[] computeEncodedSize(int w, int h) {
        int maxDim = Math.max(w, h);
        double scale = (maxSize > 0 && maxDim > maxSize) ? ((double) maxSize / maxDim) : 1.0;
        // Align to multiples of 8 so phones like 1080x2340 don't produce 886px rejected by HW encoders.
        int ew = ((int) Math.round(w * scale)) & ~7;
        int eh = ((int) Math.round(h * scale)) & ~7;
        if (ew < 16) ew = 16;
        if (eh < 16) eh = 16;
        return new int[]{ew, eh};
    }

    private boolean codecSupportsLowLatency(MediaCodec mc, String mime) {
        if (Build.VERSION.SDK_INT < 30) {
            return false;
        }
        try {
            MediaCodecInfo.CodecCapabilities caps = mc.getCodecInfo().getCapabilitiesForType(mime);
            return caps != null && caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency);
        } catch (Throwable ignored) {
            return false;
        }
    }

    private MediaFormat buildFormat(String mime, int ew, int eh, int tier, boolean lowLatency) {
        int targetFps = (fps <= 45) ? 30 : 60;
        long repeatAfterUs = 1_000_000L / targetFps;
        MediaFormat format = MediaFormat.createVideoFormat(mime, ew, eh);
        format.setInteger(MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
        format.setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps);
        format.setInteger(MediaFormat.KEY_FRAME_RATE, targetFps);
        format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2);
        if (tier == 0) {
            format.setInteger(MediaFormat.KEY_PRIORITY, 0);
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, targetFps);
            if (Build.VERSION.SDK_INT >= 29) {
                format.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0);
                format.setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, (float) targetFps);
            }
            if (lowLatency) {
                format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
            }
            format.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, repeatAfterUs);
        } else if (tier == 1) {
            if (Build.VERSION.SDK_INT >= 29) {
                format.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0);
                format.setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, (float) targetFps);
            }
            format.setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, repeatAfterUs);
        }
        // tier == 2: required keys only
        return format;
    }

    private MediaCodec tryConfigureMime(String mime, int ew, int eh) throws IOException {
        MediaCodec mc = MediaCodec.createEncoderByType(mime);
        boolean lowLatency = codecSupportsLowLatency(mc, mime);
        Throwable lastErr = null;
        for (int tier = 0; tier < 3; tier++) {
            try {
                mc.configure(buildFormat(mime, ew, eh, tier, lowLatency), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                return mc;
            } catch (Throwable t) {
                lastErr = t;
                System.err.println("[gubcam-agent] " + mime + " tier " + tier + " failed: " + t.getMessage());
                try {
                    mc.reset();
                } catch (Throwable ignored) {
                    break;
                }
            }
        }
        try {
            mc.release();
        } catch (Throwable ignored) {
        }
        if (lastErr instanceof IOException) throw (IOException) lastErr;
        throw new IOException("Failed to configure encoder for " + mime, lastErr);
    }

    private MediaCodec createAndConfigureEncoder(int ew, int eh) throws IOException {
        if (useHevc) {
            try {
                MediaCodec hevc = tryConfigureMime(MIME_HEVC, ew, eh);
                activeHevc = true;
                return hevc;
            } catch (Throwable t) {
                System.err.println("[gubcam-agent] HEVC encoder unavailable, falling back to AVC: " + t.getMessage());
            }
        }
        MediaCodec avc = tryConfigureMime(MIME_AVC, ew, eh);
        activeHevc = false;
        return avc;
    }

    void runLoop() {
        if (stopped.get()) return;
        refreshDisplayInfo();
        int[] encSize = computeEncodedSize(displayWidth, displayHeight);
        int ew = encSize[0];
        int eh = encSize[1];

        try {
            codec = createAndConfigureEncoder(ew, eh);
            if (stopped.get()) return;
            inputSurface = codec.createInputSurface();
            if (stopped.get()) return;
            createVirtualDisplayMirror(ew, eh);
            if (stopped.get()) return;
            codec.start();

            System.out.println("[gubcam-agent] ScreenEncoder started (" + (activeHevc ? "HEVC" : "H.264") + "): "
                    + displayWidth + "x" + displayHeight + " -> " + ew + "x" + eh + "@" + fps + "fps");

            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            byte[] csdSent = null;
            int curW = displayWidth;
            int curH = displayHeight;
            long lastDisplayCheckMs = System.currentTimeMillis();
            byte[] scratch = new byte[256 * 1024];
            long startMonoNs = System.nanoTime();

            while (!stopped.get()) {
                long nowMs = System.currentTimeMillis();
                if (nowMs - lastDisplayCheckMs >= 300L) {
                    lastDisplayCheckMs = nowMs;
                    refreshDisplayInfo();
                    if (displayWidth != curW || displayHeight != curH) {
                        curW = displayWidth;
                        curH = displayHeight;
                        int[] nextSize = computeEncodedSize(curW, curH);
                        ew = nextSize[0];
                        eh = nextSize[1];
                        System.out.println("[gubcam-agent] Screen rotated -> " + ew + "x" + eh);
                        stopAndRelease();
                        codec = createAndConfigureEncoder(ew, eh);
                        inputSurface = codec.createInputSurface();
                        createVirtualDisplayMirror(ew, eh);
                        codec.start();
                        csdSent = null;
                        continue;
                    }
                }
                int reqFps = pendingFps.getAndSet(0);
                if (reqFps > 0 && reqFps != fps) {
                    fps = reqFps;
                    System.out.println("[gubcam-agent] Screen FPS changed -> " + fps + "fps");
                    stopAndRelease();
                    codec = createAndConfigureEncoder(ew, eh);
                    inputSurface = codec.createInputSurface();
                    createVirtualDisplayMirror(ew, eh);
                    codec.start();
                    csdSent = null;
                    continue;
                }
                if (keyframeRequested.getAndSet(false)) {
                    Bundle params = new Bundle();
                    params.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
                    codec.setParameters(params);
                }

                int idx = codec.dequeueOutputBuffer(info, 20_000);
                if (idx == MediaCodec.INFO_TRY_AGAIN_LATER) {
                    continue;
                }
                if (idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    MediaFormat outFmt = codec.getOutputFormat();
                    byte[] csd = extractCsd(outFmt);
                    if (csd.length > 0) {
                        csdSent = csd;
                        sendConfig(ew, eh, csd);
                    }
                    continue;
                }
                if (idx < 0) {
                    continue;
                }

                try {
                    ByteBuffer buf = codec.getOutputBuffer(idx);
                    if (buf != null && info.size > 0) {
                        if (scratch.length < info.size) {
                            scratch = new byte[info.size];
                        }
                        buf.position(info.offset);
                        buf.limit(info.offset + info.size);
                        buf.get(scratch, 0, info.size);

                        if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                            byte[] csd = new byte[info.size];
                            System.arraycopy(scratch, 0, csd, 0, info.size);
                            csdSent = csd;
                            sendConfig(ew, eh, csd);
                        } else {
                            if (csdSent == null) {
                                byte[] csd = extractCsd(codec.getOutputFormat());
                                if (csd.length > 0) {
                                    csdSent = csd;
                                    sendConfig(ew, eh, csd);
                                }
                            }
                            boolean isIdr = (info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0;
                            long captureUs = Math.max(0L, (System.nanoTime() - sessionStartNs) / 1000L);
                            // DisplayManager virtual display already emits upright logical pixels -> rotDeg = 0.
                            // Use the shared session monotonic clock so audio and video share the exact epoch.
                            byte[] payload = ProtoCodec.encodeVideoFrame(
                                    captureUs,
                                    captureUs,
                                    0,
                                    0,
                                    isIdr,
                                    scratch,
                                    0,
                                    info.size);
                            int flags = isIdr ? ProtoCodec.FLAG_KEYFRAME : ProtoCodec.FLAG_NONE;
                            synchronized (writeLock) {
                                ProtoCodec.writeFrame(out, ProtoCodec.CH_VIDEO, flags,
                                        ProtoCodec.MSG_VIDEO_FRAME, videoSeq++, payload);
                            }
                        }
                    }
                } finally {
                    codec.releaseOutputBuffer(idx, false);
                }
            }
        } catch (Throwable t) {
            if (!stopped.get()) {
                System.err.println("[gubcam-agent] ScreenEncoder error: " + t.getMessage());
                if (onFatalError != null) {
                    onFatalError.run();
                }
            }
        } finally {
            stopAndRelease();
        }
    }

    private void sendConfig(int ew, int eh, byte[] csd) throws IOException {
        // Upright logical buffer -> sensorRotDeg = 0
        int codecId = activeHevc ? ProtoCodec.CODEC_HEVC : ProtoCodec.CODEC_H264;
        byte[] cfg = ProtoCodec.encodeVideoConfig(ew, eh, fps * 100, 0, codecId, csd);
        synchronized (writeLock) {
            ProtoCodec.writeFrame(out, ProtoCodec.CH_VIDEO, ProtoCodec.FLAG_CONFIG,
                    ProtoCodec.MSG_VIDEO_CONFIG, videoSeq++, cfg);
        }
    }

    private byte[] extractCsd(MediaFormat fmt) {
        ByteBuffer csd0 = fmt.getByteBuffer("csd-0");
        ByteBuffer csd1 = fmt.getByteBuffer("csd-1");
        int n0 = csd0 != null ? csd0.remaining() : 0;
        int n1 = csd1 != null ? csd1.remaining() : 0;
        byte[] outBytes = new byte[n0 + n1];
        if (csd0 != null && n0 > 0) {
            csd0.duplicate().get(outBytes, 0, n0);
        }
        if (csd1 != null && n1 > 0) {
            csd1.duplicate().get(outBytes, n0, n1);
        }
        return outBytes;
    }

    private void createVirtualDisplayMirror(int ew, int eh) throws Exception {
        // Path 1: Android 11-13 SurfaceControl mirroring API.
        try {
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            Method createDisplay = sc.getMethod("createDisplay", String.class, boolean.class);
            IBinder token = (IBinder) createDisplay.invoke(null, "gubcam-scrcpy", false);
            if (token != null) {
                try {
                    sc.getMethod("openTransaction").invoke(null);
                    try {
                        sc.getMethod("setDisplaySurface", IBinder.class, Surface.class)
                                .invoke(null, token, inputSurface);
                        sc.getMethod("setDisplayProjection", IBinder.class, int.class, Rect.class, Rect.class)
                                .invoke(null, token, 0,
                                        new Rect(0, 0, displayWidth, displayHeight),
                                        new Rect(0, 0, ew, eh));
                        sc.getMethod("setDisplayLayerStack", IBinder.class, int.class)
                                .invoke(null, token, 0);
                    } finally {
                        sc.getMethod("closeTransaction").invoke(null);
                    }
                    scDisplayToken = token;
                    return;
                } catch (Throwable t) {
                    try {
                        sc.getMethod("destroyDisplay", IBinder.class).invoke(null, token);
                    } catch (Throwable ignored) {}
                    throw t;
                }
            }
        } catch (Throwable ignored) {
            // Fall through to DisplayManager reflection for Android 14+.
        }

        // Path 2: Android 14-15 DisplayManager.createVirtualDisplay reflection.
        Class<?> dmClass = Class.forName("android.hardware.display.DisplayManager");
        Method createVd = dmClass.getMethod(
                "createVirtualDisplay",
                String.class, int.class, int.class, int.class, Surface.class);
        virtualDisplayObj = createVd.invoke(null, "gubcam-scrcpy", ew, eh, 0, inputSurface);
        if (virtualDisplayObj == null) {
            throw new IllegalStateException("DisplayManager.createVirtualDisplay returned null");
        }
    }

    void stop() {
        stopped.set(true);
    }

    private void stopAndRelease() {
        if (scDisplayToken != null) {
            try {
                Class<?> sc = Class.forName("android.view.SurfaceControl");
                sc.getMethod("destroyDisplay", IBinder.class).invoke(null, scDisplayToken);
            } catch (Throwable ignored) {}
            scDisplayToken = null;
        }
        if (virtualDisplayObj != null) {
            try {
                virtualDisplayObj.getClass().getMethod("release").invoke(virtualDisplayObj);
            } catch (Throwable ignored) {}
            virtualDisplayObj = null;
        }
        if (codec != null) {
            try {
                codec.stop();
            } catch (Throwable ignored) {}
            try {
                codec.release();
            } catch (Throwable ignored) {}
            codec = null;
        }
        if (inputSurface != null) {
            try {
                inputSurface.release();
            } catch (Throwable ignored) {}
            inputSurface = null;
        }
    }
}
