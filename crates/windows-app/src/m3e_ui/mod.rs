//! Material 3 Expressive UI/UX subsystem for the GubCam Windows desktop host.

pub mod hct;
pub mod i18n;
pub mod icon;
pub mod qr;
pub mod shapes;
pub mod spring;
pub mod theme;
pub mod widgets;

pub use hct::M3ColorScheme;
#[allow(unused_imports)]
pub use i18n::{detect_system_language, localize_detail, strings, Language, LanguagePref, Strings};
#[allow(unused_imports)]
pub use theme::{apply_m3e_visuals, with_alpha, M3EState, ThemeMode};
#[allow(unused_imports)]
pub use widgets::{
    conn_state_color, draw_bottom_dock, draw_debug_fog_overlay, draw_empty_state_card,
    draw_expressive_vu_meter, draw_floating_toolbar, draw_focus_reticle, draw_frameless_titlebar,
    draw_m3e_switch, draw_mode_switcher, draw_qr_pairing_modal, draw_segmented_pills,
    draw_settings_drawer, draw_toast_pill, draw_vad_badge, draw_vcam_install_modal,
    DebugOverlayActions, DebugOverlayInput, EmptyStateActions, FloatingToolbarActions,
    QrModalActions, SettingsDrawerActions, SettingsDrawerInput, TitlebarActions,
    VCamInstallModalActions,
};
