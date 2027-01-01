package com.gubcam.agent;

import android.content.AttributionSource;
import android.content.Context;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;
import android.os.Build;
import android.os.Process;

import java.io.OutputStream;
import java.util.concurrent.atomic.AtomicBoolean;

/**
 * Internal system audio capture for Android 11+ running with shell (UID 2000) privileges.
 *
 * Emits 48 kHz mono PCM s16le frames (480 samples / 10 ms) matching {@code core-proto} §6.
 * Fails gracefully (disables audio without crashing screen mirroring) if the device denies
 * REMOTE_SUBMIX / internal capture.
 */
final class AudioCapture {
    private static final int SAMPLE_RATE = 48_000;
    private static final int CHANNELS = 1;
    private static final int FRAME_SAMPLES = 480;
    private static final int FRAME_BYTES = FRAME_SAMPLES * CHANNELS * 2;
    private static final int SOURCE_REMOTE_SUBMIX = 8;

    private final long sessionStartNs;
    private final OutputStream out;
    private final Object writeLock;
    private final AtomicBoolean stopped = new AtomicBoolean(false);
    private volatile AudioRecord recorder;
    private int audioSeq = 1;

    AudioCapture(long sessionStartNs, OutputStream out, Object writeLock) {
        this.sessionStartNs = sessionStartNs;
        this.out = out;
        this.writeLock = writeLock;
    }

    void runLoop() {
        if (stopped.get()) return;
        if (Build.VERSION.SDK_INT < 30) {
            System.out.println("[gubcam-agent] AudioCapture skipped (requires Android 11+ / API 30)");
            return;
        }

        int minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT);
        int bufSize = Math.max(minBuf, FRAME_BYTES * 8);

        recorder = tryOpenRecorder(SOURCE_REMOTE_SUBMIX, bufSize);
        if (recorder == null && !stopped.get()) {
            recorder = tryOpenRecorder(MediaRecorder.AudioSource.MIC, bufSize);
        }
        if (recorder == null) {
            System.err.println("[gubcam-agent] AudioCapture unavailable on this device; continuing video-only");
            return;
        }
        if (stopped.get()) {
            stopAndRelease();
            return;
        }

        try {
            byte[] cfg = ProtoCodec.encodeAudioConfig(CHANNELS, FRAME_SAMPLES, SAMPLE_RATE);
            synchronized (writeLock) {
                ProtoCodec.writeFrame(out, ProtoCodec.CH_AUDIO, ProtoCodec.FLAG_CONFIG,
                        ProtoCodec.MSG_AUDIO_CONFIG, audioSeq++, cfg);
            }

            recorder.startRecording();
            byte[] pcmBuf = new byte[FRAME_BYTES];

            while (!stopped.get()) {
                int read = recorder.read(pcmBuf, 0, FRAME_BYTES);
                if (read == 0) {
                    continue;
                }
                if (read < 0) {
                    System.err.println("[gubcam-agent] AudioRecord read error: " + read);
                    break;
                }
                long ptsUs = Math.max(0L, (System.nanoTime() - sessionStartNs) / 1000L);
                short peak = ProtoCodec.computePeakDbfsX100(pcmBuf, read);
                byte[] payload = ProtoCodec.encodeAudioFrame(ptsUs, 0, 0, peak, pcmBuf, read);
                synchronized (writeLock) {
                    ProtoCodec.writeFrame(out, ProtoCodec.CH_AUDIO, ProtoCodec.FLAG_NONE,
                            ProtoCodec.MSG_AUDIO_FRAME, audioSeq++, payload);
                }
            }
        } catch (Throwable t) {
            if (!stopped.get()) {
                System.err.println("[gubcam-agent] AudioCapture error: " + t.getMessage());
            }
        } finally {
            stopAndRelease();
        }
    }

    private AudioRecord tryOpenRecorder(int source, int bufSize) {
        try {
            AudioFormat format = new AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(SAMPLE_RATE)
                    .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                    .build();
            AudioRecord.Builder builder = new AudioRecord.Builder()
                    .setAudioSource(source)
                    .setAudioFormat(format)
                    .setBufferSizeInBytes(bufSize);
            // Android 12+ (API 31+) requires AttributionSource ("com.android.shell", UID 2000)
            // when building AudioRecord inside app_process without an ActivityThread context.
            if (Build.VERSION.SDK_INT >= 31) {
                try {
                    AttributionSource attr = new AttributionSource.Builder(Process.myUid())
                            .setPackageName("com.android.shell")
                            .build();
                    android.content.Context fakeCtx = new android.content.ContextWrapper(null) {
                        @Override
                        public String getOpPackageName() {
                            return "com.android.shell";
                        }

                        @Override
                        public String getPackageName() {
                            return "com.android.shell";
                        }

                        @Override
                        public AttributionSource getAttributionSource() {
                            return attr;
                        }

                        @Override
                        public String getAttributionTag() {
                            return null;
                        }

                        @Override
                        public int getDeviceId() {
                            return Context.DEVICE_ID_DEFAULT;
                        }

                        @Override
                        public Context createAttributionContext(String attributionTag) {
                            return this;
                        }
                    };
                    builder.getClass().getMethod("setContext", Context.class).invoke(builder, fakeCtx);
                } catch (Throwable t) {
                    System.err.println("[gubcam-agent] AudioRecord AttributionSource setup failed: " + t.getMessage());
                }
            }
            AudioRecord rec = builder.build();
            if (rec.getState() == AudioRecord.STATE_INITIALIZED) {
                return rec;
            }
            rec.release();
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] tryOpenRecorder(" + source + ") failed: " + t.getMessage());
        }
        return null;
    }

    void stop() {
        stopped.set(true);
        AudioRecord rec = recorder;
        if (rec != null) {
            try {
                rec.stop();
            } catch (Throwable ignored) {}
        }
    }

    private void stopAndRelease() {
        if (recorder != null) {
            try {
                recorder.stop();
            } catch (Throwable ignored) {}
            try {
                recorder.release();
            } catch (Throwable ignored) {}
            recorder = null;
        }
    }
}
