package com.gubcam.agent;

import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;

/**
 * Exact Little-Endian wire codec matching {@code crates/core-proto} v1
 * ({@code PROTOCOL.md} §2, §3, §5, §6, §7).
 */
final class ProtoCodec {
    static final short FRAME_MAGIC = 0x4743;
    static final int PROTOCOL_VERSION = 1;
    static final int HEADER_LEN = 16;
    static final int MAX_PAYLOAD_LEN = 16 * 1024 * 1024;

    static final int CH_HANDSHAKE = 0;
    static final int CH_CONTROL = 1;
    static final int CH_VIDEO = 2;
    static final int CH_AUDIO = 3;
    static final int CH_SCRCPY_INPUT = 4;
    static final int CH_TELEMETRY = 5;
    static final int CH_CLIPBOARD_FILE = 6;

    static final int FLAG_NONE = 0x00;
    static final int FLAG_KEYFRAME = 0x02;
    static final int FLAG_CONFIG = 0x04;

    static final int MSG_CLIENT_HELLO = 0x0001;
    static final int MSG_SERVER_HELLO = 0x0002;
    static final int MSG_CLIENT_AUTH = 0x0003;
    static final int MSG_SERVER_AUTH_ACK = 0x0004;
    static final int MSG_PING = 0x0010;
    static final int MSG_PONG = 0x0011;

    static final int MSG_SET_OPERATING_MODE_REQ = 0x0101;

    static final int MSG_VIDEO_CONFIG = 0x0201;
    static final int MSG_VIDEO_FRAME = 0x0202;
    static final int MSG_VIDEO_FEEDBACK = 0x0210;

    static final int MSG_AUDIO_CONFIG = 0x0301;
    static final int MSG_AUDIO_FRAME = 0x0302;

    static final int MSG_TOUCH_POINTER = 0x0401;
    static final int MSG_SCROLL = 0x0402;
    static final int MSG_KEY_CODE = 0x0403;
    static final int MSG_TEXT_INJECT = 0x0404;
    static final int MSG_SYSTEM_CONTROL = 0x0405;

    static final int MSG_CLIPBOARD_SET = 0x0601;

    static final int MODE_SCREEN_MIRROR = 3;
    static final int CODEC_H264 = 1;
    static final int CODEC_HEVC = 2;
    static final int CODEC_PCM_S16LE = 1;
    static final int COLOR_BT709_LIMITED = 1;

    static final int VIDEO_FRAME_FLAG_IDR = 1;
    static final int CLIPBOARD_ORIGIN_PC = 1;
    static final int CLIPBOARD_ORIGIN_ANDROID = 2;
    static final int MAX_CLIPBOARD_BYTES = 256 * 1024;

    private ProtoCodec() {}

    static final class Frame {
        final int channel;
        final int flags;
        final int msgType;
        final int deviceSlot;
        final int seq;
        final byte[] payload;

        Frame(int channel, int flags, int msgType, int deviceSlot, int seq, byte[] payload) {
            this.channel = channel;
            this.flags = flags;
            this.msgType = msgType;
            this.deviceSlot = deviceSlot;
            this.seq = seq;
            this.payload = payload != null ? payload : new byte[0];
        }
    }

    static final class TouchPointerMsg {
        final int action;
        final int buttons;
        final int pressureQ16;
        final long pointerId;
        final float normX;
        final float normY;
        final int displayId;

        TouchPointerMsg(int action, int buttons, int pressureQ16, long pointerId,
                        float normX, float normY, int displayId) {
            this.action = action;
            this.buttons = buttons;
            this.pressureQ16 = pressureQ16;
            this.pointerId = pointerId;
            this.normX = normX;
            this.normY = normY;
            this.displayId = displayId;
        }
    }

    static final class ScrollMsg {
        final float normX;
        final float normY;
        final float hscroll;
        final float vscroll;
        final int buttons;

        ScrollMsg(float normX, float normY, float hscroll, float vscroll, int buttons) {
            this.normX = normX;
            this.normY = normY;
            this.hscroll = hscroll;
            this.vscroll = vscroll;
            this.buttons = buttons;
        }
    }

    static final class KeyCodeMsg {
        final int action;
        final int flags;
        final int repeat;
        final int androidKeyCode;
        final int metaState;

        KeyCodeMsg(int action, int flags, int repeat, int androidKeyCode, int metaState) {
            this.action = action;
            this.flags = flags;
            this.repeat = repeat;
            this.androidKeyCode = androidKeyCode;
            this.metaState = metaState;
        }
    }

    static final class SystemControlMsg {
        final int opcode;
        final boolean arg;

        SystemControlMsg(int opcode, boolean arg) {
            this.opcode = opcode;
            this.arg = arg;
        }
    }

    static final class ClipboardMsg {
        final long sequenceId;
        final int origin;
        final boolean autoPaste;
        final String text;

        ClipboardMsg(long sequenceId, int origin, boolean autoPaste, String text) {
            this.sequenceId = sequenceId;
            this.origin = origin;
            this.autoPaste = autoPaste;
            this.text = text;
        }
    }

    static long fnv1a64(String text) {
        long hash = 0xcbf29ce484222325L;
        byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
        for (byte b : bytes) {
            hash ^= (b & 0xFFL);
            hash *= 0x0100000001b3L;
        }
        return hash;
    }

    private static void readFully(InputStream in, byte[] dst) throws IOException {
        int off = 0;
        while (off < dst.length) {
            int n = in.read(dst, off, dst.length - off);
            if (n < 0) {
                throw new EOFException("Socket closed");
            }
            off += n;
        }
    }

    static Frame readFrame(InputStream in) throws IOException {
        byte[] hdr = new byte[HEADER_LEN];
        readFully(in, hdr);
        ByteBuffer bb = ByteBuffer.wrap(hdr).order(ByteOrder.LITTLE_ENDIAN);
        short magic = bb.getShort();
        if (magic != FRAME_MAGIC) {
            throw new IOException("Invalid frame magic: 0x" + Integer.toHexString(magic & 0xFFFF));
        }
        int verChan = bb.get() & 0xFF;
        int ver = (verChan >>> 4) & 0x0F;
        int chan = verChan & 0x0F;
        if (ver != PROTOCOL_VERSION) {
            throw new IOException("Unsupported protocol version: " + ver);
        }
        int flags = bb.get() & 0xFF;
        int msgType = bb.getShort() & 0xFFFF;
        int deviceSlot = bb.getShort() & 0xFFFF;
        int seq = bb.getInt();
        int payloadLen = bb.getInt();
        if (payloadLen < 0 || payloadLen > MAX_PAYLOAD_LEN) {
            throw new IOException("Invalid payload length: " + payloadLen);
        }
        byte[] payload = new byte[payloadLen];
        if (payloadLen > 0) {
            readFully(in, payload);
        }
        return new Frame(chan, flags, msgType, deviceSlot, seq, payload);
    }

    static void writeFrame(OutputStream out, int channel, int flags, int msgType, int seq, byte[] payload)
            throws IOException {
        int len = payload != null ? payload.length : 0;
        ByteBuffer hdr = ByteBuffer.allocate(HEADER_LEN).order(ByteOrder.LITTLE_ENDIAN);
        hdr.putShort(FRAME_MAGIC);
        hdr.put((byte) (((PROTOCOL_VERSION & 0x0F) << 4) | (channel & 0x0F)));
        hdr.put((byte) (flags & 0xFF));
        hdr.putShort((short) (msgType & 0xFFFF));
        hdr.putShort((short) 0);
        hdr.putInt(seq);
        hdr.putInt(len);
        out.write(hdr.array());
        if (len > 0) {
            out.write(payload);
        }
        out.flush();
    }

    private static void writeVarint(ByteArrayOutputStream out, long value) {
        long v = value;
        while ((v & ~0x7FL) != 0L) {
            out.write((int) ((v & 0x7FL) | 0x80L));
            v >>>= 7;
        }
        out.write((int) v);
    }

    private static void writePostcardString(ByteArrayOutputStream out, String s) {
        byte[] utf8 = s.getBytes(StandardCharsets.UTF_8);
        writeVarint(out, utf8.length);
        out.write(utf8, 0, utf8.length);
    }

    /** Postcard encoding matching {@code ClientHello} with {@code TransportKind::UsbAdb} (variant 0). */
    static byte[] encodeClientHello(String deviceUuid, String deviceName, byte[] ephPk32, byte[] nonce16) {
        ByteArrayOutputStream out = new ByteArrayOutputStream(128);
        writeVarint(out, PROTOCOL_VERSION);
        writePostcardString(out, deviceUuid);
        writePostcardString(out, deviceName);
        writeVarint(out, 0); // TransportKind::UsbAdb is variant index 0
        out.write(ephPk32, 0, 32);
        out.write(nonce16, 0, 16);
        return out.toByteArray();
    }

    /** Postcard encoding matching {@code SetOperatingModeReq} with no video profile. */
    static byte[] encodeSetOperatingModeReq(int targetModeVariant) {
        ByteArrayOutputStream out = new ByteArrayOutputStream(32);
        writeVarint(out, 1); // request_id: u32
        writeVarint(out, targetModeVariant); // 0=CameraAudio, 1=AudioOnly, 2=ScreenMirror
        out.write(1); // audio_enabled = true
        out.write(0); // video_profile = None
        writeVarint(out, 0); // AudioCodec::PcmS16Le variant 0
        out.write(1); // channels = 1
        writeVarint(out, 48000); // sample_rate_hz
        writeVarint(out, 480); // frame_samples
        writeVarint(out, 0); // bitrate_bps
        return out.toByteArray();
    }

    /** Postcard encoding matching {@code ClientAuth} with {@code OperatingMode::ScreenMirror} (3). */
    static byte[] encodeClientAuth(String capabilitiesSummary) {
        ByteArrayOutputStream out = new ByteArrayOutputStream(64);
        writeVarint(out, 0); // auth_proof: Vec<u8> empty
        out.write(MODE_SCREEN_MIRROR); // initial_mode: u8
        writePostcardString(out, capabilitiesSummary);
        return out.toByteArray();
    }

    static byte[] encodeVideoConfig(int width, int height, int fpsX100, int rotDeg, byte[] csd) {
        return encodeVideoConfig(width, height, fpsX100, rotDeg, CODEC_H264, csd);
    }

    static byte[] encodeVideoConfig(int width, int height, int fpsX100, int rotDeg, int codecId, byte[] csd) {
        int csdLen = csd != null ? csd.length : 0;
        ByteBuffer bb = ByteBuffer.allocate(12 + csdLen).order(ByteOrder.LITTLE_ENDIAN);
        bb.put((byte) codecId);
        bb.put((byte) COLOR_BT709_LIMITED);
        bb.putShort((short) width);
        bb.putShort((short) height);
        bb.putShort((short) fpsX100);
        bb.putShort((short) rotDeg);
        bb.putShort((short) csdLen);
        if (csdLen > 0) {
            bb.put(csd);
        }
        return bb.array();
    }

    static byte[] encodeVideoFrame(long ptsUs, long captureMonoUs, int encodeUs, int rotDeg,
                                   boolean isIdr, byte[] auBytes, int auOffset, int auLen) {
        ByteBuffer bb = ByteBuffer.allocate(24 + auLen).order(ByteOrder.LITTLE_ENDIAN);
        bb.putLong(ptsUs);
        bb.putLong(captureMonoUs);
        bb.putInt(encodeUs);
        bb.putShort((short) rotDeg);
        bb.putShort((short) (isIdr ? VIDEO_FRAME_FLAG_IDR : 0));
        bb.put(auBytes, auOffset, auLen);
        return bb.array();
    }

    static byte[] encodeAudioConfig(int channels, int frameSamples, int sampleRateHz) {
        ByteBuffer bb = ByteBuffer.allocate(12).order(ByteOrder.LITTLE_ENDIAN);
        bb.put((byte) CODEC_PCM_S16LE);
        bb.put((byte) channels);
        bb.putShort((short) frameSamples);
        bb.putInt(sampleRateHz);
        bb.putInt(0); // opus_bitrate_bps = 0 for PCM
        return bb.array();
    }

    static byte[] encodeAudioFrame(long ptsUs, int flags, int vadQ8, short peakDbfsX100,
                                   byte[] pcmData, int pcmLen) {
        ByteBuffer bb = ByteBuffer.allocate(12 + pcmLen).order(ByteOrder.LITTLE_ENDIAN);
        bb.putLong(ptsUs);
        bb.put((byte) (flags & 0xFF));
        bb.put((byte) (vadQ8 & 0xFF));
        bb.putShort(peakDbfsX100);
        bb.put(pcmData, 0, pcmLen);
        return bb.array();
    }

    static byte[] encodeClipboardSet(long sequenceId, int origin, boolean autoPaste, String text) {
        byte[] utf8 = text.getBytes(StandardCharsets.UTF_8);
        int len = Math.min(utf8.length, MAX_CLIPBOARD_BYTES);
        if (len < utf8.length) {
            // Step back to a valid UTF-8 codepoint boundary so truncation never splits a character.
            while (len > 0 && (utf8[len] & 0xC0) == 0x80) {
                len--;
            }
        }
        ByteBuffer bb = ByteBuffer.allocate(16 + len).order(ByteOrder.LITTLE_ENDIAN);
        bb.putLong(sequenceId);
        bb.put((byte) origin);
        bb.put((byte) (autoPaste ? 1 : 0));
        bb.putShort((short) 0);
        bb.putInt(len);
        bb.put(utf8, 0, len);
        return bb.array();
    }

    static TouchPointerMsg decodeTouchPointer(byte[] p) {
        if (p.length < 28) return null;
        ByteBuffer bb = ByteBuffer.wrap(p).order(ByteOrder.LITTLE_ENDIAN);
        int action = bb.get() & 0xFF;
        int buttons = bb.get() & 0xFF;
        int pressure = bb.getShort() & 0xFFFF;
        long pointerId = bb.getLong();
        float normX = bb.getFloat();
        float normY = bb.getFloat();
        int displayId = bb.getInt();
        return new TouchPointerMsg(action, buttons, pressure, pointerId, normX, normY, displayId);
    }

    static ScrollMsg decodeScroll(byte[] p) {
        if (p.length < 20) return null;
        ByteBuffer bb = ByteBuffer.wrap(p).order(ByteOrder.LITTLE_ENDIAN);
        return new ScrollMsg(bb.getFloat(), bb.getFloat(), bb.getFloat(), bb.getFloat(), bb.getInt());
    }

    static KeyCodeMsg decodeKeyCode(byte[] p) {
        if (p.length < 12) return null;
        ByteBuffer bb = ByteBuffer.wrap(p).order(ByteOrder.LITTLE_ENDIAN);
        int action = bb.get() & 0xFF;
        int flags = bb.get() & 0xFF;
        int repeat = bb.getShort() & 0xFFFF;
        int keyCode = bb.getInt();
        int meta = bb.getInt();
        return new KeyCodeMsg(action, flags, repeat, keyCode, meta);
    }

    static String decodeTextInject(byte[] p) {
        if (p.length < 2) return null;
        ByteBuffer bb = ByteBuffer.wrap(p).order(ByteOrder.LITTLE_ENDIAN);
        int len = bb.getShort() & 0xFFFF;
        if (p.length < 2 + len) return null;
        return new String(p, 2, len, StandardCharsets.UTF_8);
    }

    static SystemControlMsg decodeSystemControl(byte[] p) {
        if (p.length < 2) return null;
        return new SystemControlMsg(p[0] & 0xFF, p[1] != 0);
    }

    static ClipboardMsg decodeClipboardSet(byte[] p) {
        if (p.length < 16) return null;
        ByteBuffer bb = ByteBuffer.wrap(p).order(ByteOrder.LITTLE_ENDIAN);
        long seqId = bb.getLong();
        int origin = bb.get() & 0xFF;
        boolean autoPaste = bb.get() != 0;
        bb.getShort(); // reserved
        int len = bb.getInt();
        if (len < 0 || len > MAX_CLIPBOARD_BYTES || p.length < 16 + len) return null;
        String text = new String(p, 16, len, StandardCharsets.UTF_8);
        return new ClipboardMsg(seqId, origin, autoPaste, text);
    }

    static boolean isRequestKeyframeFeedback(byte[] p) {
        // Postcard enum VideoFeedbackPayload::RequestKeyframe is variant index 0.
        return p.length >= 1 && (p[0] & 0xFF) == 0;
    }

    static short computePeakDbfsX100(byte[] pcmLe, int len) {
        int maxAbs = 0;
        int limit = len - (len & 1);
        for (int i = 0; i < limit; i += 2) {
            short s = (short) ((pcmLe[i] & 0xFF) | ((pcmLe[i + 1] & 0xFF) << 8));
            int a = Math.abs((int) s);
            if (a > maxAbs) maxAbs = a;
        }
        if (maxAbs == 0) return -9600;
        double db = 20.0 * Math.log10(maxAbs / 32768.0);
        int x100 = (int) Math.round(db * 100.0);
        if (x100 < -9600) return -9600;
        if (x100 > 0) return 0;
        return (short) x100;
    }
}
