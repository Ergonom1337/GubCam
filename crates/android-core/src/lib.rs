//! GubCam Android native Rust core library (Stage 2 MVP).

pub mod jni_bridge;
pub mod session;

uniffi::setup_scaffolding!();

#[uniffi::export]
pub fn gubcam_protocol_version() -> u16 {
    u16::from(core_proto::PROTOCOL_VERSION)
}

#[uniffi::export]
pub fn gubcam_protocol_banner() -> String {
    core_proto::protocol_banner().to_string()
}

#[uniffi::export]
pub fn gubcam_audio_sample_rate() -> u32 {
    core_audio::SAMPLE_RATE_HZ
}

#[no_mangle]
pub extern "C" fn gubcam_core_protocol_version() -> u16 {
    u16::from(core_proto::PROTOCOL_VERSION)
}

#[no_mangle]
pub extern "C" fn gubcam_core_audio_sample_rate() -> u32 {
    core_audio::SAMPLE_RATE_HZ
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_and_uniffi_exports_match_core_crates() {
        assert_eq!(
            gubcam_core_protocol_version(),
            u16::from(core_proto::PROTOCOL_VERSION)
        );
        assert_eq!(
            gubcam_core_audio_sample_rate(),
            core_audio::SAMPLE_RATE_HZ
        );
        assert_eq!(
            gubcam_protocol_version(),
            u16::from(core_proto::PROTOCOL_VERSION)
        );
        assert_eq!(gubcam_protocol_banner(), core_proto::protocol_banner());
        assert_eq!(gubcam_audio_sample_rate(), core_audio::SAMPLE_RATE_HZ);
    }
}
