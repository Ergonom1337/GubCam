//! Material 3 Expressive widgets with physics-driven motion, shape morphing,
//! complete Dark/Light theming, Russian & English localization, and explicit AccessKit semantics.

use std::path::PathBuf;
use std::time::Instant;

use core_audio::VuMeterSnapshot;
use core_proto::{
    AudioCodec, AudioConfigPayload, CameraCapabilitiesReport, OperatingMode, SystemControlEvent,
    VideoCodec,
};
use egui::{
    Align2, Area, Color32, ComboBox, CornerRadius, FontId, Frame, Id, Margin, Order, Pos2, Rect,
    RichText, Role, Sense, Slider, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

use crate::audio_wasapi::AudioOutputStatus;
use crate::lut::LutPreset;
use crate::m3e_ui::hct::M3ColorScheme;
use crate::m3e_ui::i18n::{strings, Language, LanguagePref, Strings};
use crate::m3e_ui::qr::draw_qr_code;
use crate::m3e_ui::shapes::{draw_morphed_shape, morph_shape_points, MaterialShape};
use crate::m3e_ui::theme::{with_alpha, M3EState, ThemeMode};
use crate::multi_device::DeviceSlot;
use crate::net::ConnectionState;
use crate::renderer::ColorGradeParams;
use crate::telemetry::{TelemetrySnapshot, ThrottleLevel};

/// Actions emitted by the unified frameless top bar.
#[derive(Debug, Default)]
pub struct TitlebarActions {
    pub start_drag: bool,
    pub switch_mode: Option<OperatingMode>,
    pub select_device: Option<u16>,
    pub toggle_qr_modal: bool,
    pub disconnect: bool,
    pub toggle_settings_drawer: bool,
    pub minimize_window: bool,
    pub toggle_maximize: bool,
    pub close_window: bool,
}

/// Actions emitted by the serene empty-state onboarding card.
#[derive(Debug, Default)]
pub struct EmptyStateActions {
    pub open_qr: bool,
    pub connect_usb: bool,
    pub dismiss_hint: bool,
}

/// Actions emitted by the auto-hiding floating video dock.
#[derive(Debug, Default)]
pub struct FloatingToolbarActions {
    pub toggle_mute: bool,
    pub toggle_privacy: bool,
    pub toggle_rotate: bool,
    pub toggle_clean_feed: bool,
    pub toggle_record: bool,
    pub take_screenshot: bool,
    pub toggle_pin: bool,
    pub open_settings: bool,
    pub toggle_screen_off: bool,
    pub sys_ctrl: Option<SystemControlEvent>,
    pub select_camera_id: Option<String>,
    pub set_stream_format: Option<(u16, u16, u16, u32, VideoCodec)>,
    pub hovered: bool,
}

/// Actions emitted by the Connect / QR pairing modal overlay.
#[derive(Debug, Default)]
pub struct QrModalActions {
    pub copy_uri: bool,
    pub regenerate: bool,
    pub connect_usb: bool,
    pub close: bool,
}

/// Truncates `text` cleanly at `max_chars`, appending `…` when trimmed.
fn truncate_ellipsis(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", prefix.trim_end_matches([' ', '(']))
}

/// Maps connection state to an accessible, theme-aware semantic accent color.
pub fn conn_state_color(state: ConnectionState, scheme: &M3ColorScheme) -> Color32 {
    match state {
        ConnectionState::Streaming => scheme.success(),
        ConnectionState::Connected => scheme.info(),
        ConnectionState::Connecting => scheme.warning(),
        ConnectionState::Error => scheme.error,
        ConnectionState::Listening | ConnectionState::Disconnected => scheme.on_surface_variant,
    }
}

/// Measures single-line text width cleanly for dynamic Cyrillic & Latin pill sizing.
fn measure_text_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::WHITE)
        .size()
        .x
}

/// Draws a custom Material 3 Expressive `42×24 px` rounded pill switch inside a full
/// clickable row with explicit `Role::Switch` accessibility metadata and optional hover tooltip.
pub fn draw_m3e_switch_tip(
    ui: &mut Ui,
    scheme: &M3ColorScheme,
    checked: &mut bool,
    label: &str,
    a11y_label: &str,
    tooltip: Option<&str>,
) -> bool {
    let row_w = ui.available_width().max(180.0);
    let row_h = 34.0_f32;
    let (row_rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
    let painter = ui.painter();

    if resp.hovered() {
        painter.rect_filled(
            row_rect,
            CornerRadius::same(10),
            with_alpha(scheme.on_surface, 0.06),
        );
    }

    // Left label
    painter.text(
        Pos2::new(row_rect.min.x + 4.0, row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        scheme.on_surface,
    );

    // Right 42×24 M3E pill track
    let track_w = 42.0_f32;
    let track_h = 24.0_f32;
    let track_rect = Rect::from_min_size(
        Pos2::new(row_rect.max.x - track_w - 4.0, row_rect.center().y - track_h * 0.5),
        Vec2::new(track_w, track_h),
    );
    let track_r = CornerRadius::same(12);

    if *checked {
        painter.rect_filled(track_rect, track_r, scheme.primary);
    } else {
        painter.rect_filled(track_rect, track_r, scheme.surface_container_highest);
        painter.rect_stroke(
            track_rect,
            track_r,
            Stroke::new(1.5, scheme.outline),
            StrokeKind::Inside,
        );
    }

    // Expressive thumb (larger when ON, crisp smaller circle when OFF)
    let thumb_center = if *checked {
        Pos2::new(track_rect.max.x - 12.0, track_rect.center().y)
    } else {
        Pos2::new(track_rect.min.x + 12.0, track_rect.center().y)
    };
    let thumb_radius = if *checked { 8.5 } else { 6.5 };
    let thumb_fill = if *checked {
        scheme.on_primary
    } else if resp.hovered() {
        scheme.on_surface_variant
    } else {
        scheme.outline
    };

    if resp.hovered() {
        painter.circle_filled(
            thumb_center,
            13.0,
            with_alpha(if *checked { scheme.primary } else { scheme.on_surface }, 0.12),
        );
    }
    painter.circle_filled(thumb_center, thumb_radius, thumb_fill);

    resp.widget_info(|| WidgetInfo::selected(Role::Switch, true, *checked, a11y_label));
    let clicked = if let Some(tip) = tooltip {
        resp.on_hover_text(tip).clicked()
    } else {
        resp.clicked()
    };

    if clicked {
        *checked = !*checked;
        true
    } else {
        false
    }
}

pub fn draw_m3e_switch(
    ui: &mut Ui,
    scheme: &M3ColorScheme,
    checked: &mut bool,
    label: &str,
    a11y_label: &str,
) -> bool {
    draw_m3e_switch_tip(ui, scheme, checked, label, a11y_label, None)
}

/// Draws a connected 2–3 option Material 3 Expressive segmented pill selector (`32 px` tall).
///
/// Pass `current: Some(active)` for stateful toggles (Language, Theme, Codec) or `None`
/// for instant action groups (Window size presets). Returns `Some(chosen)` when clicked.
pub fn draw_segmented_pills<T: Copy + PartialEq>(
    ui: &mut Ui,
    scheme: &M3ColorScheme,
    id_salt: &str,
    current: Option<T>,
    options: &[(T, &str)],
) -> Option<T> {
    if options.is_empty() {
        return None;
    }

    let total_w = ui.available_width().max(160.0);
    let total_h = 32.0_f32;
    let pad = 2.0_f32;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(
        track_rect,
        CornerRadius::same(16),
        scheme.surface_container_highest,
    );

    let inner_w = (total_w - pad * 2.0).max(32.0);
    let seg_w = inner_w / (options.len() as f32);
    let seg_h = total_h - pad * 2.0;

    let mut chosen = None;
    for (idx, (val, label)) in options.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(track_rect.min.x + pad + (idx as f32) * seg_w, track_rect.min.y + pad),
            Vec2::new(seg_w, seg_h),
        );
        let resp = ui.interact(
            seg_rect,
            ui.make_persistent_id((id_salt, idx)),
            Sense::click(),
        );
        let is_active = current.is_some_and(|c| c == *val);

        if is_active {
            painter.rect_filled(seg_rect, CornerRadius::same(14), scheme.primary_container);
        } else if resp.hovered() {
            painter.rect_filled(
                seg_rect,
                CornerRadius::same(14),
                with_alpha(scheme.on_surface, 0.08),
            );
        }

        let text_col = if is_active {
            scheme.on_primary_container
        } else {
            scheme.on_surface_variant
        };
        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(12.0),
            text_col,
        );

        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, is_active, *label));
        if resp.clicked() {
            chosen = Some(*val);
        }
    }

    chosen
}

/// Draws the SINGLE unified frameless Material 3 Expressive top bar (`54 px` total height):
/// - Left: morphed GubCam emblem + `"GubCam"` + one quiet status indicator
/// - Center: connected 3-segment Mode Switcher (`Камера` | `Звук` | `Экран`) with spring pill
/// - Right: `"Подключить"` pill + `"Настройки"` pill + compact window controls (`–`, `□`, `×`)
/// - Empty bar spans drag the frameless window (and double-click maximizes/restores).
#[allow(clippy::too_many_arguments)]
pub fn draw_frameless_titlebar(
    ui: &mut Ui,
    m3e: &M3EState,
    current_mode: OperatingMode,
    conn_state: ConnectionState,
    device_name: &str,
    devices: &[DeviceSlot],
    active_device_id: Option<u16>,
    is_maximized: bool,
    brand_logo_tex_id: Option<egui::TextureId>,
) -> TitlebarActions {
    let mut actions = TitlebarActions::default();
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    let bar_start_x = ui.cursor().min.x;
    let bar_width = ui.available_width().max(480.0);
    let bar_end_x = bar_start_x + bar_width;

    // Pre-measure right-side pill widths so the center mode switcher sits dead-center.
    let is_session_active = matches!(
        conn_state,
        ConnectionState::Connected | ConnectionState::Streaming | ConnectionState::Connecting
    );
    let connect_w = (measure_text_width(ui, s.btn_connect, 12.0) + 22.0).max(76.0);
    let disconnect_w = if is_session_active {
        (measure_text_width(ui, s.btn_disconnect, 12.0) + 20.0).max(76.0)
    } else {
        0.0
    };
    let settings_w = (measure_text_width(ui, s.btn_settings, 12.0) + 22.0).max(76.0);
    let win_btn_w = 26.0_f32;
    let item_gap = 6.0_f32;
    let right_cluster_est = connect_w
        + disconnect_w
        + settings_w
        + win_btn_w * 3.0
        + item_gap * (if is_session_active { 6.0 } else { 5.0 })
        + 12.0;
    let mode_switcher_w = 246.0_f32;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(item_gap, 0.0);

        // ── Left cluster: Custom GubCam icon + GubCam + one quiet status indicator ──
        let (emblem_rect, emblem_resp) =
            ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
        if let Some(tex_id) = brand_logo_tex_id {
            ui.painter().image(
                tex_id,
                emblem_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let emblem_pts = morph_shape_points(
                MaterialShape::Squircle,
                MaterialShape::Clover4,
                m3e.brand_morph.position,
                emblem_rect.center(),
                12.0,
                40,
            );
            draw_morphed_shape(
                ui.painter(),
                emblem_rect.center(),
                &emblem_pts,
                scheme.primary,
                Stroke::NONE,
            );
            ui.painter()
                .circle_filled(emblem_rect.center(), 4.2, scheme.on_primary);
        }
        emblem_resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, s.a11y_emblem));

        ui.label(
            RichText::new(s.app_name)
                .size(15.5)
                .strong()
                .color(scheme.on_surface),
        );

        ui.add_space(4.0);

        // Quiet status indicator (emerald dot + "В эфире" / device when streaming, muted dot + "Ожидание" when idle)
        let status_col = conn_state_color(conn_state, scheme);
        let status_text = if conn_state == ConnectionState::Streaming
            && !device_name.is_empty()
            && device_name != "None"
        {
            if device_name.chars().count() <= 18 {
                format!("{} · {}", s.conn_status(conn_state), device_name)
            } else {
                format!(
                    "{} · {}",
                    s.conn_status(conn_state),
                    truncate_ellipsis(device_name, 16)
                )
            }
        } else {
            s.conn_status(conn_state).to_string()
        };
        let status_bg = if conn_state == ConnectionState::Streaming {
            scheme.chip_fill(status_col)
        } else {
            scheme.surface_container_high
        };
        let status_fg = if conn_state == ConnectionState::Streaming
            || conn_state == ConnectionState::Error
            || conn_state == ConnectionState::Connecting
        {
            status_col
        } else {
            scheme.on_surface_variant
        };
        Frame::new()
            .fill(status_bg)
            .corner_radius(CornerRadius::same(13))
            .inner_margin(Margin::symmetric(9, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                    ui.painter().circle_filled(dot_r.center(), 3.4, status_col);
                    ui.label(RichText::new(status_text).size(11.5).color(status_fg));
                });
            });

        // Compact multi-device switcher ONLY when 2+ devices are registered
        if devices.len() >= 2 {
            ui.add_space(2.0);
            Frame::new()
                .fill(scheme.surface_container_highest)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(13))
                .inner_margin(Margin::symmetric(3, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        for slot in devices.iter().take(3) {
                            let is_active = active_device_id == Some(slot.id);
                            let short = truncate_ellipsis(&slot.name, 10);
                            let bg = if is_active {
                                scheme.primary_container
                            } else {
                                Color32::TRANSPARENT
                            };
                            let fg = if is_active {
                                scheme.on_primary_container
                            } else {
                                scheme.on_surface_variant
                            };
                            let btn_w = (measure_text_width(ui, &short, 11.0) + 12.0).max(36.0);
                            let r = ui.add(
                                egui::Button::new(RichText::new(&short).size(11.0).color(fg))
                                    .fill(bg)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(10))
                                    .min_size(Vec2::new(btn_w, 20.0)),
                            );
                            r.widget_info(|| {
                                WidgetInfo::selected(Role::Button, true, is_active, &slot.name)
                            });
                            if r.on_hover_text(&slot.name).clicked() && !is_active {
                                actions.select_device = Some(slot.id);
                            }
                        }
                    });
                });
        }

        // ── Left drag spacer to position Mode Switcher dead-center ──
        let left_end_x = ui.cursor().min.x;
        let ideal_center_x = bar_start_x + (bar_width - mode_switcher_w) * 0.5;
        let max_center_x =
            (bar_end_x - right_cluster_est - mode_switcher_w - 8.0).max(left_end_x + 4.0);
        let center_x = ideal_center_x.clamp(left_end_x + 4.0, max_center_x);
        let left_drag_w = (center_x - left_end_x).max(4.0);
        let (_, drag1) =
            ui.allocate_exact_size(Vec2::new(left_drag_w, 34.0), Sense::click_and_drag());
        if drag1.double_clicked() {
            actions.toggle_maximize = true;
        } else if drag1.drag_started_by(egui::PointerButton::Primary) {
            actions.start_drag = true;
        }

        // ── Center cluster: Connected 3-segment Mode Switcher ──
        if let Some(next_mode) = draw_mode_switcher(ui, m3e, current_mode) {
            actions.switch_mode = Some(next_mode);
        }

        // ── Right cluster (right-aligned so controls never clip) + Right drag handle ──
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(item_gap, 0.0);

            // Close
            let close_resp = draw_window_ctrl_icon(
                ui,
                WinCtrlIcon::Close,
                s.a11y_close,
                scheme.surface_container_high,
                scheme.error,
                scheme.on_surface_variant,
                scheme.on_error,
            );
            if close_resp.on_hover_text(s.a11y_close).clicked() {
                actions.close_window = true;
            }

            // Maximize / Restore
            let max_label = if is_maximized {
                s.a11y_restore
            } else {
                s.a11y_maximize
            };
            let max_icon = if is_maximized {
                WinCtrlIcon::Restore
            } else {
                WinCtrlIcon::Maximize
            };
            let max_resp = draw_window_ctrl_icon(
                ui,
                max_icon,
                max_label,
                scheme.surface_container_high,
                scheme.surface_container_highest,
                scheme.on_surface_variant,
                scheme.on_surface,
            );
            if max_resp.on_hover_text(max_label).clicked() {
                actions.toggle_maximize = true;
            }

            // Minimize
            let min_resp = draw_window_ctrl_icon(
                ui,
                WinCtrlIcon::Minimize,
                s.a11y_minimize,
                scheme.surface_container_high,
                scheme.surface_container_highest,
                scheme.on_surface_variant,
                scheme.on_surface,
            );
            if min_resp.on_hover_text(s.a11y_minimize).clicked() {
                actions.minimize_window = true;
            }

            ui.add_space(4.0);

            // Настройки pill
            let settings_fill = if m3e.settings_drawer_open {
                scheme.secondary_container
            } else {
                scheme.surface_container_high
            };
            let settings_fg = if m3e.settings_drawer_open {
                scheme.on_secondary_container
            } else {
                scheme.on_surface
            };
            let settings_resp = ui.add(
                egui::Button::new(RichText::new(s.btn_settings).size(12.0).color(settings_fg))
                    .fill(settings_fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(15))
                    .min_size(Vec2::new(settings_w, 28.0)),
            );
            settings_resp.widget_info(|| {
                WidgetInfo::selected(Role::Button, true, m3e.settings_drawer_open, s.btn_settings)
            });
            if settings_resp.clicked() {
                actions.toggle_settings_drawer = true;
            }

            // Подключить pill
            let connect_fill = if m3e.qr_modal_open {
                scheme.primary
            } else {
                scheme.primary_container
            };
            let connect_fg = if m3e.qr_modal_open {
                scheme.on_primary
            } else {
                scheme.on_primary_container
            };
            let connect_resp = ui.add(
                egui::Button::new(
                    RichText::new(s.btn_connect)
                        .size(12.0)
                        .strong()
                        .color(connect_fg),
                )
                .fill(connect_fill)
                .stroke(Stroke::NONE)
                .corner_radius(CornerRadius::same(15))
                .min_size(Vec2::new(connect_w, 28.0)),
            );
            connect_resp.widget_info(|| {
                WidgetInfo::selected(Role::Button, true, m3e.qr_modal_open, s.btn_connect)
            });
            if connect_resp.clicked() {
                actions.toggle_qr_modal = true;
            }

            if is_session_active {
                let disc_resp = ui.add(
                    egui::Button::new(
                        RichText::new(s.btn_disconnect)
                            .size(12.0)
                            .color(scheme.on_error_container),
                    )
                    .fill(scheme.error_container)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(15))
                    .min_size(Vec2::new(disconnect_w, 28.0)),
                );
                disc_resp.widget_info(|| {
                    WidgetInfo::labeled(Role::Button, true, s.btn_disconnect)
                });
                if disc_resp.on_hover_text(s.tip_disconnect).clicked() {
                    actions.disconnect = true;
                }
            }

            // Remaining open space acts as native drag handle (+ double-click to maximize)
            let right_drag_w = ui.available_width().max(4.0);
            let (_, drag2) =
                ui.allocate_exact_size(Vec2::new(right_drag_w, 34.0), Sense::click_and_drag());
            if drag2.double_clicked() {
                actions.toggle_maximize = true;
            } else if drag2.drag_started_by(egui::PointerButton::Primary) {
                actions.start_drag = true;
            }
        });
    });

    actions
}

#[derive(Clone, Copy)]
enum WinCtrlIcon {
    Close,
    Minimize,
    Maximize,
    Restore,
}

fn draw_window_ctrl_icon(
    ui: &mut Ui,
    icon: WinCtrlIcon,
    a11y_label: &str,
    bg_normal: Color32,
    bg_hover: Color32,
    fg_normal: Color32,
    fg_hover: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), Sense::click());
    let bg = if resp.hovered() { bg_hover } else { bg_normal };
    let fg = if resp.hovered() { fg_hover } else { fg_normal };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), bg);
    let c = rect.center();
    let stroke = Stroke::new(1.5, fg);
    match icon {
        WinCtrlIcon::Close => {
            let d = 4.2;
            painter.line_segment([Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)], stroke);
            painter.line_segment([Pos2::new(c.x - d, c.y + d), Pos2::new(c.x + d, c.y - d)], stroke);
        }
        WinCtrlIcon::Minimize => {
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 0.5), Pos2::new(c.x + 4.5, c.y + 0.5)], stroke);
        }
        WinCtrlIcon::Maximize => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(8.5)),
                CornerRadius::same(1),
                stroke,
                StrokeKind::Middle,
            );
        }
        WinCtrlIcon::Restore => {
            let back = Rect::from_center_size(Pos2::new(c.x + 1.5, c.y - 1.5), Vec2::splat(6.5));
            let front = Rect::from_center_size(Pos2::new(c.x - 1.2, c.y + 1.2), Vec2::splat(6.5));
            painter.rect_stroke(back, CornerRadius::same(1), stroke, StrokeKind::Middle);
            painter.rect_filled(front, CornerRadius::same(1), bg);
            painter.rect_stroke(front, CornerRadius::same(1), stroke, StrokeKind::Middle);
        }
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, a11y_label));
    resp
}

fn draw_chevron(painter: &egui::Painter, center: Pos2, expanded: bool, color: Color32) {
    let stroke = Stroke::new(1.7, color);
    if expanded {
        let p0 = Pos2::new(center.x - 4.0, center.y - 2.0);
        let p1 = Pos2::new(center.x, center.y + 2.2);
        let p2 = Pos2::new(center.x + 4.0, center.y - 2.0);
        painter.line_segment([p0, p1], stroke);
        painter.line_segment([p1, p2], stroke);
    } else {
        let p0 = Pos2::new(center.x - 2.0, center.y - 4.0);
        let p1 = Pos2::new(center.x + 2.2, center.y);
        let p2 = Pos2::new(center.x - 2.0, center.y + 4.0);
        painter.line_segment([p0, p1], stroke);
        painter.line_segment([p1, p2], stroke);
    }
}

/// Draws the connected 3-segment Material 3 Expressive Mode Switcher Pill Bar
/// (`Камера` | `Звук` | `Экран`) with a spring-animated sliding indicator pill.
pub fn draw_mode_switcher(
    ui: &mut Ui,
    m3e: &M3EState,
    current_mode: OperatingMode,
) -> Option<OperatingMode> {
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);
    let modes = [
        (OperatingMode::CameraAudio, s.mode_camera),
        (OperatingMode::AudioOnly, s.mode_audio),
        (OperatingMode::ScreenMirror, s.mode_screen),
    ];

    let seg_w = 80.0_f32;
    let seg_h = 28.0_f32;
    let pad = 3.0_f32;
    let total_w = seg_w * 3.0 + pad * 2.0;
    let total_h = seg_h + pad * 2.0;

    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());
    let painter = ui.painter();

    painter.rect_filled(
        track_rect,
        CornerRadius::same((total_h * 0.5) as u8),
        scheme.surface_container_highest,
    );

    // Spring-animated sliding pill indicator
    let ind_x = m3e.mode_indicator_x.position.clamp(-0.08, 2.08);
    let pill_min = Pos2::new(track_rect.min.x + pad + ind_x * seg_w, track_rect.min.y + pad);
    let pill_rect = Rect::from_min_size(pill_min, Vec2::new(seg_w, seg_h));
    painter.rect_filled(
        pill_rect,
        CornerRadius::same((seg_h * 0.5) as u8),
        scheme.primary_container,
    );

    let mut chosen = None;
    for (idx, (mode, label)) in modes.iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(
                track_rect.min.x + pad + (idx as f32) * seg_w,
                track_rect.min.y + pad,
            ),
            Vec2::new(seg_w, seg_h),
        );
        let resp = ui.interact(
            seg_rect,
            ui.make_persistent_id(("gubcam_mode_seg", idx)),
            Sense::click(),
        );
        let is_active = *mode == current_mode;

        if resp.hovered() && !is_active {
            painter.rect_filled(
                seg_rect.shrink(1.0),
                CornerRadius::same((seg_h * 0.5) as u8),
                with_alpha(scheme.on_surface, 0.08),
            );
        }

        let text_col = if is_active {
            scheme.on_primary_container
        } else {
            scheme.on_surface_variant
        };
        painter.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(12.5),
            text_col,
        );

        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, is_active, *label));
        if resp.clicked() && !is_active {
            chosen = Some(*mode);
        }
    }

    chosen
}

/// Draws the calm, centered Empty State onboarding card when no live video frame is active.
pub fn draw_empty_state_card(
    ui: &mut Ui,
    m3e: &M3EState,
    brand_logo_tex_id: Option<egui::TextureId>,
    usb_hint_banner: Option<&str>,
) -> EmptyStateActions {
    let mut actions = EmptyStateActions::default();
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    let avail = ui.available_size();
    let card_w = 460.0_f32.min((avail.x - 32.0).max(280.0));
    let est_card_h = 264.0_f32;
    let top_pad = ((avail.y - est_card_h) * 0.46).max(20.0);

    ui.vertical_centered(|ui| {
        ui.add_space(top_pad);

        Frame::new()
            .fill(scheme.surface_container_low)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(28))
            .inner_margin(Margin::symmetric(32, 30))
            .show(ui, |ui| {
                ui.set_max_width(card_w - 64.0);
                ui.vertical_centered(|ui| {
                    // Custom 72px GubCam logo
                    let (emblem_rect, emblem_resp) =
                        ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
                    if let Some(tex_id) = brand_logo_tex_id {
                        ui.painter().image(
                            tex_id,
                            emblem_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let pts = morph_shape_points(
                            MaterialShape::Squircle,
                            MaterialShape::Clover4,
                            m3e.brand_morph.position,
                            emblem_rect.center(),
                            23.0,
                            48,
                        );
                        draw_morphed_shape(
                            ui.painter(),
                            emblem_rect.center(),
                            &pts,
                            scheme.primary_container,
                            Stroke::new(1.2, with_alpha(scheme.primary, 0.35)),
                        );
                        ui.painter()
                            .circle_filled(emblem_rect.center(), 8.5, scheme.primary);
                        ui.painter()
                            .circle_filled(emblem_rect.center(), 3.2, scheme.on_primary);
                    }
                    emblem_resp
                        .widget_info(|| WidgetInfo::labeled(Role::Image, true, s.a11y_emblem));

                    ui.add_space(16.0);

                    ui.label(
                        RichText::new(s.empty_title)
                            .size(21.0)
                            .strong()
                            .color(scheme.on_surface),
                    );

                    ui.add_space(8.0);

                    ui.label(
                        RichText::new(s.empty_subtitle)
                            .size(13.0)
                            .color(scheme.on_surface_variant),
                    );

                    ui.add_space(24.0);

                    // Centered pair of clean M3E pill actions
                    let qr_w = (measure_text_width(ui, s.empty_show_qr, 13.0) + 32.0).max(146.0);
                    let usb_w =
                        (measure_text_width(ui, s.empty_connect_usb, 13.0) + 32.0).max(146.0);
                    let pair_w = qr_w + usb_w + 10.0;
                    let pad_x = ((ui.available_width() - pair_w) * 0.5).max(0.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(pad_x);
                        ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);

                        let qr_resp = ui.add(
                            egui::Button::new(
                                RichText::new(s.empty_show_qr)
                                    .size(13.0)
                                    .strong()
                                    .color(scheme.on_primary),
                            )
                            .fill(scheme.primary)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(20))
                            .min_size(Vec2::new(qr_w, 40.0)),
                        );
                        qr_resp.widget_info(|| {
                            WidgetInfo::labeled(Role::Button, true, s.empty_show_qr)
                        });
                        if qr_resp.clicked() {
                            actions.open_qr = true;
                        }

                        let usb_resp = ui.add(
                            egui::Button::new(
                                RichText::new(s.empty_connect_usb)
                                    .size(13.0)
                                    .strong()
                                    .color(scheme.on_secondary_container),
                            )
                            .fill(scheme.secondary_container)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(20))
                            .min_size(Vec2::new(usb_w, 40.0)),
                        );
                        usb_resp.widget_info(|| {
                            WidgetInfo::labeled(Role::Button, true, s.empty_connect_usb)
                        });
                        if usb_resp.clicked() {
                            actions.connect_usb = true;
                        }
                    });

                    if let Some(hint) = usb_hint_banner {
                        ui.add_space(16.0);
                        Frame::new()
                            .fill(with_alpha(scheme.error_container, 0.85))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(card_w - 92.0);
                                ui.horizontal_top(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(hint)
                                                .size(12.0)
                                                .color(scheme.on_error_container),
                                        )
                                        .wrap(),
                                    );
                                    if ui
                                        .small_button(
                                            RichText::new("×")
                                                .size(14.0)
                                                .color(scheme.on_error_container),
                                        )
                                        .clicked()
                                    {
                                        actions.dismiss_hint = true;
                                    }
                                });
                            });
                    }
                });
            });
    });

    actions
}

/// Draws an always-visible, non-overlapping Material 3 Expressive bottom dock bar inside a
/// `Panel::bottom` so video/screen previews are never covered and camera Lens/Res/FPS stay 1 click away.
#[allow(clippy::too_many_arguments)]
pub fn draw_bottom_dock(
    ui: &mut Ui,
    m3e: &M3EState,
    current_mode: OperatingMode,
    muted: bool,
    privacy_on: bool,
    cf_open: bool,
    recording_active: bool,
    scrcpy_stay_awake: bool,
    camera_caps: Option<&CameraCapabilitiesReport>,
    active_camera_id: &str,
    video_width: u16,
    video_height: u16,
    video_fps: u16,
    video_bitrate_kbps: u32,
    video_codec: VideoCodec,
) -> FloatingToolbarActions {
    let mut actions = FloatingToolbarActions::default();
    let alpha = 1.0_f32;
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    let pulse = if recording_active && !m3e.reduced_motion {
        let t = ui.ctx().input(|i| i.time) as f32;
        0.5 + 0.5 * (t * 4.5).sin()
    } else {
        1.0
    };

    let avail_w = ui.available_width();
    let dock_w_id = ui.make_persistent_id((
        "gubcam_bottom_dock_w",
        current_mode as u8,
        camera_caps.is_some(),
        camera_caps.map(|c| c.lenses.len()).unwrap_or(0),
    ));
    let measured_w: f32 = ui.data(|d| d.get_temp(dock_w_id)).unwrap_or(0.0);
    let pad_x = if measured_w > 0.0 && measured_w < avail_w {
        (avail_w - measured_w) * 0.5
    } else {
        0.0
    };

    ui.horizontal(|ui| {
        if pad_x > 0.5 {
            ui.add_space(pad_x);
        }
        let dock_resp = Frame::new()
            .fill(scheme.surface_container_high)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(22))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);

                    if current_mode == OperatingMode::ScreenMirror {
                        for (lbl, ev) in [
                            (s.dock_back, SystemControlEvent::Back),
                            (s.dock_home, SystemControlEvent::Home),
                            (s.dock_recents, SystemControlEvent::AppSwitch),
                        ] {
                            let w = (measure_text_width(ui, lbl, 12.0) + 22.0).max(58.0);
                            let r = ui.add(
                                egui::Button::new(
                                    RichText::new(lbl).size(12.0).color(scheme.on_surface),
                                )
                                .fill(scheme.surface_container_highest)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(16))
                                .min_size(Vec2::new(w, 30.0)),
                            );
                            r.widget_info(|| WidgetInfo::labeled(Role::Button, true, lbl));
                            if r.clicked() {
                                actions.sys_ctrl = Some(ev);
                            }
                        }

                        let priv_lbl = if privacy_on {
                            s.dock_privacy_on
                        } else {
                            s.dock_privacy
                        };
                        let priv_r = draw_morphed_toolbar_chip(
                            ui,
                            MaterialShape::RoundedSquare,
                            MaterialShape::SoftBurst,
                            if privacy_on { 1.0 } else { 0.0 },
                            priv_lbl,
                            s.dock_privacy,
                            privacy_on,
                            if privacy_on {
                                scheme.primary_container
                            } else {
                                scheme.surface_container_highest
                            },
                            if privacy_on {
                                scheme.on_primary_container
                            } else {
                                scheme.on_surface
                            },
                            if privacy_on {
                                scheme.primary
                            } else {
                                scheme.secondary
                            },
                            alpha,
                        );
                        if priv_r.on_hover_text(s.tip_vcam_privacy).clicked() {
                            actions.toggle_privacy = true;
                        }

                        let rot_w = (measure_text_width(ui, s.dock_rotate, 12.0) + 22.0).max(66.0);
                        let rot_r = ui.add(
                            egui::Button::new(
                                RichText::new(s.dock_rotate)
                                    .size(12.0)
                                    .color(scheme.on_surface),
                            )
                            .fill(scheme.surface_container_highest)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(16))
                            .min_size(Vec2::new(rot_w, 30.0)),
                        );
                        rot_r.widget_info(|| WidgetInfo::labeled(Role::Button, true, s.dock_rotate));
                        if rot_r.clicked() {
                            actions.toggle_rotate = true;
                        }

                        let awake_r = draw_morphed_toolbar_chip(
                            ui,
                            MaterialShape::RoundedSquare,
                            MaterialShape::Pill,
                            if scrcpy_stay_awake { 1.0 } else { 0.0 },
                            s.lbl_stay_awake,
                            s.lbl_stay_awake,
                            scrcpy_stay_awake,
                            if scrcpy_stay_awake {
                                scheme.primary_container
                            } else {
                                scheme.surface_container_highest
                            },
                            if scrcpy_stay_awake {
                                scheme.on_primary_container
                            } else {
                                scheme.on_surface
                            },
                            if scrcpy_stay_awake {
                                scheme.primary
                            } else {
                                scheme.on_surface_variant
                            },
                            alpha,
                        );
                        if awake_r.clicked() {
                            actions.sys_ctrl = Some(SystemControlEvent::SetStayAwake {
                                enabled: !scrcpy_stay_awake,
                            });
                        }

                        let cf_r = draw_morphed_toolbar_chip(
                            ui,
                            MaterialShape::RoundedSquare,
                            MaterialShape::Pill,
                            m3e.cf_morph.position,
                            s.dock_clean_feed,
                            s.dock_clean_feed,
                            cf_open,
                            if cf_open {
                                scheme.secondary_container
                            } else {
                                scheme.surface_container_highest
                            },
                            if cf_open {
                                scheme.on_secondary_container
                            } else {
                                scheme.on_surface
                            },
                            if cf_open {
                                scheme.info()
                            } else {
                                scheme.on_surface_variant
                            },
                            alpha,
                        );
                        if cf_r.clicked() {
                            actions.toggle_clean_feed = true;
                        }
                    } else {
                        // Quick Lens / Resolution / FPS pickers right in the bottom dock
                        if let Some(caps) = camera_caps {
                            let active_lens = caps
                                .lenses
                                .iter()
                                .find(|l| l.camera_id == active_camera_id)
                                .or_else(|| caps.lenses.first());

                            ui.scope(|ui| {
                                let v = ui.visuals_mut();
                                v.widgets.inactive.bg_fill = scheme.surface_container_highest;
                                v.widgets.inactive.weak_bg_fill = scheme.surface_container_highest;
                                v.widgets.inactive.corner_radius = CornerRadius::same(16);
                                v.widgets.hovered.bg_fill = scheme.secondary_container;
                                v.widgets.hovered.weak_bg_fill = scheme.secondary_container;
                                v.widgets.hovered.corner_radius = CornerRadius::same(16);
                                v.widgets.active.corner_radius = CornerRadius::same(16);
                                v.widgets.open.corner_radius = CornerRadius::same(16);
                                ui.spacing_mut().interact_size.y = 30.0;
                                ui.spacing_mut().button_padding = Vec2::new(10.0, 5.0);

                                if caps.lenses.len() > 1 {
                                    let cur_lbl = active_lens
                                        .map(|l| l.label.as_str())
                                        .unwrap_or("Main");
                                    egui::ComboBox::from_id_salt("dock_lens_cb")
                                        .selected_text(cur_lbl)
                                        .width(96.0)
                                        .show_ui(ui, |ui| {
                                            for lens in &caps.lenses {
                                                if ui
                                                    .selectable_label(
                                                        lens.camera_id == active_camera_id,
                                                        &lens.label,
                                                    )
                                                    .clicked()
                                                {
                                                    actions.select_camera_id =
                                                        Some(lens.camera_id.clone());
                                                }
                                            }
                                        });
                                }

                                if let Some(lens) = active_lens {
                                    if !lens.resolutions.is_empty() {
                                        let cur_res = format!("{video_height}p");
                                        egui::ComboBox::from_id_salt("dock_res_cb")
                                            .selected_text(cur_res)
                                            .width(76.0)
                                            .show_ui(ui, |ui| {
                                                for &(w, h) in &lens.resolutions {
                                                    let lbl = format!("{w}×{h}");
                                                    if ui
                                                        .selectable_label(
                                                            w == video_width && h == video_height,
                                                            lbl,
                                                        )
                                                        .clicked()
                                                    {
                                                        actions.set_stream_format = Some((
                                                            w,
                                                            h,
                                                            video_fps,
                                                            video_bitrate_kbps,
                                                            video_codec,
                                                        ));
                                                    }
                                                }
                                            });
                                    }

                                    let dock_fps_options: Vec<u16> = lens
                                        .fps_options
                                        .iter()
                                        .copied()
                                        .filter(|&f| f >= 30)
                                        .collect();
                                    if !dock_fps_options.is_empty() {
                                        let cur_fps = format!("{video_fps} FPS");
                                        egui::ComboBox::from_id_salt("dock_fps_cb")
                                            .selected_text(cur_fps)
                                            .width(78.0)
                                            .show_ui(ui, |ui| {
                                                for &f in &dock_fps_options {
                                                    if ui
                                                        .selectable_label(
                                                            f == video_fps,
                                                            format!("{f} FPS"),
                                                        )
                                                        .clicked()
                                                    {
                                                        actions.set_stream_format = Some((
                                                            video_width,
                                                            video_height,
                                                            f,
                                                            video_bitrate_kbps,
                                                            video_codec,
                                                        ));
                                                    }
                                                }
                                            });
                                    }
                                }
                            });
                            ui.separator();
                        }

                        let mute_text = if muted { s.dock_mic_muted } else { s.dock_mic };
                        let mute_r = draw_morphed_toolbar_chip(
                            ui,
                            MaterialShape::Circle,
                            MaterialShape::Cookie8,
                            m3e.mute_morph.position,
                            mute_text,
                            s.dock_mic,
                            muted,
                            if muted {
                                scheme.error_container
                            } else {
                                scheme.surface_container_highest
                            },
                            if muted {
                                scheme.on_error_container
                            } else {
                                scheme.on_surface
                            },
                            if muted { scheme.error } else { scheme.primary },
                            alpha,
                        );
                        if mute_r.clicked() {
                            actions.toggle_mute = true;
                        }

                        let priv_lbl = if privacy_on {
                            s.dock_privacy_on
                        } else {
                            s.dock_privacy
                        };
                        let priv_r = draw_morphed_toolbar_chip(
                            ui,
                            MaterialShape::RoundedSquare,
                            MaterialShape::SoftBurst,
                            if privacy_on { 1.0 } else { 0.0 },
                            priv_lbl,
                            s.dock_privacy,
                            privacy_on,
                            if privacy_on {
                                scheme.primary_container
                            } else {
                                scheme.surface_container_highest
                            },
                            if privacy_on {
                                scheme.on_primary_container
                            } else {
                                scheme.on_surface
                            },
                            if privacy_on {
                                scheme.primary
                            } else {
                                scheme.secondary
                            },
                            alpha,
                        );
                        if priv_r.on_hover_text(s.tip_vcam_privacy).clicked() {
                            actions.toggle_privacy = true;
                        }

                        let rot_w = (measure_text_width(ui, s.dock_rotate, 12.0) + 22.0).max(66.0);
                        let rot_r = ui.add(
                            egui::Button::new(
                                RichText::new(s.dock_rotate)
                                    .size(12.0)
                                    .color(scheme.on_surface),
                            )
                            .fill(scheme.surface_container_highest)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(16))
                            .min_size(Vec2::new(rot_w, 30.0)),
                        );
                        rot_r.widget_info(|| WidgetInfo::labeled(Role::Button, true, s.dock_rotate));
                        if rot_r.clicked() {
                            actions.toggle_rotate = true;
                        }

                        let cf_r = draw_morphed_toolbar_chip(
                            ui,
                            MaterialShape::RoundedSquare,
                            MaterialShape::Pill,
                            m3e.cf_morph.position,
                            s.dock_clean_feed,
                            s.dock_clean_feed,
                            cf_open,
                            if cf_open {
                                scheme.secondary_container
                            } else {
                                scheme.surface_container_highest
                            },
                            if cf_open {
                                scheme.on_secondary_container
                            } else {
                                scheme.on_surface
                            },
                            if cf_open {
                                scheme.info()
                            } else {
                                scheme.on_surface_variant
                            },
                            alpha,
                        );
                        if cf_r.clicked() {
                            actions.toggle_clean_feed = true;
                        }

                        let rec_text = if recording_active {
                            s.dock_stop
                        } else {
                            s.dock_record
                        };
                        let rec_bg = if recording_active {
                            scheme.error_container
                        } else {
                            scheme.surface_container_highest
                        };
                        let rec_fg = if recording_active {
                            scheme.on_error_container
                        } else {
                            scheme.on_surface
                        };
                        let rec_w = (measure_text_width(ui, rec_text, 12.0) + 34.0).max(68.0);
                        let (rec_rect, rec_resp) =
                            ui.allocate_exact_size(Vec2::new(rec_w, 30.0), Sense::click());
                        ui.painter()
                            .rect_filled(rec_rect, CornerRadius::same(16), rec_bg);
                        let dot_col = if recording_active {
                            with_alpha(scheme.error, 0.45 + 0.55 * pulse)
                        } else {
                            with_alpha(scheme.error, 0.88)
                        };
                        ui.painter().circle_filled(
                            Pos2::new(rec_rect.min.x + 14.0, rec_rect.center().y),
                            if recording_active { 4.8 } else { 4.2 },
                            dot_col,
                        );
                        ui.painter().text(
                            Pos2::new(rec_rect.min.x + 25.0, rec_rect.center().y),
                            Align2::LEFT_CENTER,
                            rec_text,
                            FontId::proportional(12.0),
                            rec_fg,
                        );
                        rec_resp.widget_info(|| {
                            WidgetInfo::selected(Role::Button, true, recording_active, rec_text)
                        });
                        if rec_resp.clicked() {
                            actions.toggle_record = true;
                        }

                        let shot_w = (measure_text_width(ui, s.dock_shot, 12.0) + 20.0).max(60.0);
                        let shot_resp = ui.add(
                            egui::Button::new(
                                RichText::new(s.dock_shot)
                                    .size(12.0)
                                    .color(scheme.on_surface),
                            )
                            .fill(scheme.surface_container_highest)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(16))
                            .min_size(Vec2::new(shot_w, 30.0)),
                        );
                        shot_resp
                            .widget_info(|| WidgetInfo::labeled(Role::Button, true, s.dock_shot));
                        if shot_resp.clicked() {
                            actions.take_screenshot = true;
                        }
                    }
                });
            });
        let new_w = dock_resp.response.rect.width();
        if (new_w - measured_w).abs() > 2.5 {
            ui.data_mut(|d| d.insert_temp(dock_w_id, new_w));
            ui.ctx().request_repaint();
        }
    });

    actions.hovered = true;
    actions
}

/// Legacy wrapper kept to avoid touching unrelated callers.
#[allow(clippy::too_many_arguments, dead_code)]
pub fn draw_floating_toolbar(
    ctx: &egui::Context,
    root_rect: Rect,
    preview_rect: Rect,
    m3e: &M3EState,
    current_mode: OperatingMode,
    muted: bool,
    privacy_on: bool,
    cf_open: bool,
    recording_active: bool,
    _scrcpy_screen_off: bool,
) -> FloatingToolbarActions {
    let mut actions = FloatingToolbarActions::default();
    let reveal = m3e.toolbar_reveal.position;
    if reveal < 0.02 || preview_rect.width() < 260.0 || preview_rect.height() < 120.0 {
        return actions;
    }

    let alpha = reveal.clamp(0.0, 1.0);
    let y_slide = (1.0 - reveal).max(-0.15) * 24.0;
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    let offset_x = preview_rect.center().x - root_rect.center().x;
    let bottom_clearance = (root_rect.max.y - preview_rect.max.y).max(0.0) + 18.0;
    let offset_y = -(bottom_clearance - y_slide);

    let pulse = if recording_active && !m3e.reduced_motion {
        let t = ctx.input(|i| i.time) as f32;
        0.5 + 0.5 * (t * 4.5).sin()
    } else {
        1.0
    };

    let area_resp = Area::new(Id::unique("gubcam_floating_toolbar"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(offset_x, offset_y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(with_alpha(scheme.surface_container_high, 0.94 * alpha))
                .stroke(Stroke::new(1.0, with_alpha(scheme.outline_variant, alpha)))
                .corner_radius(CornerRadius::same(24))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);

                        if current_mode == OperatingMode::ScreenMirror {
                            // Screen mode: 6 crisp controls
                            for (lbl, ev) in [
                                (s.dock_back, SystemControlEvent::Back),
                                (s.dock_home, SystemControlEvent::Home),
                                (s.dock_recents, SystemControlEvent::AppSwitch),
                            ] {
                                let w = (measure_text_width(ui, lbl, 12.0) + 22.0).max(58.0);
                                let r = ui.add(
                                    egui::Button::new(
                                        RichText::new(lbl)
                                            .size(12.0)
                                            .color(with_alpha(scheme.on_surface, alpha)),
                                    )
                                    .fill(with_alpha(scheme.surface_container_highest, alpha))
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(16))
                                    .min_size(Vec2::new(w, 30.0)),
                                );
                                r.widget_info(|| WidgetInfo::labeled(Role::Button, true, lbl));
                                if r.clicked() {
                                    actions.sys_ctrl = Some(ev);
                                }
                            }

                            let priv_lbl = if privacy_on {
                                s.dock_privacy_on
                            } else {
                                s.dock_privacy
                            };
                            let priv_r = draw_morphed_toolbar_chip(
                                ui,
                                MaterialShape::RoundedSquare,
                                MaterialShape::SoftBurst,
                                if privacy_on { 1.0 } else { 0.0 },
                                priv_lbl,
                                s.dock_privacy,
                                privacy_on,
                                if privacy_on {
                                    scheme.primary_container
                                } else {
                                    scheme.surface_container_highest
                                },
                                if privacy_on {
                                    scheme.on_primary_container
                                } else {
                                    scheme.on_surface
                                },
                                if privacy_on {
                                    scheme.primary
                                } else {
                                    scheme.secondary
                                },
                                alpha,
                            );
                            if priv_r.on_hover_text(s.tip_vcam_privacy).clicked() {
                                actions.toggle_privacy = true;
                            }

                            let rot_w = (measure_text_width(ui, s.dock_rotate, 12.0) + 22.0).max(66.0);
                            let rot_r = ui.add(
                                egui::Button::new(
                                    RichText::new(s.dock_rotate)
                                        .size(12.0)
                                        .color(with_alpha(scheme.on_surface, alpha)),
                                )
                                .fill(with_alpha(scheme.surface_container_highest, alpha))
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(16))
                                .min_size(Vec2::new(rot_w, 30.0)),
                            );
                            rot_r.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, true, s.dock_rotate)
                            });
                            if rot_r.clicked() {
                                actions.toggle_rotate = true;
                            }

                            let cf_r = draw_morphed_toolbar_chip(
                                ui,
                                MaterialShape::RoundedSquare,
                                MaterialShape::Pill,
                                m3e.cf_morph.position,
                                s.dock_clean_feed,
                                s.dock_clean_feed,
                                cf_open,
                                if cf_open {
                                    scheme.secondary_container
                                } else {
                                    scheme.surface_container_highest
                                },
                                if cf_open {
                                    scheme.on_secondary_container
                                } else {
                                    scheme.on_surface
                                },
                                if cf_open {
                                    scheme.info()
                                } else {
                                    scheme.on_surface_variant
                                },
                                alpha,
                            );
                            if cf_r.clicked() {
                                actions.toggle_clean_feed = true;
                            }
                        } else {
                            // Camera mode: 5 crisp controls
                            let mute_text = if muted { s.dock_mic_muted } else { s.dock_mic };
                            let mute_r = draw_morphed_toolbar_chip(
                                ui,
                                MaterialShape::Circle,
                                MaterialShape::Cookie8,
                                m3e.mute_morph.position,
                                mute_text,
                                s.dock_mic,
                                muted,
                                if muted {
                                    scheme.error_container
                                } else {
                                    scheme.surface_container_highest
                                },
                                if muted {
                                    scheme.on_error_container
                                } else {
                                    scheme.on_surface
                                },
                                if muted { scheme.error } else { scheme.primary },
                                alpha,
                            );
                            if mute_r.clicked() {
                                actions.toggle_mute = true;
                            }

                            let priv_lbl = if privacy_on {
                                s.dock_privacy_on
                            } else {
                                s.dock_privacy
                            };
                            let priv_r = draw_morphed_toolbar_chip(
                                ui,
                                MaterialShape::RoundedSquare,
                                MaterialShape::SoftBurst,
                                if privacy_on { 1.0 } else { 0.0 },
                                priv_lbl,
                                s.dock_privacy,
                                privacy_on,
                                if privacy_on {
                                    scheme.primary_container
                                } else {
                                    scheme.surface_container_highest
                                },
                                if privacy_on {
                                    scheme.on_primary_container
                                } else {
                                    scheme.on_surface
                                },
                                if privacy_on {
                                    scheme.primary
                                } else {
                                    scheme.secondary
                                },
                                alpha,
                            );
                            if priv_r.on_hover_text(s.tip_vcam_privacy).clicked() {
                                actions.toggle_privacy = true;
                            }

                            let rot_w = (measure_text_width(ui, s.dock_rotate, 12.0) + 22.0).max(66.0);
                            let rot_r = ui.add(
                                egui::Button::new(
                                    RichText::new(s.dock_rotate)
                                        .size(12.0)
                                        .color(with_alpha(scheme.on_surface, alpha)),
                                )
                                .fill(with_alpha(scheme.surface_container_highest, alpha))
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(16))
                                .min_size(Vec2::new(rot_w, 30.0)),
                            );
                            rot_r.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, true, s.dock_rotate)
                            });
                            if rot_r.clicked() {
                                actions.toggle_rotate = true;
                            }

                            let cf_r = draw_morphed_toolbar_chip(
                                ui,
                                MaterialShape::RoundedSquare,
                                MaterialShape::Pill,
                                m3e.cf_morph.position,
                                s.dock_clean_feed,
                                s.dock_clean_feed,
                                cf_open,
                                if cf_open {
                                    scheme.secondary_container
                                } else {
                                    scheme.surface_container_highest
                                },
                                if cf_open {
                                    scheme.on_secondary_container
                                } else {
                                    scheme.on_surface
                                },
                                if cf_open {
                                    scheme.info()
                                } else {
                                    scheme.on_surface_variant
                                },
                                alpha,
                            );
                            if cf_r.clicked() {
                                actions.toggle_clean_feed = true;
                            }

                            // Record button with pulsing red dot
                            let rec_text = if recording_active {
                                s.dock_stop
                            } else {
                                s.dock_record
                            };
                            let rec_bg = if recording_active {
                                with_alpha(scheme.error_container, alpha)
                            } else {
                                with_alpha(scheme.surface_container_highest, alpha)
                            };
                            let rec_fg = if recording_active {
                                with_alpha(scheme.on_error_container, alpha)
                            } else {
                                with_alpha(scheme.on_surface, alpha)
                            };
                            let rec_text_w = measure_text_width(ui, rec_text, 12.0);
                            let rec_w = (rec_text_w + 34.0).max(68.0);
                            let (rec_rect, rec_resp) =
                                ui.allocate_exact_size(Vec2::new(rec_w, 30.0), Sense::click());
                            ui.painter().rect_filled(
                                rec_rect,
                                CornerRadius::same(16),
                                rec_bg,
                            );
                            if rec_resp.hovered() || recording_active {
                                ui.painter().rect_stroke(
                                    rec_rect,
                                    CornerRadius::same(16),
                                    Stroke::new(
                                        1.0,
                                        with_alpha(
                                            if recording_active {
                                                scheme.error
                                            } else {
                                                scheme.outline
                                            },
                                            alpha * 0.85,
                                        ),
                                    ),
                                    StrokeKind::Inside,
                                );
                            }
                            let dot_col = if recording_active {
                                with_alpha(scheme.error, alpha * (0.45 + 0.55 * pulse))
                            } else {
                                with_alpha(scheme.error, alpha * 0.88)
                            };
                            ui.painter().circle_filled(
                                Pos2::new(rec_rect.min.x + 14.0, rec_rect.center().y),
                                if recording_active { 4.8 } else { 4.2 },
                                dot_col,
                            );
                            ui.painter().text(
                                Pos2::new(rec_rect.min.x + 25.0, rec_rect.center().y),
                                Align2::LEFT_CENTER,
                                rec_text,
                                FontId::proportional(12.0),
                                rec_fg,
                            );
                            rec_resp.widget_info(|| {
                                WidgetInfo::selected(
                                    Role::Button,
                                    true,
                                    recording_active,
                                    rec_text,
                                )
                            });
                            if rec_resp.clicked() {
                                actions.toggle_record = true;
                            }

                            // Screenshot button
                            let shot_w =
                                (measure_text_width(ui, s.dock_shot, 12.0) + 20.0).max(60.0);
                            let shot_resp = ui.add(
                                egui::Button::new(
                                    RichText::new(s.dock_shot)
                                        .size(12.0)
                                        .color(with_alpha(scheme.on_surface, alpha)),
                                )
                                .fill(with_alpha(scheme.surface_container_highest, alpha))
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(16))
                                .min_size(Vec2::new(shot_w, 30.0)),
                            );
                            shot_resp.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, true, s.dock_shot)
                            });
                            if shot_resp.clicked() {
                                actions.take_screenshot = true;
                            }

                            let pin_text = if m3e.toolbar_pinned {
                                s.dock_unpin
                            } else {
                                s.dock_pin
                            };
                            let pin_bg = if m3e.toolbar_pinned {
                                with_alpha(scheme.tertiary_container, alpha)
                            } else {
                                with_alpha(scheme.surface_container_highest, alpha)
                            };
                            let pin_fg = if m3e.toolbar_pinned {
                                with_alpha(scheme.on_tertiary_container, alpha)
                            } else {
                                with_alpha(scheme.on_surface_variant, alpha)
                            };
                            let pin_w = (measure_text_width(ui, pin_text, 12.0) + 22.0).max(66.0);
                            let pin_resp = ui.add(
                                egui::Button::new(RichText::new(pin_text).size(12.0).color(pin_fg))
                                    .fill(pin_bg)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(16))
                                    .min_size(Vec2::new(pin_w, 30.0)),
                            );
                            pin_resp.widget_info(|| {
                                WidgetInfo::selected(
                                    Role::Button,
                                    true,
                                    m3e.toolbar_pinned,
                                    pin_text,
                                )
                            });
                            if pin_resp.on_hover_text(s.tip_pin_bar).clicked() {
                                actions.toggle_pin = true;
                            }

                            let set_w =
                                (measure_text_width(ui, s.dock_settings, 12.0) + 22.0).max(74.0);
                            let set_resp = ui.add(
                                egui::Button::new(
                                    RichText::new(s.dock_settings)
                                        .size(12.0)
                                        .color(with_alpha(scheme.on_surface, alpha)),
                                )
                                .fill(with_alpha(scheme.surface_container_highest, alpha))
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(16))
                                .min_size(Vec2::new(set_w, 30.0)),
                            );
                            set_resp.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, true, s.dock_settings)
                            });
                            if set_resp.clicked() {
                                actions.open_settings = true;
                            }
                        }
                    });
                });
        })
        .response;

    actions.hovered = area_resp.hovered()
        || ctx.input(|i| {
            i.pointer
                .hover_pos()
                .is_some_and(|p| area_resp.rect.expand(12.0).contains(p))
        });

    actions
}

#[allow(clippy::too_many_arguments)]
fn draw_morphed_toolbar_chip(
    ui: &mut Ui,
    shape_off: MaterialShape,
    shape_on: MaterialShape,
    morph_t: f32,
    text: &str,
    a11y_label: &str,
    selected: bool,
    bg_color: Color32,
    fg_color: Color32,
    glyph_color: Color32,
    alpha: f32,
) -> egui::Response {
    let text_w = measure_text_width(ui, text, 12.0);
    let width = (text_w + 38.0).max(72.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    let bg = if resp.hovered() {
        with_alpha(bg_color, alpha)
    } else {
        with_alpha(bg_color, alpha * 0.94)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(16), bg);
    if resp.hovered() || selected {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(16),
            Stroke::new(1.0, with_alpha(glyph_color, alpha * 0.8)),
            StrokeKind::Inside,
        );
    }

    let center = Pos2::new(rect.min.x + 15.0, rect.center().y);
    let pts = morph_shape_points(shape_off, shape_on, morph_t, center, 7.0, 32);
    draw_morphed_shape(
        ui.painter(),
        center,
        &pts,
        with_alpha(glyph_color, alpha),
        Stroke::NONE,
    );

    ui.painter().text(
        Pos2::new(rect.min.x + 27.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(12.0),
        with_alpha(fg_color, alpha),
    );
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, a11y_label));
    resp
}

/// Draws a spring-smoothed Material 3 Expressive segmented pill VU meter.
pub fn draw_expressive_vu_meter(
    ui: &mut Ui,
    meter: &VuMeterSnapshot,
    rms_norm: f32,
    peak_norm: f32,
    scheme: &M3ColorScheme,
    height: f32,
    show_ticks: bool,
) {
    let width = ui.available_width().max(120.0);
    let desired_h = if show_ticks { height + 18.0 } else { height };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, desired_h), Sense::hover());
    let bar_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width(), height));
    let painter = ui.painter();

    let track_r = CornerRadius::same((height * 0.45).round().clamp(4.0, 14.0) as u8);
    painter.rect_filled(bar_rect, track_r, scheme.surface_container_highest);

    let rms_t = rms_norm.clamp(0.0, 1.0);
    let peak_t = peak_norm.clamp(0.0, 1.0);

    let segments = if width > 240.0 { 44usize } else { 22usize };
    let seg_gap = 2.5_f32;
    let pad = 3.0_f32;
    let inner_w = (bar_rect.width() - pad * 2.0).max(16.0);
    let seg_w = ((inner_w - (segments as f32 - 1.0) * seg_gap) / segments as f32).max(1.5);
    let seg_h = (bar_rect.height() - pad * 2.0).max(3.0);
    let seg_r = CornerRadius::same((seg_w * 0.45).round().clamp(1.0, 5.0) as u8);

    let inactive_seg = if scheme.is_dark {
        scheme.surface_container
    } else {
        scheme.surface_dim
    };

    for i in 0..segments {
        let frac = (i as f32 + 0.5) / segments as f32;
        let x = bar_rect.min.x + pad + (i as f32) * (seg_w + seg_gap);
        let seg_rect =
            Rect::from_min_size(Pos2::new(x, bar_rect.min.y + pad), Vec2::new(seg_w, seg_h));
        let base_col = if frac < 0.70 {
            scheme.success()
        } else if frac < 0.90 {
            scheme.warning()
        } else {
            scheme.error
        };
        let fill = if frac <= rms_t {
            base_col
        } else if frac <= peak_t {
            with_alpha(base_col, 0.36)
        } else {
            inactive_seg
        };
        painter.rect_filled(seg_rect, seg_r, fill);
    }

    if peak_t > 0.01 {
        let px = bar_rect.min.x + pad + peak_t * inner_w;
        painter.line_segment(
            [
                Pos2::new(px, bar_rect.min.y + 2.0),
                Pos2::new(px, bar_rect.max.y - 2.0),
            ],
            Stroke::new(
                2.2,
                if meter.clipped {
                    scheme.error
                } else {
                    scheme.on_surface
                },
            ),
        );
    }

    painter.rect_stroke(
        bar_rect,
        track_r,
        Stroke::new(
            1.0,
            if meter.clipped {
                scheme.error
            } else {
                scheme.outline_variant
            },
        ),
        StrokeKind::Inside,
    );

    if show_ticks {
        let font = FontId::proportional(11.0);
        for db in [-60.0_f32, -48.0, -36.0, -24.0, -12.0, -6.0, 0.0] {
            let t = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let tx = bar_rect.min.x + pad + t * inner_w;
            let anchor = if db <= -59.0 {
                Align2::LEFT_TOP
            } else if db >= -0.1 {
                Align2::RIGHT_TOP
            } else {
                Align2::CENTER_TOP
            };
            painter.text(
                Pos2::new(tx, bar_rect.max.y + 3.0),
                anchor,
                format!("{db:.0}"),
                font.clone(),
                scheme.on_surface_variant,
            );
        }
    }

    resp.widget_info(|| {
        WidgetInfo::labeled(
            Role::Meter,
            true,
            format!(
                "VU Meter Peak {:.1} dBFS RMS {:.1} dBFS",
                meter.peak_dbfs, meter.rms_dbfs
            ),
        )
    });
}

/// Draws a localized Material 3 Expressive morphed `SoftBurst` VAD badge (`Речь` / `Тишина`).
pub fn draw_vad_badge(ui: &mut Ui, voice_active: bool, scheme: &M3ColorScheme, s: &Strings) {
    let label = if voice_active {
        s.vad_voice
    } else {
        s.vad_silence
    };
    let col = if voice_active {
        scheme.success()
    } else {
        scheme.on_surface_variant
    };
    let resp = Frame::new()
        .fill(scheme.chip_fill(col))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(10, 4))
        .stroke(Stroke::new(1.0, with_alpha(col, 0.7)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (icon_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                let pts = morph_shape_points(
                    MaterialShape::Circle,
                    MaterialShape::SoftBurst,
                    if voice_active { 1.0 } else { 0.0 },
                    icon_r.center(),
                    6.0,
                    28,
                );
                draw_morphed_shape(ui.painter(), icon_r.center(), &pts, col, Stroke::NONE);
                ui.label(RichText::new(label).strong().size(12.0).color(col));
            });
        })
        .response;
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, label));
}

/// Draws the unified Connect / QR Pairing modal overlay when open or animating shut.
pub fn draw_qr_pairing_modal(
    ctx: &egui::Context,
    window_rect: Rect,
    m3e: &M3EState,
) -> QrModalActions {
    let mut actions = QrModalActions::default();
    let scale = m3e.qr_modal_scale.position;
    if !m3e.qr_modal_open && scale < 0.02 {
        return actions;
    }

    let alpha = scale.clamp(0.0, 1.0);
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    // Dimmed modal scrim
    Area::new(Id::unique("gubcam_qr_scrim"))
        .order(Order::Middle)
        .fixed_pos(window_rect.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(window_rect.size(), Sense::click());
            let scrim_alpha = if scheme.is_dark { 0.60 } else { 0.38 };
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                with_alpha(Color32::BLACK, scrim_alpha * alpha),
            );
            if resp.clicked() {
                actions.close = true;
            }
        });

    let card_scale = (0.82 + 0.18 * scale).clamp(0.75, 1.04);
    let qr_size = (212.0 * card_scale).clamp(150.0, 232.0);
    let copied_active = m3e
        .qr_copied_until
        .is_some_and(|until| Instant::now() < until);

    Area::new(Id::unique("gubcam_qr_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(with_alpha(scheme.surface_container_high, alpha))
                .stroke(Stroke::new(1.0, with_alpha(scheme.outline_variant, 0.35 * alpha)))
                .corner_radius(CornerRadius::same(28))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.set_max_width(340.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(s.qr_title)
                                .size(20.0)
                                .strong()
                                .color(with_alpha(scheme.on_surface, alpha)),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(s.qr_subtitle)
                                .size(12.5)
                                .color(with_alpha(scheme.on_surface_variant, alpha)),
                        );
                        ui.add_space(16.0);

                        draw_qr_code(ui, &m3e.pairing_matrix, qr_size, scheme);

                        ui.add_space(14.0);

                        // Quiet IP:port pill
                        Frame::new()
                            .fill(with_alpha(scheme.surface_container_highest, alpha))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(12, 4))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(&m3e.pairing_ip_port)
                                        .size(12.0)
                                        .color(with_alpha(scheme.on_surface_variant, alpha)),
                                );
                            });

                        ui.add_space(16.0);

                        // Row 1: Primary Copy + Tonal Refresh
                        let copy_text = if copied_active { s.qr_copied } else { s.qr_copy };
                        let copy_w = (measure_text_width(ui, copy_text, 12.5) + 28.0).max(148.0);
                        let ref_w = (measure_text_width(ui, s.qr_refresh, 12.5) + 26.0).max(96.0);
                        let row1_w = copy_w + ref_w + 8.0;
                        let row1_pad = ((ui.available_width() - row1_w) * 0.5).max(0.0);

                        ui.horizontal(|ui| {
                            ui.add_space(row1_pad);
                            ui.spacing_mut().item_spacing.x = 8.0;

                            let copy_r = ui.add(
                                egui::Button::new(
                                    RichText::new(copy_text)
                                        .size(12.5)
                                        .strong()
                                        .color(with_alpha(scheme.on_primary, alpha)),
                                )
                                .fill(with_alpha(scheme.primary, alpha))
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(18))
                                .min_size(Vec2::new(copy_w, 36.0)),
                            );
                            copy_r.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, true, s.qr_copy)
                            });
                            if copy_r.clicked() {
                                actions.copy_uri = true;
                            }

                            let regen_r = ui.add(
                                egui::Button::new(
                                    RichText::new(s.qr_refresh)
                                        .size(12.5)
                                        .color(with_alpha(scheme.on_secondary_container, alpha)),
                                )
                                .fill(with_alpha(scheme.secondary_container, alpha))
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(18))
                                .min_size(Vec2::new(ref_w, 36.0)),
                            );
                            regen_r.widget_info(|| {
                                WidgetInfo::labeled(Role::Button, true, s.qr_refresh)
                            });
                            if regen_r.clicked() {
                                actions.regenerate = true;
                            }
                        });

                        ui.add_space(8.0);

                        // Row 2: Secondary full-width USB ADB button
                        let full_w = row1_w.max(252.0);
                        let usb_r = ui.add(
                            egui::Button::new(
                                RichText::new(s.qr_usb_adb)
                                    .size(12.5)
                                    .color(with_alpha(scheme.on_surface, alpha)),
                            )
                            .fill(with_alpha(scheme.surface_container_highest, alpha))
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(18))
                            .min_size(Vec2::new(full_w, 36.0)),
                        );
                        usb_r.widget_info(|| {
                            WidgetInfo::labeled(Role::Button, true, s.qr_usb_adb)
                        });
                        if usb_r.clicked() {
                            actions.connect_usb = true;
                        }

                        ui.add_space(8.0);

                        // Quiet Close action
                        let close_w = (measure_text_width(ui, s.qr_close, 12.0) + 28.0).max(96.0);
                        let close_r = ui.add(
                            egui::Button::new(
                                RichText::new(s.qr_close)
                                    .size(12.0)
                                    .color(with_alpha(scheme.on_surface_variant, alpha)),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(16))
                            .min_size(Vec2::new(close_w, 30.0)),
                        );
                        close_r.widget_info(|| {
                            WidgetInfo::labeled(Role::Button, true, s.qr_close)
                        });
                        if close_r.clicked() {
                            actions.close = true;
                        }
                    });
                });
        });

    actions
}

/// Read-only snapshot passed into the spring-animated slide-over Settings Drawer.
pub struct SettingsDrawerInput<'a> {
    pub current_mode: OperatingMode,
    pub vid_w: u32,
    pub vid_h: u32,
    pub vcam_enabled: bool,
    pub vcam_freeze: bool,
    pub vcam_privacy: bool,
    pub vcam_sim_consumer: bool,
    pub vcam_status_badge: &'a str,
    pub vcam_consumers: u32,
    pub vcam_frames: u64,
    pub vcam_os_supported: bool,
    pub vcam_clsid_registered: bool,
    pub vcam_installing: bool,
    pub vcam_uninstalling: bool,
    pub vcam_last_error: Option<&'a str>,
    pub cf_open: bool,
    pub cf_always_on_top: bool,
    pub cf_accept_input: bool,
    #[allow(dead_code)]
    pub scrcpy_stay_awake: bool,
    #[allow(dead_code)]
    pub scrcpy_screen_off: bool,
    pub scrcpy_input_sent: u64,
    pub scrcpy_last_event: &'a str,
    pub loopback_running: bool,
    pub audio_lb_running: bool,
    pub scrcpy_lb_running: bool,
    pub adapter_name: &'a str,
    pub adapter_backend: &'a str,
    pub decoder_backend: &'a str,
    pub measured_fps: f32,
    pub frame_count: u64,
    pub listen_port: u16,
    pub listen_port_error: Option<&'a str>,
    pub portable: bool,
    pub transport_label: &'a str,
    pub status_detail: &'a str,
    pub file_transfer_status: &'a str,
    pub audio_status: &'a AudioOutputStatus,
    pub active_audio_cfg: Option<AudioConfigPayload>,
    // Stage 7 camera, color, LUT, telemetry & multi-device controls
    pub grade: ColorGradeParams,
    pub selected_lut_preset: LutPreset,
    pub custom_luts: &'a [(String, PathBuf)],
    pub selected_custom_lut: Option<&'a PathBuf>,
    pub selected_lens: usize,
    pub torch_enabled: bool,
    pub zoom_ratio: f32,
    pub ev_comp: f32,
    pub show_telemetry_hud: bool,
    pub telemetry: &'a TelemetrySnapshot,
    pub thermal_guard_enabled: bool,
    pub demo_device_active: bool,
    // Dynamic device capabilities & recording format/folder
    pub camera_caps: Option<&'a CameraCapabilitiesReport>,
    pub active_camera_id: &'a str,
    pub video_width: u16,
    pub video_height: u16,
    pub video_fps: u16,
    pub video_bitrate_kbps: u32,
    pub video_codec: VideoCodec,
    pub recording_codec: Option<VideoCodec>,
    pub host_supports_hevc: bool,
    pub captures_dir_display: &'a str,
    pub has_custom_captures_dir: bool,
    // Audio & Microphone controls (mirrors Audio tab for live tweaking during Video/Screen)
    pub dsp_cfg: core_audio::DspConfig,
    pub self_monitor_enabled: bool,
    pub screen_audio_to_speakers: bool,
    pub endpoints: &'a [crate::audio_wasapi::AudioEndpointInfo],
    pub selected_endpoint_id: Option<&'a str>,
}

/// Actions emitted by the slide-over Settings Drawer.
#[derive(Debug, Default)]
pub struct SettingsDrawerActions {
    pub close: bool,
    pub set_lang: Option<LanguagePref>,
    pub set_theme: Option<ThemeMode>,
    pub set_reduced_motion: Option<bool>,
    pub set_close_to_tray: Option<bool>,
    pub apply_listen_port: bool,
    pub reset_listen_port: bool,
    pub toggle_vcam: bool,
    pub install_vcam: bool,
    pub uninstall_vcam: bool,
    pub set_vcam_freeze: Option<bool>,
    pub set_vcam_privacy: Option<bool>,
    pub set_vcam_sim: Option<bool>,
    pub set_cf_always_on_top: Option<bool>,
    pub set_cf_accept_input: Option<bool>,
    pub preset_resize: Option<(u32, u32)>,
    pub toggle_clean_feed: bool,
    pub connect_scrcpy_adb: bool,
    pub sync_clipboard: bool,
    pub send_text_input: bool,
    pub sys_ctrl: Vec<SystemControlEvent>,
    pub toggle_hotkeys_section: bool,
    pub toggle_dev_section: bool,
    pub toggle_loopback: bool,
    pub toggle_audio_loopback: bool,
    pub toggle_scrcpy_loopback: bool,
    pub request_keyframe: bool,
    // Stage 7 actions
    pub grade_changed: Option<ColorGradeParams>,
    pub reset_color: bool,
    pub select_lut_preset: Option<LutPreset>,
    pub select_custom_lut: Option<PathBuf>,
    pub select_lens: Option<usize>,
    pub select_camera_id: Option<String>,
    pub set_stream_format: Option<(u16, u16, u16, u32, VideoCodec)>,
    pub set_recording_codec: Option<Option<VideoCodec>>,
    pub choose_captures_dir: bool,
    pub open_captures_dir: bool,
    pub reset_captures_dir: bool,
    pub set_torch: Option<bool>,
    pub set_zoom: Option<f32>,
    pub set_ev: Option<f32>,
    pub set_show_telemetry_hud: Option<bool>,
    pub set_thermal_guard: Option<bool>,
    pub toggle_demo_device: bool,
    // Audio & Microphone actions
    pub dsp_changed: Option<core_audio::DspConfig>,
    pub toggle_mute: bool,
    pub set_self_monitor: Option<bool>,
    pub set_screen_audio_to_speakers: Option<bool>,
    pub select_audio_endpoint: Option<Option<String>>,
    pub refresh_audio_endpoints: bool,
    pub open_log_file: bool,
    pub copy_log_file: bool,
}

fn draw_drawer_section_card(
    ui: &mut Ui,
    scheme: &M3ColorScheme,
    title: &str,
    add_contents: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(scheme.surface_container)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(18))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            let w = ui.available_width();
            ui.set_min_width(w);
            ui.set_max_width(w);
            ui.label(
                RichText::new(title)
                    .size(13.5)
                    .strong()
                    .color(scheme.on_surface),
            );
            ui.add_space(8.0);
            add_contents(ui);
        });
}

fn draw_diag_row(ui: &mut Ui, scheme: &M3ColorScheme, key: &str, val: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).size(11.5).color(scheme.on_surface_variant));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(val).size(11.5).color(scheme.on_surface));
        });
    });
}

fn draw_grade_slider_row(
    ui: &mut Ui,
    scheme: &M3ColorScheme,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    suffix: &str,
) -> bool {
    let mut changed = false;
    let total_w = ui.available_width().clamp(200.0, 316.0);
    let label_w = 96.0_f32;
    let value_w = 56.0_f32;
    let gap = 6.0_f32;
    let rail_w = (total_w - label_w - value_w - gap * 2.0 - 16.0).max(60.0);
    let signed = *range.start() < 0.0;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_sized(
            Vec2::new(label_w, 22.0),
            egui::Label::new(RichText::new(label).size(11.5).color(scheme.on_surface_variant))
                .truncate(),
        );
        ui.spacing_mut().slider_width = rail_w;
        let slider = Slider::new(value, range).show_value(false);
        let resp = ui.add(slider);
        resp.widget_info(|| WidgetInfo::slider(true, *value as f64, label));
        if resp.changed() {
            changed = true;
        }
        let mut display_val = *value;
        if display_val.abs() < 0.0005 {
            display_val = 0.0;
        }
        let formatted = if signed && display_val > 0.0 {
            format!("+{display_val:.decimals$}{suffix}")
        } else {
            format!("{display_val:.decimals$}{suffix}")
        };
        ui.allocate_ui_with_layout(
            Vec2::new(value_w, 22.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.label(
                    RichText::new(formatted)
                        .size(11.5)
                        .monospace()
                        .color(scheme.on_surface),
                );
            },
        );
    });
    changed
}

fn draw_hotkey_row(ui: &mut Ui, scheme: &M3ColorScheme, keys: &str, action: &str) {
    ui.horizontal(|ui| {
        Frame::new()
            .fill(scheme.surface_container_highest)
            .stroke(Stroke::new(1.0, scheme.outline_variant))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(6, 2))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(keys)
                        .size(10.5)
                        .strong()
                        .color(scheme.on_surface),
                );
            });
        ui.label(
            RichText::new(action)
                .size(11.5)
                .color(scheme.on_surface_variant),
        );
    });
}

/// Draws a brief spring/alpha fading click-to-focus reticle ring at normalized UV position.
pub fn draw_focus_reticle(
    painter: &egui::Painter,
    preview_rect: Rect,
    norm_uv: Pos2,
    clicked_at: Instant,
    scheme: &M3ColorScheme,
) -> bool {
    let elapsed = clicked_at.elapsed().as_secs_f32();
    const TOTAL_SECS: f32 = 1.1;
    if elapsed >= TOTAL_SECS {
        return false;
    }
    let t = (elapsed / TOTAL_SECS).clamp(0.0, 1.0);
    let settle = (elapsed / 0.18).clamp(0.0, 1.0);
    let ease_out = 1.0 - (1.0 - settle) * (1.0 - settle);
    let radius = 28.0 - 10.0 * ease_out;
    let alpha = if t < 0.55 {
        1.0
    } else {
        (1.0 - (t - 0.55) / 0.45).clamp(0.0, 1.0)
    };
    let center = Pos2::new(
        preview_rect.min.x + norm_uv.x.clamp(0.0, 1.0) * preview_rect.width(),
        preview_rect.min.y + norm_uv.y.clamp(0.0, 1.0) * preview_rect.height(),
    );
    let ring = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
    painter.rect_stroke(
        ring,
        CornerRadius::same(10),
        Stroke::new(2.0, with_alpha(scheme.primary, alpha * 0.95)),
        StrokeKind::Inside,
    );
    painter.circle_filled(center, 2.5, with_alpha(scheme.primary, alpha * 0.9));
    true
}

/// Draws a subtle bottom-center toast pill for 2.5 seconds.
pub fn draw_toast_pill(
    ctx: &egui::Context,
    root_rect: Rect,
    message: &str,
    shown_at: Instant,
    bottom_offset: f32,
    scheme: &M3ColorScheme,
) -> bool {
    let elapsed = shown_at.elapsed().as_secs_f32();
    const DURATION_SECS: f32 = 2.5;
    if elapsed >= DURATION_SECS {
        return false;
    }
    let fade_in = (elapsed / 0.15).clamp(0.0, 1.0);
    let fade_out = ((DURATION_SECS - elapsed) / 0.35).clamp(0.0, 1.0);
    let alpha = fade_in.min(fade_out);

    Area::new(Id::unique("gubcam_toast_pill"))
        .order(Order::Tooltip)
        .interactable(false)
        .constrain_to(root_rect)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -bottom_offset))
        .show(ctx, |ui| {
            Frame::new()
                .fill(with_alpha(scheme.surface_container_highest, 0.96 * alpha))
                .stroke(Stroke::new(
                    1.0,
                    with_alpha(scheme.outline_variant, 0.55 * alpha),
                ))
                .corner_radius(CornerRadius::same(20))
                .inner_margin(Margin::symmetric(18, 9))
                .show(ui, |ui| {
                    let text_w = measure_text_width(ui, message, 12.5);
                    let max_text_w = (root_rect.width() - 120.0).clamp(220.0, 520.0);
                    ui.set_min_width((text_w + 6.0).min(max_text_w));
                    ui.set_max_width(max_text_w);
                    ui.style_mut().wrap_mode = Some(if text_w <= max_text_w {
                        egui::TextWrapMode::Extend
                    } else {
                        egui::TextWrapMode::Wrap
                    });
                    ui.label(
                        RichText::new(message)
                            .size(12.5)
                            .strong()
                            .color(with_alpha(scheme.on_surface, alpha)),
                    );
                });
        });
    true
}

/// Draws the spring-animated right slide-over Settings Drawer (`356 px` wide, `Order::Foreground`).
pub fn draw_settings_drawer(
    ctx: &egui::Context,
    window_rect: Rect,
    m3e: &M3EState,
    input: &SettingsDrawerInput<'_>,
    listen_port_input: &mut String,
    _scrcpy_text_input: &mut String,
) -> SettingsDrawerActions {
    let mut actions = SettingsDrawerActions::default();
    let slide = m3e.drawer_slide.position;
    if !m3e.settings_drawer_open && slide < 0.01 {
        return actions;
    }

    let alpha = slide.clamp(0.0, 1.0);
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    // Soft left scrim — clicking outside closes the drawer
    Area::new(Id::unique("gubcam_drawer_scrim"))
        .order(Order::Middle)
        .fixed_pos(window_rect.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(window_rect.size(), Sense::click());
            let scrim_alpha = if scheme.is_dark { 0.52 } else { 0.30 };
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                with_alpha(Color32::BLACK, scrim_alpha * alpha),
            );
            if resp.clicked() {
                actions.close = true;
            }
        });

    let drawer_w = 356.0_f32.min((window_rect.width() - 24.0).max(280.0));
    let slide_clamped = slide.clamp(0.0, 1.0);
    let drawer_x = window_rect.max.x - drawer_w * slide_clamped;
    let inner_w = (drawer_w - 36.0).max(240.0);

    Area::new(Id::unique("gubcam_settings_drawer"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(drawer_x, window_rect.min.y))
        .show(ctx, |ui| {
            Frame::new()
                .fill(scheme.surface_container_low)
                .stroke(Stroke::new(1.0, with_alpha(scheme.outline_variant, 0.35)))
                .corner_radius(CornerRadius {
                    nw: 24,
                    ne: 0,
                    sw: 24,
                    se: 0,
                })
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.set_min_size(Vec2::new(inner_w, (window_rect.height() - 36.0).max(200.0)));
                    ui.set_max_size(Vec2::new(inner_w, (window_rect.height() - 36.0).max(200.0)));
                    ui.set_width(inner_w);

                    // Drawer Header
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(s.settings_title)
                                .size(19.0)
                                .strong()
                                .color(scheme.on_surface),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close_r = draw_window_ctrl_icon(
                                ui,
                                WinCtrlIcon::Close,
                                s.a11y_close,
                                scheme.surface_container_high,
                                scheme.surface_container_highest,
                                scheme.on_surface_variant,
                                scheme.on_surface,
                            );
                            if close_r.clicked() {
                                actions.close = true;
                            }
                        });
                    });

                    ui.add_space(12.0);

                    egui::ScrollArea::vertical()
                        .id_salt("gubcam_settings_scroll")
                        .max_width(inner_w)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let content_w = (inner_w - 14.0).max(220.0);
                            ui.set_min_width(content_w);
                            ui.set_max_width(content_w);
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 10.0);

                            // ── 1. Интерфейс ──
                            draw_drawer_section_card(ui, scheme, s.sec_interface, |ui| {
                                ui.label(
                                    RichText::new(s.lbl_language)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                if let Some(lang_pref) = draw_segmented_pills(
                                    ui,
                                    scheme,
                                    "drawer_lang_pills",
                                    Some(m3e.lang_pref),
                                    &[
                                        (LanguagePref::System, s.lang_system),
                                        (LanguagePref::Ru, Language::Ru.label()),
                                        (LanguagePref::En, Language::En.label()),
                                    ],
                                ) {
                                    if lang_pref != m3e.lang_pref {
                                        actions.set_lang = Some(lang_pref);
                                    }
                                }

                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new(s.lbl_theme)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                if let Some(theme) = draw_segmented_pills(
                                    ui,
                                    scheme,
                                    "drawer_theme_pills",
                                    Some(m3e.theme_mode),
                                    &[
                                        (ThemeMode::System, s.theme_system),
                                        (ThemeMode::Dark, s.theme_dark),
                                        (ThemeMode::Light, s.theme_light),
                                    ],
                                ) {
                                    if theme != m3e.theme_mode {
                                        actions.set_theme = Some(theme);
                                    }
                                }

                                ui.add_space(8.0);
                                let mut smooth_anim = !m3e.reduced_motion;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut smooth_anim,
                                    s.lbl_smooth_anim,
                                    s.lbl_smooth_anim,
                                    Some(s.tip_smooth_anim),
                                ) {
                                    actions.set_reduced_motion = Some(!smooth_anim);
                                }

                                let mut close_to_tray = m3e.close_to_tray;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut close_to_tray,
                                    s.lbl_close_to_tray,
                                    s.lbl_close_to_tray,
                                    Some(s.tip_close_to_tray),
                                ) {
                                    actions.set_close_to_tray = Some(close_to_tray);
                                }
                            });

                            // ── 1a. Подключение (TCP-порт) ──
                            draw_drawer_section_card(ui, scheme, s.sec_connection, |ui| {
                                ui.label(
                                    RichText::new(s.lbl_listen_port)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.label(
                                    RichText::new(s.hint_listen_port)
                                        .size(11.0)
                                        .color(with_alpha(scheme.on_surface_variant, 0.78)),
                                );
                                ui.add_space(6.0);
                                let parsed_input = listen_port_input
                                    .trim()
                                    .parse::<u16>()
                                    .ok()
                                    .filter(|&p| p > 0);
                                let can_apply = parsed_input != Some(input.listen_port);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let edit_resp = ui.add(
                                        egui::TextEdit::singleline(listen_port_input)
                                            .id_source("drawer_listen_port_input")
                                            .char_limit(5)
                                            .desired_width(80.0)
                                            .text_color(scheme.on_surface),
                                    );
                                    if edit_resp.changed() {
                                        listen_port_input.retain(|c| c.is_ascii_digit());
                                    }
                                    if edit_resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    {
                                        actions.apply_listen_port = true;
                                    }
                                    let apply_r = ui.add_enabled(
                                        can_apply,
                                        egui::Button::new(
                                            RichText::new(s.btn_apply)
                                                .size(12.0)
                                                .strong()
                                                .color(if can_apply {
                                                    scheme.on_primary
                                                } else {
                                                    with_alpha(scheme.on_surface_variant, 0.55)
                                                }),
                                        )
                                        .fill(if can_apply {
                                            scheme.primary
                                        } else {
                                            scheme.surface_container_highest
                                        })
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(16))
                                        .min_size(Vec2::new(72.0, 30.0)),
                                    );
                                    if apply_r.clicked() {
                                        actions.apply_listen_port = true;
                                    }
                                    if input.listen_port != 51740 {
                                        let reset_r = ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(s.btn_reset_port)
                                                        .size(11.5)
                                                        .color(scheme.on_secondary_container),
                                                )
                                                .fill(scheme.secondary_container)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(16))
                                                .min_size(Vec2::new(62.0, 30.0)),
                                            )
                                            .on_hover_text(s.tip_reset_port);
                                        if reset_r.clicked() {
                                            actions.reset_listen_port = true;
                                        }
                                    }
                                });
                                if let Some(err) = input.listen_port_error {
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(err).size(11.5).color(scheme.error),
                                    );
                                }
                            });

                            // ── 1b. Запись (.mkv) и снимки ──
                            let hevc_device_ok = input
                                .camera_caps
                                .map_or(true, |c| c.supported_codecs.contains(&VideoCodec::Hevc));
                            let hevc_ok = input.host_supports_hevc && hevc_device_ok;

                            draw_drawer_section_card(ui, scheme, s.sec_video_recording, |ui| {
                                ui.label(
                                    RichText::new(s.sec_video_note)
                                        .size(11.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);

                                let rec_codec_lbl = match input.recording_codec {
                                    None => s.rec_codec_same_as_stream,
                                    Some(VideoCodec::Hevc) => "H.265 (HEVC)",
                                    Some(VideoCodec::H264) => "H.264 (AVC)",
                                };
                                ui.label(
                                    RichText::new(s.lbl_recording_codec)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                let rec_r = ComboBox::from_id_salt("drawer_rec_codec_combo")
                                    .width(ui.available_width().max(180.0))
                                    .truncate()
                                    .selected_text(rec_codec_lbl)
                                    .show_ui(ui, |ui| {
                                        let same_sel = input.recording_codec.is_none();
                                        if ui
                                            .selectable_label(same_sel, s.rec_codec_same_as_stream)
                                            .clicked()
                                            && !same_sel
                                        {
                                            actions.set_recording_codec = Some(None);
                                        }
                                        let h264_sel =
                                            input.recording_codec == Some(VideoCodec::H264);
                                        if ui
                                            .selectable_label(h264_sel, "H.264 (AVC)")
                                            .clicked()
                                            && !h264_sel
                                        {
                                            actions.set_recording_codec =
                                                Some(Some(VideoCodec::H264));
                                        }
                                        let hevc_sel =
                                            input.recording_codec == Some(VideoCodec::Hevc);
                                        let hevc_item = ui.add_enabled(
                                            hevc_ok || hevc_sel,
                                            egui::Button::selectable(hevc_sel, "H.265 (HEVC)"),
                                        );
                                        if hevc_item
                                            .on_disabled_hover_text(s.tip_hevc_unavailable)
                                            .clicked()
                                            && !hevc_sel
                                        {
                                            actions.set_recording_codec =
                                                Some(Some(VideoCodec::Hevc));
                                        }
                                    });
                                rec_r.response.on_hover_text(s.sec_video_note);

                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(s.lbl_captures_dir)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                )
                                .on_hover_text(s.tip_captures_dir);
                                ui.label(
                                    RichText::new(truncate_ellipsis(input.captures_dir_display, 38))
                                        .size(11.0)
                                        .color(scheme.on_surface),
                                )
                                .on_hover_text(input.captures_dir_display);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let choose_r = ui.add(
                                        egui::Button::new(
                                            RichText::new(s.btn_choose_folder)
                                                .size(12.0)
                                                .color(scheme.on_secondary_container),
                                        )
                                        .fill(scheme.secondary_container)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(12))
                                        .min_size(Vec2::new(84.0, 28.0)),
                                    );
                                    if choose_r.on_hover_text(s.tip_captures_dir).clicked() {
                                        actions.choose_captures_dir = true;
                                    }
                                    let open_r = ui.add(
                                        egui::Button::new(
                                            RichText::new(s.btn_open_folder)
                                                .size(12.0)
                                                .color(scheme.on_surface),
                                        )
                                        .fill(scheme.surface_container_high)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(12))
                                        .min_size(Vec2::new(72.0, 28.0)),
                                    );
                                    if open_r.clicked() {
                                        actions.open_captures_dir = true;
                                    }
                                    if input.has_custom_captures_dir {
                                        let rst_r = ui.add(
                                            egui::Button::new(
                                                RichText::new(s.btn_reset_folder)
                                                    .size(12.0)
                                                    .color(scheme.on_surface_variant),
                                            )
                                            .fill(scheme.surface_container_high)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(12))
                                            .min_size(Vec2::new(72.0, 28.0)),
                                        );
                                        if rst_r.clicked() {
                                            actions.reset_captures_dir = true;
                                        }
                                    }
                                });
                            });

                            // ── 2. Виртуальная камера и окно захвата ──
                            draw_drawer_section_card(ui, scheme, s.sec_camera_capture, |ui| {
                                ui.label(
                                    RichText::new(s.sub_vcam_scope)
                                        .size(11.0)
                                        .color(scheme.on_surface_variant),
                                );
                                let mut vcam_on = input.vcam_enabled;
                                ui.add_enabled_ui(input.vcam_os_supported, |ui| {
                                    if draw_m3e_switch_tip(
                                        ui,
                                        scheme,
                                        &mut vcam_on,
                                        s.lbl_vcam,
                                        s.lbl_vcam,
                                        Some(s.tip_vcam),
                                    ) {
                                        actions.toggle_vcam = true;
                                    }
                                });
                                if !input.vcam_os_supported {
                                    ui.label(
                                        RichText::new(s.tip_vcam_win11_only)
                                            .size(11.0)
                                            .color(scheme.warning()),
                                    );
                                } else if !input.vcam_clsid_registered {
                                    let busy = input.vcam_installing || input.vcam_uninstalling;
                                    ui.label(
                                        RichText::new(s.tip_vcam_not_registered)
                                            .size(11.0)
                                            .color(scheme.warning()),
                                    );
                                    ui.add_space(4.0);
                                    let btn_label = if input.vcam_installing {
                                        s.btn_installing_vcam
                                    } else {
                                        s.btn_install_vcam
                                    };
                                    let install_r = ui.add_enabled(
                                        !busy,
                                        egui::Button::new(
                                            RichText::new(btn_label)
                                                .size(12.0)
                                                .strong()
                                                .color(scheme.on_primary),
                                        )
                                        .fill(scheme.primary)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(16))
                                        .min_size(Vec2::new(ui.available_width(), 32.0)),
                                    );
                                    install_r.widget_info(|| {
                                        WidgetInfo::labeled(Role::Button, !busy, btn_label)
                                    });
                                    if install_r.clicked() {
                                        actions.install_vcam = true;
                                    }
                                } else {
                                    let busy = input.vcam_installing || input.vcam_uninstalling;
                                    ui.add_space(2.0);
                                    let btn_label = if input.vcam_uninstalling {
                                        s.btn_uninstalling_vcam
                                    } else {
                                        s.btn_uninstall_vcam
                                    };
                                    let uninstall_r = ui.add_enabled(
                                        !busy,
                                        egui::Button::new(
                                            RichText::new(btn_label)
                                                .size(12.0)
                                                .color(scheme.on_error_container),
                                        )
                                        .fill(with_alpha(scheme.error_container, 0.55))
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(16))
                                        .min_size(Vec2::new(ui.available_width(), 30.0)),
                                    );
                                    uninstall_r.widget_info(|| {
                                        WidgetInfo::labeled(Role::Button, !busy, btn_label)
                                    });
                                    if uninstall_r.clicked() {
                                        actions.uninstall_vcam = true;
                                    }
                                }

                                let mut freeze = input.vcam_freeze;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut freeze,
                                    s.lbl_vcam_freeze,
                                    s.lbl_vcam_freeze,
                                    Some(s.tip_vcam_freeze),
                                ) {
                                    actions.set_vcam_freeze = Some(freeze);
                                }

                                let mut privacy = input.vcam_privacy;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut privacy,
                                    s.lbl_vcam_privacy,
                                    s.lbl_vcam_privacy,
                                    Some(s.tip_vcam_privacy),
                                ) {
                                    actions.set_vcam_privacy = Some(privacy);
                                }

                                ui.add_space(4.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(s.sub_cf_scope)
                                        .size(11.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.label(
                                    RichText::new(s.tip_cf_obs_wgc)
                                        .size(10.5)
                                        .color(with_alpha(scheme.on_surface_variant, 0.78)),
                                );

                                let mut on_top = input.cf_always_on_top;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut on_top,
                                    s.lbl_cf_ontop,
                                    s.lbl_cf_ontop,
                                    Some(s.tip_cf_ontop),
                                ) {
                                    actions.set_cf_always_on_top = Some(on_top);
                                }

                                let mut accept_in = input.cf_accept_input;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut accept_in,
                                    s.lbl_cf_accept_input,
                                    s.lbl_cf_accept_input,
                                    Some(s.tip_cf_input),
                                ) {
                                    actions.set_cf_accept_input = Some(accept_in);
                                }

                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(s.lbl_window_size)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                if let Some(preset_idx) = draw_segmented_pills(
                                    ui,
                                    scheme,
                                    "drawer_cf_size_pills",
                                    None,
                                    &[(0u8, "720p"), (1u8, "1080p"), (2u8, "1:1")],
                                ) {
                                    actions.preset_resize = Some(match preset_idx {
                                        0 => (1280, 720),
                                        1 => (1920, 1080),
                                        _ => (input.vid_w.max(160), input.vid_h.max(120)),
                                    });
                                }

                                ui.add_space(8.0);
                                let cf_btn_text = if input.cf_open {
                                    s.btn_close_capture_window
                                } else {
                                    s.btn_open_capture_window
                                };
                                let (cf_bg, cf_fg) = if input.cf_open {
                                    (scheme.tertiary_container, scheme.on_tertiary_container)
                                } else {
                                    (scheme.secondary_container, scheme.on_secondary_container)
                                };
                                let cf_r = ui.add(
                                    egui::Button::new(
                                        RichText::new(cf_btn_text).size(12.5).color(cf_fg),
                                    )
                                    .fill(cf_bg)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(16))
                                    .min_size(Vec2::new(ui.available_width(), 34.0)),
                                );
                                cf_r.widget_info(|| {
                                    WidgetInfo::labeled(Role::Button, true, cf_btn_text)
                                });
                                if cf_r.clicked() {
                                    actions.toggle_clean_feed = true;
                                }

                                ui.add_space(4.0);
                                let vcam_col = if !input.vcam_enabled {
                                    scheme.on_surface_variant
                                } else if input.vcam_privacy || input.vcam_freeze {
                                    scheme.warning()
                                } else {
                                    scheme.success()
                                };
                                let localized_badge = match (m3e.lang, input.vcam_status_badge) {
                                    (crate::m3e_ui::i18n::Language::Ru, "Disabled") => "выкл.",
                                    (crate::m3e_ui::i18n::Language::Ru, b)
                                        if b.starts_with("SHM Ready") =>
                                    {
                                        "готова (SHM)"
                                    }
                                    (crate::m3e_ui::i18n::Language::Ru, b)
                                        if b.starts_with("Live") =>
                                    {
                                        "в эфире"
                                    }
                                    (crate::m3e_ui::i18n::Language::Ru, b)
                                        if b.starts_with("Paused") || b.starts_with("Freeze") =>
                                    {
                                        "пауза / заморозка"
                                    }
                                    (crate::m3e_ui::i18n::Language::Ru, b)
                                        if b.starts_with("Privacy") =>
                                    {
                                        "заглушка приватности"
                                    }
                                    (crate::m3e_ui::i18n::Language::En, "Disabled") => "Off",
                                    (_, b) => b,
                                };
                                let vcam_prefix = if m3e.lang == crate::m3e_ui::i18n::Language::Ru {
                                    "Вирт. камера"
                                } else {
                                    "VCam"
                                };
                                let vcam_line = match input.vcam_last_error {
                                    Some(err) => {
                                        format!("{vcam_prefix}: {localized_badge} · {err}")
                                    }
                                    None => format!("{vcam_prefix}: {localized_badge}"),
                                };
                                ui.label(RichText::new(vcam_line).size(11.5).color(vcam_col));
                            });

                            // ── 2b. Аудио и микрофон (mirrors Audio tab for live tuning) ──
                            draw_drawer_section_card(ui, scheme, s.sec_audio_mic, |ui| {
                                let mut d_dsp = input.dsp_cfg;
                                let mut d_dsp_dirty = false;

                                let mute_lbl = if d_dsp.muted {
                                    s.audio_unmute_btn
                                } else {
                                    s.audio_mute_btn
                                };
                                let (mute_bg, mute_fg) = if d_dsp.muted {
                                    (scheme.error_container, scheme.on_error_container)
                                } else {
                                    (scheme.secondary_container, scheme.on_secondary_container)
                                };
                                let mute_r = ui.add(
                                    egui::Button::new(
                                        RichText::new(mute_lbl).size(12.5).color(mute_fg),
                                    )
                                    .fill(mute_bg)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(16))
                                    .min_size(Vec2::new(ui.available_width(), 34.0)),
                                );
                                mute_r.widget_info(|| {
                                    WidgetInfo::selected(Role::Button, true, d_dsp.muted, mute_lbl)
                                });
                                if mute_r.clicked() {
                                    actions.toggle_mute = true;
                                }

                                ui.add_space(4.0);
                                if draw_m3e_switch(
                                    ui,
                                    scheme,
                                    &mut d_dsp.rnnoise_enabled,
                                    s.audio_rnnoise,
                                    s.audio_rnnoise,
                                ) {
                                    d_dsp_dirty = true;
                                }
                                if draw_m3e_switch(
                                    ui,
                                    scheme,
                                    &mut d_dsp.noise_gate_enabled,
                                    s.audio_noise_gate,
                                    s.audio_noise_gate,
                                ) {
                                    d_dsp_dirty = true;
                                }
                                if draw_m3e_switch(
                                    ui,
                                    scheme,
                                    &mut d_dsp.limiter_enabled,
                                    s.audio_limiter,
                                    s.audio_limiter,
                                ) {
                                    d_dsp_dirty = true;
                                }
                                let mut d_mon = input.self_monitor_enabled;
                                if draw_m3e_switch(
                                    ui,
                                    scheme,
                                    &mut d_mon,
                                    s.audio_self_monitor,
                                    s.audio_self_monitor,
                                ) {
                                    actions.set_self_monitor = Some(d_mon);
                                }
                                let mut d_scr_spk = input.screen_audio_to_speakers;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut d_scr_spk,
                                    s.lbl_screen_audio_speakers,
                                    s.lbl_screen_audio_speakers,
                                    Some(s.tip_screen_audio_speakers),
                                ) {
                                    actions.set_screen_audio_to_speakers = Some(d_scr_spk);
                                }

                                ui.add_space(4.0);
                                if draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.audio_gain,
                                    &mut d_dsp.gain_db,
                                    -20.0..=24.0,
                                    1,
                                    " dB",
                                ) {
                                    d_dsp_dirty = true;
                                }
                                if draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.audio_vad_threshold,
                                    &mut d_dsp.vad_threshold,
                                    0.0..=0.95,
                                    2,
                                    "",
                                ) {
                                    d_dsp_dirty = true;
                                }
                                if d_dsp_dirty {
                                    actions.dsp_changed = Some(d_dsp);
                                }

                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(s.audio_output_device)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                let mut d_ep: Option<String> =
                                    input.selected_endpoint_id.map(|id| id.to_string());
                                let ep_label = match &d_ep {
                                    None => s.audio_output_auto.to_string(),
                                    Some(id) => input
                                        .endpoints
                                        .iter()
                                        .find(|e| &e.id == id)
                                        .map(|e| e.name.clone())
                                        .unwrap_or_else(|| s.audio_output_offline.to_string()),
                                };
                                let mut d_ep_changed = false;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let btn_w = 84.0_f32;
                                    let cb_w = (ui.available_width() - btn_w - 6.0).max(110.0);
                                    ui.allocate_ui(Vec2::new(cb_w, 26.0), |ui| {
                                        ui.set_max_width(cb_w);
                                        ComboBox::from_id_salt("drawer_audio_endpoint_combo")
                                            .width(cb_w)
                                            .truncate()
                                            .selected_text(ep_label)
                                            .show_ui(ui, |ui| {
                                                if ui
                                                    .selectable_value(
                                                        &mut d_ep,
                                                        None,
                                                        s.audio_output_auto,
                                                    )
                                                    .changed()
                                                {
                                                    d_ep_changed = true;
                                                }
                                                for ep in input.endpoints {
                                                    let suffix = if ep.is_default {
                                                        format!(" {}", s.audio_default_suffix)
                                                    } else {
                                                        String::new()
                                                    };
                                                    let lbl = format!("{}{}", ep.name, suffix);
                                                    if ui
                                                        .selectable_value(
                                                            &mut d_ep,
                                                            Some(ep.id.clone()),
                                                            lbl,
                                                        )
                                                        .changed()
                                                    {
                                                        d_ep_changed = true;
                                                    }
                                                }
                                            });
                                    });
                                    let ref_r = ui.add(
                                        egui::Button::new(
                                            RichText::new(s.audio_refresh)
                                                .size(11.5)
                                                .color(scheme.on_secondary_container),
                                        )
                                        .fill(scheme.secondary_container)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(14))
                                        .min_size(Vec2::new(btn_w, 26.0)),
                                    );
                                    if ref_r.clicked() {
                                        actions.refresh_audio_endpoints = true;
                                    }
                                });
                                if d_ep_changed {
                                    actions.select_audio_endpoint = Some(d_ep);
                                }
                                if !input
                                    .endpoints
                                    .iter()
                                    .any(|e| e.kind == crate::audio_wasapi::EndpointKind::VirtualCable)
                                {
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(s.tip_vac_install)
                                            .size(10.5)
                                            .color(with_alpha(scheme.on_surface_variant, 0.78)),
                                    );
                                }
                            });

                            // ── 3. Камера, трансляция и цвет ──
                            draw_drawer_section_card(ui, scheme, s.sec_camera_color, |ui| {
                                ui.label(
                                    RichText::new(s.sub_phone_cam_scope)
                                        .size(11.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.label(
                                    RichText::new(s.lbl_lens)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                if let Some(caps) = input.camera_caps.filter(|c| !c.lenses.is_empty()) {
                                    let active_lbl = caps
                                        .lenses
                                        .iter()
                                        .find(|l| l.camera_id == input.active_camera_id)
                                        .or_else(|| caps.lenses.first())
                                        .map(|l| l.label.as_str())
                                        .unwrap_or(s.lens_back);
                                    ComboBox::from_id_salt("drawer_lens_combo")
                                        .width(ui.available_width().max(180.0))
                                        .truncate()
                                        .selected_text(active_lbl)
                                        .show_ui(ui, |ui| {
                                            for lens in &caps.lenses {
                                                let is_sel = lens.camera_id == input.active_camera_id;
                                                if ui.selectable_label(is_sel, &lens.label).clicked() && !is_sel {
                                                    actions.select_camera_id = Some(lens.camera_id.clone());
                                                }
                                            }
                                        });
                                } else {
                                    let fallback_lenses = [
                                        (0usize, s.lens_back),
                                        (1usize, s.lens_front),
                                        (2usize, s.lens_wide),
                                        (3usize, s.lens_tele),
                                    ];
                                    let active_lbl = fallback_lenses
                                        .iter()
                                        .find(|(i, _)| *i == input.selected_lens)
                                        .map(|(_, l)| *l)
                                        .unwrap_or(s.lens_back);
                                    ComboBox::from_id_salt("drawer_lens_combo_fb")
                                        .width(ui.available_width().max(180.0))
                                        .truncate()
                                        .selected_text(active_lbl)
                                        .show_ui(ui, |ui| {
                                            for (idx, lbl) in fallback_lenses {
                                                let is_sel = idx == input.selected_lens;
                                                if ui.selectable_label(is_sel, lbl).clicked() && !is_sel {
                                                    actions.select_lens = Some(idx);
                                                }
                                            }
                                        });
                                }

                                // Unified stream format controls (Resolution, FPS, Bitrate, Stream Codec)
                                let active_lens = input.camera_caps.and_then(|caps| {
                                    caps.lenses
                                        .iter()
                                        .find(|l| l.camera_id == input.active_camera_id)
                                        .or_else(|| caps.lenses.first())
                                });
                                let res_options: Vec<(u16, u16)> = active_lens
                                    .map(|l| l.resolutions.clone())
                                    .filter(|v| !v.is_empty())
                                    .unwrap_or_else(|| {
                                        vec![
                                            (640, 480),
                                            (1280, 720),
                                            (1920, 1080),
                                            (2560, 1440),
                                            (3840, 2160),
                                        ]
                                    });
                                let fps_options: Vec<u16> = active_lens
                                    .map(|l| {
                                        l.fps_options
                                            .iter()
                                            .copied()
                                            .filter(|&f| f >= 30)
                                            .collect::<Vec<_>>()
                                    })
                                    .filter(|v| !v.is_empty())
                                    .unwrap_or_else(|| vec![30, 60]);
                                let bitrate_options: [u32; 6] = [0, 2000, 4000, 6000, 8000, 12000];
                                let format_br = |b: u32| -> String {
                                    if b == 0 {
                                        s.bitrate_auto.to_string()
                                    } else {
                                        format!("{} Mbps", b / 1000)
                                    }
                                };

                                ui.add_space(6.0);
                                let cur_res_label =
                                    format!("{}×{}", input.video_width, input.video_height);
                                ui.label(
                                    RichText::new(s.lbl_resolution)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                let res_r = ComboBox::from_id_salt("drawer_res_combo")
                                    .width(ui.available_width().max(180.0))
                                    .selected_text(cur_res_label)
                                    .show_ui(ui, |ui| {
                                        for (w, h) in &res_options {
                                            let lbl = format!("{w}×{h}");
                                            let is_sel = *w == input.video_width
                                                && *h == input.video_height;
                                            if ui.selectable_label(is_sel, lbl).clicked()
                                                && !is_sel
                                            {
                                                actions.set_stream_format = Some((
                                                    *w,
                                                    *h,
                                                    input.video_fps,
                                                    input.video_bitrate_kbps,
                                                    input.video_codec,
                                                ));
                                            }
                                        }
                                    });
                                res_r.response.on_hover_text(s.tip_format);

                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let half_w = ((ui.available_width() - 8.0) * 0.5).max(90.0);
                                    ui.allocate_ui(Vec2::new(half_w, 46.0), |ui| {
                                        ui.set_max_width(half_w);
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(s.lbl_fps)
                                                    .size(12.0)
                                                    .color(scheme.on_surface_variant),
                                            );
                                            let fps_r = ComboBox::from_id_salt("drawer_fps_combo")
                                                .width(half_w)
                                                .truncate()
                                                .selected_text(format!("{} FPS", input.video_fps))
                                                .show_ui(ui, |ui| {
                                                    for f in &fps_options {
                                                        let is_sel = *f == input.video_fps;
                                                        if ui
                                                            .selectable_label(is_sel, format!("{f} FPS"))
                                                            .clicked()
                                                            && !is_sel
                                                        {
                                                            actions.set_stream_format = Some((
                                                                input.video_width,
                                                                input.video_height,
                                                                *f,
                                                                input.video_bitrate_kbps,
                                                                input.video_codec,
                                                            ));
                                                        }
                                                    }
                                                });
                                            fps_r.response.on_hover_text(s.tip_format);
                                        });
                                    });
                                    ui.allocate_ui(Vec2::new(half_w, 46.0), |ui| {
                                        ui.set_max_width(half_w);
                                        ui.vertical(|ui| {
                                            ui.label(
                                                RichText::new(s.lbl_bitrate)
                                                    .size(12.0)
                                                    .color(scheme.on_surface_variant),
                                            );
                                            let br_r = ComboBox::from_id_salt("drawer_br_combo")
                                                .width(half_w)
                                                .truncate()
                                                .selected_text(format_br(input.video_bitrate_kbps))
                                                .show_ui(ui, |ui| {
                                                    for b in bitrate_options {
                                                        let is_sel = b == input.video_bitrate_kbps;
                                                        if ui
                                                            .selectable_label(is_sel, format_br(b))
                                                            .clicked()
                                                            && !is_sel
                                                        {
                                                            actions.set_stream_format = Some((
                                                                input.video_width,
                                                                input.video_height,
                                                                input.video_fps,
                                                                b,
                                                                input.video_codec,
                                                            ));
                                                        }
                                                    }
                                                });
                                            br_r.response.on_hover_text(s.tip_format);
                                        });
                                    });
                                });

                                ui.add_space(6.0);
                                let codec_lbl = match input.video_codec {
                                    VideoCodec::Hevc => "H.265 (HEVC)",
                                    _ => "H.264 (AVC)",
                                };
                                ui.label(
                                    RichText::new(s.lbl_stream_codec)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                let codec_r = ComboBox::from_id_salt("drawer_codec_combo")
                                    .width(ui.available_width().max(180.0))
                                    .truncate()
                                    .selected_text(codec_lbl)
                                    .show_ui(ui, |ui| {
                                        let h264_sel = input.video_codec != VideoCodec::Hevc;
                                        if ui
                                            .selectable_label(h264_sel, "H.264 (AVC)")
                                            .clicked()
                                            && !h264_sel
                                        {
                                            actions.set_stream_format = Some((
                                                input.video_width,
                                                input.video_height,
                                                input.video_fps,
                                                input.video_bitrate_kbps,
                                                VideoCodec::H264,
                                            ));
                                        }
                                        let hevc_sel = input.video_codec == VideoCodec::Hevc;
                                        let hevc_item = ui.add_enabled(
                                            hevc_ok || hevc_sel,
                                            egui::Button::selectable(hevc_sel, "H.265 (HEVC)"),
                                        );
                                        if hevc_item
                                            .on_disabled_hover_text(s.tip_hevc_unavailable)
                                            .clicked()
                                            && !hevc_sel
                                        {
                                            actions.set_stream_format = Some((
                                                input.video_width,
                                                input.video_height,
                                                input.video_fps,
                                                input.video_bitrate_kbps,
                                                VideoCodec::Hevc,
                                            ));
                                        }
                                    });
                                codec_r.response.on_hover_text(if hevc_ok {
                                    s.tip_video_codec
                                } else {
                                    s.tip_hevc_unavailable
                                });

                                ui.add_space(6.0);
                                let mut torch = input.torch_enabled;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut torch,
                                    s.lbl_torch,
                                    s.lbl_torch,
                                    Some(s.tip_torch),
                                ) {
                                    actions.set_torch = Some(torch);
                                }

                                let mut zoom = input.zoom_ratio;
                                if draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_zoom,
                                    &mut zoom,
                                    1.0..=8.0,
                                    1,
                                    "x",
                                ) {
                                    actions.set_zoom = Some(zoom);
                                }

                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(s.lbl_rotation)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                let mut grade = input.grade;
                                let mut grade_dirty = false;
                                if let Some(rot) = draw_segmented_pills(
                                    ui,
                                    scheme,
                                    "drawer_rot_pills",
                                    Some(grade.rotation_steps % 4),
                                    &[(0u32, "0°"), (1u32, "90°"), (2u32, "180°"), (3u32, "270°")],
                                ) {
                                    if rot != (grade.rotation_steps % 4) {
                                        grade.rotation_steps = rot;
                                        grade_dirty = true;
                                    }
                                }

                                if input.current_mode != OperatingMode::ScreenMirror {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(s.lbl_aspect_ratio)
                                            .size(12.0)
                                            .color(scheme.on_surface_variant),
                                    );
                                    ui.add_space(4.0);
                                    if let Some(am) = draw_segmented_pills(
                                        ui,
                                        scheme,
                                        "drawer_aspect_pills",
                                        Some(grade.aspect_mode),
                                        &[
                                            (0u32, s.aspect_orig),
                                            (1u32, "16:9"),
                                            (2u32, "4:3"),
                                            (3u32, "1:1"),
                                        ],
                                    ) {
                                        if am != grade.aspect_mode {
                                            grade.aspect_mode = am;
                                            grade_dirty = true;
                                        }
                                    }
                                    if grade.aspect_mode != 0 {
                                        ui.add_space(2.0);
                                        let mut crop_pct = grade.crop_offset * 100.0;
                                        if draw_grade_slider_row(
                                            ui,
                                            scheme,
                                            s.lbl_crop_offset,
                                            &mut crop_pct,
                                            -100.0..=100.0,
                                            0,
                                            "%",
                                        ) {
                                            grade.crop_offset = (crop_pct / 100.0).clamp(-1.0, 1.0);
                                            grade_dirty = true;
                                        }
                                    }
                                }

                                ui.add_space(4.0);
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut grade.mirror_x,
                                    s.lbl_mirror_x,
                                    s.lbl_mirror_x,
                                    Some(s.tip_mirror_x),
                                ) {
                                    grade_dirty = true;
                                }
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut grade.mirror_y,
                                    s.lbl_mirror_y,
                                    s.lbl_mirror_y,
                                    Some(s.tip_mirror_y),
                                ) {
                                    grade_dirty = true;
                                }

                                let mut ev = input.ev_comp;
                                if draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_ev,
                                    &mut ev,
                                    -3.0..=3.0,
                                    1,
                                    " EV",
                                ) {
                                    actions.set_ev = Some(ev);
                                }

                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(s.sub_color_scope)
                                        .size(11.0)
                                        .color(scheme.on_surface_variant),
                                );

                                grade_dirty |= draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_brightness,
                                    &mut grade.brightness,
                                    -0.5..=0.5,
                                    2,
                                    "",
                                );
                                grade_dirty |= draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_contrast,
                                    &mut grade.contrast,
                                    0.5..=2.0,
                                    2,
                                    "",
                                );
                                grade_dirty |= draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_saturation,
                                    &mut grade.saturation,
                                    0.0..=2.0,
                                    2,
                                    "",
                                );
                                grade_dirty |= draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_temperature,
                                    &mut grade.temperature,
                                    -1.0..=1.0,
                                    2,
                                    "",
                                );
                                grade_dirty |= draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_sharpness,
                                    &mut grade.sharpness,
                                    0.0..=1.0,
                                    2,
                                    "",
                                );

                                ui.add_space(4.0);
                                let reset_r = ui.add(
                                    egui::Button::new(
                                        RichText::new(s.btn_reset_color)
                                            .size(12.0)
                                            .color(scheme.on_secondary_container),
                                    )
                                    .fill(scheme.secondary_container)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(ui.available_width(), 28.0)),
                                );
                                reset_r.widget_info(|| {
                                    WidgetInfo::labeled(Role::Button, true, s.btn_reset_color)
                                });
                                if reset_r.clicked() {
                                    actions.reset_color = true;
                                }

                                ui.add_space(6.0);
                                ui.separator();
                                ui.add_space(4.0);

                                ui.label(
                                    RichText::new(s.lbl_lut_filter)
                                        .size(12.0)
                                        .color(scheme.on_surface_variant),
                                );
                                ui.add_space(4.0);
                                let selected_lut_label = match input.selected_custom_lut {
                                    Some(p) => input
                                        .custom_luts
                                        .iter()
                                        .find(|(_, cp)| cp == p)
                                        .map(|(name, _)| name.clone())
                                        .unwrap_or_else(|| {
                                            p.file_stem()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or("LUT")
                                                .to_string()
                                        }),
                                    None => match m3e.lang {
                                        Language::Ru => {
                                            input.selected_lut_preset.label_ru().to_string()
                                        }
                                        Language::En => {
                                            input.selected_lut_preset.label_en().to_string()
                                        }
                                    },
                                };
                                let lut_combo_r = ComboBox::from_id_salt("drawer_lut_combo")
                                    .width(ui.available_width().max(180.0))
                                    .truncate()
                                    .selected_text(selected_lut_label)
                                    .show_ui(ui, |ui| {
                                        for preset in LutPreset::ALL {
                                            let label = match m3e.lang {
                                                Language::Ru => preset.label_ru(),
                                                Language::En => preset.label_en(),
                                            };
                                            let is_sel = input.selected_custom_lut.is_none()
                                                && input.selected_lut_preset == preset;
                                            if ui.selectable_label(is_sel, label).clicked() {
                                                actions.select_lut_preset = Some(preset);
                                            }
                                        }
                                        if !input.custom_luts.is_empty() {
                                            ui.separator();
                                            for (name, path) in input.custom_luts {
                                                let is_sel = input
                                                    .selected_custom_lut
                                                    .is_some_and(|p| p == path);
                                                if ui.selectable_label(is_sel, name).clicked() {
                                                    actions.select_custom_lut = Some(path.clone());
                                                }
                                            }
                                        }
                                    });
                                lut_combo_r.response.widget_info(|| {
                                    WidgetInfo::labeled(Role::ComboBox, true, s.lbl_lut_filter)
                                });

                                ui.add_space(4.0);
                                grade_dirty |= draw_grade_slider_row(
                                    ui,
                                    scheme,
                                    s.lbl_lut_strength,
                                    &mut grade.lut_strength,
                                    0.0..=1.0,
                                    2,
                                    "",
                                );

                                if grade_dirty {
                                    actions.grade_changed = Some(grade);
                                }
                            });

                            // ── 4. Телеметрия и защита (Stage 7) ──
                            draw_drawer_section_card(ui, scheme, s.sec_telemetry, |ui| {
                                let mut hud = input.show_telemetry_hud;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut hud,
                                    s.lbl_hud_telemetry,
                                    s.lbl_hud_telemetry,
                                    Some(s.tip_hud),
                                ) {
                                    actions.set_show_telemetry_hud = Some(hud);
                                }

                                let mut guard = input.thermal_guard_enabled;
                                if draw_m3e_switch_tip(
                                    ui,
                                    scheme,
                                    &mut guard,
                                    s.lbl_thermal_guard,
                                    s.lbl_thermal_guard,
                                    Some(s.tip_thermal_guard),
                                ) {
                                    actions.set_thermal_guard = Some(guard);
                                }

                                let t_label = match input.telemetry.throttle_level {
                                    ThrottleLevel::Normal => s.thermal_normal,
                                    ThrottleLevel::Moderate => s.thermal_moderate,
                                    ThrottleLevel::Severe => s.thermal_severe,
                                };
                                let t_col = match input.telemetry.throttle_level {
                                    ThrottleLevel::Normal => scheme.success(),
                                    ThrottleLevel::Moderate => scheme.warning(),
                                    ThrottleLevel::Severe => scheme.error,
                                };
                                let mut parts = Vec::new();
                                if input.telemetry.rtt_ms > 0.0 {
                                    parts.push(format!(
                                        "{:.0} {}",
                                        input.telemetry.rtt_ms, s.audio_ms_unit
                                    ));
                                }
                                if let Some(bat) = input.telemetry.battery_pct {
                                    parts.push(format!(
                                        "{bat}%{}",
                                        if input.telemetry.charging { "+" } else { "" }
                                    ));
                                }
                                if let Some(temp) = input.telemetry.phone_temp_c {
                                    parts.push(format!("{temp:.1}°C"));
                                }
                                let summary = if parts.is_empty() {
                                    t_label.to_string()
                                } else {
                                    format!("{} · {}", parts.join(" · "), t_label)
                                };
                                ui.add_space(2.0);
                                ui.label(RichText::new(summary).size(11.5).color(t_col));
                            });

                            // ── 5. Горячие клавиши (collapsed by default) ──
                            Frame::new()
                                .fill(scheme.surface_container)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(18))
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    let header_w = ui.available_width();
                                    let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                                        Vec2::new(header_w, 26.0),
                                        Sense::click(),
                                    );
                                    if hdr_resp.hovered() {
                                        ui.painter().rect_filled(
                                            hdr_rect,
                                            CornerRadius::same(8),
                                            with_alpha(scheme.on_surface, 0.06),
                                        );
                                    }
                                    ui.painter().text(
                                        Pos2::new(hdr_rect.min.x + 2.0, hdr_rect.center().y),
                                        Align2::LEFT_CENTER,
                                        s.sec_hotkeys,
                                        FontId::proportional(13.5),
                                        scheme.on_surface,
                                    );
                                    draw_chevron(
                                        ui.painter(),
                                        Pos2::new(hdr_rect.max.x - 10.0, hdr_rect.center().y),
                                        m3e.hotkeys_section_open,
                                        scheme.on_surface_variant,
                                    );
                                    hdr_resp.widget_info(|| {
                                        WidgetInfo::selected(
                                            Role::Button,
                                            true,
                                            m3e.hotkeys_section_open,
                                            s.sec_hotkeys,
                                        )
                                    });
                                    if hdr_resp.clicked() {
                                        actions.toggle_hotkeys_section = true;
                                    }

                                    if m3e.hotkeys_section_open {
                                        ui.add_space(8.0);
                                        draw_hotkey_row(ui, scheme, "Ctrl+M / Ctrl+Alt+M", s.hk_mute);
                                        draw_hotkey_row(ui, scheme, "Ctrl+Alt+F", s.hk_freeze);
                                        draw_hotkey_row(ui, scheme, "Ctrl+Alt+C", s.hk_clean_feed);
                                        draw_hotkey_row(ui, scheme, "Ctrl+Alt+R", s.hk_record);
                                        draw_hotkey_row(ui, scheme, "Ctrl+Alt+S", s.hk_shot);
                                        draw_hotkey_row(ui, scheme, "Ctrl+Alt+T", s.hk_torch);
                                        draw_hotkey_row(ui, scheme, "Ctrl+Alt+1/2/3", s.hk_modes);
                                    }
                                });

                            // ── 6. Логи и диагностика ──
                            draw_drawer_section_card(ui, scheme, s.sec_logs, |ui| {
                                ui.horizontal(|ui| {
                                    let btn_w = ((ui.available_width() - 8.0) * 0.5).max(100.0);
                                    let open_r = ui.add(
                                        egui::Button::new(
                                            RichText::new(s.btn_open_log)
                                                .size(12.0)
                                                .color(scheme.on_secondary_container),
                                        )
                                        .fill(scheme.secondary_container)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(14))
                                        .min_size(Vec2::new(btn_w, 30.0)),
                                    );
                                    open_r.widget_info(|| {
                                        WidgetInfo::labeled(Role::Button, true, s.btn_open_log)
                                    });
                                    if open_r.clicked() {
                                        actions.open_log_file = true;
                                    }

                                    let copy_r = ui.add(
                                        egui::Button::new(
                                            RichText::new(s.btn_copy_log)
                                                .size(12.0)
                                                .color(scheme.on_secondary_container),
                                        )
                                        .fill(scheme.secondary_container)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(14))
                                        .min_size(Vec2::new(btn_w, 30.0)),
                                    );
                                    copy_r.widget_info(|| {
                                        WidgetInfo::labeled(Role::Button, true, s.btn_copy_log)
                                    });
                                    if copy_r.clicked() {
                                        actions.copy_log_file = true;
                                    }
                                });
                            });

                            // ── 7. Диагностика и тест (hidden unless Ctrl+Shift+Alt+D) ──
                            if m3e.dev_mode_unlocked {
                            Frame::new()
                                .fill(scheme.surface_container)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(18))
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());

                                    let header_w = ui.available_width();
                                    let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                                        Vec2::new(header_w, 26.0),
                                        Sense::click(),
                                    );
                                    if hdr_resp.hovered() {
                                        ui.painter().rect_filled(
                                            hdr_rect,
                                            CornerRadius::same(8),
                                            with_alpha(scheme.on_surface, 0.06),
                                        );
                                    }
                                    ui.painter().text(
                                        Pos2::new(hdr_rect.min.x + 2.0, hdr_rect.center().y),
                                        Align2::LEFT_CENTER,
                                        s.sec_diagnostics,
                                        FontId::proportional(13.5),
                                        scheme.on_surface,
                                    );
                                    draw_chevron(
                                        ui.painter(),
                                        Pos2::new(hdr_rect.max.x - 10.0, hdr_rect.center().y),
                                        m3e.dev_section_open,
                                        scheme.on_surface_variant,
                                    );
                                    hdr_resp.widget_info(|| {
                                        WidgetInfo::selected(
                                            Role::Button,
                                            true,
                                            m3e.dev_section_open,
                                            s.sec_diagnostics,
                                        )
                                    });
                                    if hdr_resp.clicked() {
                                        actions.toggle_dev_section = true;
                                    }

                                    if m3e.dev_section_open {
                                        ui.add_space(10.0);

                                        let gpu_val = format!(
                                            "{} ({})",
                                            input.adapter_name, input.adapter_backend
                                        );
                                        draw_diag_row(ui, scheme, s.diag_gpu, &gpu_val);
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            s.diag_decoder,
                                            input.decoder_backend,
                                        );
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            s.diag_frames,
                                            &format!(
                                                "{:.1} FPS · {}",
                                                input.measured_fps, input.frame_count
                                            ),
                                        );
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            s.diag_port,
                                            &format!(
                                                "0.0.0.0:{} ({}{})",
                                                input.listen_port,
                                                input.transport_label,
                                                if input.portable { " · Portable" } else { "" }
                                            ),
                                        );
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            &format!("{} / {}", s.diag_mf, s.diag_com),
                                            &format!(
                                                "{} / {}",
                                                if input.vcam_os_supported {
                                                    s.diag_yes
                                                } else {
                                                    s.diag_no
                                                },
                                                if input.vcam_clsid_registered {
                                                    s.diag_yes
                                                } else {
                                                    s.diag_no
                                                }
                                            ),
                                        );
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            s.diag_vcam_consumers,
                                            &input.vcam_consumers.to_string(),
                                        );
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            s.diag_vcam_frames,
                                            &input.vcam_frames.to_string(),
                                        );
                                        draw_diag_row(
                                            ui,
                                            scheme,
                                            s.diag_input_events,
                                            &if input.scrcpy_input_sent > 0
                                                && !input.scrcpy_last_event.is_empty()
                                                && input.scrcpy_last_event != "None"
                                            {
                                                format!(
                                                    "{} ({})",
                                                    input.scrcpy_input_sent,
                                                    input.scrcpy_last_event
                                                )
                                            } else {
                                                input.scrcpy_input_sent.to_string()
                                            },
                                        );

                                        if input.current_mode == OperatingMode::AudioOnly
                                            || input.audio_status.active
                                        {
                                            let codec_val = match input.active_audio_cfg {
                                                Some(cfg) => match cfg.codec {
                                                    AudioCodec::Opus => format!(
                                                        "Opus {} Hz / {} kbps",
                                                        cfg.sample_rate_hz,
                                                        cfg.opus_bitrate_bps / 1000
                                                    ),
                                                    AudioCodec::PcmS16Le => {
                                                        format!("PCM {} Hz", cfg.sample_rate_hz)
                                                    }
                                                },
                                                None => "48000 Hz".to_string(),
                                            };
                                            draw_diag_row(
                                                ui,
                                                scheme,
                                                s.diag_latency,
                                                &format!(
                                                    "{:.1} {} · {}",
                                                    input.audio_status.latency_ms,
                                                    s.audio_ms_unit,
                                                    codec_val
                                                ),
                                            );
                                            draw_diag_row(
                                                ui,
                                                scheme,
                                                &format!(
                                                    "{} / {}",
                                                    s.diag_buffered, s.diag_underruns
                                                ),
                                                &format!(
                                                    "{:.1} {} / {}",
                                                    input.audio_status.buffered_ms,
                                                    s.audio_ms_unit,
                                                    input.audio_status.underruns
                                                ),
                                            );
                                        }

                                        if !input.status_detail.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(input.status_detail)
                                                    .size(11.0)
                                                    .color(scheme.on_surface_variant),
                                            );
                                        }
                                        if !input.file_transfer_status.is_empty() {
                                            ui.label(
                                                RichText::new(input.file_transfer_status)
                                                    .size(11.0)
                                                    .color(scheme.info()),
                                            );
                                        }

                                        ui.add_space(10.0);
                                        let half_w = ((ui.available_width() - 6.0) * 0.5).max(110.0);

                                        // Self-test row 1: Camera & Audio
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            let cam_lbl = if input.loopback_running {
                                                s.btn_stop
                                            } else {
                                                s.btn_test_camera
                                            };
                                            let (cam_bg, cam_fg) = if input.loopback_running {
                                                (scheme.error_container, scheme.on_error_container)
                                            } else {
                                                (scheme.surface_container_high, scheme.on_surface)
                                            };
                                            let cam_r = ui.add(
                                                egui::Button::new(
                                                    RichText::new(cam_lbl)
                                                        .size(12.0)
                                                        .color(cam_fg),
                                                )
                                                .fill(cam_bg)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(14))
                                                .min_size(Vec2::new(half_w, 30.0)),
                                            );
                                            cam_r.widget_info(|| {
                                                WidgetInfo::labeled(
                                                    Role::Button,
                                                    true,
                                                    s.btn_test_camera,
                                                )
                                            });
                                            if cam_r.clicked() {
                                                actions.toggle_loopback = true;
                                            }

                                            let aud_lbl = if input.audio_lb_running {
                                                s.btn_stop
                                            } else {
                                                s.btn_test_audio
                                            };
                                            let (aud_bg, aud_fg) = if input.audio_lb_running {
                                                (scheme.error_container, scheme.on_error_container)
                                            } else {
                                                (scheme.surface_container_high, scheme.on_surface)
                                            };
                                            let aud_r = ui.add(
                                                egui::Button::new(
                                                    RichText::new(aud_lbl)
                                                        .size(12.0)
                                                        .color(aud_fg),
                                                )
                                                .fill(aud_bg)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(14))
                                                .min_size(Vec2::new(half_w, 30.0)),
                                            );
                                            aud_r.widget_info(|| {
                                                WidgetInfo::labeled(
                                                    Role::Button,
                                                    true,
                                                    s.btn_test_audio,
                                                )
                                            });
                                            if aud_r.clicked() {
                                                actions.toggle_audio_loopback = true;
                                            }
                                        });

                                        ui.add_space(6.0);
                                        // Self-test row 2: Screen & Keyframe
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            let scr_lbl = if input.scrcpy_lb_running {
                                                s.btn_stop
                                            } else {
                                                s.btn_test_screen
                                            };
                                            let (scr_bg, scr_fg) = if input.scrcpy_lb_running {
                                                (scheme.error_container, scheme.on_error_container)
                                            } else {
                                                (scheme.surface_container_high, scheme.on_surface)
                                            };
                                            let scr_r = ui.add(
                                                egui::Button::new(
                                                    RichText::new(scr_lbl)
                                                        .size(12.0)
                                                        .color(scr_fg),
                                                )
                                                .fill(scr_bg)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(14))
                                                .min_size(Vec2::new(half_w, 30.0)),
                                            );
                                            scr_r.widget_info(|| {
                                                WidgetInfo::labeled(
                                                    Role::Button,
                                                    true,
                                                    s.btn_test_screen,
                                                )
                                            });
                                            if scr_r.clicked() {
                                                actions.toggle_scrcpy_loopback = true;
                                            }

                                            let kf_r = ui.add(
                                                egui::Button::new(
                                                    RichText::new(s.btn_keyframe)
                                                        .size(12.0)
                                                        .color(scheme.on_surface),
                                                )
                                                .fill(scheme.surface_container_high)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(14))
                                                .min_size(Vec2::new(half_w, 30.0)),
                                            );
                                            kf_r.widget_info(|| {
                                                WidgetInfo::labeled(
                                                    Role::Button,
                                                    true,
                                                    s.btn_keyframe,
                                                )
                                            });
                                            if kf_r.clicked() {
                                                actions.request_keyframe = true;
                                            }
                                        });

                                        ui.add_space(6.0);
                                        let mut sim = input.vcam_sim_consumer;
                                        if draw_m3e_switch(
                                            ui,
                                            scheme,
                                            &mut sim,
                                            s.lbl_vcam_sim,
                                            s.lbl_vcam_sim,
                                        ) {
                                            actions.set_vcam_sim = Some(sim);
                                        }

                                        let mut demo = input.demo_device_active;
                                        if draw_m3e_switch(
                                            ui,
                                            scheme,
                                            &mut demo,
                                            s.lbl_demo_device,
                                            s.lbl_demo_device,
                                        ) {
                                            actions.toggle_demo_device = true;
                                        }
                                    }
                                });
                            }
                        });
                });
        });

    actions
}

/// Snapshot of runtime diagnostics rendered inside the creeping-fog Debug Console (`Ctrl+Shift+Alt+D`).
pub struct DebugOverlayInput<'a> {
    pub conn_state: ConnectionState,
    pub operating_mode: OperatingMode,
    pub device_name: &'a str,
    pub transport_label: &'a str,
    pub decoder_backend: &'a str,
    pub adapter_name: &'a str,
    pub adapter_backend: &'a str,
    pub presentation_system: &'a str,
    pub vid_w: u32,
    pub vid_h: u32,
    pub measured_fps: f32,
    pub rx_bitrate_kbps: u32,
    pub frame_count: u64,
    pub audio_status: &'a AudioOutputStatus,
    pub vcam_status: &'a str,
    pub vcam_frames: u64,
    pub vcam_consumers: u32,
    pub vcam_sim_consumer: bool,
    pub demo_device_active: bool,
    pub loopback_running: bool,
    pub audio_lb_running: bool,
    pub scrcpy_lb_running: bool,
    pub cf_open: bool,
    pub host_supports_hevc: bool,
    pub scrcpy_input_sent: u64,
    pub scrcpy_last_event: &'a str,
    pub status_detail: &'a str,
}

/// Actions emitted by the creeping-fog Debug & Diagnostics overlay.
#[derive(Debug, Default)]
pub struct DebugOverlayActions {
    pub close: bool,
    pub toggle_loopback: bool,
    pub toggle_audio_loopback: bool,
    pub toggle_scrcpy_loopback: bool,
    pub request_keyframe: bool,
    pub set_vcam_sim: Option<bool>,
    pub toggle_demo_device: bool,
}

/// Renders the animated creeping-fog Debug & Diagnostics overlay (`Ctrl+Shift+Alt+D`).
pub fn draw_debug_fog_overlay(
    ctx: &egui::Context,
    root_rect: Rect,
    m3e: &M3EState,
    input: &DebugOverlayInput<'_>,
) -> DebugOverlayActions {
    let mut actions = DebugOverlayActions::default();
    let fog = m3e.debug_fog.position.clamp(0.0, 1.0);
    if !m3e.debug_overlay_open && fog <= 0.005 {
        return actions;
    }

    // Keep the drifting mist smoothly animated at ~60 FPS while visible.
    if !m3e.reduced_motion {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    let scheme = &m3e.scheme;
    let is_ru = m3e.lang == Language::Ru;
    let s = strings(m3e.lang);
    let t = if m3e.reduced_motion {
        0.0_f32
    } else {
        ctx.input(|i| i.time) as f32
    };

    Area::new(Id::unique("gubcam_debug_fog_overlay"))
        .order(Order::Foreground)
        .fixed_pos(root_rect.min)
        .show(ctx, |ui| {
            let (bg_rect, bg_resp) = ui.allocate_exact_size(root_rect.size(), Sense::click());
            let painter = ui.painter();

            // 1. Dark atmospheric veil fading smoothly over the workspace
            let veil_color = if scheme.is_dark {
                Color32::from_rgb(7, 10, 14)
            } else {
                Color32::from_rgb(20, 26, 34)
            };
            painter.rect_filled(bg_rect, CornerRadius::ZERO, with_alpha(veil_color, 0.72 * fog));

            // 2. Layered creeping mist clouds rolling inward from all four edges
            let w = bg_rect.width().max(1.0);
            let h = bg_rect.height().max(1.0);
            let cx = bg_rect.center().x;
            let cy = bg_rect.center().y;
            let ease_fog = 1.0 - (1.0 - fog).powi(3);
            let base_fog_rgb = if scheme.is_dark {
                Color32::from_rgb(138, 160, 182)
            } else {
                Color32::from_rgb(214, 224, 236)
            };
            let accent_fog_rgb = scheme.primary;

            // Left & right rolling fog banks
            for i in 0..7 {
                let fi = i as f32;
                let frac = (fi + 0.5) / 7.0;
                let drift_x = (t * (0.28 + 0.05 * (fi % 3.0)) + fi * 1.37).sin() * 26.0;
                let drift_y = (t * (0.22 + 0.04 * (fi % 4.0)) + fi * 2.11).cos() * 22.0;
                let reach = (0.48 * ease_fog + 0.06 * (t * 0.4 + fi).sin()) * w;
                let r = (h * (0.24 + 0.06 * (fi % 3.0))) * (0.65 + 0.35 * fog);
                let py = bg_rect.min.y + frac * h + drift_y;

                let lx = bg_rect.min.x + reach * 0.62 - r * 0.35 + drift_x;
                let rx = bg_rect.max.x - reach * 0.62 + r * 0.35 - drift_x;

                let alpha_outer = 0.075 * fog * (0.75 + 0.25 * (fi * 1.9 + t * 0.5).sin());
                let alpha_inner = 0.095 * fog;
                let tint = if i % 2 == 0 { base_fog_rgb } else { accent_fog_rgb };
                painter.circle_filled(Pos2::new(lx, py), r * 1.25, with_alpha(tint, alpha_outer * 0.6));
                painter.circle_filled(Pos2::new(lx, py), r * 0.78, with_alpha(base_fog_rgb, alpha_inner));
                painter.circle_filled(Pos2::new(rx, py), r * 1.25, with_alpha(tint, alpha_outer * 0.6));
                painter.circle_filled(Pos2::new(rx, py), r * 0.78, with_alpha(base_fog_rgb, alpha_inner));
            }

            // Bottom & top creeping mist banks
            for i in 0..6 {
                let fi = i as f32;
                let frac = (fi + 0.5) / 6.0;
                let drift_x = (t * (0.31 + 0.04 * (fi % 3.0)) + fi * 1.7).cos() * 34.0;
                let drift_y = (t * 0.25 + fi * 1.1).sin() * 16.0;
                let r = (w * (0.19 + 0.04 * (fi % 2.0))) * (0.6 + 0.4 * fog);
                let px = bg_rect.min.x + frac * w + drift_x;

                let by = bg_rect.max.y - (h * 0.26 * ease_fog) + r * 0.45 + drift_y;
                let ty = bg_rect.min.y + (h * 0.20 * ease_fog) - r * 0.48 - drift_y;

                painter.circle_filled(Pos2::new(px, by), r * 1.15, with_alpha(base_fog_rgb, 0.08 * fog));
                painter.circle_filled(Pos2::new(px, by), r * 0.65, with_alpha(accent_fog_rgb, 0.05 * fog));
                painter.circle_filled(Pos2::new(px, ty), r * 1.05, with_alpha(base_fog_rgb, 0.06 * fog));
            }

            // Subtle ambient mist halo behind the central card
            let halo_pulse = 1.0 + 0.04 * (t * 1.1).sin();
            painter.circle_filled(
                Pos2::new(cx, cy),
                310.0 * halo_pulse * fog,
                with_alpha(scheme.primary, 0.075 * fog),
            );
            painter.circle_filled(
                Pos2::new(cx, cy),
                200.0 * halo_pulse * fog,
                with_alpha(base_fog_rgb, 0.055 * fog),
            );

            // 3. Centered glassmorphic Debug & Diagnostics card emerging out of the mist
            let card_alpha = ((fog - 0.14) / 0.86).clamp(0.0, 1.0);
            let card_w = (w - 48.0).clamp(360.0, 560.0);
            let card_h = (h - 64.0).clamp(340.0, 490.0);
            let slide_y = (1.0 - ease_fog) * 22.0;
            let scale = 0.94 + 0.06 * ease_fog;
            let card_rect = Rect::from_center_size(
                Pos2::new(cx, cy + slide_y),
                Vec2::new(card_w * scale, card_h * scale),
            );

            // Close when clicking outside the card on the foggy backdrop
            if bg_resp.clicked() {
                if let Some(pos) = ctx.pointer_interact_pos() {
                    if !card_rect.contains(pos) {
                        actions.close = true;
                    }
                }
            }

            if card_alpha > 0.02 {
                let mut child_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(card_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child_ui.multiply_opacity(card_alpha);

                Frame::new()
                    .fill(with_alpha(scheme.surface_container_high, 0.94))
                    .stroke(Stroke::new(1.0, with_alpha(scheme.primary, 0.35)))
                    .corner_radius(CornerRadius::same(24))
                    .inner_margin(Margin::same(20))
                    .show(&mut child_ui, |ui| {
                        // Header row
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(if is_ru {
                                    "Отладка и диагностика"
                                } else {
                                    "Debug & Diagnostics"
                                })
                                .size(17.0)
                                .strong()
                                .color(scheme.on_surface),
                            );
                            ui.add_space(6.0);
                            Frame::new()
                                .fill(with_alpha(scheme.primary_container, 0.85))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(8, 3))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("Ctrl+Shift+Alt+D")
                                            .size(11.0)
                                            .strong()
                                            .color(scheme.on_primary_container),
                                    );
                                });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let close_btn = ui.add(
                                    egui::Button::new(
                                        RichText::new("×").size(16.0).color(scheme.on_surface),
                                    )
                                    .fill(scheme.surface_container_highest)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(28.0, 28.0)),
                                );
                                close_btn.widget_info(|| {
                                    WidgetInfo::labeled(Role::Button, true, "Close debug overlay")
                                });
                                if close_btn.clicked() {
                                    actions.close = true;
                                }
                            });
                        });

                        ui.add_space(12.0);

                        // Diagnostics grid
                        let kv = |ui: &mut Ui, label: &str, value: String| {
                            ui.label(
                                RichText::new(label)
                                    .size(11.5)
                                    .color(scheme.on_surface_variant),
                            );
                            ui.label(
                                RichText::new(value)
                                    .size(11.5)
                                    .strong()
                                    .color(scheme.on_surface),
                            );
                            ui.end_row();
                        };

                        Frame::new()
                            .fill(with_alpha(scheme.surface_container_lowest, 0.82))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                egui::Grid::new("gubcam_debug_grid")
                                    .num_columns(2)
                                    .spacing([18.0, 6.0])
                                    .show(ui, |ui| {
                                        kv(
                                            ui,
                                            if is_ru { "Рендер / Swapchain" } else { "Renderer / Swapchain" },
                                            format!(
                                                "{} ({}) · {}",
                                                input.adapter_name,
                                                input.adapter_backend,
                                                input.presentation_system
                                            ),
                                        );
                                        kv(
                                            ui,
                                            if is_ru { "Видеодекодер" } else { "Video Decoder" },
                                            format!(
                                                "{} · HW HEVC: {}",
                                                input.decoder_backend,
                                                if input.host_supports_hevc { "Yes" } else { "No" }
                                            ),
                                        );
                                        kv(
                                            ui,
                                            if is_ru { "Видеопоток" } else { "Video Stream" },
                                            format!(
                                                "{}×{} · {:.1} FPS · {:.1} Mbps · #{}",
                                                input.vid_w,
                                                input.vid_h,
                                                input.measured_fps,
                                                input.rx_bitrate_kbps as f32 / 1000.0,
                                                input.frame_count
                                            ),
                                        );
                                        kv(
                                            ui,
                                            if is_ru { "Сессия / Режим" } else { "Session / Mode" },
                                            format!(
                                                "{:?} · {:?} · {} ({})",
                                                input.conn_state,
                                                input.operating_mode,
                                                input.device_name,
                                                input.transport_label
                                            ),
                                        );
                                        kv(
                                            ui,
                                            if is_ru { "Аудиовывод" } else { "Audio Output" },
                                            format!(
                                                "{} · {:.1} ms",
                                                input.audio_status.endpoint_name,
                                                input.audio_status.latency_ms
                                            ),
                                        );
                                        kv(
                                            ui,
                                            if is_ru { "Вирт. камера" } else { "Virtual Camera" },
                                            format!(
                                                "{} · {} consumers · {} frames",
                                                input.vcam_status,
                                                input.vcam_consumers,
                                                input.vcam_frames
                                            ),
                                        );
                                        kv(
                                            ui,
                                            "Clean Feed",
                                            if input.cf_open {
                                                if is_ru { "Открыто" } else { "Open" }
                                            } else {
                                                if is_ru { "Закрыто" } else { "Closed" }
                                            }
                                            .to_string(),
                                        );
                                        kv(
                                            ui,
                                            "Scrcpy Input",
                                            format!(
                                                "{} events · {}",
                                                input.scrcpy_input_sent,
                                                truncate_ellipsis(input.scrcpy_last_event, 36)
                                            ),
                                        );
                                        kv(
                                            ui,
                                            if is_ru { "Статус" } else { "Detail" },
                                            truncate_ellipsis(input.status_detail, 48),
                                        );
                                    });
                            });

                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(if is_ru {
                                "Самопроверка и генераторы"
                            } else {
                                "Self-Tests & Generators"
                            })
                            .size(12.0)
                            .strong()
                            .color(scheme.on_surface_variant),
                        );
                        ui.add_space(6.0);

                        let half_w = ((ui.available_width() - 8.0) * 0.5).max(120.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let v_lbl = if input.loopback_running {
                                s.btn_stop
                            } else if is_ru {
                                "Тест видео"
                            } else {
                                "Video Test"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(v_lbl).size(12.0).color(if input.loopback_running {
                                            scheme.on_error_container
                                        } else {
                                            scheme.on_surface
                                        }),
                                    )
                                    .fill(if input.loopback_running {
                                        scheme.error_container
                                    } else {
                                        scheme.surface_container_highest
                                    })
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(half_w, 30.0)),
                                )
                                .clicked()
                            {
                                actions.toggle_loopback = true;
                            }

                            let a_lbl = if input.audio_lb_running {
                                s.btn_stop
                            } else if is_ru {
                                "Тест звука"
                            } else {
                                "Audio Test"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(a_lbl).size(12.0).color(if input.audio_lb_running {
                                            scheme.on_error_container
                                        } else {
                                            scheme.on_surface
                                        }),
                                    )
                                    .fill(if input.audio_lb_running {
                                        scheme.error_container
                                    } else {
                                        scheme.surface_container_highest
                                    })
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(half_w, 30.0)),
                                )
                                .clicked()
                            {
                                actions.toggle_audio_loopback = true;
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let scr_lbl = if input.scrcpy_lb_running {
                                s.btn_stop
                            } else {
                                s.btn_test_screen
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(scr_lbl).size(12.0).color(if input.scrcpy_lb_running {
                                            scheme.on_error_container
                                        } else {
                                            scheme.on_surface
                                        }),
                                    )
                                    .fill(if input.scrcpy_lb_running {
                                        scheme.error_container
                                    } else {
                                        scheme.surface_container_highest
                                    })
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(half_w, 30.0)),
                                )
                                .clicked()
                            {
                                actions.toggle_scrcpy_loopback = true;
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(s.btn_keyframe)
                                            .size(12.0)
                                            .color(scheme.on_surface),
                                    )
                                    .fill(scheme.surface_container_highest)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(14))
                                    .min_size(Vec2::new(half_w, 30.0)),
                                )
                                .clicked()
                            {
                                actions.request_keyframe = true;
                            }
                        });

                        ui.add_space(6.0);
                        let mut sim = input.vcam_sim_consumer;
                        if draw_m3e_switch(ui, scheme, &mut sim, s.lbl_vcam_sim, s.lbl_vcam_sim) {
                            actions.set_vcam_sim = Some(sim);
                        }
                        let mut demo = input.demo_device_active;
                        if draw_m3e_switch(
                            ui,
                            scheme,
                            &mut demo,
                            s.lbl_demo_device,
                            s.lbl_demo_device,
                        ) {
                            actions.toggle_demo_device = true;
                        }
                    });
            }
        });

    actions
}

/// Actions emitted by the Virtual Camera installation prompt modal.
#[derive(Debug, Default)]
pub struct VCamInstallModalActions {
    pub install: bool,
    pub dismiss: bool,
}

/// Draws a high-contrast Material 3 Expressive checkbox with explicit AccessKit semantics.
fn draw_m3e_checkbox(
    ui: &mut Ui,
    scheme: &M3ColorScheme,
    checked: &mut bool,
    label: &str,
    enabled: bool,
) -> bool {
    let text_w = measure_text_width(ui, label, 13.0);
    let box_size = 18.0_f32;
    let gap = 10.0_f32;
    let total_w = 2.0 + box_size + gap + text_w + 6.0;
    let total_h = 28.0_f32;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (row, resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), sense);
    let resp = if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    };
    let toggled = enabled && resp.clicked();
    if toggled {
        *checked = !*checked;
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, *checked, label));

    let painter = ui.painter();
    let box_rect = Rect::from_min_size(
        Pos2::new(row.left() + 2.0, row.center().y - box_size * 0.5),
        Vec2::splat(box_size),
    );
    let box_r = CornerRadius::same(5);

    if enabled && resp.hovered() {
        let halo_color = if *checked {
            scheme.primary
        } else {
            scheme.on_surface
        };
        painter.rect_filled(
            box_rect.expand(4.0),
            CornerRadius::same(9),
            with_alpha(halo_color, 0.10),
        );
    }

    if *checked {
        let fill = if enabled {
            scheme.primary
        } else {
            with_alpha(scheme.primary, 0.45)
        };
        let mark_color = if enabled {
            scheme.on_primary
        } else {
            with_alpha(scheme.on_primary, 0.45)
        };
        painter.rect_filled(box_rect, box_r, fill);
        let mark_stroke = Stroke::new(2.0, mark_color);
        let p1 = Pos2::new(box_rect.left() + 4.2, box_rect.center().y + 0.4);
        let p2 = Pos2::new(box_rect.left() + 7.6, box_rect.bottom() - 4.5);
        let p3 = Pos2::new(box_rect.right() - 3.8, box_rect.top() + 4.8);
        painter.line_segment([p1, p2], mark_stroke);
        painter.line_segment([p2, p3], mark_stroke);
    } else {
        let fill_alpha = if resp.hovered() && enabled {
            0.90
        } else {
            0.45
        };
        let border_color = if !enabled {
            with_alpha(scheme.outline, 0.45)
        } else if resp.hovered() {
            scheme.on_surface
        } else {
            scheme.outline
        };
        painter.rect_filled(
            box_rect,
            box_r,
            with_alpha(scheme.surface_container_highest, fill_alpha),
        );
        painter.rect_stroke(
            box_rect,
            box_r,
            Stroke::new(1.75, border_color),
            StrokeKind::Inside,
        );
    }

    let label_color = if !enabled {
        with_alpha(scheme.on_surface_variant, 0.45)
    } else if resp.hovered() {
        scheme.on_surface
    } else {
        scheme.on_surface_variant
    };
    painter.text(
        Pos2::new(box_rect.right() + gap, row.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        label_color,
    );

    toggled
}

/// Draws a centered Material 3 Expressive modal offering one-click UAC registration
/// of the Windows Virtual Camera COM DLL when it was skipped during setup.
pub fn draw_vcam_install_modal(
    ctx: &egui::Context,
    root_rect: Rect,
    m3e: &M3EState,
    installing: bool,
    dont_show_again: &mut bool,
) -> VCamInstallModalActions {
    let mut actions = VCamInstallModalActions::default();
    let scheme = &m3e.scheme;
    let s = strings(m3e.lang);

    Area::new(Id::unique("gubcam_vcam_install_scrim"))
        .order(Order::Middle)
        .fixed_pos(root_rect.min)
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(root_rect.size(), Sense::click());
            let scrim_alpha = if scheme.is_dark { 0.62 } else { 0.40 };
            ui.painter().rect_filled(
                rect,
                CornerRadius::ZERO,
                with_alpha(Color32::BLACK, scrim_alpha),
            );
            if !installing && resp.clicked() {
                actions.dismiss = true;
            }
        });

    Area::new(Id::unique("gubcam_vcam_install_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(scheme.surface_container_high)
                .stroke(Stroke::new(1.0, with_alpha(scheme.outline_variant, 0.40)))
                .corner_radius(CornerRadius::same(28))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(s.vcam_install_modal_title)
                                .size(19.0)
                                .strong()
                                .color(scheme.on_surface),
                        );
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(s.vcam_install_modal_body)
                                .size(13.0)
                                .color(scheme.on_surface_variant),
                        );
                        ui.add_space(14.0);
                        draw_m3e_checkbox(
                            ui,
                            scheme,
                            dont_show_again,
                            s.chk_dont_show_again,
                            !installing,
                        );
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let install_lbl = if installing {
                                    s.btn_installing_vcam
                                } else {
                                    s.btn_install_now
                                };
                                let install_w =
                                    (measure_text_width(ui, install_lbl, 13.0) + 32.0).max(118.0);
                                let install_r = ui.add_enabled(
                                    !installing,
                                    egui::Button::new(
                                        RichText::new(install_lbl)
                                            .size(13.0)
                                            .strong()
                                            .color(scheme.on_primary),
                                    )
                                    .fill(scheme.primary)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(18))
                                    .min_size(Vec2::new(install_w, 36.0)),
                                );
                                install_r.widget_info(|| {
                                    WidgetInfo::labeled(Role::Button, !installing, install_lbl)
                                });
                                if install_r.clicked() {
                                    actions.install = true;
                                }

                                let later_w =
                                    (measure_text_width(ui, s.btn_later, 13.0) + 28.0).max(90.0);
                                let later_r = ui.add_enabled(
                                    !installing,
                                    egui::Button::new(
                                        RichText::new(s.btn_later)
                                            .size(13.0)
                                            .color(scheme.on_surface_variant),
                                    )
                                    .fill(scheme.surface_container_highest)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(18))
                                    .min_size(Vec2::new(later_w, 36.0)),
                                );
                                later_r.widget_info(|| {
                                    WidgetInfo::labeled(Role::Button, !installing, s.btn_later)
                                });
                                if later_r.clicked() {
                                    actions.dismiss = true;
                                }
                            });
                        });
                    });
                });
        });

    actions
}
