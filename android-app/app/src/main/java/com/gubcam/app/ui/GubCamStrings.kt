package com.gubcam.app.ui

import com.gubcam.app.AndroidMicSourceOption
import com.gubcam.app.AudioCodecOption
import com.gubcam.app.CameraLensSpec
import com.gubcam.app.StreamOperatingMode
import com.gubcam.app.TransportMode
import com.gubcam.app.ui.theme.ThemePreference
import java.util.Locale

enum class AppLanguage {
    SYSTEM,
    RU,
    EN,
}

data class GubCamStrings(
    val appName: String,
    // Modes (short segment labels)
    val modeCamera: String,
    val modeAudio: String,
    val modeScreen: String,
    // Modes (full descriptive labels)
    val modeCameraFull: String,
    val modeAudioFull: String,
    val modeScreenFull: String,
    // Status titles
    val statusReady: String,
    val statusConnecting: String,
    val statusLive: String,
    val statusWaitingUsb: String,
    val statusDisconnected: String,
    val statusReceivedFormat: String,
    // Friendly 1-line hints
    val hintCameraIdle: String,
    val hintAudioIdle: String,
    val hintScreenIdle: String,
    val hintConnectingWifiFormat: String,
    val hintWaitingUsb: String,
    val hintLiveCameraFormat: String,
    val hintLiveAudioFormat: String,
    val hintLiveScreenFormat: String,
    // Primary actions
    val actionStartStream: String,
    val actionStopStream: String,
    val actionCancel: String,
    val actionPairQr: String,
    val actionSettings: String,
    val actionDone: String,
    val settingLogsTitle: String,
    val actionCopyLogs: String,
    val actionShareLogs: String,
    val toastLogsCopied: String,
    val actionMute: String,
    val actionUnmute: String,
    val actionOledBlackout: String,
    // Audio VU / badges
    val micLevel: String,
    val mutedBadge: String,
    val mutedByPcBadge: String,
    val standbyBadge: String,
    val liveBadge: String,
    // Floating toolbar accessibility labels
    val toolbarExpand: String,
    val toolbarCollapse: String,
    // Language labels
    val languageSystem: String,
    val languageRussian: String,
    val languageEnglish: String,
    // Theme labels
    val themeSystem: String,
    val themeDark: String,
    val themeLight: String,
    // Transport & Codec labels
    val transportWifi: String,
    val transportUsb: String,
    val codecOpus: String,
    val codecPcm: String,
    // Mic source labels
    val micSourceUnprocessed: String,
    val micSourceVoiceComm: String,
    val micSourceVoiceRec: String,
    val micSourceMic: String,
    val micSourceCamcorder: String,
    // Settings sheet
    val settingsTitle: String,
    val settingsSubtitle: String,
    val sectionAppearance: String,
    val settingLanguage: String,
    val settingTheme: String,
    val sectionConnection: String,
    val settingTransport: String,
    val fieldHostIp: String,
    val fieldPort: String,
    val usbAdbHint: String,
    val connectionLockedHint: String,
    val sectionAudio: String,
    val settingAudioCodec: String,
    val settingMicSource: String,
    val sectionScreen: String,
    val settingAccessibility: String,
    val accessibilitySupporting: String,
    val badgeActive: String,
    val badgeOff: String,
    // QR Pairing sheet
    val qrTitle: String,
    val qrSubtitle: String,
    val qrBadgeVerified: String,
    val qrBadgeClipboard: String,
    val qrReticleDefaultHint: String,
    val qrClipboardAutoDetected: String,
    val qrClipboardParsed: String,
    val qrClipboardCheckFormat: String,
    val qrClipboardEmpty: String,
    val qrPasteLink: String,
    val qrLinkLabel: String,
    val qrLinkPlaceholder: String,
    val qrReadyTitleFormat: String,
    val qrHostsFormat: String,
    val qrPortKeyFormat: String,
    val qrTokenFormat: String,
    val qrConnect: String,
    // OLED Blackout overlay
    val oledWakeHint: String,
    val oledA11yDescription: String,
    // Permission errors
    val errMicPermission: String,
    val errCameraPermission: String,
    val actionGrantCamera: String,
    val qrScanHint: String,
    val statusReconnecting: String,
    val lblDiscoveredPcs: String,
    val lblNoPcFound: String,
    val actionEditIp: String,
    val actionSwitchLens: String,
    val actionRotate: String,
    val actionMirror: String,
    val actionTorch: String,
    val sectionVideoFormat: String,
    val fieldLens: String,
    val fieldResolution: String,
    val fieldFps: String,
    val fieldBitrate: String,
    val actionPrivacy: String,
    val privacyTitle: String,
    val privacySubtitle: String,
    val bitrateAuto: String,
    val lensMain: String,
    val lensUltraWide: String,
    val lensTele: String,
    val lensFront: String,
    val errInvalidAddress: String,
    val errUsbTunnel: String,
    val errConnectFailedFormat: String,
    val errScreenCaptureDenied: String,
    val errScreenCaptureFailedFormat: String,
    val errNativeLibFormat: String,
    val errSwitchCameraPerm: String,
    val screenA11yBannerTitle: String,
    val screenA11yBannerBody: String,
    val actionOpenAccessibility: String,
    val actionSave: String,
    val settingShowTelemetry: String,
    val settingAutoAudioCodecUsb: String,
    val settingAutoAudioCodecWifi: String,
    val fieldVideoCodec: String,
    val usbDebugBannerTitle: String,
    val usbDebugBannerBody: String,
    val actionOpenDevOptions: String,
    val hintEnableDevOptions: String,
) {
    fun lensLabel(lens: CameraLensSpec): String = when {
        lens.lensType == "wide" -> {
            val z = lens.cameraId.substringAfter("@zoom=", "").toFloatOrNull()
            if (z != null) "$lensUltraWide (${"%.1f".format(Locale.US, z)}x)" else lensUltraWide
        }
        lens.lensType == "tele" -> lensTele
        lens.lensType == "front" -> if (lens.label.contains("(")) {
            "$lensFront ${lens.label.substringAfter(" ")}"
        } else {
            lensFront
        }
        lens.lensType == "back" -> if (lens.label.contains("(")) {
            "$lensMain ${lens.label.substringAfter(" ")}"
        } else {
            lensMain
        }
        else -> lens.label
    }

    fun errConnectFailed(hosts: String, port: Int): String =
        String.format(errConnectFailedFormat, hosts, port)

    fun errScreenCaptureFailed(msg: String): String =
        String.format(errScreenCaptureFailedFormat, msg)

    fun errNativeLib(msg: String): String =
        String.format(errNativeLibFormat, msg)
    internal fun modeShortLabel(mode: StreamOperatingMode): String = when (mode) {
        StreamOperatingMode.CAMERA_AUDIO -> modeCamera
        StreamOperatingMode.AUDIO_ONLY -> modeAudio
        StreamOperatingMode.SCREEN_MIRROR -> modeScreen
    }

    internal fun modeFullLabel(mode: StreamOperatingMode): String = when (mode) {
        StreamOperatingMode.CAMERA_AUDIO -> modeCameraFull
        StreamOperatingMode.AUDIO_ONLY -> modeAudioFull
        StreamOperatingMode.SCREEN_MIRROR -> modeScreenFull
    }

    fun languageLabel(pref: AppLanguage): String = when (pref) {
        AppLanguage.SYSTEM -> languageSystem
        AppLanguage.RU -> languageRussian
        AppLanguage.EN -> languageEnglish
    }

    fun themeLabel(pref: ThemePreference): String = when (pref) {
        ThemePreference.SYSTEM -> themeSystem
        ThemePreference.DARK -> themeDark
        ThemePreference.LIGHT -> themeLight
    }

    internal fun transportLabel(mode: TransportMode): String = when (mode) {
        TransportMode.WIFI_TCP -> transportWifi
        TransportMode.USB_ADB -> transportUsb
    }

    internal fun codecLabel(codec: AudioCodecOption): String = when (codec) {
        AudioCodecOption.OPUS_10MS -> codecOpus
        AudioCodecOption.PCM_48K -> codecPcm
    }

    fun micSourceLabel(source: AndroidMicSourceOption): String = when (source) {
        AndroidMicSourceOption.UNPROCESSED -> micSourceUnprocessed
        AndroidMicSourceOption.VOICE_COMM -> micSourceVoiceComm
        AndroidMicSourceOption.VOICE_REC -> micSourceVoiceRec
        AndroidMicSourceOption.MIC -> micSourceMic
        AndroidMicSourceOption.CAMCORDER -> micSourceCamcorder
    }

    fun statusReceived(fileName: String): String =
        String.format(statusReceivedFormat, fileName)

    fun hintConnectingWifi(host: String, port: String): String =
        String.format(hintConnectingWifiFormat, host, port)

    fun hintLiveCamera(fps: Float, kbps: Int, frames: Long): String =
        String.format(hintLiveCameraFormat, fps, kbps, frames)

    fun hintLiveAudio(codec: String): String =
        String.format(hintLiveAudioFormat, codec)

    fun hintLiveScreen(transport: String): String =
        String.format(hintLiveScreenFormat, transport)

    fun qrReadyTitle(version: Int): String =
        String.format(qrReadyTitleFormat, version)

    fun qrHosts(ips: String): String =
        String.format(qrHostsFormat, ips)

    fun qrPortKey(port: Int, fingerprint: String): String =
        String.format(qrPortKeyFormat, port, fingerprint)

    fun qrToken(tokenPrefix: String): String =
        String.format(qrTokenFormat, tokenPrefix)
}

private val RussianStrings = GubCamStrings(
    appName = "GubCam",
    modeCamera = "Камера",
    modeAudio = "Звук",
    modeScreen = "Экран",
    modeCameraFull = "Камера и звук",
    modeAudioFull = "Только звук",
    modeScreenFull = "Экран",
    statusReady = "Готов к подключению",
    statusConnecting = "Подключение…",
    statusLive = "В эфире",
    statusWaitingUsb = "Ожидание USB…",
    statusDisconnected = "Отключено",
    statusReceivedFormat = "Получено: %s",
    hintCameraIdle = "Видео 720p и микрофон для вашего ПК",
    hintAudioIdle = "Только микрофон — камера выключена",
    hintScreenIdle = "Трансляция экрана и звука приложения",
    hintConnectingWifiFormat = "Соединение с %s:%s…",
    hintWaitingUsb = "Подключите кабель и откройте GubCam на ПК",
    hintLiveCameraFormat = "%.1f к/с • %d кбит/с • %d кадров",
    hintLiveAudioFormat = "Микрофон активен • %s",
    hintLiveScreenFormat = "Экран транслируется • %s",
    actionStartStream = "Начать трансляцию",
    actionStopStream = "Остановить",
    actionCancel = "Отмена",
    actionPairQr = "Подключить по QR",
    actionSettings = "Настройки",
    actionDone = "Готово",
    settingLogsTitle = "Логи и диагностика",
    actionCopyLogs = "Скопировать",
    actionShareLogs = "Поделиться",
    toastLogsCopied = "Лог скопирован в буфер обмена",
    actionMute = "Выключить микрофон",
    actionUnmute = "Включить микрофон",
    actionOledBlackout = "Экран OLED",
    micLevel = "Уровень микрофона",
    mutedBadge = "Выключен",
    mutedByPcBadge = "Выкл. на ПК",
    standbyBadge = "Ожидание",
    liveBadge = "В ЭФИРЕ",
    toolbarExpand = "Показать быстрые действия",
    toolbarCollapse = "Скрыть быстрые действия",
    languageSystem = "Система",
    languageRussian = "Русский",
    languageEnglish = "English",
    themeSystem = "Система",
    themeDark = "Тёмная",
    themeLight = "Светлая",
    transportWifi = "Wi-Fi",
    transportUsb = "USB ADB",
    codecOpus = "Opus 10 мс",
    codecPcm = "PCM 48 кГц",
    micSourceUnprocessed = "Без обработки",
    micSourceVoiceComm = "Связь",
    micSourceVoiceRec = "Речь",
    micSourceMic = "Обычный",
    micSourceCamcorder = "Камера",
    settingsTitle = "Настройки",
    settingsSubtitle = "Оформление, подключение и звук",
    sectionAppearance = "Оформление",
    settingLanguage = "Язык",
    settingTheme = "Тема",
    sectionConnection = "Подключение",
    settingTransport = "Транспорт",
    fieldHostIp = "Адрес ПК",
    fieldPort = "Порт",
    usbAdbHint = "Ожидание через localabstract:gubcam_stream\nПК: adb forward tcp:51740 localabstract:gubcam_stream",
    connectionLockedHint = "Остановите трансляцию, чтобы изменить транспорт или адрес.",
    sectionAudio = "Звук",
    settingAudioCodec = "Аудиокодек",
    settingMicSource = "Источник микрофона",
    sectionScreen = "Экран",
    settingAccessibility = "Управление экраном (Accessibility)",
    accessibilitySupporting = "Необязательное управление касаниями с ПК в режиме экрана по Wi-Fi.",
    badgeActive = "Активно",
    badgeOff = "Выкл.",
    qrTitle = "Подключение по QR",
    qrSubtitle = "Скопируйте ссылку из GubCam на ПК или вставьте ниже",
    qrBadgeVerified = "Ссылка проверена",
    qrBadgeClipboard = "Из буфера обмена",
    qrReticleDefaultHint = "В GubCam на ПК нажмите «Подключить телефон» → «Копировать ссылку»",
    qrClipboardAutoDetected = "Найдена ссылка GubCam в буфере обмена",
    qrClipboardParsed = "Ссылка успешно распознана",
    qrClipboardCheckFormat = "Текст вставлен — проверьте формат ниже",
    qrClipboardEmpty = "Буфер обмена пуст",
    qrPasteLink = "Вставить ссылку",
    qrLinkLabel = "Ссылка подключения",
    qrLinkPlaceholder = "gubcam://pair?v=1&ips=192.168.1.42&port=51740",
    qrReadyTitleFormat = "Готово к подключению (v%d)",
    qrHostsFormat = "Адрес: %s",
    qrPortKeyFormat = "Порт: %d • Ключ: %s",
    qrTokenFormat = "Токен: %s…",
    qrConnect = "Подключить",
    oledWakeHint = "Дважды коснитесь, чтобы проснуться",
    oledA11yDescription = "Экран OLED активен. Дважды коснитесь, чтобы проснуться.",
    errMicPermission = "Для работы нужен доступ к микрофону",
    errCameraPermission = "Для режима камеры нужен доступ к камере",
    actionGrantCamera = "Разрешить камеру",
    qrScanHint = "Наведите камеру на QR-код в GubCam на ПК",
    statusReconnecting = "Переподключение…",
    lblDiscoveredPcs = "Найденные ПК",
    lblNoPcFound = "ПК не найден — введите IP вручную или отсканируйте QR",
    actionEditIp = "Изменить адрес",
    actionSwitchLens = "Сменить камеру",
    actionRotate = "Поворот",
    actionMirror = "Зеркало",
    actionTorch = "Фонарик",
    sectionVideoFormat = "Видеопоток",
    fieldLens = "Объектив",
    fieldResolution = "Разрешение",
    fieldFps = "Частота кадров",
    fieldBitrate = "Битрейт",
    actionPrivacy = "Приватность",
    privacyTitle = "Камера скрыта",
    privacySubtitle = "Режим приватности включён",
    bitrateAuto = "Авто",
    lensMain = "Основная",
    lensUltraWide = "Широкоугольная",
    lensTele = "Телеобъектив",
    lensFront = "Фронтальная",
    errInvalidAddress = "Введите корректный IP-адрес ПК (или выберите ПК выше)",
    errUsbTunnel = "Не удалось открыть USB-туннель. Проверьте кабель и отладку по USB.",
    errConnectFailedFormat = "Не удалось подключиться к %s:%d",
    errScreenCaptureDenied = "Доступ к захвату экрана отклонён",
    errScreenCaptureFailedFormat = "Ошибка захвата экрана: %s",
    errNativeLibFormat = "Ошибка нативной библиотеки: %s",
    errSwitchCameraPerm = "Для переключения в режим камеры нужен доступ к камере",
    screenA11yBannerTitle = "Нужно разрешение для управления",
    screenA11yBannerBody = "Для управления по Wi-Fi включите GubCam в Спец. возможностях (или подключитесь по USB ADB — без разрешений).",
    actionOpenAccessibility = "Открыть настройки",
    actionSave = "Сохранить",
    settingShowTelemetry = "Телеметрия на экране",
    settingAutoAudioCodecUsb = "Авто · PCM 48 кГц (USB)",
    settingAutoAudioCodecWifi = "Авто · Opus 10 мс (Wi-Fi)",
    fieldVideoCodec = "Видеокодек",
    usbDebugBannerTitle = "Отладка по USB выключена",
    usbDebugBannerBody = "Для подключения по кабелю включите «Отладка по USB» в параметрах разработчика.",
    actionOpenDevOptions = "Параметры разработчика",
    hintEnableDevOptions = "Нажмите 7 раз по «Номер сборки», затем включите «Отладка по USB».",
)

private val EnglishStrings = GubCamStrings(
    appName = "GubCam",
    modeCamera = "Camera",
    modeAudio = "Audio",
    modeScreen = "Screen",
    modeCameraFull = "Camera & Audio",
    modeAudioFull = "Audio Only",
    modeScreenFull = "Screen",
    statusReady = "Ready to connect",
    statusConnecting = "Connecting…",
    statusLive = "Live",
    statusWaitingUsb = "Waiting for USB…",
    statusDisconnected = "Disconnected",
    statusReceivedFormat = "Received: %s",
    hintCameraIdle = "720p video and mic for your PC",
    hintAudioIdle = "Mic only — camera stays off",
    hintScreenIdle = "Share your screen and app audio",
    hintConnectingWifiFormat = "Connecting to %s:%s…",
    hintWaitingUsb = "Connect USB cable and open GubCam on PC",
    hintLiveCameraFormat = "%.1f fps • %d kbps • %d frames",
    hintLiveAudioFormat = "Mic active • %s",
    hintLiveScreenFormat = "Screen live • %s",
    actionStartStream = "Start stream",
    actionStopStream = "Stop",
    actionCancel = "Cancel",
    actionPairQr = "Pair via QR",
    actionSettings = "Settings",
    actionDone = "Done",
    settingLogsTitle = "Logs & diagnostics",
    actionCopyLogs = "Copy log",
    actionShareLogs = "Share log",
    toastLogsCopied = "Log copied to clipboard",
    actionMute = "Mute microphone",
    actionUnmute = "Unmute microphone",
    actionOledBlackout = "OLED blackout",
    micLevel = "Mic level",
    mutedBadge = "Muted",
    mutedByPcBadge = "Muted by PC",
    standbyBadge = "Standby",
    liveBadge = "LIVE",
    toolbarExpand = "Show quick actions",
    toolbarCollapse = "Hide quick actions",
    languageSystem = "System",
    languageRussian = "Русский",
    languageEnglish = "English",
    themeSystem = "System",
    themeDark = "Dark",
    themeLight = "Light",
    transportWifi = "Wi-Fi",
    transportUsb = "USB ADB",
    codecOpus = "Opus 10 ms",
    codecPcm = "PCM 48 kHz",
    micSourceUnprocessed = "Unprocessed",
    micSourceVoiceComm = "Voice call",
    micSourceVoiceRec = "Voice rec.",
    micSourceMic = "Standard",
    micSourceCamcorder = "Camcorder",
    settingsTitle = "Settings",
    settingsSubtitle = "Appearance, connection & audio",
    sectionAppearance = "Appearance",
    settingLanguage = "Language",
    settingTheme = "Theme",
    sectionConnection = "Connection",
    settingTransport = "Transport",
    fieldHostIp = "PC address",
    fieldPort = "Port",
    usbAdbHint = "Listening on localabstract:gubcam_stream\nPC: adb forward tcp:51740 localabstract:gubcam_stream",
    connectionLockedHint = "Stop the stream to change transport or address.",
    sectionAudio = "Audio",
    settingAudioCodec = "Audio codec",
    settingMicSource = "Microphone source",
    sectionScreen = "Screen",
    settingAccessibility = "Screen control (Accessibility)",
    accessibilitySupporting = "Optional touch control from PC during Wi-Fi screen mirroring.",
    badgeActive = "Active",
    badgeOff = "Off",
    qrTitle = "QR Pairing",
    qrSubtitle = "Copy the link from GubCam on PC or paste it below",
    qrBadgeVerified = "Link verified",
    qrBadgeClipboard = "From clipboard",
    qrReticleDefaultHint = "In GubCam on PC, click Pair Phone (QR) → Copy Pairing URI",
    qrClipboardAutoDetected = "Detected a valid GubCam link in clipboard",
    qrClipboardParsed = "Clipboard link parsed successfully",
    qrClipboardCheckFormat = "Pasted text — check link format below",
    qrClipboardEmpty = "Clipboard is empty",
    qrPasteLink = "Paste link",
    qrLinkLabel = "Pairing link",
    qrLinkPlaceholder = "gubcam://pair?v=1&ips=192.168.1.42&port=51740",
    qrReadyTitleFormat = "Ready to connect (v%d)",
    qrHostsFormat = "Hosts: %s",
    qrPortKeyFormat = "Port: %d • Key: %s",
    qrTokenFormat = "Token: %s…",
    qrConnect = "Connect",
    oledWakeHint = "Double-tap to wake",
    oledA11yDescription = "OLED blackout active. Double-tap to wake.",
    errMicPermission = "Microphone permission is required",
    errCameraPermission = "Camera permission is required for Camera mode",
    actionGrantCamera = "Grant camera",
    qrScanHint = "Point the camera at the QR code in GubCam on PC",
    statusReconnecting = "Reconnecting…",
    lblDiscoveredPcs = "Nearby PCs",
    lblNoPcFound = "No PC found — enter IP below or scan QR",
    actionEditIp = "Edit address",
    actionSwitchLens = "Switch lens",
    actionRotate = "Rotate",
    actionMirror = "Mirror",
    actionTorch = "Torch",
    sectionVideoFormat = "Video format",
    fieldLens = "Lens",
    fieldResolution = "Resolution",
    fieldFps = "Frame rate",
    fieldBitrate = "Bitrate",
    actionPrivacy = "Privacy",
    privacyTitle = "Camera Hidden",
    privacySubtitle = "Privacy shield is active",
    bitrateAuto = "Auto",
    lensMain = "Main",
    lensUltraWide = "Ultra-wide",
    lensTele = "Telephoto",
    lensFront = "Front",
    errInvalidAddress = "Enter a valid PC IP address (or pick a nearby PC above)",
    errUsbTunnel = "Failed to open USB tunnel. Check cable and USB debugging.",
    errConnectFailedFormat = "Could not connect to %s:%d",
    errScreenCaptureDenied = "Screen capture permission denied",
    errScreenCaptureFailedFormat = "Screen capture failed: %s",
    errNativeLibFormat = "Native library error: %s",
    errSwitchCameraPerm = "Camera permission is required to switch to Camera mode",
    screenA11yBannerTitle = "Control permission needed",
    screenA11yBannerBody = "Enable GubCam in Accessibility settings for Wi-Fi touch control (or connect via USB ADB — no permission needed).",
    actionOpenAccessibility = "Open settings",
    actionSave = "Save",
    settingShowTelemetry = "Show live telemetry",
    settingAutoAudioCodecUsb = "Auto · PCM 48 kHz (USB)",
    settingAutoAudioCodecWifi = "Auto · Opus 10 ms (Wi-Fi)",
    fieldVideoCodec = "Video codec",
    usbDebugBannerTitle = "USB debugging is off",
    usbDebugBannerBody = "Enable USB Debugging in Developer Options to stream over USB cable.",
    actionOpenDevOptions = "Developer options",
    hintEnableDevOptions = "Tap Build Number 7 times, then enable USB Debugging.",
)

fun resolveGubCamStrings(pref: AppLanguage): GubCamStrings = when (pref) {
    AppLanguage.RU -> RussianStrings
    AppLanguage.EN -> EnglishStrings
    AppLanguage.SYSTEM -> {
        if (Locale.getDefault().language.equals("ru", ignoreCase = true)) {
            RussianStrings
        } else {
            EnglishStrings
        }
    }
}
