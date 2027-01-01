package com.gubcam.app

import java.nio.ByteBuffer

/**
 * Zero-copy JNI bridge to `libandroid_core.so` (`crates/android-core/src/jni_bridge.rs`).
 */
object NativeBridge {
    init {
        System.loadLibrary("android_core")
    }

    @JvmStatic
    external fun protocolVersion(): Int

    @JvmStatic
    external fun connectWifi(host: String, port: Int, deviceName: String): Boolean

    @JvmStatic
    external fun connectWifiWithToken(
        host: String,
        port: Int,
        deviceName: String,
        authToken: String,
    ): Boolean

    @JvmStatic
    external fun startUsbListener(deviceName: String): Boolean

    @JvmStatic
    external fun disconnect()

    @JvmStatic
    external fun sendVideoConfig(
        width: Int,
        height: Int,
        fpsX100: Int,
        rotDeg: Int,
        csd: ByteArray,
    ): Boolean

    @JvmStatic
    external fun sendVideoFrameDirect(
        buffer: ByteBuffer,
        offset: Int,
        len: Int,
        ptsUs: Long,
        captureMonoUs: Long,
        encodeUs: Int,
        rotDeg: Int,
        isIdr: Boolean,
    ): Boolean

    @JvmStatic
    external fun takeKeyframeRequest(): Boolean

    @JvmStatic
    external fun isConnected(): Boolean

    @JvmStatic
    external fun sessionGeneration(): Long

    @JvmStatic
    external fun sendAudioConfig(
        useOpus: Boolean,
        channels: Int,
        frameSamples: Int,
        opusBitrateBps: Int,
    ): Boolean

    @JvmStatic
    external fun sendAudioPcmDirect(
        buffer: ByteBuffer,
        offset: Int,
        len: Int,
        ptsUs: Long,
        muted: Boolean,
    ): Boolean

    @JvmStatic
    external fun sendSystemAudioPcmDirect(
        buffer: ByteBuffer,
        offset: Int,
        len: Int,
        ptsUs: Long,
    ): Boolean

    @JvmStatic
    external fun sendOperatingMode(mode: Int, audioEnabled: Boolean): Boolean

    @JvmStatic
    external fun sendMuteState(muted: Boolean): Boolean

    @JvmStatic
    external fun isRemoteMuted(): Boolean

    @JvmStatic
    external fun takeRequestedMode(): Int

    @JvmStatic
    external fun pollModeRequest(): String

    @JvmStatic
    external fun sendOperatingModeAck(
        requestId: Long,
        activeMode: Int,
        ok: Boolean,
        error: String,
    ): Boolean

    @JvmStatic
    external fun takeRequestedAudioCodec(): Int

    @JvmStatic
    external fun takeRemoteDisconnect(): Boolean

    @JvmStatic
    external fun getLastMicPeakDbfsX100(): Int

    @JvmStatic
    external fun sendClipboardText(text: String, autoPaste: Boolean): Boolean

    @JvmStatic
    external fun takeRemoteClipboardText(): String

    @JvmStatic
    external fun pollScrcpyEvent(): ByteArray

    @JvmStatic
    external fun pollCameraCommand(): String

    @JvmStatic
    external fun sendDeviceHealth(
        batteryPct: Int,
        chargingState: Int,
        tempDecidegC: Int,
        thermalStatus: Int,
        cpuPct: Int,
        fpsX10: Int,
        bitrateKbps: Int,
        droppedFrames: Int,
    ): Boolean

    @JvmStatic
    external fun sendVideoConfigWithCodec(
        width: Int,
        height: Int,
        fpsX100: Int,
        rotDeg: Int,
        useHevc: Boolean,
        csd: ByteArray,
    ): Boolean

    @JvmStatic
    external fun sendCameraCapabilities(spec: String): Boolean

    @JvmStatic
    external fun sendCameraStateSync(
        cameraId: String,
        width: Int,
        height: Int,
        fps: Int,
        useHevc: Boolean,
        bitrateKbps: Int,
        rotDeg: Int,
        mirrorX: Boolean,
        mirrorY: Boolean,
        zoomRatio: Float,
        torchEnabled: Boolean,
        sensorRotDeg: Int,
        isFront: Boolean,
        privacyShield: Boolean,
    ): Boolean
}
