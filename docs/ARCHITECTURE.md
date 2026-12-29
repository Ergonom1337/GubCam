# ARCHITECTURE — Системная архитектура GubCam

Данный документ описывает актуальную архитектуру **GubCam v0.1.1** — высокопроизводительного комбайна (веб-камера, микрофон и зеркалирование экрана Android для Windows) с дизайн-системой **Material 3 Expressive**.

---

## 1. Высокоуровневая топология системы

```mermaid
flowchart LR
    subgraph Android["Android-клиент (Телефон)"]
        Cam2["Camera2 + MediaCodec\n(H.264/HEVC, 4-tier fallback)"]
        Mic["AudioRecord 48 kHz\n(UNPROCESSED / VoiceComm)"]
        MP["MediaProjection +\nAudioPlaybackCapture (Wi-Fi)"]
        ACore["crates/android-core (Rust)\nJNI Direct ByteBuffer\ncore-proto + core-audio"]
        ComposeUI["Jetpack Compose UI\nMaterial 3 Expressive 1.4"]
        ScrcpyAgent["android-scrcpy-agent (DEX)\napp_process (shell UID 2000)\nVirtualDisplay + InputManager + UHID"]

        Cam2 --> ACore
        Mic --> ACore
        MP --> ACore
        ComposeUI <--> ACore
    end

    subgraph Transport["Транспорт (USB / Wi-Fi)"]
        ADB["USB ADB\nadb reverse tcp:51740 / forward\n+ 127.0.0.1:51749 control"]
        WiFi["Wi-Fi: TCP :51740 (TCP_NODELAY)\n+ UDP Discovery :51742 / NsdManager"]
    end

    subgraph Windows["Windows 10/11 Хост (Rust Workspace)"]
        WApp["crates/windows-app (GubCam.exe)"]
        Dec["Видеодекодер\nMedia Foundation D3D11VA\n+ OpenH264 CPU fallback"]
        WGPU["wgpu (DX12) Master Pipeline\nNV12->RGB + Color/3D LUT + Rotate/Mirror + Shield"]
        M3E["m3e_ui (winit 0.30 + egui 0.38)\nDirectComposition + Fifo + AccessKit"]
        CleanFeed["Clean Feed окно\nDirectComposition (DxgiFromVisual)\n(OBS Window Capture WGC)"]
        DSP["crates/core-audio\nnnnoiseless + VAD + Gain + Limiter + Opus"]
        WASAPI["Event-Driven WASAPI Render\nVB-Cable / VAC / VoiceMeeter -> Speakers"]
        SHM["File-Backed Shared Memory\n3-Slot Seqlock NV12 Ring (35.6 MiB)"]
        VCam["crates/windows-vcam (windows_vcam.dll)\nIn-proc COM Server (MFCreateVirtualCamera)"]

        WApp --> Dec --> WGPU
        WGPU --> M3E
        WGPU --> CleanFeed
        WGPU -- "Async NV12 Readback\n(только при active_consumers > 0)" --> SHM
        SHM --> VCam
        WApp --> DSP --> WASAPI
    end

    ACore <--> ADB & WiFi
    ScrcpyAgent <--> ADB
    ADB & WiFi <--> WApp
```

---

## 2. Структура Cargo Workspace и модулей проекта

| Модуль / Путь | Тип артефакта | Ответственность |
|---|---|---|
| `crates/core-proto` | Rust `rlib` | Бинарный протокол (`16 B` заголовок), framing, сообщения рукопожатия, команды камеры, события ввода scrcpy, буфер обмена, телеметрия, расчёт clock-offset. |
| `crates/core-audio` | Rust `rlib` | Аудио-пайплайн 48 кГц: Opus и PCM (`s16le`), нейросетевое шумоподавление `nnnoiseless` (RNNoise), VAD / Noise Gate с гистерезисом, усиление (`-20..+24 дБ`), soft-knee лимитер, Peak/RMS для VU-метра, lock-free SPSC jitter-буфер. |
| `crates/windows-vcam` | Rust `cdylib` + `rlib` (`windows_vcam.dll`) | Нативная in-process COM DLL на `windows-rs` для Windows 11 Media Foundation Virtual Camera (`MFCreateVirtualCamera`), загружаемая **динамически** через `LoadLibraryW` / `GetProcAddress` (`mfsensorgroup.dll`), чтобы приложение без падений запускалось на Windows 10. Читает кадры `NV12` из `vcam_ring.shm`, вписывает вертикальное видео (`9:16 → 16:9` pillarbox BT.709) и рисует встроенный standby/privacy кадр. |
| `crates/windows-app` | Rust `bin` (`GubCam.exe`) | Десктопное приложение Windows (`portable.flag` / `--portable` и установленный режим): менеджер устройств, автотуннель `adb reverse` (с резервными портами / `--port <N>`), mDNS/UDP discovery, Wi-Fi AEAD-шифрование, аппаратный декодер, GPU-конвейер `wgpu` (DX12, WGSL + `.cube` 3D LUT), UI-слой `m3e_ui`, окно **Clean Feed**, Event-driven WASAPI вывод, запись `.mkv` без перекодирования, снимки `.png`, системный трей, глобальные хоткеи, автоостановка встроенного `adb.exe` при выходе, single-instance mutex и ротация `gubcam.log`. |
| `crates/android-core` | Rust `cdylib` + `rlib` (`libandroid_core.so`) | Нативное ядро Android (`arm64-v8a`, `armeabi-v7a`): JNI Direct `ByteBuffer` fast-path для видео и аудио с минимальным копированием в куче JVM и общими типами `core-proto` / `core-audio`. |
| `android-app/` | Android APK (Kotlin + Compose) | Клиент на Jetpack Compose (`androidx.compose.material3:1.4.0`, Material 3 Expressive): `Camera2`, `MediaCodec` (4-уровневый fallback для широкой совместимости с OEM HAL), `AudioRecord`, `MediaProjection` + `AudioPlaybackCapture` (Wi-Fi fallback), `AccessibilityService` (Wi-Fi ввод), `ForegroundService` (`camera` / `microphone` / `mediaProjection`), `NsdManager` + UDP discovery, QR-сканер, OLED Blackout и встроенный `GubCamLogger`. |
| `android-scrcpy-agent/` | Android DEX/JAR (`gubcam-agent.jar`) | Компактный агент без UI, запускаемый через `adb shell app_process` с правами `shell` (`UID 2000`, без root и окон подтверждения): захват экрана через `VirtualDisplay`, системный звук Android 11+, инъекция мыши/тача (`InputManager`), виртуальная **UHID-клавиатура** (`/dev/uhid`) для ввода кириллицы/Unicode без буфера обмена и `Stay Awake`. |
| `installer/` | NSIS 3 (`gubcam.nsi`) | Скрипт установщика и чистого деинсталлятора Windows (UTF-8, все 4 секции включены по умолчанию, безопасная остановка `adb.exe`, переименование занятой `windows_vcam.dll` в `.old*` с `Delete /REBOOTOK` при обновлении/удалении). |

---

## 3. Ключевые архитектурные решения

### 3.1 UI-стек Windows: `winit 0.30` + `wgpu` (DX12) + `egui 0.38` + `m3e_ui`

- **`winit 0.30` (`ApplicationHandler`) + `egui 0.38` + `egui-wgpu`:** immediate-mode архитектура позволяет напрямую рендерить пружинные переходы `SpringSolver` без лишнего дерева сообщений, лениво подключать `AccessKit` (Windows UIA) по запросу ОС и привязывать готовые GPU-текстуры без копирования пикселей через `egui_wgpu::Renderer::register_native_texture`.
- **Собственный слой `crates/windows-app/src/m3e_ui/`:**
  - `SpringSolver`: *Spatial* пружины (с мягким overshoot) и *Effects* пружины (критическое демпфирование без отскока).
  - Генератор тональной палитры **HCT** с read-only чтением системного акцента Windows и поддержкой Light/Dark/System тем.
  - Локализация (`System` автоопределение, переключение `Русский` / `English`).
- **Анти-VRR / G-Sync композитинг (`DirectComposition`):**
  - Оба окна (`Main` и `Clean Feed`) создают DX12-свопчейн с `DxgiFromVisual` + `CompositeAlphaMode::PreMultiplied` + `PresentMode::Fifo`.
  - Это не позволяет Windows 11 переводить окно в Independent Flip / MPO и устраняет просадки герцовки на мониторах с VRR/G-Sync.
  - В окне `Main` рендер YUV-прохода и UI объединён в один `CommandEncoder` / один `queue.submit()` на кадр, а `Clean Feed` рендерит видео без единого элемента HUD — для захвата в OBS Studio рекомендуется метод **`Windows 10/11 (WGC)`**.

### 3.2 Установщик Windows: NSIS 3

- `installer/gubcam.nsi` (UTF-8, компилируется с `/INPUTCHARSET UTF8`) устанавливает приложение, `windows_vcam.dll`, `gubcam-agent.jar`, `adb.exe` (`AdbWinApi.dll` / `AdbWinUsbApi.dll`), примеры `.cube` LUT и скрипты `scripts/install_vcam.ps1` / `scripts/uninstall_vcam.ps1`.
- Все 4 компонента (Ядро + ADB, Виртуальная камера, Ярлыки, Автозапуск в трее) включены по умолчанию.
- При обновлении или удалении установщик останавливает `adb.exe` (`kill-server` → `taskkill`) и `FrameServer`; если `windows_vcam.dll` остаётся занята открытым процессом (например Discord/OBS), она переименовывается в `windows_vcam.dll.old*` и помечается на удаление при перезагрузке (`Delete /REBOOTOK`).
- Если пользователь снял галочку виртуальной камеры при установке, при первом запуске на Windows 11 (и при попытке включить тумблер в настройках/трее) приложение предлагает установить компонент в один клик через UAC (`runas`).

### 3.3 Android NDK и FFI-граница

- `crates/android-core` собирается под `arm64-v8a` и `armeabi-v7a` с помощью `cargo-ndk`.
- Видеокадры `MediaCodec.getOutputBuffer()` и аудиобуферы `AudioRecord` передаются в Rust через direct `java.nio.ByteBuffer` (`GetDirectBufferAddress`) без лишних аллокаций в JVM.

---

## 4. Детальная архитектура пайплайнов

### 4.1 Видеопайплайн

```mermaid
flowchart TD
    subgraph Source["Источник Android"]
        A1["Камера: Camera2 -> Surface -> MediaCodec\n(H.264/HEVC, lowLatency, B-frames=0)"]
        A2["Экран (USB ADB): VirtualDisplay -> MediaCodec"]
        A3["Экран (Wi-Fi): MediaProjection -> MediaCodec"]
    end

    Net["core-proto Channel::Video\n(Annex-B AU + PTS + CaptureTimestamp)"]
    Remux["Опциональный MKV Remuxer\n(запись без перекодирования)"]

    subgraph WinDecode["Декодирование на Windows"]
        MFDX["Media Foundation HW MFT (H.264 / HEVC)\nIMFDXGIDeviceManager (D3D11VA NV12)"]
        SWDec["CPU Fallback: OpenH264 (H.264)"]
        Pool["Пул переиспользуемых NV12-буферов"]
    end

    subgraph GPU["wgpu DX12 Master Pass (WGSL)"]
        Shader["1. NV12 -> RGB (BT.709 / BT.601)\n2. Brightness / Contrast / Saturation / WB / Sharpen\n3. 3D .cube LUT\n4. Поворот (0/90/180/270) + Mirror X/Y\n5. Freeze Frame / Privacy Shield"]
        MasterTex["Master GPU Texture (Rgba8Unorm)"]
    end

    UIView["Главное окно (egui_wgpu zero-copy)"]
    CFView["Окно Clean Feed (DirectComposition)"]
    NV12Pass["WGSL Rgba8Unorm -> NV12 Readback\n(ТОЛЬКО если active_consumers > 0)"]
    Ring["Shared Memory 3-Slot NV12 Ring\n(vcam_ring.shm)"]

    A1 & A2 & A3 --> Net
    Net --> Remux
    Net --> MFDX
    MFDX -- "fallback" --> SWDec
    MFDX & SWDec --> Pool --> Shader --> MasterTex
    MasterTex --> UIView
    MasterTex --> CFView
    MasterTex --> NV12Pass --> Ring
```

- **Совместимость энкодеров Android:** при старте `CameraVideoStreamer` и `ScreenProjectionStreamer` проверяют `FEATURE_LowLatency`, перебирают кандидаты из `MediaCodecList` (аппаратные раньше программных), используют 4-уровневый fallback (`optimal-cbr` → `compat-vbr` → `minimal` → `minimal-aligned`) и при необходимости откатываются с `HEVC` на `AVC`. Пользовательский выбор FPS ограничен `30 / 60`.
- **Защита от перегрева (`ThermalGuard`):** при `≥ 41.0 °C` (или Android thermal status `≥ 2`) поток ограничивается до `1080p @ 30 FPS`, при `≥ 44.0 °C` (`≥ 3`) — до `720p @ 30 FPS` с выключением фонарика, с восстановлением исходного профиля (включая `HEVC`) при `≤ 38.5 °C`.
- **Превью и обработка возврата из фона:** `CameraVideoStreamer` сериализует открытие камеры на `cameraHandler` с флагом `cameraOpening` и ретраями для `ERROR_CAMERA_IN_USE` / `ERROR_MAX_CAMERAS_IN_USE`. Для превью на телефоне `choosePreviewBufferSize()` выбирает поддерживаемый HAL-размер `SurfaceTexture` (`<= 1280×720`) с точным совпадением пропорций, чтобы фронтальные камеры не подменяли 1080p-превью на 4:3.
- **Соотношение сторон (`aspect_mode`):** GPU-кроп (`Оригинал / 16:9 / 4:3 / 1:1`) применяется к превью, Clean Feed, виртуальной камере и `.png`, не меняя сырую `.mkv`-запись, сохраняется при сбросе цвета и автоматически отключается в режиме `ScreenMirror`.
- **Запись `.mkv` и снимки `.png`:** файлы создаются атомарно через `create_new` (суффиксы `_1`, `_2`, …), кодек заголовка синхронизируется с реальным `VideoConfig` (при смене кодека на лету запись разделяется на новый файл), 0-байтовые записи удаляются с ошибкой, а видео и системный звук режима «Экран» используют общую монотонную шкалу PTS.
- **Пул буферов на Windows:** `FramePool` переиспользует выделенные NV12-буферы без новых аллокаций `Vec<u8>` на каждый кадр.
- **Политика кадров:** для превью, `Clean Feed` и `VCam` действует принцип *latest-frame wins* — минимальная задержка без накопления очереди.

### 4.2 Виртуальная камера Windows (`crates/windows-vcam`)

COM-сервер `windows_vcam.dll` загружается системной службой **`Windows Camera Frame Server`** (`Session 0`, `LOCAL SERVICE`), тогда как `GubCam.exe` работает в пользовательской сессии (`Session 1`).

- **Межсессионный IPC:** общий файл `vcam_ring.shm` фиксированного размера **`37 328 896` байт** (`4096 B` заголовок + 3 слота `3840×2160 NV12` по `12 441 600 B`). Путь читается из `HKLM\SOFTWARE\GubCam\VCam\RingPath` (в установленном режиме: `%ProgramData%\GubCam\ipc\vcam_ring.shm`). В портативном режиме без регистрации используется локальный файл `data\vcam_ring.shm`.
- **Динамическая загрузка и категории DirectShow:** экспорт `mfsensorgroup.dll!MFCreateVirtualCamera` ищется в рантайме (`LoadLibraryW` + `GetProcAddress`), поэтому на Windows 10 приложение стартует чисто и отключает тумблер VCam с подсказкой. В `MFCreateVirtualCamera` передаются `categories = NULL, categoryCount = 0`, чтобы Windows 11 автоматически регистрировала **все три** стандартные категории (`KSCATEGORY_VIDEO_CAMERA`, `KSCATEGORY_VIDEO`, `KSCATEGORY_CAPTURE`) — это необходимо для видимости камеры не только в Media Foundation (**Discord**), но и в DirectShow (**Telegram Desktop**, **OBS Studio** `win-dshow`).
- **Установка и удаление в 1 клик:** в Настройках доступны кнопки установки и удаления виртуальной камеры (UAC `runas`); перед удалением `GubCam.exe` освобождает дескриптор `vcam_ring.shm`, а успех проверяется по фактическому снятию `CLSID` (без ложной ошибки `exit code 1`, если файл удерживается `FrameServer`). Стартовое окно предложения установки содержит чекбокс «Не показывать снова».
- **Совместимость с Discord / Zoom / OBS:** реализован `IMFSampleAllocatorControl`, временные метки берутся через `MFGetSystemTime()`, порядок событий в `Start()` строго соблюдает контракт Media Foundation, а вертикальный поток `9:16` вписывается в ландшафтный `16:9` через билинейный скейлинг с чёрными полями BT.709 (без растягивания).
- **Заглушка ожидания:** при выключенном видеопотоке (`AudioOnly`, отключение, `Privacy Shield`) или протухшем heartbeat (`> 1500 мс`) `windows_vcam.dll` отдаёт тёмный SDF-кадр ожидания вместо зависшего последнего кадра.

### 4.3 Аудиопайплайн (`crates/core-audio` + WASAPI)

- **Автовыбор кодека:** `USB → PCM 48 кГц` (минимальная задержка), `Wi-Fi → Opus 10 мс`.
- **DSP цепочка (`core-audio`):** adaptive SPSC jitter-буфер → `nnnoiseless` (RNNoise, окна по `480` сэмплов = `10 мс`) → Noise Gate / VAD с гистерезисом → Gain (`-20..+24 дБ`) → soft-knee лимитер → расчёт Peak/RMS для VU-метра → опциональное самопрослушивание.
- **Вывод WASAPI:** event-driven `IAudioClient` в отдельном потоке с приоритетным автопоиском виртуального кабеля (**VB-Cable**, **Virtual Audio Cable / VAC**, **VoiceMeeter**, **Steam Streaming**) и fallback на системные динамики/наушники.
- **Системный звук экрана (Android 11+):** отдельный переключатель в настройках (включён по умолчанию) направляет внутренний звук режима «Экран» напрямую в динамики/наушники ПК в обход голосового шумоподавления микрофона.
- **Режим «Только звук»:** полностью закрывает `CameraDevice` и `MediaCodec`, работая в лёгком `ForegroundService(microphone)`.

### 4.4 Экран и управление (`scrcpy`)

| Возможность | Режим 3A: **USB ADB (`gubcam-agent.jar`)** | Режим 3B: **Wi-Fi (In-App fallback)** |
|---|---|---|
| **Запуск** | Автоматический `adb push` + `adb shell app_process` | `MediaProjectionManager.createScreenCaptureIntent()` |
| **Захват видео** | `VirtualDisplay` → `MediaCodec` (`H.264`/`HEVC`) | `MediaProjection` → `MediaCodec` (`H.264`/`HEVC`) |
| **Системный звук** | Android 11+ через агента | `AudioPlaybackCapture` (Android 10+) |
| **Мышь и мультитач** | `InputManager.injectInputEvent` + виртуальный 2-й палец (`Ctrl+drag`) | Опциональный `AccessibilityService` (`dispatchGesture`) |
| **Клавиатура и кириллица** | Виртуальная **UHID-клавиатура** (`/dev/uhid`, `gubcam-keyboard`, `KEYCODE_LANGUAGE_SWITCH`) — ввод без касания буфера обмена | `AccessibilityService` ввод текста / синхронизация буфера |
| **Питание экрана** | `Stay Awake` (переключатель в нижнем доке) | `FLAG_KEEP_SCREEN_ON` / OLED Blackout |
| **Передача файлов** | `adb push` в `/sdcard/Download/` и `adb install -r` для `.apk` | Чанками по `Channel::ClipboardFile` |

---

## 5. Запись, настройки, логирование и изоляция

- **Запись и снимки:** `.mkv` remux без перекодирования (с раздельным выбором кодека записи `Как в трансляции` / `H.264` / `H.265`) и снимки `.png` в пользовательскую папку.
- **Сохранение настроек:** файл `settings.cfg` хранит язык, тему, сворачивание в трей, формат и кодеки видео, папку записей, состояние VCam, настройки окна захвата, флаги DSP, усиление, порог VAD, самопрослушивание, выбранное аудиоустройство и статус подсказки установки VCam.
- **Встроенное логирование без ADB:**
  - Windows: `<data_dir>\gubcam.log` (лимит `4 МиБ`, ротация в `gubcam.prev.log`) + кнопки **«Открыть лог»** и **«Скопировать лог»** в настройках.
  - Android: кольцевой буфер `600` строк + `cacheDir/gubcam_android.log` (`512 КиБ`, ротация в `.prev.log`) + заголовок с устройством и списком энкодеров + кнопки **«Скопировать»** и **«Поделиться»** в настройках.
- **Портативный режим (`portable.flag` или `--portable`):** если рядом с `GubCam.exe` присутствует маркер `portable.flag` (кладётся только в `GubCam-*-portable-win64.zip`) либо передан флаг `--portable`, программа хранит `settings.cfg`, логи, `captures/` и локальный `vcam_ring.shm` в `.\data\`. При выходе из приложения встроенный фоновый `adb.exe` автоматически останавливается (`adb kill-server`), чтобы папку можно было сразу перемещать или удалять.
- **Сетевой порт:** по умолчанию используется `TCP 51740`; поддерживается CLI-флаг `--port <N>` и автоматический выбор резервного порта (`[48740, 48741, 41740, 0]`), если `51740` зарезервирован Windows/Hyper-V.
- **Защита от дублей:** Win32 named mutex `Local\GubCam_Host_SingleInstance_v1` предотвращает запуск второй копии `GubCam.exe`.

---

## 6. Релизный CI/CD (`GitHub Actions`)

Сборка релизов автоматизирована в `.github/workflows/release.yml`:
1. **`build-android-and-agent` (`ubuntu-latest`):** собирает `gubcam-agent.jar` (`javac --release 11` + `d8`), Rust `libandroid_core.so` (`arm64-v8a`, `armeabi-v7a` через `cargo-ndk`), релизный APK и подписывает его ключом из Secrets (`ANDROID_KEYSTORE_B64`).
2. **`build-windows` (`windows-latest`):** прогоняет `cargo test`, собирает `windows_vcam.dll` с `+crt-static` и `windows-app`, скачивает официальный `platform-tools` (`adb.exe`), упаковывает `GubCam-*-portable-win64.zip` (с `portable.flag`) и собирает установщик `GubCam-*-Setup.exe` через NSIS 3 (`/INPUTCHARSET UTF8`).
3. **`publish-release` (`ubuntu-latest`):** извлекает раздел `## [X.Y.Z]` из `CHANGELOG.md` (двуязычные заметки RU + EN) и создаёт/обновляет релиз в GitHub. Поддерживаются два режима:
   - ручной `workflow_dispatch` с `draft=true` (скрытый черновик для предварительной проверки);
   - пуш тега `v*.*.*` (публичный релиз).
