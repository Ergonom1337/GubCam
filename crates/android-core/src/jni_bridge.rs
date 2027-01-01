//! Zero-copy JNI bindings matching Kotlin class `com.gubcam.app.NativeBridge`.
//!
//! Uses `jni` 0.22 `EnvUnowned::with_env`, which internally wraps each call in
//! `std::panic::catch_unwind` so Rust panics never unwind across JNI boundaries.
//! Note: in `jni-sys` 0.4 (`jni` 0.22), `jboolean` is `bool` (`JNI_TRUE = true`, `JNI_FALSE = false`).

use std::sync::OnceLock;

use jni::errors::LogErrorAndDefault;
use jni::objects::{JByteArray, JByteBuffer, JClass, JString};
use jni::sys::{jboolean, jint, jlong, JNI_FALSE, JNI_TRUE};
use jni::EnvUnowned;

use core_proto::{CameraStateSync, DeviceHealthReport, VideoCodec};
use crate::session::CoreSession;

fn global_session() -> &'static CoreSession {
    static SESSION: OnceLock<CoreSession> = OnceLock::new();
    SESSION.get_or_init(CoreSession::new)
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_protocolVersion<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jint {
    unowned_env
        .with_env(|_env| Ok::<jint, jni::errors::Error>(jint::from(core_proto::PROTOCOL_VERSION)))
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_connectWifiWithToken<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host: JString<'caller>,
    port: jint,
    device_name: JString<'caller>,
    auth_token: JString<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let Ok(port_u16) = u16::try_from(port) else {
                return Ok(JNI_FALSE);
            };
            let host_str = host.try_to_string(env)?;
            let name_str = device_name.try_to_string(env)?;
            let token_str = auth_token.try_to_string(env)?;
            let ok = global_session()
                .connect_wifi_with_token(&host_str, port_u16, &name_str, &token_str)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_connectWifi<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    host: JString<'caller>,
    port: jint,
    device_name: JString<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let Ok(port_u16) = u16::try_from(port) else {
                return Ok(JNI_FALSE);
            };
            let host_str = host.try_to_string(env)?;
            let name_str = device_name.try_to_string(env)?;
            let ok = global_session()
                .connect_wifi(&host_str, port_u16, &name_str)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_startUsbListener<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    device_name: JString<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let name_str = device_name.try_to_string(env)?;
            let ok = global_session().start_usb_listener(&name_str).is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_disconnect<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<()> {
            global_session().disconnect();
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendVideoConfig<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    width: jint,
    height: jint,
    fps_x100: jint,
    rot_deg: jint,
    csd: JByteArray<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let (Ok(w), Ok(h), Ok(fps), Ok(rot)) = (
                u16::try_from(width),
                u16::try_from(height),
                u16::try_from(fps_x100),
                u16::try_from(rot_deg.rem_euclid(360)),
            ) else {
                return Ok(JNI_FALSE);
            };
            let csd_bytes = env.convert_byte_array(&csd)?;
            let ok = global_session()
                .send_video_config(w, h, fps, rot, &csd_bytes)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendVideoFrameDirect<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    buffer: JByteBuffer<'caller>,
    offset: jint,
    len: jint,
    pts_us: jlong,
    capture_mono_us: jlong,
    encode_us: jint,
    rot_deg: jint,
    is_idr: jboolean,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            if offset < 0 || len <= 0 {
                return Ok(JNI_FALSE);
            }
            let base_ptr = env.get_direct_buffer_address(&buffer)?;
            if base_ptr.is_null() {
                return Ok(JNI_FALSE);
            }
            let capacity = env.get_direct_buffer_capacity(&buffer)?;
            let offset_usize = offset as usize;
            let len_usize = len as usize;
            let Some(end) = offset_usize.checked_add(len_usize) else {
                return Ok(JNI_FALSE);
            };
            if end > capacity {
                return Ok(JNI_FALSE);
            }

            // Safety: `base_ptr` is a valid non-null direct ByteBuffer address of
            // length `capacity`, and we verified `offset + len <= capacity` with no overflow.
            // The caller (MediaCodec output buffer loop) keeps the buffer valid for the
            // duration of this synchronous call before calling `releaseOutputBuffer`.
            let raw_au = unsafe { std::slice::from_raw_parts(base_ptr.add(offset_usize), len_usize) };

            let pts = pts_us.max(0) as u64;
            let cap_mono = capture_mono_us.max(0) as u64;
            let enc_us = encode_us.max(0) as u32;
            let is_front = (rot_deg & 0x8000) != 0;
            let rot = (rot_deg & 0x01FF).rem_euclid(360) as u16;
            let ok = global_session()
                .send_video_frame_with_front(pts, cap_mono, enc_us, rot, is_idr, is_front, raw_au)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_takeKeyframeRequest<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            Ok(if global_session().take_keyframe_request() {
                JNI_TRUE
            } else {
                JNI_FALSE
            })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_isConnected<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            Ok(if global_session().is_connected() {
                JNI_TRUE
            } else {
                JNI_FALSE
            })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sessionGeneration<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jlong {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jlong> {
            Ok(global_session().session_generation() as jlong)
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendAudioConfig<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    use_opus: jboolean,
    channels: jint,
    frame_samples: jint,
    opus_bitrate_bps: jint,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            let (Ok(ch), Ok(fs), Ok(bitrate)) = (
                u8::try_from(channels),
                u16::try_from(frame_samples),
                u32::try_from(opus_bitrate_bps.max(0)),
            ) else {
                return Ok(JNI_FALSE);
            };
            let ok = global_session()
                .send_audio_config(use_opus, ch, fs, bitrate)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendAudioPcmDirect<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    buffer: JByteBuffer<'caller>,
    offset: jint,
    len: jint,
    pts_us: jlong,
    muted: jboolean,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            if offset < 0 || len <= 0 {
                return Ok(JNI_FALSE);
            }
            let base_ptr = env.get_direct_buffer_address(&buffer)?;
            if base_ptr.is_null() {
                return Ok(JNI_FALSE);
            }
            let capacity = env.get_direct_buffer_capacity(&buffer)?;
            let offset_usize = offset as usize;
            let len_usize = len as usize;
            let Some(end) = offset_usize.checked_add(len_usize) else {
                return Ok(JNI_FALSE);
            };
            if end > capacity {
                return Ok(JNI_FALSE);
            }

            // Safety: `base_ptr` is a valid non-null direct ByteBuffer address of
            // length `capacity`, and `offset + len <= capacity` was verified without overflow.
            // Caller (`AudioMicStreamer`) retains ownership for this synchronous call.
            let pcm_bytes =
                unsafe { std::slice::from_raw_parts(base_ptr.add(offset_usize), len_usize) };
            let pts = pts_us.max(0) as u64;
            let ok = global_session()
                .send_audio_pcm_s16(pcm_bytes, pts, muted)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendSystemAudioPcmDirect<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    buffer: JByteBuffer<'caller>,
    offset: jint,
    len: jint,
    pts_us: jlong,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            if offset < 0 || len <= 0 {
                return Ok(JNI_FALSE);
            }
            let base_ptr = env.get_direct_buffer_address(&buffer)?;
            if base_ptr.is_null() {
                return Ok(JNI_FALSE);
            }
            let capacity = env.get_direct_buffer_capacity(&buffer)?;
            let offset_usize = offset as usize;
            let len_usize = len as usize;
            let Some(end) = offset_usize.checked_add(len_usize) else {
                return Ok(JNI_FALSE);
            };
            if end > capacity {
                return Ok(JNI_FALSE);
            }

            // Safety: `base_ptr` is a valid non-null direct ByteBuffer address of
            // length `capacity`, and `offset + len <= capacity` was verified without overflow.
            let pcm_bytes =
                unsafe { std::slice::from_raw_parts(base_ptr.add(offset_usize), len_usize) };
            let pts = pts_us.max(0) as u64;
            let ok = global_session()
                .send_system_audio_pcm_s16(pcm_bytes, pts)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendOperatingMode<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    mode: jint,
    audio_enabled: jboolean,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            let Ok(mode_u8) = u8::try_from(mode) else {
                return Ok(JNI_FALSE);
            };
            let ok = global_session()
                .send_operating_mode(mode_u8, audio_enabled)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendMuteState<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    muted: jboolean,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            let ok = global_session().send_mute_state(muted).is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_isRemoteMuted<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            Ok(if global_session().is_remote_muted() {
                JNI_TRUE
            } else {
                JNI_FALSE
            })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_takeRequestedMode<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jint {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jint> {
            Ok(jint::from(global_session().take_requested_mode()))
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_takeRequestedAudioCodec<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jint {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jint> {
            Ok(jint::from(global_session().take_requested_audio_codec()))
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_takeRemoteDisconnect<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            Ok(global_session().take_remote_disconnect())
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_getLastMicPeakDbfsX100<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> jint {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jint> {
            Ok(jint::from(global_session().last_mic_peak_dbfs_x100()))
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendClipboardText<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    text: JString<'caller>,
    auto_paste: jboolean,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let s = text.try_to_string(env)?;
            let ok = global_session().send_clipboard_text(&s, auto_paste).is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_takeRemoteClipboardText<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> jni::errors::Result<JString<'caller>> {
            let s = global_session()
                .take_remote_clipboard_text()
                .unwrap_or_default();
            env.new_string(s)
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_pollScrcpyEvent<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JByteArray<'caller> {
    unowned_env
        .with_env(|env| -> jni::errors::Result<JByteArray<'caller>> {
            if let Some((msg_type, payload)) = global_session().poll_scrcpy_event() {
                let mut out = Vec::with_capacity(2 + payload.len());
                out.extend_from_slice(&msg_type.to_le_bytes());
                out.extend_from_slice(&payload);
                env.byte_array_from_slice(&out)
            } else {
                env.byte_array_from_slice(&[])
            }
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_pollCameraCommand<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> jni::errors::Result<JString<'caller>> {
            let out = global_session().poll_camera_command().unwrap_or_default();
            env.new_string(out)
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_pollModeRequest<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
) -> JString<'caller> {
    unowned_env
        .with_env(|env| -> jni::errors::Result<JString<'caller>> {
            let out = match global_session().poll_mode_request() {
                Some((req_id, mode)) => format!("{req_id}:{mode}"),
                None => String::new(),
            };
            env.new_string(out)
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendOperatingModeAck<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    request_id: jlong,
    active_mode: jint,
    ok: jboolean,
    error: JString<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let Ok(req_id) = u32::try_from(request_id) else {
                return Ok(JNI_FALSE);
            };
            let Ok(mode_u8) = u8::try_from(active_mode) else {
                return Ok(JNI_FALSE);
            };
            let err_str = error.try_to_string(env).unwrap_or_default();
            let err_opt = if err_str.is_empty() {
                None
            } else {
                Some(err_str.as_str())
            };
            let sent = global_session()
                .send_operating_mode_ack(req_id, mode_u8, ok, err_opt)
                .is_ok();
            Ok(if sent { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendDeviceHealth<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    battery_pct: jint,
    charging_state: jint,
    temp_decideg_c: jint,
    thermal_status: jint,
    cpu_pct: jint,
    fps_x10: jint,
    bitrate_kbps: jint,
    dropped_frames: jint,
) -> jboolean {
    unowned_env
        .with_env(|_env| -> jni::errors::Result<jboolean> {
            let report = DeviceHealthReport {
                battery_percent: battery_pct.clamp(0, 100) as u8,
                charging_state: charging_state.clamp(0, u8::MAX as i32) as u8,
                battery_temp_decideg_c: temp_decideg_c.clamp(i16::MIN as i32, i16::MAX as i32)
                    as i16,
                android_thermal_status: thermal_status.clamp(0, u8::MAX as i32) as u8,
                cpu_usage_pct: cpu_pct.clamp(0, 100) as u8,
                tx_video_fps_x10: fps_x10.clamp(0, u16::MAX as i32) as u16,
                tx_bitrate_kbps: bitrate_kbps.max(0) as u32,
                encoder_dropped_frames: dropped_frames.max(0) as u32,
            };
            let ok = global_session().send_device_health(report).is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendVideoConfigWithCodec<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    width: jint,
    height: jint,
    fps_x100: jint,
    rot_deg: jint,
    use_hevc: jboolean,
    csd: JByteArray<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let (Ok(w), Ok(h), Ok(fps), Ok(rot)) = (
                u16::try_from(width),
                u16::try_from(height),
                u16::try_from(fps_x100),
                u16::try_from(rot_deg.rem_euclid(360)),
            ) else {
                return Ok(JNI_FALSE);
            };
            let csd_bytes = env.convert_byte_array(&csd)?;
            let ok = global_session()
                .send_video_config_with_codec(w, h, fps, rot, use_hevc, &csd_bytes)
                .is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendCameraCapabilities<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    spec: JString<'caller>,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let s = spec.try_to_string(env)?;
            let ok = global_session().send_camera_capabilities_spec(&s).is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_gubcam_app_NativeBridge_sendCameraStateSync<'caller>(
    mut unowned_env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    camera_id: JString<'caller>,
    width: jint,
    height: jint,
    fps: jint,
    use_hevc: jboolean,
    bitrate_kbps: jint,
    rot_deg: jint,
    mirror_x: jboolean,
    mirror_y: jboolean,
    zoom_ratio: jni::sys::jfloat,
    torch_enabled: jboolean,
    sensor_rot_deg: jint,
    is_front: jboolean,
    privacy_shield: jboolean,
) -> jboolean {
    unowned_env
        .with_env(|env| -> jni::errors::Result<jboolean> {
            let cam_id = camera_id.try_to_string(env)?;
            let state = CameraStateSync {
                active_camera_id: cam_id,
                width: width.clamp(0, u16::MAX as i32) as u16,
                height: height.clamp(0, u16::MAX as i32) as u16,
                fps: fps.clamp(0, u16::MAX as i32) as u16,
                codec: if use_hevc {
                    VideoCodec::Hevc
                } else {
                    VideoCodec::H264
                },
                bitrate_kbps: bitrate_kbps.max(0) as u32,
                rotation_deg: rot_deg.rem_euclid(360) as u16,
                mirror_x,
                mirror_y,
                zoom_ratio: if zoom_ratio.is_finite() {
                    zoom_ratio.max(0.5)
                } else {
                    1.0
                },
                torch_enabled,
                sensor_rot_deg: sensor_rot_deg.rem_euclid(360) as u16,
                is_front,
                privacy_shield,
            };
            let ok = global_session().send_camera_state_sync(&state).is_ok();
            Ok(if ok { JNI_TRUE } else { JNI_FALSE })
        })
        .resolve::<LogErrorAndDefault>()
}
