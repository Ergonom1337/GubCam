//! Shared binary wire protocol for GubCam (`core-proto` v1).

pub mod audio;
pub mod control;
pub mod crypto;
pub mod frame;
pub mod handshake;
pub mod scrcpy;
pub mod telemetry;
pub mod video;

pub use audio::{
    AndroidMicSource, AudioConfigPayload, AudioControlCmd, AudioFramePayload, DspConfigPayload,
    AUDIO_CONFIG_LEN, AUDIO_FLAG_DISCONTINUITY, AUDIO_FLAG_MUTED, AUDIO_FRAME_HEADER_LEN,
    MSG_AUDIO_CONFIG, MSG_AUDIO_FRAME,
};
pub use control::{
    AudioCodec, AudioProfileSpec, CameraCapabilitiesReport, CameraControlCmd, CameraLensInfo,
    CameraStateSync, ExposureMode, FocusMode, OperatingMode, SetOperatingModeAck,
    SetOperatingModeReq, VideoCodec, VideoProfileSpec, WhiteBalanceMode, MSG_AUDIO_CONTROL_CMD,
    MSG_CAMERA_CAPABILITIES_REPORT, MSG_CAMERA_CONTROL_CMD, MSG_CAMERA_STATE_SYNC,
    MSG_SET_OPERATING_MODE_ACK, MSG_SET_OPERATING_MODE_REQ,
};
pub use crypto::{
    compute_auth_proof, random_nonce16, verify_auth_proof, EphemeralKeypair, RxCipher,
    SessionCipher, SessionRole, Sha256Digest, TxCipher, AEAD_NONCE_COUNTER_LEN, AEAD_TAG_LEN,
    ENCRYPTED_OVERHEAD,
};
pub use frame::{
    read_frame, write_frame, ChannelId, Frame, FrameFlags, FrameHeader, ProtoError, FRAME_MAGIC,
    HEADER_LEN, MAX_PAYLOAD_LEN, PROTOCOL_VERSION,
};
pub use handshake::{
    AuthMode, ClientAuth, ClientHello, HandshakeStatus, ServerAuthAck, ServerHello, TransportKind,
    MSG_CLIENT_AUTH, MSG_CLIENT_HELLO, MSG_PING, MSG_PONG, MSG_SERVER_AUTH_ACK, MSG_SERVER_HELLO,
};
pub use scrcpy::{
    clipboard_text_hash, ClipboardOrigin, ClipboardSet, FileChunkPayload, FileFinishPayload,
    FileStartPayload, FileTransferKind, KeyAction, KeyCodeEvent, ScrollEvent, SystemControlEvent,
    TextInjectEvent, TouchAction, TouchPointerEvent, CLIPBOARD_HEADER_LEN, FILE_CHUNK_HEADER_LEN,
    FILE_CHUNK_SIZE, FILE_FINISH_LEN, FILE_START_HEADER_LEN, KEY_CODE_EVENT_LEN,
    MAX_CLIPBOARD_BYTES, MSG_CLIPBOARD_SET, MSG_FILE_CHUNK, MSG_FILE_FINISH, MSG_FILE_START,
    MSG_KEY_CODE, MSG_SCROLL, MSG_SYSTEM_CONTROL, MSG_TEXT_INJECT, MSG_TOUCH_POINTER,
    POINTER_ID_MOUSE, POINTER_ID_VIRTUAL_FINGER, SCROLL_EVENT_LEN, SYSTEM_CONTROL_LEN,
    TOUCH_POINTER_LEN,
};
pub use telemetry::{
    compute_rtt_and_offset_us, ClockSyncPing, ClockSyncPong, DeviceHealthReport,
    MSG_CLOCK_SYNC_PING, MSG_CLOCK_SYNC_PONG, MSG_DEVICE_HEALTH_REPORT,
};
pub use video::{
    contains_idr_nal, extract_sps_pps, split_annexb_nals, ColorSpace, KeyframeReason,
    VideoConfigPayload, VideoFeedbackPayload, VideoFramePayload, MSG_VIDEO_CONFIG,
    MSG_VIDEO_FEEDBACK, MSG_VIDEO_FRAME, VIDEO_CONFIG_HEADER_LEN, VIDEO_FRAME_FLAG_FRONT_CAM,
    VIDEO_FRAME_FLAG_IDR, VIDEO_FRAME_FLAG_MIRROR_X, VIDEO_FRAME_FLAG_MIRROR_Y,
    VIDEO_FRAME_HEADER_LEN,
};

pub fn protocol_banner() -> &'static str {
    "gubcam-proto/1"
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use bytes::Bytes;

    use super::*;

    #[test]
    fn frame_header_roundtrip_and_layout() {
        let hdr = FrameHeader::new(
            ChannelId::Video,
            FrameFlags::NONE
                .with(FrameFlags::KEYFRAME)
                .with(FrameFlags::ACK_REQ),
            MSG_VIDEO_FRAME,
            2,
            0x0102_0304,
            1024,
        );
        let raw = hdr.encode();
        assert_eq!(raw.len(), 16);
        assert_eq!(&raw[0..2], &[0x43, 0x47]); // 0x4743 in LE
        assert_eq!(raw[2], (1 << 4) | 0x02);
        assert_eq!(raw[3], FrameFlags::KEYFRAME | FrameFlags::ACK_REQ);

        let decoded = FrameHeader::decode_from(&raw).expect("valid header");
        assert_eq!(decoded, hdr);
    }

    #[test]
    fn frame_header_rejects_bad_magic_version_channel_and_oversize() {
        let mut raw = FrameHeader::new(ChannelId::Control, FrameFlags::NONE, 1, 0, 0, 0).encode();

        raw[0] = 0xFF;
        assert!(matches!(
            FrameHeader::decode_from(&raw),
            Err(ProtoError::InvalidMagic(_))
        ));

        raw = FrameHeader::new(ChannelId::Control, FrameFlags::NONE, 1, 0, 0, 0).encode();
        raw[2] = (9 << 4) | 0x01;
        assert!(matches!(
            FrameHeader::decode_from(&raw),
            Err(ProtoError::UnsupportedVersion(9))
        ));

        raw = FrameHeader::new(ChannelId::Control, FrameFlags::NONE, 1, 0, 0, 0).encode();
        raw[2] = (1 << 4) | 0x0F;
        assert!(matches!(
            FrameHeader::decode_from(&raw),
            Err(ProtoError::InvalidChannel(0x0F))
        ));

        let big = (MAX_PAYLOAD_LEN + 1).to_le_bytes();
        raw = FrameHeader::new(ChannelId::Video, FrameFlags::NONE, 1, 0, 0, 0).encode();
        raw[12..16].copy_from_slice(&big);
        assert!(matches!(
            FrameHeader::decode_from(&raw),
            Err(ProtoError::PayloadTooLarge(_))
        ));
    }

    #[test]
    fn frame_stream_io_roundtrip() {
        let hello = ClientHello {
            proto_ver: PROTOCOL_VERSION as u16,
            device_uuid: "11111111-2222-3333-4444-555555555555".into(),
            device_name: "Pixel Test".into(),
            transport_kind: TransportKind::LoopbackTest,
            client_eph_x25519_pk: [0xAB; 32],
            nonce_c: [0x11; 16],
        };
        let frame = Frame::from_postcard(
            ChannelId::Handshake,
            FrameFlags::NONE,
            MSG_CLIENT_HELLO,
            0,
            1,
            &hello,
        )
        .unwrap();

        let mut buf = Vec::new();
        write_frame(&mut buf, &frame).unwrap();
        let mut cursor = Cursor::new(buf);
        let decoded = read_frame(&mut cursor).unwrap();
        assert_eq!(decoded.header, frame.header);
        let decoded_hello: ClientHello = decoded.decode_postcard().unwrap();
        assert_eq!(decoded_hello, hello);
    }

    #[test]
    fn control_and_handshake_postcard_roundtrip() {
        let req = SetOperatingModeReq {
            request_id: 7,
            target_mode: OperatingMode::CameraAudio,
            audio_enabled: true,
            video_profile: Some(VideoProfileSpec {
                width: 1280,
                height: 720,
                fps: 30,
                codec: VideoCodec::H264,
                bitrate_kbps: 4000,
            }),
            audio_profile: AudioProfileSpec::default(),
        };
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags(FrameFlags::ACK_REQ),
            MSG_SET_OPERATING_MODE_REQ,
            0,
            42,
            &req,
        )
        .unwrap();
        let back: SetOperatingModeReq = frame.decode_postcard().unwrap();
        assert_eq!(back, req);

        let fb = VideoFeedbackPayload::RequestKeyframe {
            reason: KeyframeReason::LossDetected,
        };
        let fb_frame = Frame::from_postcard(
            ChannelId::Video,
            FrameFlags::NONE,
            MSG_VIDEO_FEEDBACK,
            0,
            9,
            &fb,
        )
        .unwrap();
        let fb_back: VideoFeedbackPayload = fb_frame.decode_postcard().unwrap();
        assert_eq!(fb_back, fb);
    }

    #[test]
    fn video_config_and_frame_binary_roundtrip() {
        let csd = Bytes::from_static(&[
            0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x1E, 0, 0, 0, 1, 0x68, 0xCE, 0x38, 0x80,
        ]);
        let cfg = VideoConfigPayload {
            codec: VideoCodec::H264,
            color_space: ColorSpace::Bt709Limited,
            width: 1280,
            height: 720,
            fps_x100: 3000,
            sensor_rot_deg: 0,
            csd_bytes: csd.clone(),
        };
        let enc_cfg = cfg.encode().unwrap();
        let dec_cfg = VideoConfigPayload::decode(&enc_cfg).unwrap();
        assert_eq!(dec_cfg, cfg);

        let au = Bytes::from_static(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21]);
        let vf = VideoFramePayload {
            pts_us: 33_333,
            capture_mono_us: 1_000_000,
            encode_duration_us: 2_500,
            rotation_deg: 90,
            frame_flags: VIDEO_FRAME_FLAG_IDR | VIDEO_FRAME_FLAG_MIRROR_X,
            annexb_au_bytes: au,
        };
        let enc_vf = vf.encode();
        let dec_vf = VideoFramePayload::decode(&enc_vf).unwrap();
        assert_eq!(dec_vf, vf);
        assert!(dec_vf.is_idr());
    }

    #[test]
    fn annexb_nal_helpers_detect_sps_pps_and_idr() {
        let stream = [
            0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F, // SPS
            0, 0, 1, 0x68, 0xCE, 0x06, 0xE2, // PPS (3-byte start code)
            0, 0, 0, 1, 0x65, 0xAA, 0xBB, // IDR
        ];
        assert!(contains_idr_nal(&stream));
        let sps_pps = extract_sps_pps(&stream);
        assert_eq!(
            sps_pps,
            vec![
                0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xCE, 0x06, 0xE2
            ]
        );
        let p_frame = [0, 0, 0, 1, 0x41, 0x9A, 0x22];
        assert!(!contains_idr_nal(&p_frame));
    }

    #[test]
    fn clock_sync_computes_rtt_and_offset() {
        // Suppose phone clock is +500_000 us ahead of PC, one-way delay is 10_000 us.
        let t1 = 1_000_000u64;
        let t2 = 1_510_000u64;
        let t3 = 1_512_000u64;
        let t4 = 1_022_000u64;
        let (rtt, offset) = compute_rtt_and_offset_us(t1, t2, t3, t4);
        assert_eq!(rtt, 20_000);
        assert_eq!(offset, 500_000);
    }

    #[test]
    fn audio_config_and_frame_binary_roundtrip() {
        let cfg = AudioConfigPayload {
            codec: AudioCodec::Opus,
            channels: 1,
            frame_samples: 480,
            sample_rate_hz: 48_000,
            opus_bitrate_bps: 64_000,
        };
        let encoded_cfg = cfg.encode();
        assert_eq!(encoded_cfg.len(), AUDIO_CONFIG_LEN);
        assert_eq!(AudioConfigPayload::decode(&encoded_cfg).unwrap(), cfg);

        let raw = Bytes::from_static(&[1, 2, 3, 4, 5, 6]);
        let af = AudioFramePayload {
            pts_us: 10_000,
            audio_flags: AUDIO_FLAG_MUTED,
            sender_vad_q8: 200,
            peak_dbfs_x100: -1250,
            audio_data: raw,
        };
        let encoded_af = af.encode();
        let decoded_af = AudioFramePayload::decode(&encoded_af).unwrap();
        assert_eq!(decoded_af, af);
        assert!(decoded_af.is_muted());
        assert!(!decoded_af.is_discontinuity());
    }

    #[test]
    fn audio_control_cmd_postcard_roundtrip() {
        let cmd = AudioControlCmd::UpdateDspConfig {
            config: DspConfigPayload {
                rnnoise_enabled: true,
                noise_gate_enabled: true,
                vad_threshold: 0.4,
                gain_db: 6.5,
                limiter_enabled: true,
                aec_enabled: false,
            },
        };
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_AUDIO_CONTROL_CMD,
            0,
            12,
            &cmd,
        )
        .unwrap();
        let decoded: AudioControlCmd = frame.decode_postcard().unwrap();
        assert_eq!(decoded, cmd);

        let src_cmd = AudioControlCmd::SelectAndroidMicSource {
            source: AndroidMicSource::Unprocessed,
        };
        let frame2 = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_AUDIO_CONTROL_CMD,
            0,
            13,
            &src_cmd,
        )
        .unwrap();
        assert_eq!(frame2.decode_postcard::<AudioControlCmd>().unwrap(), src_cmd);
    }

    #[test]
    fn scrcpy_input_events_binary_roundtrip() {
        let touch = TouchPointerEvent {
            action: TouchAction::Move,
            buttons: 1,
            pressure_q16: 49_152,
            pointer_id: POINTER_ID_VIRTUAL_FINGER,
            norm_x: 0.25,
            norm_y: 0.75,
            display_id: 0,
        };
        let t_bytes = touch.encode();
        assert_eq!(t_bytes.len(), TOUCH_POINTER_LEN);
        assert_eq!(TouchPointerEvent::decode(&t_bytes).unwrap(), touch);

        let scroll = ScrollEvent {
            norm_x: 0.5,
            norm_y: 0.5,
            hscroll: -1.5,
            vscroll: 3.0,
            buttons: 0,
        };
        let s_bytes = scroll.encode();
        assert_eq!(s_bytes.len(), SCROLL_EVENT_LEN);
        assert_eq!(ScrollEvent::decode(&s_bytes).unwrap(), scroll);

        let key = KeyCodeEvent {
            action: KeyAction::Down,
            flags: 2,
            repeat: 1,
            android_keycode: 66,
            meta_state: 0x1000,
        };
        let k_bytes = key.encode();
        assert_eq!(k_bytes.len(), KeyCodeEvent::WIRE_LEN);
        assert_eq!(KeyCodeEvent::decode(&k_bytes).unwrap(), key);

        let text = TextInjectEvent {
            text: "Привет, мир! 🚀".to_string(),
        };
        let tx_bytes = text.encode().unwrap();
        assert_eq!(TextInjectEvent::decode(&tx_bytes).unwrap(), text);

        for sys in [
            SystemControlEvent::Home,
            SystemControlEvent::Back,
            SystemControlEvent::AppSwitch,
            SystemControlEvent::Power,
            SystemControlEvent::VolumeUp,
            SystemControlEvent::VolumeDown,
            SystemControlEvent::ExpandNotificationPanel,
            SystemControlEvent::ExpandSettingsPanel,
            SystemControlEvent::CollapsePanels,
            SystemControlEvent::RotateDevice,
            SystemControlEvent::SetScreenPowerMode { off: true },
            SystemControlEvent::SetScreenPowerMode { off: false },
            SystemControlEvent::SetStayAwake { enabled: true },
            SystemControlEvent::SetStayAwake { enabled: false },
            SystemControlEvent::RemoteDisconnect,
        ] {
            let b = sys.encode();
            assert_eq!(b.len(), SYSTEM_CONTROL_LEN);
            assert_eq!(SystemControlEvent::decode(&b).unwrap(), sys);
        }
    }

    #[test]
    fn clipboard_and_file_transfer_binary_roundtrip() {
        let clip = ClipboardSet {
            sequence_id: 99,
            origin: ClipboardOrigin::Pc,
            auto_paste: true,
            text: "Тестовый буфер обмена".to_string(),
        };
        let c_bytes = clip.encode().unwrap();
        assert_eq!(ClipboardSet::decode(&c_bytes).unwrap(), clip);
        assert_eq!(
            clipboard_text_hash(&clip.text),
            clipboard_text_hash("Тестовый буфер обмена")
        );
        assert_ne!(clipboard_text_hash("a"), clipboard_text_hash("b"));

        let start = FileStartPayload {
            transfer_id: 7,
            kind: FileTransferKind::ApkInstall,
            total_size: 123_456,
            sha256: [0x5A; 32],
            filename: "gubcam-test.apk".to_string(),
        };
        let st_bytes = start.encode().unwrap();
        assert_eq!(FileStartPayload::decode(&st_bytes).unwrap(), start);

        let chunk = FileChunkPayload {
            transfer_id: 7,
            offset: 65_536,
            data: Bytes::from_static(&[10, 20, 30, 40]),
        };
        let ch_bytes = chunk.encode();
        assert_eq!(FileChunkPayload::decode(&ch_bytes).unwrap(), chunk);

        let fin = FileFinishPayload {
            transfer_id: 7,
            ok: true,
        };
        let f_bytes = fin.encode();
        assert_eq!(f_bytes.len(), FILE_FINISH_LEN);
        assert_eq!(FileFinishPayload::decode(&f_bytes).unwrap(), fin);
    }

    #[test]
    fn handshake_postcard_exact_layout_for_java_parity() {
        // Postcard encodes:
        // - u16 as LEB128 varint (1 -> [0x01])
        // - String as varint len + UTF-8 bytes
        // - enum as varint variant index (0-based!)
        // - [u8; N] as N raw bytes (no length prefix)
        let hello = ClientHello {
            proto_ver: 1,
            device_uuid: "a".into(),
            device_name: "b".into(),
            transport_kind: TransportKind::UsbAdb, // variant index 0!
            client_eph_x25519_pk: [0x11; 32],
            nonce_c: [0x22; 16],
        };
        let bytes = postcard::to_allocvec(&hello).unwrap();
        assert_eq!(bytes[0], 1); // proto_ver varint
        assert_eq!(&bytes[1..3], &[1, b'a']); // device_uuid
        assert_eq!(&bytes[3..5], &[1, b'b']); // device_name
        assert_eq!(bytes[5], 0); // TransportKind::UsbAdb is variant 0
        assert_eq!(&bytes[6..38], &[0x11; 32]);
        assert_eq!(&bytes[38..54], &[0x22; 16]);
        assert_eq!(bytes.len(), 54);

        let auth = ClientAuth {
            auth_proof: vec![],
            initial_mode: OperatingMode::ScreenMirror as u8, // 3
            capabilities_summary: "s".into(),
        };
        let ab = postcard::to_allocvec(&auth).unwrap();
        assert_eq!(ab, vec![0, 3, 1, b's']);

        let fb = VideoFeedbackPayload::RequestKeyframe {
            reason: KeyframeReason::LossDetected, // variant 0, variant 0
        };
        let fbb = postcard::to_allocvec(&fb).unwrap();
        assert_eq!(fbb, vec![0, 0]);
    }

    #[test]
    fn camera_capabilities_and_state_sync_roundtrip() {
        let caps = CameraCapabilitiesReport {
            lenses: vec![
                CameraLensInfo {
                    camera_id: "0".into(),
                    label: "Main".into(),
                    facing: 0,
                    has_flash: true,
                    min_zoom: 1.0,
                    max_zoom: 8.0,
                    resolutions: vec![(1280, 720), (1920, 1080)],
                    fps_options: vec![24, 30, 60],
                },
                CameraLensInfo {
                    camera_id: "1".into(),
                    label: "Front".into(),
                    facing: 1,
                    has_flash: false,
                    min_zoom: 1.0,
                    max_zoom: 2.0,
                    resolutions: vec![(1280, 720)],
                    fps_options: vec![30],
                },
            ],
            supported_codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
        };
        let frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_CAMERA_CAPABILITIES_REPORT,
            0,
            10,
            &caps,
        )
        .unwrap();
        assert_eq!(frame.decode_postcard::<CameraCapabilitiesReport>().unwrap(), caps);

        let sync = CameraStateSync {
            active_camera_id: "0".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            codec: VideoCodec::H264,
            bitrate_kbps: 8000,
            rotation_deg: 90,
            mirror_x: true,
            mirror_y: false,
            zoom_ratio: 1.5,
            torch_enabled: true,
            sensor_rot_deg: 90,
            is_front: false,
            privacy_shield: false,
        };
        let sync_frame = Frame::from_postcard(
            ChannelId::Control,
            FrameFlags::NONE,
            MSG_CAMERA_STATE_SYNC,
            0,
            11,
            &sync,
        )
        .unwrap();
        assert_eq!(sync_frame.decode_postcard::<CameraStateSync>().unwrap(), sync);
    }
}
