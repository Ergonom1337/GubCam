# Changelog

## [0.1.3] — 2027-01-02

### 🇷🇺 Русский

Крупное обновление стабильности и надёжности по итогам глубокого аудита и комплексного тестирования Windows-хоста, Android-приложения, виртуальной камеры, аудиоконвейера, `scrcpy`-агента и установщика.

- **Камера и превью (Android и Windows):**
  - устранена кратковременная чёрная вспышка превью камеры при повороте на 90°/270° за счёт постоянного `TextureView` без пересоздания сессии Camera2;
  - улучшены синхронизация состояния камеры (фонарик, кодек HEVC/H.264, поворот/зеркало), точность фокуса по клику при любом соотношении сторон, повороте и обрезке, а также работа Freeze Frame и Privacy Shield.
- **Виртуальная камера и декодирование видео:**
  - повышена отказоустойчивость `windows_vcam.dll` (безопасное пересоздание после отключения, корректная обработка системных часов и проверка границ разделяемой памяти);
  - улучшено восстановление аппаратного декодера Media Foundation (D3D11VA) и OpenH264 при сетевых сбоях и смене формата, выровнены метки времени кадров.
- **Звук и аудиорежим:**
  - исправлен жизненный цикл фонового микрофона в USB-режиме «Только звук»: служба не захватывает микрофон до подключения ПК, автоматически запускается при соединении и сама останавливается после отключения хоста;
  - исправлены закрытие Noise Gate при низких порогах VAD, плавное приглушение при удалённом Mute, резервная инициализация WASAPI и порядок освобождения аудиоресурсов на Android.
- **Экран, ввод и буфер обмена:**
  - устранены двойные срабатывания касаний по Wi-Fi, залипание модификаторов клавиатуры и обрывы быстрой подряд вставки из буфера обмена (включая тексты больше 64 КБ);
  - повышена надёжность USB `scrcpy`-агента (чистое завершение, гарантированное восстановление настроек экрана и изоляция портов) и точность ввода в окне захвата (Clean Feed).
- **Сеть, безопасность и установщик:**
  - закрыты гонки переподключения, ложные разрывы активных сессий и кратковременное мигание режима при старте; переключение режимов теперь корректно подтверждается после проверки разрешений на Android;
  - усилена безопасность скриптов установки и удаления (NSIS, PowerShell VCam-скрипты) и исправлена классификация встроенного loopback-теста.

### 🇬🇧 English

Major stability and reliability release following a deep codebase audit and end-to-end QA across the Windows host, Android app, Virtual Camera, audio DSP pipeline, `scrcpy` agent, and installer.

- **Camera & Preview (Android and Windows):**
  - eliminated the brief black preview flash when rotating video 90°/270° by keeping a single persistent `TextureView` without recreating the Camera2 session;
  - improved camera state synchronization (torch, HEVC/H.264 codec, rotation/mirror), tap-to-focus coordinate accuracy across all rotation, mirror, and aspect-ratio crop combinations, as well as Freeze Frame and Privacy Shield transitions.
- **Virtual Camera & Video Decoding:**
  - hardened `windows_vcam.dll` stability (safe re-activation after shutdown, monotonic clock handling, and shared-memory bounds checks);
  - improved Media Foundation (D3D11VA) and OpenH264 decoder recovery on stream errors and format changes with accurate frame timestamps.
- **Audio & Audio-Only Mode:**
  - fixed USB Audio-Only foreground service lifecycle on Android: the microphone service no longer runs while waiting for a PC connection, auto-starts when connected, and automatically stops when the host disconnects;
  - fixed Noise Gate closing at low VAD thresholds, smooth DSP draining on remote mute, WASAPI fallback initialization, and clean audio teardown order on Android.
- **Screen Mirroring, Input & Clipboard:**
  - fixed Wi-Fi touch double-taps, stuck keyboard modifiers, and ordering of rapid clipboard auto-pastes (including payloads over 64 KB);
  - hardened USB `scrcpy` agent cleanup (guaranteed display setting restoration and clean shutdown) and improved pointer clamping in Clean Feed.
- **Networking, Security & Installer:**
  - resolved reconnect/teardown race conditions and initial mode flicker; remote mode switches now wait for Android permission checks before acknowledging;
  - hardened NSIS installer and PowerShell Virtual Camera scripts, and fixed built-in loopback test transport classification.

## [0.1.2] — 2026-12-30

### 🇷🇺 Русский

Крупное обновление плавности видео, работы с камерами, управления экраном, интерфейса и общей стабильности для Windows и Android.

- **Плавность видео и превью:**
  - заметно повышена стабильность и плавность передачи камеры и экрана по Wi-Fi в 30 и 60 FPS за счёт оптимизации сетевого буфера и адаптивной синхронизации кадров;
  - убраны просадки частоты кадров превью на смартфоне (переход на аппаратный вывод и стабильное управление частотой экрана).
- **Камера и переключение модулей:**
  - расширена поддержка 60 FPS для широкоугольных и фронтальных модулей на современных смартфонах (включая устройства Qualcomm и MediaTek);
  - при переключении между модулями с разными ограничениями теперь сохраняются и автоматически восстанавливаются выбранные FPS и разрешение (с корректной проверкой лимитов энкодера);
  - исправлены пропорции превью фронтальной камеры, кратковременный переворот картинки при смене модуля и защита от перегрева.
- **Трансляция экрана, ввод и буфер обмена:**
  - улучшена плавность и стабильность зеркалирования экрана по Wi-Fi (фиксированная цель 60 FPS, оптимизированная передача системного звука);
  - переработан ввод касаний по Wi-Fi: скроллинг, перетаскивание и долгое удержание (long-press) теперь работают в реальном времени вместо ожидания отпускания кнопки мыши;
  - расширена поддержка клавиатуры по Wi-Fi: отправка по `Enter`, перенос строки по `Shift+Enter`, выделение всего по `Ctrl+A`, стрелки навигации, `Home/End` и `Delete` (включая работу при русской раскладке);
  - добавлена передача буфера обмена с ПК на телефон и вставка по `Ctrl+V` как по USB (включая Android 16), так и по Wi-Fi;
  - исправлены лишний поворот превью при вращении экрана по Wi-Fi и мигание экрана ожидания при запуске по USB.
- **Интерфейс и упрощение:**
  - в Windows добавлена настройка смещения обрезки при смене соотношения сторон (соотношение сторон больше не влияет на трансляцию экрана и не сбрасывается кнопкой сброса цвета);
  - добавлена ручная настройка порта подключения в Windows, убран лишний режим Wi-Fi ADB и нерабочий баланс белого;
  - для упрощения и повышения надёжности убраны встроенная запись `.mkv`, снимки `.png` и передача файлов перетаскиванием — фокус на качестве трансляции, виртуальной камере и окне захвата;
  - поправлены вёрстка настроек Windows, выравнивание экрана приватности на Android и мелкие визуальные недочёты.
- **Стабильность, виртуальная камера и установщик:**
  - исправлена установка виртуальной камеры из приложения с первого раза, атомарное сохранение настроек и аккуратная очистка процессов в установщике;
  - закрыт ряд скрытых ошибок в сети, декодере, телеметрии, аудио и Android-клиенте, повышающих общую отказоустойчивость.

### 🇬🇧 English

Major smoothness, multi-camera, remote-control, UI, and stability update for Windows and Android.

- **Video Smoothness & Preview:**
  - significantly improved Wi-Fi streaming smoothness at 30 and 60 FPS across Camera and Screen modes via network buffering and adaptive frame pacing improvements;
  - eliminated phone camera preview frame drops with hardware-accelerated preview presentation and smarter refresh-rate management.
- **Camera & Multi-Lens Support:**
  - expanded 60 FPS detection and support for ultra-wide and front cameras on modern devices (including Qualcomm and MediaTek);
  - preferred FPS and resolution are now remembered and automatically restored when switching between lenses with different capabilities (with per-resolution encoder capability checks);
  - fixed front-camera preview proportions, brief orientation glitches during lens switches, and thermal protection behavior.
- **Screen Mirroring, Input & Clipboard:**
  - improved Wi-Fi screen mirroring smoothness and audio efficiency (fixed 60 FPS target and optimized system audio streaming);
  - rewrote Wi-Fi touch input to real-time continuous gestures so dragging, scrolling, and press-and-hold (long-press) work live instead of waiting for mouse release;
  - expanded Wi-Fi keyboard support with `Enter` to send/submit, `Shift+Enter` for newline, `Ctrl+A` select-all, arrow navigation, `Home/End`, and `Delete` (layout-independent across EN/RU keyboards);
  - added automatic PC-to-phone clipboard sync and `Ctrl+V` paste over both USB (including Android 16) and Wi-Fi;
  - fixed unexpected preview rotation glitches over Wi-Fi and waiting-screen flicker when starting over USB.
- **UI & Streamlining:**
  - added crop offset control for aspect-ratio framing on Windows (aspect ratio no longer affects Screen mode and is preserved when resetting color adjustments);
  - added manual port configuration on Windows, removed unused Wi-Fi ADB mode, and removed non-functional white balance control;
  - streamlined the app by removing built-in `.mkv` recording, `.png` screenshots, and drag-and-drop file transfer to focus on core streaming, Virtual Camera, and Clean Feed reliability;
  - polished Windows settings layout, Android privacy overlay alignment, and minor UI issues.
- **Stability, Virtual Camera & Installer:**
  - fixed first-attempt in-app virtual camera installation, atomic settings persistence, and safer installer/uninstaller process handling;
  - resolved numerous underlying networking, decoding, telemetry, audio, and Android lifecycle bugs for better overall resilience.

## [0.1.1] — 2026-12-29

### 🇷🇺 Русский

Обновление стабильности, виртуальной камеры, звука, записи и интерфейса для Windows и Android.

- **Виртуальная камера Windows 11:**
  - исправлена видимость в **Telegram Desktop**, **OBS Studio** и других DirectShow-приложениях (регистрация `KSCATEGORY_VIDEO` и `KSCATEGORY_CAPTURE` вместе с `KSCATEGORY_VIDEO_CAMERA`);
  - в **Настройках** добавлены кнопки установки и удаления виртуальной камеры в 1 клик (с корректным освобождением `vcam_ring.shm` и без ложной ошибки `exit code 1`);
  - на стартовом уведомлении установки добавлен контрастный чекбокс **«Не показывать снова»**.
- **Портативный режим:** в `portable-win64.zip` добавлен маркер `portable.flag` — обычный запуск `GubCam.exe` из распакованной папки автоматически хранит настройки, логи и записи в `.\data\` (флаг `--portable` также поддерживается); при закрытии программы встроенный фоновый `adb.exe` автоматически останавливается (`adb kill-server`), чтобы папку можно было сразу удалить или перенести.
- **Звук в режиме «Экран»:** исправлена ошибка, из-за которой выключенный микрофон глушил системный звук телефона на Android и Windows; добавлено логирование ошибок `AudioPlaybackCapture`.
- **Android UI и ввод текста:**
  - индикатор микрофона переведён с дёргающихся `dBFS` на плавную шкалу **`0%–100%`** с быстрой атакой, маркером пика (peak-hold) и гарантированным сбросом в `0%` при тишине;
  - плашка уровня микрофона в режиме «Звук» теперь затемняется без подключения так же, как в остальных режимах;
  - убран вариант `24 FPS` на Android и Windows (оставлены `30 / 60 FPS`);
  - исправлено растягивание превью фронтальной камеры на телефоне в 1080p (буфер `SurfaceTexture` подбирается по реальным preview-размерам HAL `<= 1280×720` с сохранением пропорций);
  - исправлен ввод текста по Wi-Fi (`AccessibilityService`): текст-подсказка (placeholder) больше не подставляется перед вводимыми символами.
- **Запись `.mkv` и снимки `.png`:**
  - синхронизировано переключение кодека (`H.264` / `HEVC`) до записи заголовка MKV и автоматическое разделение файла при смене кодека на лету;
  - пустые записи удаляются с уведомлением; запись видео заблокирована в режиме «Только звук»; при выходе из программы MKV корректно финализируется;
  - уникальные имена файлов (`_1`, `_2`, …) исключают перезапись PNG и MKV в пределах одной секунды;
  - синхронизированы метки времени видео и системного звука в режиме «Экран» (Wi-Fi `MediaProjection` и USB `scrcpy`).
- **Надёжность сети и Android:**
  - исправлена гонка при отмене подключения и переотправка конфигурации аудио/видео + ключевого кадра после переподключения Wi-Fi;
  - корректная остановка службы захвата при отказе в диалоге `MediaProjection`;
  - потоковая отправка файлов по Wi-Fi чанками без загрузки в RAM и проверка целостности при приёме на Android (`.part`, сохранение в `Downloads` вне главного потока);
  - добавлен CLI-флаг `--port <N>` и автовыбор резервного порта, если `51740` зарезервирован Windows/Hyper-V;
  - исправлено сохранение кодека `HEVC` и состояния `ThermalGuard`; в HUD отображается реальный сетевой `RTT`; входящие подключения заменяют сессию только после успешного рукопожатия.

### 🇬🇧 English

Stability, virtual camera compatibility, audio, recording, and UI update for Windows and Android.

- **Windows 11 Virtual Camera:**
  - fixed visibility in **Telegram Desktop**, **OBS Studio**, and other DirectShow apps by registering default `KSCATEGORY_VIDEO` and `KSCATEGORY_CAPTURE` interfaces alongside `KSCATEGORY_VIDEO_CAMERA`;
  - added one-click **Install / Uninstall Virtual Camera** buttons in **Settings** (cleanly releasing `vcam_ring.shm` with no false `exit code 1` error);
  - added a high-contrast **"Don't show again"** checkbox to the startup install prompt.
- **Portable Mode:** added a `portable.flag` marker to `portable-win64.zip` so double-clicking `GubCam.exe` automatically stores settings, logs, and captures in `.\data\` (`--portable` remains supported); the bundled `adb.exe` server is now automatically stopped on app exit (`adb kill-server`) so the portable folder can be moved or deleted immediately.
- **Screen Mode System Audio:** fixed a bug where muting the microphone also silenced phone system audio on Android and Windows; added `AudioPlaybackCapture` error logging.
- **Android UI & Text Input:**
  - redesigned the microphone level meter from jittery `dBFS` to a fast-reacting **`0%–100%`** bar with peak-hold marker and guaranteed drop to `0%` on silence;
  - dimmed the mic meter bar consistently in Audio mode when disconnected;
  - removed the `24 FPS` camera option across Android and Windows (`30 / 60 FPS` only);
  - fixed front-camera phone preview stretching at 1080p by selecting a HAL-supported `SurfaceTexture` preview buffer (`<= 1280×720`) matching the active aspect ratio;
  - fixed Wi-Fi text input (`AccessibilityService`) prepending placeholder/hint text before typed characters.
- **`.mkv` Recording & `.png` Screenshots:**
  - synchronized `HEVC`/`H.264` codec switches before MKV header creation and automatic file split on mid-recording codec change;
  - empty 0-byte recordings are removed with a clear toast; video recording is blocked in Audio-only mode; graceful MKV finalization on app exit;
  - unique filenames (`_1`, `_2`, …) prevent overwrites within the same second;
  - unified monotonic PTS clocks for Screen mode video and system audio (both Wi-Fi and USB).
- **Network & Android Reliability:**
  - fixed cancel-during-connect race and automatic audio/video config + keyframe resend after Wi-Fi reconnect;
  - clean teardown of capture service and input polling when `MediaProjection` permission is denied;
  - chunked streaming Wi-Fi file send (no full-file RAM buffering) and verified atomic `.part` receive on Android (saved to `Downloads` off the main thread);
  - added `--port <N>` flag and automatic fallback port selection when `51740` is reserved by Windows/Hyper-V;
  - preserved `HEVC` profile and initial toggle state in `ThermalGuard`; HUD now reports real network `RTT`; incoming TCP connections only replace the active session after a valid handshake.

## [0.1.0] — 2026-12-27

### 🇷🇺 Русский

Первый релиз **GubCam** для Windows 10/11 (x64) и Android 10+.

- **Камера + звук:** H.264/H.265 (HEVC), 480p–4K, 30/60 FPS, автобитрейт, выбор объективов, фокус по клику, поворот/зеркало, Privacy Shield, Freeze Frame, 3D LUT и цветокоррекция.
- **Только звук:** автокодек (PCM 48 кГц по USB / Opus 10 мс по Wi-Fi), шумоподавление RNNoise, Noise Gate / VAD, Gain, лимитер и автопоиск виртуального аудиокабеля (VB-Cable / VAC / VoiceMeeter).
- **Экран (scrcpy):** USB ADB (`gubcam-agent.jar`) и Wi-Fi (`MediaProjection` + `AccessibilityService`), ввод с мыши/клавиатуры, передача файлов Drag-and-Drop, вывод системного звука Android 11+ в динамики ПК.
- **Окно захвата (Clean Feed)** для OBS (WGC) и **Виртуальная камера Windows 11** (`MFCreateVirtualCamera`) с установкой в 1 клик.
- Шифрование Wi-Fi передачи (**X25519 + HKDF-SHA256 + ChaCha20-Poly1305**) с защитой от подмены и replay-атак.
- Запись в `.mkv` без перекодирования, скриншоты `.png`, системный трей, портативный режим и встроенный сбор логов на Windows и Android.

### 🇬🇧 English

Initial release of **GubCam** for Windows 10/11 (x64) and Android 10+.

- **Camera + Audio:** H.264/H.265 (HEVC), 480p–4K, 30/60 FPS, auto bitrate, lens selector, tap-to-focus, rotation/mirroring, Privacy Shield, Freeze Frame, 3D LUT, and color grading.
- **Audio Only:** auto codec (48 kHz PCM over USB / 10 ms Opus over Wi-Fi), RNNoise denoising, Noise Gate / VAD, Gain, limiter, and virtual audio cable auto-detection (VB-Cable / VAC / VoiceMeeter).
- **Screen Mirror (scrcpy):** USB ADB (`gubcam-agent.jar`) and Wi-Fi (`MediaProjection` + `AccessibilityService`), mouse/keyboard input, Drag-and-Drop file transfer, and Android 11+ system audio playback to PC speakers.
- **Capture Window (Clean Feed)** for OBS (WGC) and **Windows 11 Virtual Camera** (`MFCreateVirtualCamera`) with one-click setup.
- End-to-end Wi-Fi encryption (**X25519 + HKDF-SHA256 + ChaCha20-Poly1305**) with tamper and replay protection.
- Zero-reencode `.mkv` recording, `.png` screenshots, system tray, portable mode, and built-in diagnostic logs on Windows and Android.
