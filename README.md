# Spotik

Минималистичный, производительный нативный клиент Spotify и локальной музыки для **Windows 11**, написанный на **Rust**.

## Архитектурные решения и исследование экосистемы

Перед выбором стека были изучены актуальные проекты:
- **librespot (`0.8.0`)** — эталонная Rust-реализация протокола Spotify (OAuth PKCE, Connect, стриминг Ogg Vorbis).
- **spotify-player / ncspot** — быстрые клиенты на Rust + `librespot` с минимальным потреблением RAM.
- **Spotifast / Spotifine / Spotix** — современные нативные GUI-клиенты на Rust (`egui`/`iced`) без Electron/Chromium: ~40–150 MB RAM, мгновенный старт, ~0% CPU в простое.
- **Spotube / Nuclear** — модульный подход с разделением источников метаданных и аудио.
- **Spicetify** — подтверждает спрос на чистый интерфейс без рекомендательного шума, встроенный эквалайзер, синхронные тексты и горячие клавиши.

### Почему выбран этот стек
| Слой | Выбор | Причина |
|---|---|---|
| GUI | `eframe` + `egui` (`0.38`, `wgpu`/DX12) | Мгновенный запуск, нативный DX12, ~0% idle CPU благодаря умному repaint-планировщику |
| Локальный аудио-движок | `rodio 0.21` + `symphonia` + `lofty 0.26` | Единый граф зависимостей с `librespot 0.8`, WASAPI, FLAC/MP3/OGG/OPUS/M4A/WAV |
| DSP | Собственный 10-полосный peaking biquad EQ | Нулевые аллокации в аудио-потоке, 7 пресетов, скорость 0.5x–2.0x |
| Spotify API & Auth | `reqwest 0.13` (`native-tls`/Schannel) + OAuth 2.0 PKCE | Без OpenSSL/CMake на Windows, авто-обновление токенов, хранение в Windows Credential Manager (`keyring`) |
| Тексты песен | `lrclib.net` + LRC парсер + дисковый кэш | Синхронизированные тексты с автопрокруткой и перемоткой по клику |
| Обложки | LRU-кэш текстур + дисковый кэш + извлечение акцентного цвета | Динамическая тема под текущий трек без лишней нагрузки на VRAM/RAM |
| Windows 11 | DWM dark titlebar + rounded corners + SMTC (`souvlaki`) | Аппаратные медиа-клавиши, отображение трека на оверлее громкости |

## Возможности
- **Два источника в одном интерфейсе**: Spotify (библиотека, Liked Songs, плейлисты, альбомы, поиск, управление Spotify Connect устройствами) + локальные папки (`FLAC`, `MP3`, `OGG`, `OPUS`, `M4A`, `WAV`).
- **Виртуализированные таблицы треков** (`ScrollArea::show_rows`) — плавно работают на библиотеках 10 000+ треков.
- **10-полосный параметрический эквалайзер** + 7 пресетов (`Flat`, `Bass Boost`, `Vocal`, `Electronic`, `Rock`, `Acoustic`, `Late Night`) + регулировка скорости (0.5x–2.0x).
- **Минималистичный аудио-визуализатор** в плеер-баре (без тяжёлых FFT-аллокаций).
- **Синхронизированные тексты песен (LRCLIB)** с автоскроллом и перемоткой по клику.
- **Command Palette (`Ctrl+K`)** для мгновенной навигации и запуска треков.
- **Безопасность**: токены Spotify сохраняются в системном **Windows Credential Manager**, а не в открытом файле конфигурации.

## Сборка и запуск

```powershell
# Проверка и тесты
cargo test

# Релизная сборка (оптимизирована по размеру и скорости)
cargo build --release

# Запуск
.\target\release\spotik.exe
```

## Подключение Spotify (OAuth 2.0 PKCE)
1. Создайте приложение в [Spotify Developer Dashboard](https://developer.spotify.com/dashboard) (в актуальном Development Mode требуется подписка Premium).
2. Добавьте Redirect URI: `http://127.0.0.1:8888/callback`
3. Откройте **Settings → Spotify Account** в Spotik, вставьте `Client ID` и нажмите **Sign in with Spotify (PKCE)**.

## Горячие клавиши
- `Space` — Play / Pause
- `Ctrl + K` — Command Palette
- `Left / Right` — перемотка ±5 секунд
- `Ctrl + Left / Right` — предыдущий / следующий трек
- `Ctrl + Up / Down` — громкость ±5%
- `M` — Mute / Unmute
- `L` — открыть/скрыть тексты песен
- `Q` — открыть/скрыть очередь

## Структура проекта
```
src/
├── main.rs            # Точка входа, Tokio runtime, eframe
├── app.rs             # SpotikApp, асинхронный цикл событий, горячие клавиши, UI-панели
├── theme.rs           # Тёмная палитра Windows 11 Obsidian и динамический акцент
├── models.rs          # Унифицированные доменные модели
├── config.rs          # TOML-конфигурация и Windows Credential Manager
├── cache.rs           # LRU-кэш обложек, дисковый кэш, извлечение доминантного цвета
├── lyrics.rs          # Клиент LRCLIB, парсер LRC, дисковый кэш
├── smtc.rs            # Windows 11 System Media Transport Controls (медиа-клавиши)
├── audio/
│   ├── mod.rs         # Локальный аудио-движок rodio + WASAPI + EqSource
│   ├── eq.rs          # 10-полосный biquad-эквалайзер
│   └── local.rs       # Рекурсивный сканер папок и извлечение тегов/обложек (lofty)
├── spotify/
│   ├── mod.rs
│   ├── auth.rs        # OAuth 2.0 PKCE loopback-сервер и обновление токенов
│   └── api.rs         # Асинхронный Spotify Web API клиент с обработкой 429
└── ui/
    ├── mod.rs
    ├── icons.rs       # Векторные иконки через egui::Painter
    └── track_table.rs # Виртуализированная таблица треков с сортировкой и контекстным меню
```
