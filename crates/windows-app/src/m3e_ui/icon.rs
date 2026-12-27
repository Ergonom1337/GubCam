//! Embedded custom GubCam application icon (`64×64` window icon and `128×128` crisp UI logo
//! straight RGBA8 from `assets/gubcam-icon.svg` / `assets/gubcam.ico`).

pub const ICON_WIDTH: u32 = 64;
pub const ICON_HEIGHT: u32 = 64;
pub const ICON_RGBA_BYTES: &[u8] = include_bytes!("../../../../assets/gubcam_64.rgba");

pub const LOGO_WIDTH: u32 = 128;
pub const LOGO_HEIGHT: u32 = 128;
pub const LOGO_RGBA_BYTES: &[u8] = include_bytes!("../../../../assets/gubcam_128.rgba");

/// Builds a `winit::window::Icon` from the embedded 64×64 RGBA bytes.
pub fn winit_window_icon() -> Option<winit::window::Icon> {
    winit::window::Icon::from_rgba(ICON_RGBA_BYTES.to_vec(), ICON_WIDTH, ICON_HEIGHT).ok()
}

/// Builds an `egui::ColorImage` for rendering the crisp 128×128 GubCam brand logo inside UI panels.
pub fn egui_logo_image() -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(
        [LOGO_WIDTH as usize, LOGO_HEIGHT as usize],
        LOGO_RGBA_BYTES,
    )
}
