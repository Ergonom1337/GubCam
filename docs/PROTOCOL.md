# PROTOCOL — Спецификация сетевого протокола, scrcpy-канала и Shared Memory IPC

Документ описывает бинарный протокол **GubCam (`core-proto` v1)** между Android-клиентом (`crates/android-core` и `android-scrcpy-agent`) и Windows-хостом (`crates/windows-app`), а также бинарный формат межпроцессного буфера (`vcam_ring.shm`) между `windows-app` и `crates/windows-vcam`.

Все целочисленные поля сетевого протокола кодируются в **Little-Endian (LE)**.

---

## 1. Транспортный уровень, обнаружение и сопряжение

### 1.1 Транспорты
1. **USB (ADB — минимальная задержка):**
   - **Основное приложение (`android-app`, режимы `CameraAudio` и `AudioOnly`):** Windows-хост в фоне поддерживает `adb reverse tcp:51740 tcp:<listen_port>` (плюс `tcp:<listen_port> tcp:<listen_port>`, если активен резервный порт), благодаря чему запуск трансляции работает и с ПК, и кнопкой на смартфоне.
   - **ADB-агент (`android-scrcpy-agent`, режим `ScreenMirror`):** передаёт кадры через локальный сокет в том же framing `core-proto` v1, что позволяет Windows-хосту использовать единый парсер и декодер. Для двустороннего переключения режимов с телефона обратно на ПК используется локальный TCP control-канал `127.0.0.1:51749` (команды `'C'` — камера, `'A'` — звук, `'S'` — стоп).
2. **Wi-Fi (TCP):**
   - Основное соединение: **TCP порт `51740`** по умолчанию (`TCP_NODELAY = 1`; переопределяется флагом `--port <N>` либо автоматически откатывается на `[48740, 48741, 41740, 0]`, если `51740` занят или зарезервирован Windows/Hyper-V) — передаёт `Handshake`, `Control`, `Video`, `Audio`, `ScrcpyInput`, `Telemetry` и `ClipboardFile`.
   - *(В планах: опциональный UDP media fast-path для сверхнизкой задержки аудио/видео с восстановлением через NACK.)*

### 1.2 Автообнаружение Wi-Fi
- **mDNS / DNS-SD (`NsdManager`):** сервис `_gubcam._tcp.local.` с `TXT`-записями (`v=1`, `id`, `name`, `role=host|client`, `caps=cam,mic,screen`, `fp`).
- **UDP-обнаружение в LAN:** порт **`51742`** для быстрого обнаружения хоста внутри локальной подсети.

### 1.3 Формат QR-кода сопряжения
Главное окно Windows генерирует QR-код с URI:
```text
gubcam://pair?v=1&ips=192.168.1.42,192.168.56.1&port=51740&tok=<base64url_128bit>&pk=<base64url_x25519_32b>
```
- `ips` — список локальных IPv4/IPv6 адресов ПК.
- `tok` — одноразовый токен сессии сопряжения.
- `pk` — публичный ключ X25519 хоста, используемый для согласования ключей AEAD-шифрования Wi-Fi сессии.

---

## 2. Рукопожатие и шифрование (`Channel 0: Handshake`)

```mermaid
sequenceDiagram
    participant C as Android Client
    participant H as Windows Host

    C->>H: 1. ClientHello (proto_ver=1, device_uuid, device_name, transport_kind, client_eph_x25519_pk, nonce_c)
    H->>C: 2. ServerHello (host_uuid, host_name, auth_mode: QR_TOKEN | USB_TRUSTED, host_eph_x25519_pk, nonce_s)
    Note over C,H: ECDH(X25519) -> HKDF-SHA256(salt=nonce_c||nonce_s, info="gubcam-v1-aead-keys")\n-> tx/rx ключи ChaCha20-Poly1305 (по 32 B на направление)
    C->>H: 3. ClientAuth (AEAD на Wi-Fi: auth_tag, initial_mode, capabilities_summary)
    H->>C: 4. ServerAuthAck (AEAD на Wi-Fi: status=OK | ERR_*, issued_token_opt, session_config)
```

- **AEAD-шифрование по Wi-Fi (`X25519 + HKDF-SHA256 + ChaCha20-Poly1305`):**
  - При `transport_kind = WifiTcp` все пакеты после `ServerHello` (включая `ClientAuth`, `ServerAuthAck`, управление, ввод, буфер обмена, телеметрию, видео и аудио) шифруются с флагом `FLAG_ENCRYPTED` (`0x01`).
  - Формат зашифрованного payload: `[counter: u64 LE (8 B) | ciphertext | Poly1305 tag (16 B)]`.
  - Nonce (`12 B`): `[dir (1=C→H, 2=H→C), channel_id, 0, 0, counter_le[0..8]]`.
  - AAD (`12 B`): первые 12 байт `FrameHeader` с установленным битом `FLAG_ENCRYPTED` (защита заголовка от подмены).
  - Приёмная сторона проверяет строгую монотонность `counter` (защита от replay-атак) и отклоняет незашифрованные пакеты.
  - По доверенному локальному USB-туннелю (`127.0.0.1` / `localabstract`) шифрование отключено для нулевого CPU-оверхеда.
  - **Защита активной сессии:** входящее TCP-соединение завершает `perform_server_handshake` (таймаут `5 с`) **до** замены текущей активной сессии, поэтому случайные зонды и сбойные клиенты не обрывают стрим.

---

## 3. Единый бинарный заголовок кадра (`FrameHeader` — 16 байт)

Каждый пакет любого канала начинается со строго выровненного 16-байтного заголовка:

```text
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|         magic (0x4743)        |ver(4) |chan(4)|     flags     |  Bytes 0..3
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|           msg_type            |          device_slot          |  Bytes 4..7
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                              seq                              |  Bytes 8..11
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|                          payload_len                          |  Bytes 12..15
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

| Смещение | Размер | Тип (LE) | Поле | Описание |
|---|---|---|---|---|
| `0` | `2` | `u16` | `magic` | Константа `0x4743` (ASCII `"GC"` в LE). Позволяет детектировать рассинхронизацию потока. |
| `2` | `1` | `u8` | `ver_chan` | Старшие 4 бита: версия протокола (`1`). Младшие 4 бита: `ChannelId` (`0..15`). |
| `3` | `1` | `u8` | `flags` | Битовая маска флагов кадра. |
| `4` | `2` | `u16` | `msg_type` | Тип сообщения внутри данного `ChannelId`. |
| `6` | `2` | `u16` | `device_slot` | Индекс логического потока (`0` по умолчанию). |
| `8` | `4` | `u32` | `seq` | Монотонно растущий номер пакета отдельно для каждого `ChannelId`. |
| `12` | `4` | `u32` | `payload_len` | Размер тела пакета в байтах (`MAX_PAYLOAD_LEN = 16_777_216`). |

### Таблица `ChannelId` (4 бита)
- `0x0` — `Handshake` (рукопожатие, keepalive `Ping`/`Pong`)
- `0x1` — `Control` (переключение режимов, команды и состояние Camera2, настройки звука/DSP)
- `0x2` — `Video` (CSD SPS/PPS/VPS, кадры H.264/HEVC, обратная связь PLI/ABR)
- `0x3` — `Audio` (конфигурация аудио, пакеты Opus / PCM 48 кГц)
- `0x4` — `ScrcpyInput` (мышь, мультитач / pinch-to-zoom, клавиши, текст, системные кнопки)
- `0x5` — `Telemetry` (синхронизация часов, батарея, температура, FPS, дропы)
- `0x6` — `ClipboardFile` (двусторонний буфер обмена, передача файлов и `.apk` чанками)

### Общие биты `flags` (`u8`)
- `0x01` (`FLAG_ENCRYPTED`) — payload зашифрован `ChaCha20-Poly1305` (активен для Wi-Fi TCP).
- `0x02` (`FLAG_KEYFRAME`) — для `Video`: ключевой кадр (`IDR`).
- `0x04` (`FLAG_CONFIG`) — пакет содержит конфигурацию кодека (`CSD`: SPS/PPS/VPS).
- `0x08` (`FLAG_FRAG_MORE`) — зарезервирован для фрагментации UDP.
- `0x10` (`FLAG_ACK_REQ`) — запрос немедленного подтверждения обработки команды.

---

## 4. Канал управления (`Channel 1: Control`)

Сериализация структур использует `postcard` / компактный детерминированный бинарный формат.

### 4.1 Переключение режимов (`msg_type = 0x0100..0x010F`)
- **`0x0101` `SetOperatingModeReq` (PC ↔ Phone):** целевой режим (`CameraAudio`, `AudioOnly`, `ScreenMirror`), флаги аудио и профили.
- **`0x0102` `SetOperatingModeAck`:**
  - `CameraAudio → AudioOnly`: Android закрывает `CameraCaptureSession`, `CameraDevice` и `MediaCodec`, сохраняя только аудиопоток и `ForegroundService(microphone)`.
  - `→ ScreenMirror`: в USB-режиме хост запускает `gubcam-agent.jar` (без `MediaProjection`), по Wi-Fi — запрашивает `MediaProjection` внутри `android-app`.

### 4.2 Управление камерой (`msg_type = 0x0110..0x013F`)
- **`0x0110` `CameraCapabilitiesReport` (Phone → PC):** список объективов (`camera_id`, `facing`, `lensType`), поддерживаемые разрешения, FPS, диапазоны зума, EV и наличие вспышки.
- **`0x0111` `CameraControlCmd` (PC ↔ Phone)** и **`0x0112` `CameraStateSync`:**
  - `SelectLens`, `SetStreamFormat` (`width`, `height`, `fps`, `codec`, `bitrate_kbps` — `0` = Auto), `TapToFocus`, `SetFocus`, `SetExposure`, `SetWhiteBalance`, `SetZoom`, `SetTorch`, `SetOrientationMirror`, `SetPrivacyShield`.

### 4.3 Управление звуком и DSP (`msg_type = 0x0140..0x014F`)
- **`0x0140` `AudioControlCmd` (PC ↔ Phone):** `SetMuted`, `SelectAndroidMicSource`, `UpdateDspConfig`.

---

## 5. Видеоканал (`Channel 2: Video`)

### 5.1 `0x0201` `VideoConfigPayload` (`flags |= FLAG_CONFIG`)
```text
Offset  Size  Type   Field
0       1     u8     codec          (1 = H.264 AVC Annex-B, 2 = H.265 HEVC Annex-B)
1       1     u8     color_space    (1 = BT.709 Limited, 2 = BT.709 Full, 3 = BT.601 Limited, 4 = BT.601 Full)
2       2     u16    width          (кодированная ширина в пикселях)
4       2     u16    height         (кодированная высота в пикселях)
6       2     u16    fps_x100       (например, 6000 = 60.00 FPS)
8       2     u16    sensor_rot_deg (0, 90, 180, 270)
10      2     u16    csd_len        (длина буфера SPS/PPS[/VPS])
12      N     [u8]   csd_bytes      (Annex-B NAL с префиксами 00 00 00 01)
```

### 5.2 `0x0202` `VideoFramePayload`
```text
Offset  Size  Type   Field
0       8     u64    pts_us             (Presentation Timestamp в мкс)
8       8     u64    capture_mono_us    (монотонные часы устройства)
16      4     u32    encode_duration_us (время кодирования MediaCodec в мкс)
20      2     u16    rotation_deg       (0/90/180/270)
22      2     u16    frame_flags        (bit 0: IDR, bit 1: mirror_x, bit 2: mirror_y)
24      N     [u8]   annexb_au_bytes    (один Access Unit в формате Annex-B)
```

### 5.3 `0x0210` `VideoFeedbackPayload` (PC → Phone)
- `RequestKeyframe` (`LossDetected | DecoderReset | RecordingStarted | NewConsumer`) → вызывает `PARAMETER_KEY_REQUEST_SYNC_FRAME`.
- `SetTargetBitrate` → вызывает `PARAMETER_KEY_VIDEO_BITRATE` без пересоздания энкодера.

---

## 6. Аудиоканал (`Channel 3: Audio`)

### 6.1 `0x0301` `AudioConfigPayload` (`flags |= FLAG_CONFIG`)
```text
Offset  Size  Type   Field
0       1     u8     codec            (1 = PCM_S16LE, 2 = Opus)
1       1     u8     channels         (1 = Mono, 2 = Stereo)
2       2     u16    frame_samples    (240 = 5 мс, 480 = 10 мс, 960 = 20 мс при 48 кГц)
4       4     u32    sample_rate_hz   (48000)
8       4     u32    opus_bitrate_bps (64000..128000 для Opus; 0 для PCM)
```

### 6.2 `0x0302` `AudioFramePayload`
```text
Offset  Size  Type   Field
0       8     u64    pts_us           (монотонный таймстемп в мкс)
8       1     u8     audio_flags      (bit 0: MUTED, bit 1: DISCONTINUITY)
9       1     u8     sender_vad_q8    (0..255)
10      2     i16    peak_dbfs_x100   (например, -1250 = -12.50 dBFS)
12      N     [u8]   audio_data       (Opus пакет либо PCM s16le)
```

Автовыбор профиля аудио:
- **USB:** `PCM_S16LE`, `48 000 Hz`, `480` сэмплов (`10 мс`).
- **Wi-Fi:** `Opus`, `48 000 Hz`, `480` сэмплов (`10 мс`).
- **Системный звук в режиме «Экран»:** передаётся отдельным каналом `send_system_audio_pcm_s16` (не глушится состоянием mute микрофона и не сбивает VU-метр микрофона) с общей монотонной шкалой PTS.

---

## 7. Канал ввода `scrcpy` (`Channel 4`) и буфер/файлы (`Channel 6`)

### 7.1 События ввода (`Channel 4`)
1. **`0x0401` `TouchPointerEvent` (28 байт):** `action`, `buttons`, `pressure_q16`, `pointer_id` (`-1` мышь, `-2` виртуальный второй палец для `Ctrl+drag`), нормализованные `norm_x`, `norm_y` (`0.0..1.0`), `display_id`.
2. **`0x0402` `ScrollEvent` (20 байт):** `norm_x`, `norm_y`, `hscroll`, `vscroll`, `buttons`.
3. **`0x0403` `KeyCodeEvent` (16 байт):** `action`, `flags`, `repeat`, `android_keycode`, `meta_state`.
   - В режиме **USB ADB (`gubcam-agent.jar`)** ввод клавиатуры работает через виртуальную **UHID-клавиатуру (`/dev/uhid`, `gubcam-keyboard`, `BUS_VIRTUAL`)** — символы кириллицы, латиницы, пунктуация и модификаторы (включая `KEYCODE_LANGUAGE_SWITCH` по `Alt+Shift`) проходят напрямую через раскладку Android **без перезаписи буфера обмена**.
4. **`0x0404` `TextInjectEvent`:** `utf8_len: u16` + `utf8_bytes` (используется для Wi-Fi fallback через `AccessibilityService`).
5. **`0x0405` `SystemControlEvent`:** `Home`, `Back`, `AppSwitch`, `Power`, `VolumeUp`, `VolumeDown`, `ExpandNotificationPanel`, `ExpandSettingsPanel`, `CollapsePanels`, `RotateDevice`, `SetStayAwake`.

### 7.2 Буфер обмена и передача файлов (`Channel 6`)
- **`0x0601` `ClipboardSet`:** `sequence_id`, `origin`, `auto_paste`, `utf8_text` (защита от эхо-цикла по хэшу).
- **Drag-and-Drop:**
  - В **USB ADB**: через комплектный `adb.exe` (`adb push` в `/sdcard/Download/` и `adb install -r` для `.apk`).
  - В **Wi-Fi**: потоковая отправка чанками `0x0610 FileStart` → `0x0611 FileChunk` → `0x0612 FileFinish` (без загрузки файла целиком в RAM). Приёмная сторона на Android проверяет имя файла, `offset` и итоговый размер, пишет во временный `.part`-файл (`sync_all` + атомарный rename) и копирует в `MediaStore.Downloads` вне главного потока.

---

## 8. Канал телеметрии (`Channel 5: Telemetry`)

1. **`0x0501` `ClockSyncPing` / `0x0502` `ClockSyncPong`:** 4 монотонные метки времени `(t1, t2, t3, t4)` для расчёта реального сетевого RTT (выводится в HUD как `RTT X ms`) и смещения часов:
   $$\text{RTT} = (t_4 - t_1) - (t_3 - t_2), \quad \Delta t_{\text{offset}} = \frac{(t_2 - t_1) + (t_3 - t_4)}{2}$$
2. **`0x0510` `DeviceHealthReport` (`1 Гц`):** `battery_percent`, `charging_state`, `battery_temp_decideg_c`, `android_thermal_status`, `cpu_usage_pct`, `tx_video_fps_x10`, `tx_bitrate_kbps`, `encoder_dropped_frames`.

---

## 9. Бинарный протокол Shared Memory IPC (`vcam_ring.shm`)

Между `crates/windows-app` (Session 1, писатель) и `crates/windows-vcam` (`windows_vcam.dll` внутри `Camera Frame Server`, Session 0 `LOCAL SERVICE`, читатель) используется lock-free кольцевой тройной буфер в отображаемом файле `vcam_ring.shm`.

### 9.1 Разметка памяти (`37 328 896` байт = `35.60 МиБ`)
- `0x0000_0000` (`4096 B`): `VCamSharedHeader` (`#[repr(C, align(64))]`)
- `0x0000_1000` (`12 441 600 B`): **Slot 0** (`NV12`, до `3840×2160`)
- `0x00BD_E000` (`12 441 600 B`): **Slot 1** (`NV12`)
- `0x017B_B000` (`12 441 600 B`): **Slot 2** (`NV12`)

### 9.2 Структура `VCamSharedHeader` и `VCamSlotMeta`
Все изменяемые поля — атомики:
```rust
#[repr(C, align(64))]
pub struct VCamSharedHeader {
    // Cache Line 0
    pub magic: AtomicU32,                 // 0x4743_564D ("GCVM")
    pub version: AtomicU32,               // 1
    pub max_width: AtomicU32,             // 3840
    pub max_height: AtomicU32,            // 2160
    pub slot_byte_capacity: AtomicU32,    // 12_441_600
    pub active_consumers: AtomicU32,      // Счётчик активных клиентов (Start/Stop)
    pub requested_fps_x100: AtomicU32,
    pub reserved_cl0: [u8; 36],

    // Cache Line 1
    pub producer_pid: AtomicU32,
    pub producer_state: AtomicU32,        // 0 = Offline, 1 = Streaming, 2 = PrivacyShield, 3 = Frozen
    pub producer_heartbeat_ms: AtomicU64, // GetTickCount64(), таймаут HEARTBEAT_TIMEOUT_MS = 1500
    pub published_seq: AtomicU64,
    pub latest_slot_idx: AtomicU32,       // 0, 1 или 2
    pub reading_slot_mask: AtomicU32,     // Три упакованных 8-битных счётчика читателей (bits 0..8, 8..16, 16..24)
    pub reserved_cl1: [u8; 32],

    // Cache Lines 2..4
    pub slots: [VCamSlotMeta; 3],         // По 64 байта на слот
}

#[repr(C, align(64))]
pub struct VCamSlotMeta {
    pub frame_seq: AtomicU64,             // Seqlock: 0 = пусто, нечётное = запись, чётное > 0 = готовый снимок (seq >> 1)
    pub timestamp_100ns: AtomicI64,
    pub width: AtomicU32,
    pub height: AtomicU32,
    pub stride_y: AtomicU32,
    pub stride_uv: AtomicU32,
    pub offset_uv: AtomicU32,
    pub color_matrix: AtomicU32,          // 1 = BT.709
    pub reserved: [u8; 20],
}
```

### 9.3 Гарантия чтения/записи без разрывов кадра
1. Если `active_consumers == 0`, GPU-проход `Rgba8Unorm → NV12` и PCIe readback не выполняются.
2. Писатель выбирает слот, не равный `latest_slot_idx` и с нулевым байтом-счётчиком читателей в `reading_slot_mask`, переводит `slot.frame_seq` в нечётное значение, копирует `Y`/`UV` плоскости и метаданные, затем фиксирует чётное `frame_seq`, `latest_slot_idx` и `published_seq` (`Release`).
3. Читатель (`windows_vcam.dll`) атомарно увеличивает свой 8-битный счётчик в `reading_slot_mask` через RAII-гард, проверяет чётность `frame_seq` до и после чтения (seqlock) и безопасно читает кадр даже при нескольких одновременных потребителях (например Discord + OBS).
4. При `producer_state != Streaming/Frozen` или устаревшем heartbeat (`> 1500 мс`) `windows_vcam.dll` автоматически отдаёт кэшированный SDF-кадр ожидания.
