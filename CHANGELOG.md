# Changelog

## [0.1.0] — 2026-12-27

Первый релиз **GubCam** для Windows 10/11 и Android 10+.

- Режим **Камера + Звук**: H.264/H.265, 480p–4K, 24/30/60 FPS, автобитрейт, выбор объективов, фокус по клику, поворот/зеркало, Privacy Shield, Freeze Frame, 3D LUT и цветокоррекция.
- Режим **Только звук**: автокодек (PCM 48 кГц по USB / Opus 10 мс по Wi-Fi), шумоподавление RNNoise, Noise Gate / VAD, Gain, лимитер и автопоиск виртуального аудиокабеля (VB-Cable / VAC / VoiceMeeter).
- Режим **Экран (scrcpy)**: USB ADB (`gubcam-agent.jar`) и Wi-Fi (`MediaProjection` + `AccessibilityService`), ввод с мыши/клавиатуры, передача файлов Drag-and-Drop, вывод системного звука Android 11+ в динамики ПК.
- **Окно захвата (Clean Feed)** для OBS (WGC) и **Виртуальная камера Windows 11** (`MFCreateVirtualCamera`) с установкой в 1 клик.
- Шифрование Wi-Fi передачи (**X25519 + HKDF-SHA256 + ChaCha20-Poly1305**) с защитой от подмены и replay-атак.
- Запись в `.mkv` без перекодирования, скриншоты `.png`, системный трей, портативный режим (`--portable`) и встроенный сбор логов на Windows и Android.
