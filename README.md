# Spotik

Минималистичный, производительный нативный клиент Spotify и локальной музыки для **Windows 11**, написанный на **Rust**.

## Архитектура (v0.14.0)

| Слой | Технология | Назначение |
|---|---|---|
| GUI | `eframe` + `egui` (`0.38`, `wgpu`/DX12) | Мгновенный запуск, нативный DX12, шрифты `Segoe UI` / `Semibold` / `Consolas` |
| Spotify аудио (основной) | **Spotify Soloist** (локальный WebSocket API) | Официальный headless-плеер Spotify, **24-bit/44.1 kHz Lossless**, без ошибок `AudioKey`, контроль через Windows Job Object |
| Локальный аудио-движок | `rodio 0.21` + `symphonia` + `lofty 0.26` | WASAPI, `FLAC`/`MP3`/`OGG`/`OPUS`/`M4A`/`WAV`, 10-полосный peaking biquad EQ и 7 пресетов |
| Spotify Web API & Auth | `reqwest 0.13` (`native-tls`, `socks`) + OAuth 2.0 PKCE | Плейлисты, любимые, поиск, Connect; защита callback HTML от XSS |
| Безопасность | Windows Credential Manager (`keyring 4.2`) | OAuth-токены, `Soloist API Key` и `proxy_url` хранятся в системном хранилище (не в открытом `config.toml`) |
| Автообновление | GitHub Releases API + Inno Setup | Живой прогресс-бар, строгая проверка `SHA-256`, работа через прокси и гарантированный автоперезапуск |
| Тексты и обложки | `lrclib.net` + LRU-кэш + автолимит диска | Синхронизированные тексты с перемоткой по клику и динамический акцентный цвет |
| Windows 11 | DWM dark titlebar + rounded corners + SMTC | Медиа-клавиши, фирменная иконка `.ico`, нативный проводник `rfd` |

## Быстрый старт (Мастер настройки)
При первом запуске открывается **Мастер настройки Spotik** (также доступен с **Главной** и из **Настроек**):
1. **Прокси** *(необязательно)*: `http://логин:пароль@ip:порт` или `socks5://...` — сохраняется в Windows Credential Manager и применяется к API, Soloist, обложкам, текстам и обновлениям.
2. **Аккаунт Spotify**: создай приложение в [Spotify Developer Dashboard](https://developer.spotify.com/dashboard), добавь Redirect URI `http://127.0.0.1:8888/callback`, вставь `Client ID` и нажми **«Войти через Spotify»**.
3. **Spotify Soloist**: нажми **«Скачать soloist.exe (1 клик)»** (скачивает официальный архив с CDN Spotify и распаковывает автоматически), создай **Soloist API Key**, вставь ключ и нажми **«Запустить Soloist»** (ключ передаётся безопасно через `stdin` команды `setup-api-key`).

## Горячие клавиши
- `Space` — Пауза / Воспроизведение
- `Ctrl + K` — Командная палитра
- `Left / Right` — Перемотка ±5 сек
- `Ctrl + Left / Right` — Предыдущий / следующий трек
- `Ctrl + Up / Down` — Громкость ±5% *(также колесо мыши над ползунком громкости)*
- `M` — Выключить / включить звук
- `L` — Текст песни
- `Q` — Очередь

## Сборка и тесты
```powershell
# Тесты (включая опциональный legacy feature librespot)
cargo test
cargo test --features librespot

# Релизная сборка
cargo build --release
```
*(Опциональный устаревший движок `librespot` сохранён за флагом `--features librespot`.)*

## Структура проекта
```text
src/
├── main.rs            # Точка входа, Tokio runtime, eframe и иконка окна
├── app.rs             # SpotikApp, асинхронный цикл, мастер настройки, горячие клавиши
├── theme.rs           # Палитра Obsidian, шрифты Windows 11, динамический акцент
├── models.rs          # Унифицированные доменные модели
├── config.rs          # TOML-конфиг, автолимит кэша и Windows Credential Manager
├── updater.rs         # Автообновлятор со строгой проверкой SHA-256 и перезапуском
├── cache.rs           # LRU-кэш обложек и извлечение доминантного цвета
├── lyrics.rs          # Клиент LRCLIB, парсер LRC и дисковый кэш
├── smtc.rs            # Windows 11 SMTC (медиа-клавиши)
├── audio/             # rodio + WASAPI, 10-полосный biquad EQ и локальный сканер lofty
├── spotify/
│   ├── auth.rs        # OAuth 2.0 PKCE + HTML-экранирование callback
│   ├── api.rs         # Spotify Web API клиент с retry при 429
│   ├── soloist.rs     # Spotify Soloist менеджер, stdin key, Job Object, WS API
│   ├── librespot_engine.rs  # Опциональный legacy-движок (--features librespot)
│   └── proxy_relay.rs # Локальный HTTP CONNECT-ретранслятор с Basic Auth
└── ui/
    ├── icons.rs       # Векторные иконки
    └── track_table.rs # Виртуализированная таблица треков
```
