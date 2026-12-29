//! Russian & English localization for the GubCam Windows desktop host (Russian default).

use crate::net::ConnectionState;

/// Supported UI languages (defaults to system locale, English fallback).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    Ru,
    #[default]
    En,
}

/// User language preference (`System` auto-detects Windows UI language, falling back to English).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LanguagePref {
    #[default]
    System,
    Ru,
    En,
}

impl LanguagePref {
    pub fn resolve(self) -> Language {
        match self {
            Self::System => detect_system_language(),
            Self::Ru => Language::Ru,
            Self::En => Language::En,
        }
    }
}

/// Detects Windows UI language via `GetUserDefaultUILanguage()`, falling back to English.
pub fn detect_system_language() -> Language {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        let primary = lang_id & 0x03FF;
        if primary == 0x19 {
            return Language::Ru;
        }
    }
    Language::En
}

impl Language {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ru => "Русский",
            Self::En => "English",
        }
    }

    #[allow(dead_code)]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Ru => "RU",
            Self::En => "EN",
        }
    }

    #[allow(dead_code)]
    pub const fn toggle(self) -> Self {
        match self {
            Self::Ru => Self::En,
            Self::En => Self::Ru,
        }
    }
}

/// Complete localized UI string table for GubCam Windows.
#[derive(Debug, Clone, Copy)]
pub struct Strings {
    // Top bar
    pub app_name: &'static str,
    pub status_listening: &'static str,
    pub status_streaming: &'static str,
    pub status_connected: &'static str,
    pub status_connecting: &'static str,
    pub status_disconnected: &'static str,
    pub status_error: &'static str,
    pub mode_camera: &'static str,
    pub mode_audio: &'static str,
    pub mode_screen: &'static str,
    pub btn_connect: &'static str,
    pub btn_disconnect: &'static str,
    pub tip_disconnect: &'static str,
    pub lang_system: &'static str,
    pub screen_a11y_hint: &'static str,
    pub btn_settings: &'static str,
    pub a11y_emblem: &'static str,
    pub a11y_minimize: &'static str,
    pub a11y_maximize: &'static str,
    pub a11y_restore: &'static str,
    pub a11y_close: &'static str,

    // Empty state
    pub empty_title: &'static str,
    pub empty_subtitle: &'static str,
    pub empty_show_qr: &'static str,
    pub empty_connect_usb: &'static str,
    pub switching_camera: &'static str,
    pub switching_audio: &'static str,
    pub switching_screen: &'static str,
    pub preview_live_a11y: &'static str,

    // Floating dock
    pub dock_mic: &'static str,
    pub dock_mic_muted: &'static str,
    #[allow(dead_code)]
    pub dock_vcam: &'static str,
    pub dock_privacy: &'static str,
    pub dock_privacy_on: &'static str,
    pub dock_rotate: &'static str,
    pub lbl_aspect_ratio: &'static str,
    pub aspect_orig: &'static str,
    pub dock_clean_feed: &'static str,
    pub dock_pin: &'static str,
    pub dock_unpin: &'static str,
    pub tip_pin_bar: &'static str,
    pub bitrate_auto: &'static str,
    pub dock_settings: &'static str,
    pub dock_back: &'static str,
    pub dock_home: &'static str,
    pub dock_recents: &'static str,
    pub dock_screen_off: &'static str,
    pub dock_record: &'static str,
    pub dock_stop: &'static str,
    pub dock_shot: &'static str,

    // Toasts
    pub toast_shot_saved: &'static str,
    pub toast_rec_saved: &'static str,
    pub toast_rec_started: &'static str,
    pub toast_rec_empty: &'static str,
    pub toast_rec_audio_only: &'static str,
    pub toast_rec_error: &'static str,
    pub toast_thermal_guard: &'static str,

    // Audio Studio
    pub audio_mic_title: &'static str,
    pub audio_mute_btn: &'static str,
    pub audio_unmute_btn: &'static str,
    pub audio_mic_muted_badge: &'static str,
    pub audio_shortcut_hint: &'static str,
    pub audio_ms_unit: &'static str,
    pub audio_processing_title: &'static str,
    pub audio_rnnoise: &'static str,
    pub audio_noise_gate: &'static str,
    pub audio_limiter: &'static str,
    pub audio_self_monitor: &'static str,
    pub lbl_screen_audio_speakers: &'static str,
    pub tip_screen_audio_speakers: &'static str,
    pub sec_audio_mic: &'static str,
    pub audio_gain: &'static str,
    pub audio_db_unit: &'static str,
    pub audio_vad_threshold: &'static str,
    pub audio_output_codec_title: &'static str,
    pub audio_output_device: &'static str,
    pub audio_output_auto: &'static str,
    pub audio_output_offline: &'static str,
    pub audio_default_suffix: &'static str,
    pub audio_refresh: &'static str,
    pub audio_codec_opus: &'static str,
    pub audio_codec_pcm: &'static str,
    pub vad_silence: &'static str,
    pub vad_voice: &'static str,
    pub vu_clip: &'static str,
    pub endpoint_virtual_cable: &'static str,
    pub endpoint_speakers: &'static str,
    pub tip_vac_install: &'static str,

    // Settings Drawer
    pub settings_title: &'static str,
    pub sec_interface: &'static str,
    pub lbl_language: &'static str,
    pub lbl_theme: &'static str,
    pub theme_system: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub lbl_smooth_anim: &'static str,
    pub lbl_close_to_tray: &'static str,
    pub tip_smooth_anim: &'static str,
    pub tip_close_to_tray: &'static str,
    pub sec_video_recording: &'static str,
    pub sec_video_note: &'static str,
    pub lbl_resolution: &'static str,
    pub lbl_fps: &'static str,
    pub lbl_bitrate: &'static str,
    #[allow(dead_code)]
    pub lbl_codec: &'static str,
    pub lbl_stream_codec: &'static str,
    pub lbl_recording_codec: &'static str,
    pub rec_codec_same_as_stream: &'static str,
    pub lbl_captures_dir: &'static str,
    pub btn_choose_folder: &'static str,
    pub btn_open_folder: &'static str,
    pub btn_reset_folder: &'static str,
    pub tip_format: &'static str,
    pub tip_captures_dir: &'static str,
    pub sub_vcam_scope: &'static str,
    pub sub_cf_scope: &'static str,
    pub tip_cf_obs_wgc: &'static str,
    pub sub_phone_cam_scope: &'static str,
    pub sub_color_scope: &'static str,
    pub tip_vcam: &'static str,
    pub tip_vcam_win11_only: &'static str,
    pub tip_vcam_not_registered: &'static str,
    pub tip_vcam_freeze: &'static str,
    pub tip_vcam_privacy: &'static str,
    pub tip_cf_ontop: &'static str,
    pub tip_cf_input: &'static str,
    pub tip_torch: &'static str,
    pub tip_mirror_x: &'static str,
    pub tip_mirror_y: &'static str,
    pub tip_hud: &'static str,
    pub tip_thermal_guard: &'static str,
    pub toast_dev_on: &'static str,
    pub toast_dev_off: &'static str,
    pub sec_camera_capture: &'static str,
    pub lbl_vcam: &'static str,
    pub lbl_vcam_freeze: &'static str,
    pub lbl_vcam_privacy: &'static str,
    pub lbl_cf_ontop: &'static str,
    pub lbl_cf_accept_input: &'static str,
    pub lbl_window_size: &'static str,
    pub btn_open_capture_window: &'static str,
    pub btn_close_capture_window: &'static str,
    pub sec_camera_color: &'static str,
    pub lbl_lens: &'static str,
    pub lens_back: &'static str,
    pub lens_front: &'static str,
    pub lens_wide: &'static str,
    pub lens_tele: &'static str,
    pub lbl_torch: &'static str,
    pub lbl_zoom: &'static str,
    pub lbl_rotation: &'static str,
    pub lbl_mirror_x: &'static str,
    pub lbl_mirror_y: &'static str,
    pub lbl_ev: &'static str,
    pub lbl_wb: &'static str,
    pub wb_auto: &'static str,
    pub wb_daylight: &'static str,
    pub wb_tungsten: &'static str,
    pub wb_shade: &'static str,
    pub lbl_brightness: &'static str,
    pub lbl_contrast: &'static str,
    pub lbl_saturation: &'static str,
    pub lbl_temperature: &'static str,
    pub lbl_sharpness: &'static str,
    pub btn_reset_color: &'static str,
    pub lbl_lut_filter: &'static str,
    pub lbl_lut_strength: &'static str,
    pub sec_telemetry: &'static str,
    pub lbl_hud_telemetry: &'static str,
    pub lbl_thermal_guard: &'static str,
    pub thermal_normal: &'static str,
    pub thermal_moderate: &'static str,
    pub thermal_severe: &'static str,
    pub sec_hotkeys: &'static str,
    pub sec_logs: &'static str,
    pub btn_open_log: &'static str,
    pub btn_copy_log: &'static str,
    pub toast_log_copied: &'static str,
    pub vcam_install_modal_title: &'static str,
    pub vcam_install_modal_body: &'static str,
    pub chk_dont_show_again: &'static str,
    pub btn_install_vcam: &'static str,
    pub btn_uninstall_vcam: &'static str,
    pub btn_install_now: &'static str,
    pub btn_installing_vcam: &'static str,
    pub btn_uninstalling_vcam: &'static str,
    pub btn_later: &'static str,
    pub toast_vcam_installed: &'static str,
    pub toast_vcam_install_cancelled: &'static str,
    pub toast_vcam_install_failed: &'static str,
    pub toast_vcam_uninstalled: &'static str,
    pub toast_vcam_uninstall_cancelled: &'static str,
    pub toast_vcam_uninstall_failed: &'static str,
    pub hk_mute: &'static str,
    pub hk_freeze: &'static str,
    pub hk_clean_feed: &'static str,
    pub hk_record: &'static str,
    pub hk_shot: &'static str,
    pub hk_torch: &'static str,
    pub hk_modes: &'static str,
    pub lbl_demo_device: &'static str,
    pub sec_screen_control: &'static str,
    pub lbl_wifi_adb: &'static str,
    pub btn_adb_connect: &'static str,
    pub lbl_stay_awake: &'static str,
    pub lbl_screen_off: &'static str,
    pub btn_clipboard: &'static str,
    pub lbl_text_input: &'static str,
    pub hint_text_input: &'static str,
    pub btn_send: &'static str,
    pub btn_power: &'static str,
    pub btn_vol_down: &'static str,
    pub btn_vol_up: &'static str,
    pub btn_notifications: &'static str,
    pub btn_rotate: &'static str,
    pub sec_diagnostics: &'static str,
    pub btn_test_camera: &'static str,
    pub btn_test_audio: &'static str,
    pub btn_test_screen: &'static str,
    pub btn_stop: &'static str,
    pub lbl_vcam_sim: &'static str,
    pub btn_keyframe: &'static str,
    pub diag_yes: &'static str,
    pub diag_no: &'static str,
    pub diag_gpu: &'static str,
    pub diag_decoder: &'static str,
    pub diag_frames: &'static str,
    pub diag_port: &'static str,
    pub diag_mf: &'static str,
    pub diag_com: &'static str,
    pub diag_vcam_consumers: &'static str,
    pub diag_vcam_frames: &'static str,
    pub diag_input_events: &'static str,
    pub diag_latency: &'static str,
    pub diag_buffered: &'static str,
    pub diag_underruns: &'static str,

    // Connect / QR Modal
    pub qr_title: &'static str,
    pub qr_subtitle: &'static str,
    pub qr_copy: &'static str,
    pub qr_copied: &'static str,
    pub qr_refresh: &'static str,
    pub qr_usb_adb: &'static str,
    pub qr_close: &'static str,

    // USB guidance, disconnect countdown, auto audio codec & video codec selector
    pub usb_err_no_device: &'static str,
    pub usb_err_unauthorized: &'static str,
    pub usb_err_offline: &'static str,
    pub conn_lost_title: &'static str,
    pub conn_lost_countdown_fmt: &'static str,
    pub btn_disconnect_now: &'static str,
    pub audio_codec_auto_pcm: &'static str,
    pub audio_codec_auto_opus: &'static str,
    pub tip_video_codec: &'static str,
    pub tip_hevc_unavailable: &'static str,
}

impl Strings {
    /// Returns the localized human-readable label for a connection state.
    pub const fn conn_status(&self, state: ConnectionState) -> &'static str {
        match state {
            ConnectionState::Listening => self.status_listening,
            ConnectionState::Streaming => self.status_streaming,
            ConnectionState::Connected => self.status_connected,
            ConnectionState::Connecting => self.status_connecting,
            ConnectionState::Disconnected => self.status_disconnected,
            ConnectionState::Error => self.status_error,
        }
    }
}

pub static RU: Strings = Strings {
    app_name: "GubCam",
    status_listening: "Ожидание",
    status_streaming: "В эфире",
    status_connected: "Подключено",
    status_connecting: "Подключение…",
    status_disconnected: "Отключено",
    status_error: "Ошибка",
    mode_camera: "Камера",
    mode_audio: "Звук",
    mode_screen: "Экран",
    btn_connect: "Подключить",
    btn_disconnect: "Отключить",
    tip_disconnect: "Отключить текущее устройство",
    lang_system: "Система",
    screen_a11y_hint: "Для управления по Wi-Fi включите GubCam в Спец. возможностях Android (или подключите по USB ADB)",
    btn_settings: "Настройки",
    a11y_emblem: "Эмблема GubCam",
    a11y_minimize: "Свернуть",
    a11y_maximize: "Развернуть",
    a11y_restore: "Восстановить",
    a11y_close: "Закрыть",

    empty_title: "Подключите смартфон",
    empty_subtitle: "Отсканируйте QR-код в GubCam на Android или подключите кабель USB",
    empty_show_qr: "Показать QR-код",
    empty_connect_usb: "Подключить по USB",
    switching_camera: "Запуск камеры…",
    switching_audio: "Подключение микрофона…",
    switching_screen: "Подключение экрана…",
    preview_live_a11y: "Видеопоток",

    dock_mic: "Микрофон",
    dock_mic_muted: "Микр. выкл",
    dock_vcam: "Вирт. камера",
    dock_privacy: "Приватность",
    dock_privacy_on: "Камера скрыта",
    dock_rotate: "Поворот",
    lbl_aspect_ratio: "Соотношение сторон",
    aspect_orig: "Авто",
    dock_clean_feed: "Окно захвата",
    dock_pin: "Закрепить",
    dock_unpin: "Открепить",
    tip_pin_bar: "Не скрывать эту панель автоматически при бездействии мыши",
    bitrate_auto: "Авто",
    dock_settings: "Настройки",
    dock_back: "Назад",
    dock_home: "Домой",
    dock_recents: "Недавние",
    dock_screen_off: "Экран выкл",
    dock_record: "Запись",
    dock_stop: "Стоп",
    dock_shot: "Снимок",

    toast_shot_saved: "Снимок сохранён",
    toast_rec_saved: "Запись сохранена",
    toast_rec_started: "Запись начата",
    toast_rec_empty: "Запись отменена: не получен видеокадр",
    toast_rec_audio_only: "Запись видео недоступна в режиме «Только звук»",
    toast_rec_error: "Ошибка записи",
    toast_thermal_guard: "Перегрев: защита активна",

    audio_mic_title: "Микрофон",
    audio_mute_btn: "Выключить микрофон",
    audio_unmute_btn: "Включить микрофон",
    audio_mic_muted_badge: "Микрофон выкл",
    audio_shortcut_hint: "Подсказка: Ctrl+M",
    audio_ms_unit: "мс",
    audio_processing_title: "Обработка звука",
    audio_rnnoise: "Шумоподавление",
    audio_noise_gate: "Гейт тишины",
    audio_limiter: "Лимитер",
    audio_self_monitor: "Самопрослушивание",
    lbl_screen_audio_speakers: "Звук экрана → динамики ПК",
    tip_screen_audio_speakers: "В режиме «Экран» системный звук телефона выводится в динамики/наушники ПК в обход шумоподавления микрофона",
    sec_audio_mic: "Аудио и микрофон",
    audio_gain: "Усиление",
    audio_db_unit: "дБ",
    audio_vad_threshold: "Порог речи (VAD)",
    audio_output_codec_title: "Вывод и кодек",
    audio_output_device: "Устройство вывода",
    audio_output_auto: "Авто (приоритет виртуального кабеля)",
    audio_output_offline: "Устройство недоступно",
    audio_default_suffix: "(По умолчанию)",
    audio_refresh: "Обновить",
    audio_codec_opus: "Opus 10 мс",
    audio_codec_pcm: "PCM 48 кГц",
    vad_silence: "Тишина",
    vad_voice: "Речь",
    vu_clip: "ПЕРЕГРУЗ",
    endpoint_virtual_cable: "Вирт. кабель",
    endpoint_speakers: "Динамики",
    tip_vac_install: "Для виртуального микрофона в Discord/OBS установите VB-Cable или Virtual Audio Cable (VAC).",

    settings_title: "Настройки",
    sec_interface: "Интерфейс",
    lbl_language: "Язык",
    lbl_theme: "Тема",
    theme_system: "Система",
    theme_dark: "Тёмная",
    theme_light: "Светлая",
    lbl_smooth_anim: "Плавные анимации",
    lbl_close_to_tray: "Сворачивать в трей при закрытии",
    tip_smooth_anim: "Пружинная физика переходов Material 3 Expressive (выключите для экономии ресурсов)",
    tip_close_to_tray: "Кнопка × и Alt+F4 скроют окно в системный трей вместо выхода",
    sec_video_recording: "Запись (.mkv) и снимки",
    sec_video_note: "Ремукс без перекодирования: сохраняет поток трансляции либо выбранный кодек записи",
    lbl_resolution: "Разрешение",
    lbl_fps: "Частота кадров",
    lbl_bitrate: "Битрейт",
    lbl_codec: "Кодек",
    lbl_stream_codec: "Кодек трансляции",
    lbl_recording_codec: "Кодек записи (.mkv)",
    rec_codec_same_as_stream: "Как в трансляции (remux)",
    lbl_captures_dir: "Папка записей и снимков",
    btn_choose_folder: "Выбрать…",
    btn_open_folder: "Открыть",
    btn_reset_folder: "Сбросить",
    tip_format: "Применяется к трансляции с камеры смартфона и к записываемому .mkv файлу",
    tip_captures_dir: "Куда сохраняются скриншоты .png и записи .mkv на ПК",
    sub_vcam_scope: "Для Discord / Telegram / Zoom / OBS",
    sub_cf_scope: "Отдельное чистое окно захвата (OBS)",
    tip_cf_obs_wgc: "Для OBS выберите метод захвата: Windows 10/11 (WGC)",
    sub_phone_cam_scope: "Управление камерой смартфона",
    sub_color_scope: "Обработка на видеокарте ПК (GPU)",
    tip_vcam: "Отправляет видеопоток в системную виртуальную камеру Windows (MFCreateVirtualCamera)",
    tip_vcam_win11_only: "Виртуальная камера Media Foundation требует Windows 11. На Windows 10 используйте «Окно захвата».",
    tip_vcam_not_registered: "Виртуальная камера не установлена в системе.",
    tip_vcam_freeze: "Замораживает последний кадр на выходе без отключения камеры",
    tip_vcam_privacy: "Показывает заглушку приватности вместо живого видео",
    tip_cf_ontop: "Держит окно захвата поверх остальных окон",
    tip_cf_input: "Позволяет управлять экраном смартфона кликами внутри окна захвата",
    tip_torch: "Включает вспышку смартфона в режиме фонарика (если есть)",
    tip_mirror_x: "Зеркально отражает картинку по горизонтали",
    tip_mirror_y: "Зеркально отражает картинку по вертикали",
    tip_hud: "Показывает строку FPS, RTT, заряда и температуры поверх превью",
    tip_thermal_guard: "Автоматически снижает нагрузку и гасит фонарик при перегреве смартфона",
    toast_dev_on: "Режим диагностики включён",
    toast_dev_off: "Режим диагностики скрыт",
    sec_camera_capture: "Виртуальная камера и окно захвата",
    lbl_vcam: "Виртуальная камера",
    lbl_vcam_freeze: "Заморозка кадра",
    lbl_vcam_privacy: "Заглушка приватности",
    lbl_cf_ontop: "Поверх всех окон",
    lbl_cf_accept_input: "Принимать ввод (Экран)",
    lbl_window_size: "Размер окна",
    btn_open_capture_window: "Открыть окно захвата",
    btn_close_capture_window: "Закрыть окно захвата",
    sec_camera_color: "Камера и трансляция",
    lbl_lens: "Объектив",
    lens_back: "Основная",
    lens_front: "Фронт",
    lens_wide: "Ширик",
    lens_tele: "Теле",
    lbl_torch: "Фонарик",
    lbl_zoom: "Зум",
    lbl_rotation: "Поворот",
    lbl_mirror_x: "Зеркало X",
    lbl_mirror_y: "Зеркало Y",
    lbl_ev: "Экспозиция (EV)",
    lbl_wb: "Баланс белого",
    wb_auto: "Авто",
    wb_daylight: "День",
    wb_tungsten: "Лампа",
    wb_shade: "Тень",
    lbl_brightness: "Яркость",
    lbl_contrast: "Контраст",
    lbl_saturation: "Насыщенность",
    lbl_temperature: "Температура",
    lbl_sharpness: "Резкость",
    btn_reset_color: "Сбросить цвет",
    lbl_lut_filter: "3D LUT фильтр",
    lbl_lut_strength: "Интенсивность LUT",
    sec_telemetry: "Телеметрия и защита",
    lbl_hud_telemetry: "Телеметрия на экране (HUD)",
    lbl_thermal_guard: "Защита от перегрева (авто)",
    thermal_normal: "Норма",
    thermal_moderate: "Средний",
    thermal_severe: "Высокий",
    sec_hotkeys: "Горячие клавиши",
    sec_logs: "Логи и диагностика",
    btn_open_log: "Открыть лог",
    btn_copy_log: "Скопировать лог",
    toast_log_copied: "Лог скопирован в буфер обмена",
    vcam_install_modal_title: "Установить виртуальную камеру?",
    vcam_install_modal_body: "Виртуальная камера Windows не установлена. Без неё GubCam не появится в списке камер Discord, OBS, Telegram и Zoom. Для регистрации потребуется подтверждение администратора (UAC).",
    chk_dont_show_again: "Не показывать снова",
    btn_install_vcam: "Установить виртуальную камеру",
    btn_uninstall_vcam: "Удалить виртуальную камеру",
    btn_install_now: "Установить",
    btn_installing_vcam: "Установка…",
    btn_uninstalling_vcam: "Удаление…",
    btn_later: "Позже",
    toast_vcam_installed: "Виртуальная камера установлена и включена",
    toast_vcam_install_cancelled: "Установка виртуальной камеры отменена",
    toast_vcam_install_failed: "Не удалось установить виртуальную камеру",
    toast_vcam_uninstalled: "Виртуальная камера удалена",
    toast_vcam_uninstall_cancelled: "Удаление виртуальной камеры отменено",
    toast_vcam_uninstall_failed: "Не удалось удалить виртуальную камеру",
    hk_mute: "Микрофон вкл/выкл",
    hk_freeze: "Заморозка / Приватность",
    hk_clean_feed: "Окно захвата",
    hk_record: "Запись старт/стоп",
    hk_shot: "Снимок",
    hk_torch: "Фонарик",
    hk_modes: "Режим (Кам / Звук / Экр)",
    lbl_demo_device: "2-е тест-устройство",
    sec_screen_control: "Управление экраном",
    lbl_wifi_adb: "Wi-Fi ADB (ip:5555)",
    btn_adb_connect: "Подключить",
    lbl_stay_awake: "Не гасить экран",
    lbl_screen_off: "Экран выкл",
    btn_clipboard: "Буфер обмена",
    lbl_text_input: "Ввод текста (UTF-8)",
    hint_text_input: "Введите текст…",
    btn_send: "Отправить",
    btn_power: "Питание",
    btn_vol_down: "Гр. -",
    btn_vol_up: "Гр. +",
    btn_notifications: "Шторка",
    btn_rotate: "Поворот",
    sec_diagnostics: "Диагностика и тест",
    btn_test_camera: "Тест камеры",
    btn_test_audio: "Тест звука",
    btn_test_screen: "Тест экрана",
    btn_stop: "Стоп",
    lbl_vcam_sim: "Симуляция потребителя VCam",
    btn_keyframe: "Ключевой кадр",
    diag_yes: "Да",
    diag_no: "Нет",
    diag_gpu: "GPU",
    diag_decoder: "Декодер",
    diag_frames: "Кадры",
    diag_port: "Порт",
    diag_mf: "MF",
    diag_com: "COM",
    diag_vcam_consumers: "Потребители VCam",
    diag_vcam_frames: "Кадры VCam",
    diag_input_events: "События ввода",
    diag_latency: "Задержка",
    diag_buffered: "Буфер",
    diag_underruns: "Пропуски",

    qr_title: "Подключить смартфон",
    qr_subtitle: "Наведите камеру в приложении GubCam на Android",
    qr_copy: "Копировать ссылку",
    qr_copied: "Скопировано",
    qr_refresh: "Обновить",
    qr_usb_adb: "Подключить по USB (ADB)",
    qr_close: "Закрыть",

    usb_err_no_device: "Телефон не найден по USB. Подключите кабель, выберите режим «Передача файлов» и включите «Отладку по USB» в меню разработчика на смартфоне.",
    usb_err_unauthorized: "Подтвердите отладку по USB на экране смартфона (нажмите «Разрешить»).",
    usb_err_offline: "Устройство USB не отвечает (offline). Переподключите кабель.",
    conn_lost_title: "Потеряна связь со смартфоном",
    conn_lost_countdown_fmt: "Отключение через {} с…",
    btn_disconnect_now: "Отключить сейчас",
    audio_codec_auto_pcm: "Кодек: Авто (PCM 48 кГц · USB)",
    audio_codec_auto_opus: "Кодек: Авто (Opus 10 мс · Wi-Fi)",
    tip_video_codec: "H.264 — максимальная совместимость; H.265 (HEVC) — чётче при том же битрейте через аппаратный декодер D3D11VA",
    tip_hevc_unavailable: "H.265 (HEVC) недоступен на текущем ПК или смартфоне",
};

pub static EN: Strings = Strings {
    app_name: "GubCam",
    status_listening: "Standby",
    status_streaming: "Live",
    status_connected: "Connected",
    status_connecting: "Connecting…",
    status_disconnected: "Disconnected",
    status_error: "Error",
    mode_camera: "Camera",
    mode_audio: "Audio",
    mode_screen: "Screen",
    btn_connect: "Connect",
    btn_disconnect: "Disconnect",
    tip_disconnect: "Disconnect current device",
    lang_system: "System",
    screen_a11y_hint: "For Wi-Fi control enable GubCam in Android Accessibility Settings (or connect via USB ADB)",
    btn_settings: "Settings",
    a11y_emblem: "GubCam Emblem",
    a11y_minimize: "Minimize",
    a11y_maximize: "Maximize",
    a11y_restore: "Restore",
    a11y_close: "Close",

    empty_title: "Connect your phone",
    empty_subtitle: "Scan the QR code in GubCam on Android or connect a USB cable",
    empty_show_qr: "Show QR Code",
    empty_connect_usb: "Connect via USB",
    switching_camera: "Starting camera…",
    switching_audio: "Connecting microphone…",
    switching_screen: "Connecting screen…",
    preview_live_a11y: "Live video preview",

    dock_mic: "Mic",
    dock_mic_muted: "Mic muted",
    dock_vcam: "Virtual Cam",
    dock_privacy: "Privacy",
    dock_privacy_on: "Hidden",
    dock_rotate: "Rotate",
    lbl_aspect_ratio: "Aspect ratio",
    aspect_orig: "Auto",
    dock_clean_feed: "Capture Window",
    dock_pin: "Pin",
    dock_unpin: "Unpin",
    tip_pin_bar: "Keep this floating bar visible instead of auto-hiding",
    bitrate_auto: "Auto",
    dock_settings: "Settings",
    dock_back: "Back",
    dock_home: "Home",
    dock_recents: "Recents",
    dock_screen_off: "Screen off",
    dock_record: "Record",
    dock_stop: "Stop",
    dock_shot: "Shot",

    toast_shot_saved: "Screenshot saved",
    toast_rec_saved: "Recording saved",
    toast_rec_started: "Recording started",
    toast_rec_empty: "Recording discarded: no video frame received",
    toast_rec_audio_only: "Video recording is unavailable in Audio-only mode",
    toast_rec_error: "Recording error",
    toast_thermal_guard: "Thermal guard active",

    audio_mic_title: "Microphone",
    audio_mute_btn: "Mute microphone",
    audio_unmute_btn: "Unmute microphone",
    audio_mic_muted_badge: "Mic muted",
    audio_shortcut_hint: "Shortcut: Ctrl+M",
    audio_ms_unit: "ms",
    audio_processing_title: "Audio processing",
    audio_rnnoise: "Noise suppression",
    audio_noise_gate: "Noise gate",
    audio_limiter: "Limiter",
    audio_self_monitor: "Self-monitoring",
    lbl_screen_audio_speakers: "Screen audio → PC speakers",
    tip_screen_audio_speakers: "In Screen mode, routes phone system audio directly to PC speakers/headphones, bypassing microphone voice DSP",
    sec_audio_mic: "Audio & Microphone",
    audio_gain: "Gain",
    audio_db_unit: "dB",
    audio_vad_threshold: "Voice threshold (VAD)",
    audio_output_codec_title: "Output & codec",
    audio_output_device: "Output device",
    audio_output_auto: "Auto (Virtual Cable priority)",
    audio_output_offline: "Selected device (offline)",
    audio_default_suffix: "(Default)",
    audio_refresh: "Refresh",
    audio_codec_opus: "Opus 10 ms",
    audio_codec_pcm: "PCM 48 kHz",
    vad_silence: "Silence",
    vad_voice: "Voice",
    vu_clip: "CLIP",
    endpoint_virtual_cable: "Virtual Cable",
    endpoint_speakers: "Speakers",
    tip_vac_install: "For a virtual microphone in Discord/OBS, install VB-Cable or Virtual Audio Cable (VAC).",

    settings_title: "Settings",
    sec_interface: "Interface",
    lbl_language: "Language",
    lbl_theme: "Theme",
    theme_system: "System",
    theme_dark: "Dark",
    theme_light: "Light",
    lbl_smooth_anim: "Smooth animations",
    lbl_close_to_tray: "Minimize to tray on close",
    tip_smooth_anim: "Spring physics transitions for Material 3 Expressive UI",
    tip_close_to_tray: "Close button (×) and Alt+F4 hide to tray instead of quitting",
    sec_video_recording: "Recording (.mkv) & Captures",
    sec_video_note: "Zero-reencode remux: saves the active stream or switches to the chosen recording codec",
    lbl_resolution: "Resolution",
    lbl_fps: "Frame rate",
    lbl_bitrate: "Bitrate",
    lbl_codec: "Codec",
    lbl_stream_codec: "Stream codec",
    lbl_recording_codec: "Recording codec (.mkv)",
    rec_codec_same_as_stream: "Same as stream (remux)",
    lbl_captures_dir: "Captures folder",
    btn_choose_folder: "Browse…",
    btn_open_folder: "Open",
    btn_reset_folder: "Reset",
    tip_format: "Applies to the live phone camera stream and recorded .mkv files",
    tip_captures_dir: "Destination folder for .png screenshots and .mkv recordings",
    sub_vcam_scope: "For Discord / Telegram / Zoom / OBS",
    sub_cf_scope: "Standalone clean capture window (OBS)",
    tip_cf_obs_wgc: "For OBS Window Capture, choose: Windows 10/11 (WGC)",
    sub_phone_cam_scope: "Phone camera controls",
    sub_color_scope: "PC GPU color grading & LUT",
    tip_vcam: "Publishes the video stream to Windows Virtual Camera (MFCreateVirtualCamera)",
    tip_vcam_win11_only: "Media Foundation Virtual Camera requires Windows 11. On Windows 10, use Clean Feed instead.",
    tip_vcam_not_registered: "Virtual camera is not installed on this system.",
    tip_vcam_freeze: "Freezes the last output frame without disconnecting the camera",
    tip_vcam_privacy: "Replaces live video with a privacy shield card",
    tip_cf_ontop: "Keeps the capture window above other windows",
    tip_cf_input: "Forwards mouse and keyboard input from the capture window to the phone",
    tip_torch: "Toggles the phone rear flashlight (when supported)",
    tip_mirror_x: "Flips the video horizontally",
    tip_mirror_y: "Flips the video vertically",
    tip_hud: "Shows FPS, RTT, battery, and temperature overlay on preview",
    tip_thermal_guard: "Automatically throttles and disables torch when phone overheats",
    toast_dev_on: "Diagnostics panel unlocked",
    toast_dev_off: "Diagnostics panel hidden",
    sec_camera_capture: "Virtual camera & capture window",
    lbl_vcam: "Virtual camera",
    lbl_vcam_freeze: "Freeze frame",
    lbl_vcam_privacy: "Privacy shield",
    lbl_cf_ontop: "Always on top",
    lbl_cf_accept_input: "Accept input (Screen)",
    lbl_window_size: "Window size",
    btn_open_capture_window: "Open capture window",
    btn_close_capture_window: "Close capture window",
    sec_camera_color: "Camera & Stream",
    lbl_lens: "Lens",
    lens_back: "Main",
    lens_front: "Front",
    lens_wide: "Wide",
    lens_tele: "Tele",
    lbl_torch: "Torch",
    lbl_zoom: "Zoom",
    lbl_rotation: "Rotation",
    lbl_mirror_x: "Mirror X",
    lbl_mirror_y: "Mirror Y",
    lbl_ev: "Exposure (EV)",
    lbl_wb: "White balance",
    wb_auto: "Auto",
    wb_daylight: "Day",
    wb_tungsten: "Lamp",
    wb_shade: "Shade",
    lbl_brightness: "Brightness",
    lbl_contrast: "Contrast",
    lbl_saturation: "Saturation",
    lbl_temperature: "Temperature",
    lbl_sharpness: "Sharpness",
    btn_reset_color: "Reset color",
    lbl_lut_filter: "3D LUT filter",
    lbl_lut_strength: "LUT strength",
    sec_telemetry: "Telemetry & Protection",
    lbl_hud_telemetry: "On-screen telemetry (HUD)",
    lbl_thermal_guard: "Thermal guard (auto)",
    thermal_normal: "Normal",
    thermal_moderate: "Moderate",
    thermal_severe: "High",
    sec_hotkeys: "Global Hotkeys",
    sec_logs: "Logs & diagnostics",
    btn_open_log: "Open log",
    btn_copy_log: "Copy log",
    toast_log_copied: "Log copied to clipboard",
    vcam_install_modal_title: "Install Virtual Camera?",
    vcam_install_modal_body: "The Windows Virtual Camera component is not installed. Without it, GubCam will not appear as a camera in Discord, OBS, Telegram, or Zoom. Registration requires Administrator approval (UAC).",
    chk_dont_show_again: "Don't show again",
    btn_install_vcam: "Install Virtual Camera",
    btn_uninstall_vcam: "Uninstall Virtual Camera",
    btn_install_now: "Install",
    btn_installing_vcam: "Installing…",
    btn_uninstalling_vcam: "Uninstalling…",
    btn_later: "Not now",
    toast_vcam_installed: "Virtual camera installed and enabled",
    toast_vcam_install_cancelled: "Virtual camera installation cancelled",
    toast_vcam_install_failed: "Failed to install virtual camera",
    toast_vcam_uninstalled: "Virtual camera uninstalled",
    toast_vcam_uninstall_cancelled: "Virtual camera uninstall cancelled",
    toast_vcam_uninstall_failed: "Failed to uninstall virtual camera",
    hk_mute: "Mute / Unmute",
    hk_freeze: "Freeze / Privacy",
    hk_clean_feed: "Capture Window",
    hk_record: "Record toggle",
    hk_shot: "Screenshot",
    hk_torch: "Torch",
    hk_modes: "Mode (Cam / Aud / Scr)",
    lbl_demo_device: "2nd test device",
    sec_screen_control: "Screen control",
    lbl_wifi_adb: "Wi-Fi ADB (ip:5555)",
    btn_adb_connect: "Connect",
    lbl_stay_awake: "Stay awake",
    lbl_screen_off: "Screen off",
    btn_clipboard: "Clipboard",
    lbl_text_input: "Text input (UTF-8)",
    hint_text_input: "Type text…",
    btn_send: "Send",
    btn_power: "Power",
    btn_vol_down: "Vol -",
    btn_vol_up: "Vol +",
    btn_notifications: "Shade",
    btn_rotate: "Rotate",
    sec_diagnostics: "Diagnostics & self-test",
    btn_test_camera: "Test camera",
    btn_test_audio: "Test audio",
    btn_test_screen: "Test screen",
    btn_stop: "Stop",
    lbl_vcam_sim: "Simulate VCam consumer",
    btn_keyframe: "Keyframe",
    diag_yes: "Yes",
    diag_no: "No",
    diag_gpu: "GPU",
    diag_decoder: "Decoder",
    diag_frames: "Frames",
    diag_port: "Port",
    diag_mf: "MF",
    diag_com: "COM",
    diag_vcam_consumers: "VCam Consumers",
    diag_vcam_frames: "VCam Frames",
    diag_input_events: "Input Events",
    diag_latency: "Latency",
    diag_buffered: "Buffered",
    diag_underruns: "Underruns",

    qr_title: "Connect your phone",
    qr_subtitle: "Point the camera in the GubCam Android app",
    qr_copy: "Copy link",
    qr_copied: "Copied",
    qr_refresh: "Refresh",
    qr_usb_adb: "Connect via USB (ADB)",
    qr_close: "Close",

    usb_err_no_device: "No phone detected over USB. Plug in the cable, choose File Transfer mode, and enable USB Debugging in Developer Options on your phone.",
    usb_err_unauthorized: "Please allow USB Debugging on your phone screen to continue.",
    usb_err_offline: "USB device is offline. Please unplug and reconnect the cable.",
    conn_lost_title: "Connection to phone lost",
    conn_lost_countdown_fmt: "Disconnecting in {} s…",
    btn_disconnect_now: "Disconnect now",
    audio_codec_auto_pcm: "Codec: Auto (PCM 48 kHz · USB)",
    audio_codec_auto_opus: "Codec: Auto (Opus 10 ms · Wi-Fi)",
    tip_video_codec: "H.264 for max compatibility; H.265 (HEVC) for sharper quality at the same bitrate via hardware D3D11VA",
    tip_hevc_unavailable: "H.265 (HEVC) is unavailable on this PC or phone",
};

/// Returns the static localized string table for `lang`.
#[inline]
pub const fn strings(lang: Language) -> &'static Strings {
    match lang {
        Language::Ru => &RU,
        Language::En => &EN,
    }
}

/// Localizes runtime status/error detail messages originating from networking / ADB layers.
pub fn localize_detail(lang: Language, raw: &str) -> String {
    if lang == Language::En || raw.is_empty() {
        return raw.to_string();
    }
    if let Some(rest) = raw.strip_prefix("Listening on ") {
        return format!("Ожидание на {rest}");
    }
    if let Some(rest) = raw.strip_prefix("Bind failed: ") {
        return format!("Ошибка порта: {rest}");
    }
    if raw.contains("Probing adb devices") {
        return "Поиск USB-устройства…".to_string();
    }
    if raw.contains("No Android device")
        || raw.contains("adb invoke failed")
        || raw.contains("adb devices failed")
    {
        return "Устройство Android не найдено по USB (проверьте кабель и отладку по USB)"
            .to_string();
    }
    if let Some(rest) = raw.strip_prefix("USB ADB closed: ") {
        return format!("USB ADB отключён: {rest}");
    }
    if let Some(rest) = raw.strip_prefix("scrcpy closed: ") {
        return format!("scrcpy отключён: {rest}");
    }
    if raw.contains("Pushing gubcam-agent.jar") {
        return "Запуск агента scrcpy на смартфоне…".to_string();
    }
    if let Some(rest) = raw.strip_prefix("Session closed; listening on ") {
        return format!("Сессия завершена; ожидание на {rest}");
    }
    if raw.starts_with("Session closed") {
        return "Сессия завершена".to_string();
    }
    if let Some(rest) = raw.strip_prefix("Handshake OK") {
        return format!("Подключено{rest}");
    }
    if let Some(rest) = raw.strip_prefix("Waiting (last error: ") {
        let inner = rest.strip_suffix(')').unwrap_or(rest);
        return format!("Ожидание (ошибка: {inner})");
    }
    if let Some(rest) = raw.strip_prefix("Failed to send: ") {
        return format!("Не удалось отправить: {rest}");
    }
    if let Some(rest) = raw.strip_prefix("Read error ") {
        return format!("Ошибка чтения {rest}");
    }
    if let Some(rest) = raw.strip_suffix(" live") {
        return format!("{rest} • в эфире");
    }
    raw.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_defaults_to_russian_and_toggles() {
        assert_eq!(Language::default(), Language::En);
        assert_eq!(Language::Ru.label(), "Русский");
        assert_eq!(Language::En.label(), "English");
        assert_eq!(Language::Ru.short_label(), "RU");
        assert_eq!(Language::En.short_label(), "EN");
        assert_eq!(Language::Ru.toggle(), Language::En);
        assert_eq!(Language::En.toggle(), Language::Ru);
    }

    #[test]
    fn russian_and_english_strings_are_non_empty_and_distinct() {
        let ru = strings(Language::Ru);
        let en = strings(Language::En);

        let pairs: [(&str, &str); 20] = [
            (ru.status_listening, en.status_listening),
            (ru.status_streaming, en.status_streaming),
            (ru.mode_camera, en.mode_camera),
            (ru.mode_audio, en.mode_audio),
            (ru.mode_screen, en.mode_screen),
            (ru.btn_connect, en.btn_connect),
            (ru.btn_settings, en.btn_settings),
            (ru.empty_title, en.empty_title),
            (ru.empty_subtitle, en.empty_subtitle),
            (ru.empty_show_qr, en.empty_show_qr),
            (ru.empty_connect_usb, en.empty_connect_usb),
            (ru.audio_mic_title, en.audio_mic_title),
            (ru.audio_processing_title, en.audio_processing_title),
            (ru.audio_output_codec_title, en.audio_output_codec_title),
            (ru.settings_title, en.settings_title),
            (ru.sec_interface, en.sec_interface),
            (ru.sec_camera_capture, en.sec_camera_capture),
            (ru.sec_diagnostics, en.sec_diagnostics),
            (ru.qr_copy, en.qr_copy),
            (ru.qr_usb_adb, en.qr_usb_adb),
        ];

        for (r, e) in pairs {
            assert!(!r.trim().is_empty(), "Russian string must be non-empty");
            assert!(!e.trim().is_empty(), "English string must be non-empty");
            assert_ne!(r, e, "Russian and English strings must be distinct: {r}");
        }
    }
}
