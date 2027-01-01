//! Windows 11 Media Foundation Virtual Camera COM DLL and lock-free shared-memory IPC.

#[cfg(windows)]
mod dll_exports;
#[cfg(windows)]
mod mf_source;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod shm;

#[cfg(windows)]
pub use dll_exports::{
    DllCanUnloadNow, DllGetClassObject, DllMain, DllRegisterServer, DllUnregisterServer,
    VCAM_CLSID, VCAM_CLSID_STR,
};
#[cfg(windows)]
pub use mf_source::VCAM_FRIENDLY_NAME;
#[cfg(windows)]
pub use session::VirtualCameraSession;
#[cfg(windows)]
pub use shm::{
    MAX_FRAME_HEIGHT, MAX_FRAME_WIDTH, ProducerState, RING_TOTAL_BYTES, SHM_MAGIC, SHM_VERSION,
    SLOT_BYTE_CAPACITY, VCAM_REG_SUBKEY, VCamRingConsumer, VCamRingProducer, VCamSharedHeader,
    VCamSlotMeta, resolve_default_ring_path,
};

pub fn vcam_stub_ready() -> bool {
    true
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Foundation::{ERROR_SET_NOT_FOUND, S_OK};
    use windows::Win32::Media::KernelStreaming::IKsControl;
    use windows::Win32::Media::MediaFoundation::{
        IMF2DBuffer, IMFActivate, IMFGetService, IMFMediaSource, IMFMediaSourceEx, IMFMediaStream,
        IMFMediaStream2, IMFSample, IMFSampleAllocatorControl,
        MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, MEMediaSample,
        MENewStream, MEUpdatedStream, MF_EVENT_FLAG_NO_WAIT, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_STREAM_STATE_PAUSED, MF_STREAM_STATE_RUNNING, MF_STREAM_STATE_STOPPED, MF_VERSION,
        MFGetSystemTime, MFSampleAllocatorUsage_UsesCustomAllocator, MFSTARTUP_NOSOCKET, MFShutdown,
        MFStartup,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IClassFactory,
    };
    use windows_core::{GUID, HRESULT, IUnknown, Interface};

    /// Serializes tests that assert global `DllCanUnloadNow() == S_OK` or override the ring path.
    static COM_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn unique_temp_ring(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "gubcam_vcam_{label}_{}_{}.shm",
            std::process::id(),
            nanos
        ))
    }

    struct MfTestGuard {
        com_owned: bool,
    }

    impl MfTestGuard {
        fn init() -> Self {
            let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            unsafe {
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).expect("MFStartup");
            }
            Self {
                com_owned: com_hr.is_ok(),
            }
        }
    }

    impl Drop for MfTestGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                if self.com_owned {
                    CoUninitialize();
                }
            }
        }
    }

    fn drain_stream_event(source: &IMFMediaSource, expected_event: u32) -> IMFMediaStream {
        for _ in 0..16 {
            let ev = unsafe {
                source
                    .GetEvent(MF_EVENT_FLAG_NO_WAIT)
                    .expect("source GetEvent")
            };
            let ev_type = unsafe { ev.GetType().expect("GetType") };
            if ev_type == expected_event {
                let mut val = unsafe { ev.GetValue().expect("GetValue") };
                let unk_opt = unsafe {
                    val.Anonymous
                        .Anonymous
                        .Anonymous
                        .punkVal
                        .as_ref()
                        .cloned()
                };
                unsafe {
                    let _ = PropVariantClear(&mut val);
                }
                let unk: IUnknown = unk_opt.expect("stream event IUnknown");
                return unk.cast().expect("cast IMFMediaStream");
            }
        }
        panic!("Expected source event {expected_event}");
    }

    fn request_and_receive_sample(stream: &IMFMediaStream) -> IMFSample {
        unsafe {
            stream.RequestSample(None).expect("RequestSample");
        }
        for _ in 0..100 {
            let ev = unsafe {
                stream
                    .GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))
                    .expect("stream GetEvent")
            };
            let ev_type = unsafe { ev.GetType().expect("stream GetType") };
            if ev_type == MEMediaSample.0 as u32 {
                let mut val = unsafe { ev.GetValue().expect("stream GetValue") };
                let unk_opt = unsafe {
                    val.Anonymous
                        .Anonymous
                        .Anonymous
                        .punkVal
                        .as_ref()
                        .cloned()
                };
                unsafe {
                    let _ = PropVariantClear(&mut val);
                }
                let unk: IUnknown = unk_opt.expect("MEMediaSample IUnknown");
                return unk.cast().expect("cast IMFSample");
            }
        }
        panic!("Expected MEMediaSample event");
    }

    #[test]
    fn stub_reports_ready() {
        assert!(vcam_stub_ready());
    }

    #[test]
    fn shm_triple_buffer_nv12_i420_rgba_and_scaling_roundtrip() {
        let path = unique_temp_ring("roundtrip");
        let mut producer = VCamRingProducer::open_or_create(&path).expect("create producer");
        let consumer = VCamRingConsumer::open_or_create(&path).expect("open consumer");

        // Initially offline -> standby frame returned.
        let mut out_640 = vec![0u8; 640 * 360 * 3 / 2];
        let (seq0, state0, live0) = consumer.read_latest_nv12_into(640, 360, &mut out_640);
        assert_eq!(seq0, 0);
        assert_eq!(state0, ProducerState::Offline);
        assert!(!live0);
        assert!(
            (16..=45).contains(&out_640[0]),
            "Standby top-left luma should be dark slate, got {}",
            out_640[0]
        );
        let center_y = &out_640[(640 * 140)..(640 * 220)];
        assert!(
            center_y.iter().any(|&px| px > 150),
            "Standby placeholder should draw bright anti-aliased camera-off icon in center"
        );

        // NV12 exact-size roundtrip (640x360).
        let y_plane = vec![142u8; 640 * 360];
        let mut uv_plane = vec![0u8; 640 * 180];
        for pair in uv_plane.as_chunks_mut::<2>().0 {
            pair[0] = 96;
            pair[1] = 172;
        }
        producer
            .write_nv12_frame(640, 360, &y_plane, 640, &uv_plane, 640, 1000)
            .expect("write nv12");
        assert_eq!(producer.published_frames(), 1);
        assert_eq!(producer.state(), ProducerState::Streaming);

        let (seq1, state1, live1) = consumer.read_latest_nv12_into(640, 360, &mut out_640);
        assert_eq!(seq1, 1);
        assert_eq!(state1, ProducerState::Streaming);
        assert!(live1);
        assert_eq!(out_640[0], 142);
        assert_eq!(out_640[640 * 360], 96);
        assert_eq!(out_640[640 * 360 + 1], 172);

        // Strided readback check (e.g. IMF2DBuffer with pitch > width).
        let stride = 768usize;
        let mut strided_out = vec![0u8; stride * 360 * 3 / 2];
        let (seq_s, _, live_s) =
            consumer.read_latest_nv12_strided_into(640, 360, stride, &mut strided_out);
        assert_eq!(seq_s, 1);
        assert!(live_s);
        assert_eq!(strided_out[0], 142);
        assert_eq!(strided_out[stride + 639], 142);
        assert_eq!(strided_out[stride * 360], 96);
        assert_eq!(strided_out[stride * 360 + 1], 172);

        // I420 -> NV12 + bilinear upscale 640x360 -> 1280x720.
        let y_i420 = vec![188u8; 640 * 360];
        let u_i420 = vec![110u8; 320 * 180];
        let v_i420 = vec![155u8; 320 * 180];
        producer
            .write_i420_as_nv12(640, 360, &y_i420, 640, &u_i420, &v_i420, 320, 2000)
            .expect("write i420");
        assert_eq!(producer.published_frames(), 2);

        let mut out_1280 = vec![0u8; 1280 * 720 * 3 / 2];
        let (seq2, state2, live2) = consumer.read_latest_nv12_into(1280, 720, &mut out_1280);
        assert_eq!(seq2, 2);
        assert_eq!(state2, ProducerState::Streaming);
        assert!(live2);
        assert_eq!(out_1280[1280 * 360 + 640], 188);
        assert_eq!(out_1280[1280 * 720], 110);
        assert_eq!(out_1280[1280 * 720 + 1], 155);

        // RGBA -> NV12 (bright gray pixel check).
        let mut rgba = vec![0u8; 640 * 360 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = 235;
            px[1] = 235;
            px[2] = 235;
            px[3] = 255;
        }
        producer
            .write_rgba_as_nv12(640, 360, &rgba, 640 * 4, 3000)
            .expect("write rgba");
        let (seq3, _, live3) = consumer.read_latest_nv12_into(640, 360, &mut out_640);
        assert_eq!(seq3, 3);
        assert!(live3);
        assert!(out_640[0] > 200, "Bright gray RGBA should yield high luma");

        // PrivacyShield hides live frame and emits fallback.
        producer.set_state(ProducerState::PrivacyShield);
        let (seq_p, state_p, live_p) = consumer.read_latest_nv12_into(640, 360, &mut out_640);
        assert_eq!(seq_p, 0);
        assert_eq!(state_p, ProducerState::PrivacyShield);
        assert!(!live_p);
        assert!((16..=45).contains(&out_640[0]));

        // Offline emits standby fallback.
        producer.set_state(ProducerState::Offline);
        let (seq_o, state_o, live_o) = consumer.read_latest_nv12_into(640, 360, &mut out_640);
        assert_eq!(seq_o, 0);
        assert_eq!(state_o, ProducerState::Offline);
        assert!(!live_o);

        // Consumer refcount tracking (real + simulated never underflow or clobber).
        assert_eq!(consumer.add_consumer(), 1);
        assert_eq!(producer.add_simulated_consumer(), 2);
        assert_eq!(producer.active_consumers(), 2);
        assert_eq!(producer.remove_simulated_consumer(), 1);
        assert_eq!(consumer.remove_consumer(), 0);
        assert_eq!(consumer.remove_consumer(), 0);

        drop(consumer);
        drop(producer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn shm_seqlock_concurrent_multi_consumer_no_tearing() {
        let path = unique_temp_ring("seqlock_stress");
        let mut producer = VCamRingProducer::open_or_create(&path).expect("create producer");
        let c1 = Arc::new(VCamRingConsumer::open_or_create(&path).expect("open consumer 1"));
        let c2 = Arc::new(VCamRingConsumer::open_or_create(&path).expect("open consumer 2"));

        let w = 320u32;
        let h = 180u32;
        let y_len = (w * h) as usize;
        let uv_len = y_len / 2;

        // Seed initial coherent frame (all Y == 40, U == 80, V == 120).
        let mut y_buf = vec![40u8; y_len];
        let mut uv_buf = vec![0u8; uv_len];
        for pair in uv_buf.as_chunks_mut::<2>().0 {
            pair[0] = 80;
            pair[1] = 120;
        }
        producer
            .write_nv12_frame(w, h, &y_buf, w, &uv_buf, w, 0)
            .expect("seed frame");

        let done = Arc::new(AtomicBool::new(false));
        let torn = Arc::new(AtomicUsize::new(0));
        let live_reads = Arc::new(AtomicUsize::new(0));

        let spawn_reader = |consumer: Arc<VCamRingConsumer>,
                            done: Arc<AtomicBool>,
                            torn: Arc<AtomicUsize>,
                            live_reads: Arc<AtomicUsize>| {
            thread::spawn(move || {
                let mut out = vec![0u8; y_len + uv_len];
                while !done.load(Ordering::Relaxed) {
                    let (seq, _, live) = consumer.read_latest_nv12_into(w, h, &mut out);
                    if live && seq > 0 {
                        live_reads.fetch_add(1, Ordering::Relaxed);
                        let expected_y = out[0];
                        let expected_u = expected_y.wrapping_add(40);
                        let expected_v = expected_y.wrapping_add(80);
                        let last_y = out[y_len - 1];
                        let first_u = out[y_len];
                        let first_v = out[y_len + 1];
                        let last_u = out[y_len + uv_len - 2];
                        let last_v = out[y_len + uv_len - 1];
                        if last_y != expected_y
                            || first_u != expected_u
                            || first_v != expected_v
                            || last_u != expected_u
                            || last_v != expected_v
                        {
                            torn.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            })
        };

        let r1 = spawn_reader(Arc::clone(&c1), Arc::clone(&done), Arc::clone(&torn), Arc::clone(&live_reads));
        let r2 = spawn_reader(Arc::clone(&c2), Arc::clone(&done), Arc::clone(&torn), Arc::clone(&live_reads));

        for i in 0..400u32 {
            let y_val = ((i % 180) + 20) as u8;
            let u_val = y_val.wrapping_add(40);
            let v_val = y_val.wrapping_add(80);
            y_buf.fill(y_val);
            for pair in uv_buf.as_chunks_mut::<2>().0 {
                pair[0] = u_val;
                pair[1] = v_val;
            }
            producer
                .write_nv12_frame(w, h, &y_buf, w, &uv_buf, w, i as i64 * 1000)
                .expect("write stress frame");
        }

        done.store(true, Ordering::Relaxed);
        r1.join().expect("reader 1 join");
        r2.join().expect("reader 2 join");

        assert_eq!(torn.load(Ordering::Relaxed), 0, "Seqlock must never expose torn frames");
        assert!(live_reads.load(Ordering::Relaxed) > 0, "Consumers must observe live frames");

        drop(c1);
        drop(c2);
        drop(producer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn inproc_com_media_source_produces_nv12_mfsamples() {
        let _lock = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_ring("com_inproc");
        mf_source::set_test_ring_path_override(Some(path.clone()));

        {
            let _mf = MfTestGuard::init();

            let mut producer = VCamRingProducer::open_or_create(&path).expect("create producer");
            let y_plane = vec![173u8; 1920 * 1080];
            let mut uv_plane = vec![0u8; 1920 * 540];
            for pair in uv_plane.as_chunks_mut::<2>().0 {
                pair[0] = 101;
                pair[1] = 159;
            }
            producer
                .write_nv12_frame(1920, 1080, &y_plane, 1920, &uv_plane, 1920, 0)
                .expect("write live frame");

            // Obtain IClassFactory -> IMFActivate -> IMFMediaSourceEx strictly in-process (NO HKLM!).
            let mut factory_raw: *mut c_void = core::ptr::null_mut();
            let hr = unsafe { DllGetClassObject(&VCAM_CLSID, &IClassFactory::IID, &mut factory_raw) };
            assert!(hr.is_ok(), "DllGetClassObject failed: {hr:?}");
            let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_raw) };

            let activate: IMFActivate =
                unsafe { factory.CreateInstance(None).expect("CreateInstance IMFActivate") };
            let source_ex: IMFMediaSourceEx =
                unsafe { activate.ActivateObject().expect("ActivateObject IMFMediaSourceEx") };
            let source: IMFMediaSource = source_ex.cast().expect("cast IMFMediaSource");

            // Verify Frame Server mandatory interfaces on MediaSource: IMFGetService, IKsControl, IMFSampleAllocatorControl.
            let get_svc: IMFGetService = source_ex.cast().expect("MediaSource must implement IMFGetService");
            let ks_via_svc: IKsControl = unsafe {
                get_svc
                    .GetService(&GUID::zeroed())
                    .expect("GetService(IKsControl) must succeed")
            };
            let ks_direct: IKsControl = source_ex.cast().expect("MediaSource must implement IKsControl");
            let alloc_ctrl: IMFSampleAllocatorControl = source_ex
                .cast()
                .expect("MediaSource must implement IMFSampleAllocatorControl");
            unsafe {
                alloc_ctrl
                    .SetDefaultAllocator(0, None)
                    .expect("SetDefaultAllocator(0, None) must succeed");
                let mut in_stream = 99u32;
                let mut usage = Default::default();
                alloc_ctrl
                    .GetAllocatorUsage(0, &mut in_stream, &mut usage)
                    .expect("GetAllocatorUsage(0) must succeed");
                assert_eq!(in_stream, 0);
                assert_eq!(usage, MFSampleAllocatorUsage_UsesCustomAllocator);
            }
            drop(alloc_ctrl);
            let mut bytes_ret = 99u32;
            let ks_res = unsafe {
                ks_via_svc.KsProperty(
                    core::ptr::null(),
                    0,
                    core::ptr::null_mut(),
                    0,
                    &mut bytes_ret,
                )
            };
            assert_eq!(bytes_ret, 0);
            assert_eq!(
                ks_res.unwrap_err().code(),
                HRESULT(((ERROR_SET_NOT_FOUND.0 & 0x0000_FFFF) | 0x8007_0000) as i32)
            );
            drop(ks_direct);
            drop(ks_via_svc);
            drop(get_svc);

            let pd = unsafe {
                source
                    .CreatePresentationDescriptor()
                    .expect("CreatePresentationDescriptor")
            };
            unsafe {
                source
                    .Start(&pd, core::ptr::null(), core::ptr::null())
                    .expect("Start source");
            }
            assert_eq!(producer.active_consumers(), 1);

            let stream = drain_stream_event(&source, MENewStream.0 as u32);
            let before_pts = unsafe { MFGetSystemTime() };
            let sample = request_and_receive_sample(&stream);
            let sample_pts = unsafe { sample.GetSampleTime().expect("GetSampleTime") };
            let after_pts = unsafe { MFGetSystemTime() };
            assert!(
                sample_pts >= before_pts - 10_000_000 && sample_pts <= after_pts + 10_000_000,
                "Sample PTS {sample_pts} must track MFGetSystemTime() ({before_pts}..={after_pts})"
            );

            // Verify the emitted sample carries an IMF2DBuffer (MFCreate2DMediaBuffer) and live NV12 pixels.
            let raw_buf = unsafe { sample.GetBufferByIndex(0).expect("GetBufferByIndex") };
            assert!(
                raw_buf.cast::<IMF2DBuffer>().is_ok(),
                "NV12 sample should expose IMF2DBuffer for Frame Server compatibility"
            );
            drop(raw_buf);

            let buf = unsafe { sample.ConvertToContiguousBuffer().expect("buffer") };
            let cur_len = unsafe { buf.GetCurrentLength().expect("GetCurrentLength") };
            assert_eq!(cur_len, 1920 * 1080 * 3 / 2);

            let mut ptr: *mut u8 = core::ptr::null_mut();
            unsafe {
                buf.Lock(&mut ptr, None, None).expect("Lock");
                let bytes = core::slice::from_raw_parts(ptr, cur_len as usize);
                assert_eq!(bytes[0], 173, "Live Y plane byte mismatch");
                assert_eq!(bytes[1920 * 1080], 101, "Live U plane byte mismatch");
                assert_eq!(bytes[1920 * 1080 + 1], 159, "Live V plane byte mismatch");
                buf.Unlock().expect("Unlock");
            }

            unsafe {
                source.Stop().expect("Stop source");
                assert_eq!(producer.active_consumers(), 0);
                source.Shutdown().expect("Shutdown source");
                let _ = activate.ShutdownObject();
            }
            drop(buf);
            drop(sample);
            drop(stream);
            drop(source);
            drop(source_ex);
            drop(activate);
            drop(factory);
            drop(producer);
            assert_eq!(unsafe { DllCanUnloadNow() }, S_OK);
        }

        mf_source::set_test_ring_path_override(None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn inproc_com_restart_pause_resume_and_set_stream_state_no_deadlock() {
        let _lock = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_ring("com_lifecycle");
        mf_source::set_test_ring_path_override(Some(path.clone()));

        {
            let _mf = MfTestGuard::init();
            let producer = VCamRingProducer::open_or_create(&path).expect("create producer");

            let mut factory_raw: *mut c_void = core::ptr::null_mut();
            assert!(
                unsafe { DllGetClassObject(&VCAM_CLSID, &IClassFactory::IID, &mut factory_raw) }
                    .is_ok()
            );
            let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_raw) };
            let activate: IMFActivate =
                unsafe { factory.CreateInstance(None).expect("CreateInstance") };
            let source_ex: IMFMediaSourceEx =
                unsafe { activate.ActivateObject().expect("ActivateObject") };
            let source: IMFMediaSource = source_ex.cast().expect("cast IMFMediaSource");

            let pd = unsafe {
                source
                    .CreatePresentationDescriptor()
                    .expect("CreatePresentationDescriptor")
            };
            unsafe {
                source
                    .Start(&pd, core::ptr::null(), core::ptr::null())
                    .expect("Start #1");
            }
            assert_eq!(producer.active_consumers(), 1);
            let stream = drain_stream_event(&source, MENewStream.0 as u32);
            let stream2: IMFMediaStream2 = stream.cast().expect("cast IMFMediaStream2");

            // 1. Pause -> SetStreamState(RUNNING) must resume without deadlocking.
            unsafe {
                source.Pause().expect("Pause");
                assert_eq!(stream2.GetStreamState().expect("state"), MF_STREAM_STATE_PAUSED);
                stream2
                    .SetStreamState(MF_STREAM_STATE_RUNNING)
                    .expect("SetStreamState RUNNING after Pause");
                assert_eq!(stream2.GetStreamState().expect("state"), MF_STREAM_STATE_RUNNING);
            }
            let sample1 = request_and_receive_sample(&stream);
            drop(sample1);

            // 1b. Mid-frame Pause during pacing sleep must NOT kill the pacer worker thread.
            unsafe {
                stream.RequestSample(None).expect("RequestSample mid-frame");
                source.Pause().expect("Pause mid-frame");
            }
            std::thread::sleep(std::time::Duration::from_millis(55));
            unsafe {
                stream2
                    .SetStreamState(MF_STREAM_STATE_RUNNING)
                    .expect("SetStreamState RUNNING after mid-frame Pause");
            }
            let mid_sample = {
                let mut found = None;
                for _ in 0..8 {
                    let ev = unsafe { stream.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }
                        .expect("GetEvent after mid-frame Pause/Resume");
                    if unsafe { ev.GetType().expect("GetType") } == MEMediaSample.0 as u32 {
                        found = Some(ev);
                        break;
                    }
                }
                found.expect("expected MEMediaSample after mid-frame Pause/Resume")
            };
            drop(mid_sample);

            // 2. Restart with a different format (1280x720@30 = media type index 1) must NOT deadlock
            //    and must update the stream's CurrentMediaType and emit MEUpdatedStream.
            unsafe {
                let mut selected = windows_core::BOOL(0);
                let mut sd = None;
                pd.GetStreamDescriptorByIndex(0, &mut selected, &mut sd)
                    .expect("GetStreamDescriptorByIndex");
                let handler = sd.unwrap().GetMediaTypeHandler().expect("handler");
                let mt_720p = handler.GetMediaTypeByIndex(1).expect("720p media type");
                handler.SetCurrentMediaType(&mt_720p).expect("set 720p on PD");

                source
                    .Start(&pd, core::ptr::null(), core::ptr::null())
                    .expect("Start #2 (format change)");
            }
            assert_eq!(producer.active_consumers(), 1);
            let updated_stream = drain_stream_event(&source, MEUpdatedStream.0 as u32);
            let updated_sd = unsafe { updated_stream.GetStreamDescriptor().expect("GetStreamDescriptor") };
            let cur_mt = unsafe {
                updated_sd
                    .GetMediaTypeHandler()
                    .expect("handler")
                    .GetCurrentMediaType()
                    .expect("cur mt")
            };
            let dims = unsafe { cur_mt.GetUINT64(&MF_MT_FRAME_SIZE).expect("frame size") };
            assert_eq!(dims >> 32, 1280);
            assert_eq!(dims & 0xFFFF_FFFF, 720);
            let fps = unsafe { cur_mt.GetUINT64(&MF_MT_FRAME_RATE).expect("fps") };
            assert_eq!(fps >> 32, 30);

            let sample2 = request_and_receive_sample(&updated_stream);
            let buf2 = unsafe { sample2.ConvertToContiguousBuffer().expect("buf2") };
            assert_eq!(unsafe { buf2.GetCurrentLength().expect("len") }, 1280 * 720 * 3 / 2);
            drop(buf2);
            drop(sample2);

            // 3. IMFMediaStream2::SetStreamState(STOPPED / RUNNING) must stay in sync with active_consumers.
            unsafe {
                stream2
                    .SetStreamState(MF_STREAM_STATE_STOPPED)
                    .expect("SetStreamState STOPPED");
                assert_eq!(producer.active_consumers(), 0);
                stream2
                    .SetStreamState(MF_STREAM_STATE_RUNNING)
                    .expect("SetStreamState RUNNING");
                assert_eq!(producer.active_consumers(), 1);
            }

            unsafe {
                source.Shutdown().expect("Shutdown");
                let _ = activate.ShutdownObject();
            }
            assert_eq!(producer.active_consumers(), 0);

            drop(cur_mt);
            drop(updated_sd);
            drop(updated_stream);
            drop(stream2);
            drop(stream);
            drop(pd);
            drop(source);
            drop(source_ex);
            drop(activate);
            drop(factory);
            drop(producer);
            assert_eq!(unsafe { DllCanUnloadNow() }, S_OK);
        }

        mf_source::set_test_ring_path_override(None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn inproc_com_drop_without_shutdown_has_no_cycle_and_unloads() {
        let _lock = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_ring("com_no_cycle");
        mf_source::set_test_ring_path_override(Some(path.clone()));

        {
            let _mf = MfTestGuard::init();
            let producer = VCamRingProducer::open_or_create(&path).expect("create producer");

            let mut factory_raw: *mut c_void = core::ptr::null_mut();
            assert!(
                unsafe { DllGetClassObject(&VCAM_CLSID, &IClassFactory::IID, &mut factory_raw) }
                    .is_ok()
            );
            let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_raw) };
            let activate: IMFActivate =
                unsafe { factory.CreateInstance(None).expect("CreateInstance") };
            let source_ex: IMFMediaSourceEx =
                unsafe { activate.ActivateObject().expect("ActivateObject") };
            // Detach from activate so only our local refs hold the source, simulating a client
            // that releases the source/stream without calling Shutdown().
            unsafe {
                activate.DetachObject().expect("DetachObject");
            }
            let source: IMFMediaSource = source_ex.cast().expect("cast IMFMediaSource");
            let pd = unsafe {
                source
                    .CreatePresentationDescriptor()
                    .expect("CreatePresentationDescriptor")
            };
            unsafe {
                source
                    .Start(&pd, core::ptr::null(), core::ptr::null())
                    .expect("Start");
            }
            assert_eq!(producer.active_consumers(), 1);
            let stream = drain_stream_event(&source, MENewStream.0 as u32);
            let before_pts = unsafe { MFGetSystemTime() };
            let sample = request_and_receive_sample(&stream);
            let sample_pts = unsafe { sample.GetSampleTime().expect("GetSampleTime") };
            let after_pts = unsafe { MFGetSystemTime() };
            assert!(
                sample_pts >= before_pts - 10_000_000 && sample_pts <= after_pts + 10_000_000,
                "Sample PTS {sample_pts} must track MFGetSystemTime() ({before_pts}..={after_pts})"
            );

            // Drop everything WITHOUT calling Shutdown() or Stop()!
            drop(sample);
            drop(stream);
            drop(pd);
            drop(source);
            drop(source_ex);
            drop(activate);
            drop(factory);

            assert_eq!(
                producer.active_consumers(),
                0,
                "Drop must stop worker and release consumer even without Shutdown()"
            );
            drop(producer);
            assert_eq!(
                unsafe { DllCanUnloadNow() },
                S_OK,
                "Zero reference cycles: DllCanUnloadNow must return S_OK"
            );
        }

        mf_source::set_test_ring_path_override(None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn inproc_com_start_unselected_then_set_stream_state_running() {
        let _lock = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_ring("com_unselected");
        mf_source::set_test_ring_path_override(Some(path.clone()));

        {
            let _mf = MfTestGuard::init();
            let producer = VCamRingProducer::open_or_create(&path).expect("create producer");

            let mut factory_raw: *mut c_void = core::ptr::null_mut();
            assert!(
                unsafe { DllGetClassObject(&VCAM_CLSID, &IClassFactory::IID, &mut factory_raw) }
                    .is_ok()
            );
            let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_raw) };
            let activate: IMFActivate =
                unsafe { factory.CreateInstance(None).expect("CreateInstance") };
            let source_ex: IMFMediaSourceEx =
                unsafe { activate.ActivateObject().expect("ActivateObject") };
            let source: IMFMediaSource = source_ex.cast().expect("cast IMFMediaSource");

            let pd = unsafe {
                source
                    .CreatePresentationDescriptor()
                    .expect("CreatePresentationDescriptor")
            };
            unsafe {
                pd.DeselectStream(0).expect("DeselectStream(0)");
                source
                    .Start(&pd, core::ptr::null(), core::ptr::null())
                    .expect("Start unselected");
            }
            assert_eq!(producer.active_consumers(), 0);

            let stream = drain_stream_event(&source, MENewStream.0 as u32);
            let stream2: IMFMediaStream2 = stream.cast().expect("cast IMFMediaStream2");
            assert_eq!(
                unsafe { stream2.GetStreamState().expect("GetStreamState") },
                MF_STREAM_STATE_STOPPED
            );

            unsafe {
                stream2
                    .SetStreamState(MF_STREAM_STATE_RUNNING)
                    .expect("SetStreamState RUNNING");
            }
            assert_eq!(producer.active_consumers(), 1);
            let sample = request_and_receive_sample(&stream);
            let buf = unsafe { sample.ConvertToContiguousBuffer().expect("buffer") };
            assert_eq!(unsafe { buf.GetCurrentLength().expect("len") }, 1920 * 1080 * 3 / 2);

            unsafe {
                source.Shutdown().expect("Shutdown");
                let _ = activate.ShutdownObject();
            }
            assert_eq!(producer.active_consumers(), 0);

            drop(buf);
            drop(sample);
            drop(stream2);
            drop(stream);
            drop(pd);
            drop(source);
            drop(source_ex);
            drop(activate);
            drop(factory);
            drop(producer);
            assert_eq!(unsafe { DllCanUnloadNow() }, S_OK);
        }

        mf_source::set_test_ring_path_override(None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn is_os_supported_probes_dynamically_without_panicking() {
        let _ = VirtualCameraSession::is_os_supported();
    }

    #[test]
    fn shm_portrait_to_landscape_preserves_aspect_ratio_with_pillarbox() {
        let path = unique_temp_ring("pillarbox");
        let mut producer = VCamRingProducer::open_or_create(&path).expect("create producer");
        let consumer = VCamRingConsumer::open_or_create(&path).expect("open consumer");

        // Write a solid bright 9:16 portrait frame (360x640).
        let y_src = vec![180u8; 360 * 640];
        let mut uv_src = vec![0u8; 360 * 320];
        for pair in uv_src.as_chunks_mut::<2>().0 {
            pair[0] = 100;
            pair[1] = 160;
        }
        producer
            .write_nv12_frame(360, 640, &y_src, 360, &uv_src, 360, 1000)
            .expect("write portrait frame");

        // Read into 16:9 landscape output (640x360) -> expect centered 202x360 pillarboxed image.
        let mut out = vec![0u8; 640 * 360 * 3 / 2];
        let (seq, _, live) = consumer.read_latest_nv12_into(640, 360, &mut out);
        assert_eq!(seq, 1);
        assert!(live);

        let mid_row = 180 * 640;
        let mid_uv_row = 640 * 360 + 90 * 640;
        // Left & right pillarbox bars should be BT.709 black (Y=16, U=128, V=128).
        assert_eq!(out[mid_row + 10], 16, "Left bar Y must be black");
        assert_eq!(out[mid_row + 630], 16, "Right bar Y must be black");
        assert_eq!(out[mid_uv_row + 10], 128, "Left bar U must be neutral");
        assert_eq!(out[mid_uv_row + 11], 128, "Left bar V must be neutral");
        // Center should hold the unstretched portrait frame pixels.
        assert_eq!(out[mid_row + 320], 180, "Center Y must match portrait source");
        assert_eq!(out[mid_uv_row + 320], 100, "Center U must match portrait source");
        assert_eq!(out[mid_uv_row + 321], 160, "Center V must match portrait source");

        drop(consumer);
        drop(producer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn shm_portrait_1440x2560_and_2160x3840_roundtrip() {
        let path = unique_temp_ring("portrait_4k");
        let mut producer = VCamRingProducer::open_or_create(&path).expect("create producer");
        let consumer = VCamRingConsumer::open_or_create(&path).expect("open consumer");

        for (w, h) in [(1440u32, 2560u32), (2160u32, 3840u32)] {
            let y_src = vec![120u8; (w * h) as usize];
            let uv_src = vec![128u8; (w * h / 2) as usize];
            producer
                .write_nv12_frame(w, h, &y_src, w, &uv_src, w, 2000)
                .expect("write portrait high-res frame");
            let mut out = vec![0u8; (w * h * 3 / 2) as usize];
            let (seq, _, live) = consumer.read_latest_nv12_into(w, h, &mut out);
            assert!(seq > 0 && live);
            assert_eq!(out[0], 120);
            assert_eq!(out[(w * h - 1) as usize], 120);
        }

        drop(consumer);
        drop(producer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn shm_future_pre_reboot_heartbeat_emits_standby_instead_of_stale_frame() {
        let path = unique_temp_ring("future_hb_standby");
        let mut producer = VCamRingProducer::open_or_create(&path).expect("create producer");
        let consumer = VCamRingConsumer::open_or_create(&path).expect("open consumer");

        let y_src = vec![210u8; 320 * 180];
        let uv_src = vec![128u8; 320 * 90];
        producer
            .write_nv12_frame(320, 180, &y_src, 320, &uv_src, 320, 1000)
            .expect("write live frame");

        // Simulate a stale heartbeat from a previous Windows boot with higher uptime.
        producer.set_raw_heartbeat_ms_for_test(u64::MAX / 2);

        let mut out = vec![0u8; 320 * 180 * 3 / 2];
        let (seq, _, live) = consumer.read_latest_nv12_into(320, 180, &mut out);
        assert_eq!(seq, 0, "future heartbeat must not return stale frame seq");
        assert!(!live, "future heartbeat must be treated as offline/standby");

        drop(consumer);
        drop(producer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn activate_object_recreates_source_after_direct_shutdown() {
        let _lock = COM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = unique_temp_ring("activate_after_shutdown");
        mf_source::set_test_ring_path_override(Some(path.clone()));

        {
            let _mf = MfTestGuard::init();
            let mut factory_raw: *mut c_void = core::ptr::null_mut();
            let hr = unsafe { DllGetClassObject(&VCAM_CLSID, &IClassFactory::IID, &mut factory_raw) };
            assert!(hr.is_ok(), "DllGetClassObject failed: {hr:?}");
            let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_raw) };
            let activate: IMFActivate =
                unsafe { factory.CreateInstance(None).expect("CreateInstance IMFActivate") };

            let src1: IMFMediaSource =
                unsafe { activate.ActivateObject().expect("ActivateObject #1") };
            unsafe { src1.Shutdown().expect("direct Shutdown on source #1") };
            drop(src1);

            // Second ActivateObject on the same IMFActivate must return a fresh live source.
            let src2: IMFMediaSource =
                unsafe { activate.ActivateObject().expect("ActivateObject #2") };
            let chars = unsafe { src2.GetCharacteristics().expect("src2 must be alive") };
            assert!(chars != 0);
            unsafe {
                let _ = activate.ShutdownObject();
            }
            drop(src2);
            drop(activate);
            drop(factory);
        }

        mf_source::set_test_ring_path_override(None);
        let _ = std::fs::remove_file(&path);
    }
}
