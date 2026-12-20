use egui::{
    Align, Color32, CornerRadius, Key, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, pos2,
    vec2,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use crate::audio::LocalAudioEngine;
use crate::audio::local::{load_local_index, save_local_index, scan_folders};
use crate::cache::{ArtworkCache, DecodedArtwork, load_artwork_async};
use crate::config::{
    AppConfig, AppPaths, delete_tokens_secure, load_lastfm_key_secure, load_proxy_secure,
    load_soloist_key_secure, load_tokens_secure, save_lastfm_key_secure, save_proxy_secure,
    save_soloist_key_secure, save_tokens_secure,
};
use crate::lyrics::fetch_lyrics;
use crate::models::{
    AppView, AudioQuality, EQ_BAND_LABELS, EqSettings, LyricsData, PlaylistSummary, RepeatMode,
    SearchResults, SortColumn, SpotifyDevice, SpotifyUserProfile, Track, TrackSource,
    format_duration_ms,
};
use crate::smtc::{MediaKeyCommand, SmtcBridge};
use crate::spotify::api::{RemotePlaybackState, SpotifyApiClient};
use crate::spotify::auth::{login_pkce, redirect_uri};
use crate::spotify::soloist::{SoloistEngine, SoloistEvent, SoloistInstallProgress};
#[cfg(feature = "librespot")]
use crate::spotify::auth::login_pkce_librespot;
#[cfg(feature = "librespot")]
use crate::spotify::librespot_engine::{
    EmbeddedSpotifyPlayer, LibrespotEvent, has_cached_credentials,
};
use crate::theme::{
    PALETTE, PLAYER_BAR_HEIGHT, SIDEBAR_WIDTH, SIDEBAR_WIDTH_COMPACT, apply_theme, blend,
    install_windows_fonts, with_alpha,
};
use crate::ui::icons::{Icon, draw_brand_badge, draw_icon, icon_button, placeholder_art};
use crate::ui::track_table::{TrackAction, show_track_table};
use crate::updater::{
    APP_VERSION, UpdateInfo, UpdateProgress, build_http_client, check_for_update,
    download_update, effective_proxy_url, launch_installer,
};
use crate::wave::{WaveBatch, WaveMode, WaveProfile, fetch_wave_batch};

enum AppEvent {
    SpotifyConnected {
        api: SpotifyApiClient,
        profile: SpotifyUserProfile,
    },
    SpotifyAuthError(String),
    PlaylistsLoaded(Vec<PlaylistSummary>),
    LikedTracksLoaded(Vec<Track>),
    RecentTracksLoaded(Vec<Track>),
    PlaylistTracksLoaded {
        id: String,
        tracks: Vec<Track>,
    },
    AlbumTracksLoaded {
        id: String,
        cover_url: Option<String>,
        tracks: Vec<Track>,
    },
    SearchCompleted(SearchResults),
    SearchFailed(String),
    WaveBatchLoaded {
        batch: WaveBatch,
        replace_and_play: bool,
    },
    LikeToggleFailed {
        key: String,
        revert_to: bool,
        message: String,
    },
    DevicesLoaded(Vec<SpotifyDevice>),
    RemoteStateUpdated(Box<Option<RemotePlaybackState>>),
    CacheSizeComputed(f64),
    ArtworkDecoded {
        key: String,
        art: Option<DecodedArtwork>,
    },
    LyricsLoaded {
        track_key: String,
        lyrics: Option<LyricsData>,
    },
    LocalScanFinished(Vec<Track>),
    UpdateCheckFinished {
        manual: bool,
        result: Result<Option<UpdateInfo>, String>,
    },
    UpdateProgress(UpdateProgress),
    UpdateDownloaded(Result<PathBuf, String>),
    SoloistReady(SoloistEngine),
    SoloistEvent(SoloistEvent),
    SoloistFailed(String),
    SoloistInstallProgress(SoloistInstallProgress),
    SoloistInstalled(Result<PathBuf, String>),
    #[cfg(feature = "librespot")]
    LibrespotReady(EmbeddedSpotifyPlayer),
    #[cfg(feature = "librespot")]
    LibrespotEvent(LibrespotEvent),
    #[cfg(feature = "librespot")]
    LibrespotFailed(String),
    SpotifyPlaybackError(String),
    Toast {
        message: String,
        is_error: bool,
    },
}

struct Toast {
    message: String,
    is_error: bool,
    expires_at: Instant,
}

pub struct SpotikApp {
    rt: Arc<Runtime>,
    http: reqwest::Client,
    paths: AppPaths,
    config: AppConfig,
    accent: Color32,
    target_accent: Color32,

    event_tx: mpsc::UnboundedSender<AppEvent>,
    event_rx: mpsc::UnboundedReceiver<AppEvent>,

    // Audio & OS integration
    local_audio: LocalAudioEngine,
    soloist: Option<SoloistEngine>,
    soloist_starting: bool,
    soloist_active: bool,
    soloist_api_key_input: String,
    soloist_last_error: Option<String>,
    soloist_installing: bool,
    soloist_install_progress: Option<SoloistInstallProgress>,
    #[cfg(feature = "librespot")]
    embedded_spotify: Option<EmbeddedSpotifyPlayer>,
    #[cfg(feature = "librespot")]
    embedded_connecting: bool,
    #[cfg(feature = "librespot")]
    embedded_active: bool,
    #[cfg(feature = "librespot")]
    embedded_last_error: Option<String>,
    smtc: SmtcBridge,
    smtc_initialized: bool,

    // Playback state
    queue: Vec<Track>,
    queue_index: Option<usize>,
    is_playing: bool,
    position_ms: u64,
    last_position_sync: Instant,
    using_remote_spotify: bool,
    seeking_preview_ms: Option<u64>,

    // Spotify state
    spotify_api: Option<SpotifyApiClient>,
    spotify_profile: Option<SpotifyUserProfile>,
    spotify_connecting: bool,
    playlists: Vec<PlaylistSummary>,
    liked_tracks: Vec<Track>,
    recent_tracks: Vec<Track>,
    devices: Vec<SpotifyDevice>,
    active_playlist_tracks: Vec<Track>,
    active_album_tracks: Vec<Track>,
    active_album_cover: Option<String>,
    last_remote_poll: Instant,

    // Local library
    local_tracks: Vec<Track>,
    local_scanning: bool,
    new_folder_input: String,
    local_filter: String,
    liked_filter: String,
    local_liked_keys: HashSet<String>,

    // My Wave ("Моя волна")
    wave_active: bool,
    wave_loading: bool,
    wave_profile: WaveProfile,
    wave_seed_track: Option<Track>,
    wave_source_label: String,
    lastfm_api_key_input: String,

    // Search & Command Palette
    search_input: String,
    search_results: SearchResults,
    search_dirty_at: Option<Instant>,
    search_loading: bool,
    show_palette: bool,
    palette_query: String,

    // Lyrics & Caches
    artwork: ArtworkCache,
    lyrics: Option<LyricsData>,
    lyrics_loading: bool,
    lyrics_track_key: Option<String>,

    // Updates
    available_update: Option<UpdateInfo>,
    update_checking: bool,
    update_downloading: bool,
    update_progress: Option<UpdateProgress>,
    update_banner_dismissed: bool,

    // UI state
    cached_cache_mb: Option<f64>,
    show_onboarding: bool,
    view: AppView,
    sort_col: SortColumn,
    sort_asc: bool,
    show_eq_popup: bool,
    show_devices_popup: bool,
    toast: Option<Toast>,
    config_dirty: bool,
}

impl SpotikApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: Arc<Runtime>, paths: AppPaths) -> Self {
        let mut config = paths.load_config();
        // One-time migration: move legacy plaintext proxy_url from config.toml into Windows Credential Manager.
        if let Some(secure_proxy) = load_proxy_secure() {
            config.proxy_url = secure_proxy;
        } else if !config.proxy_url.trim().is_empty() {
            let _ = save_proxy_secure(&config.proxy_url);
            let _ = paths.save_config(&config);
        }
        let local_liked_keys: HashSet<String> = config.local_liked_keys.iter().cloned().collect();
        let http = build_http_client(&config.proxy_url, 20);

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let local_audio =
            LocalAudioEngine::new(config.volume, config.muted, config.playback_speed, &config.eq);
        let local_tracks = load_local_index(&paths.local_index_file);

        let accent = PALETTE.accent_default;
        install_windows_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, accent);

        let wave_profile = WaveProfile::load(&paths.wave_profile_file);
        let mut app = Self {
            rt,
            http,
            paths,
            config,
            accent,
            target_accent: accent,
            event_tx,
            event_rx,
            local_audio,
            soloist: None,
            soloist_starting: false,
            soloist_active: false,
            soloist_api_key_input: load_soloist_key_secure().unwrap_or_default(),
            soloist_last_error: None,
            soloist_installing: false,
            soloist_install_progress: None,
            #[cfg(feature = "librespot")]
            embedded_spotify: None,
            #[cfg(feature = "librespot")]
            embedded_connecting: false,
            #[cfg(feature = "librespot")]
            embedded_active: false,
            #[cfg(feature = "librespot")]
            embedded_last_error: None,
            smtc: SmtcBridge::new(false, None),
            smtc_initialized: false,
            queue: Vec::new(),
            queue_index: None,
            is_playing: false,
            position_ms: 0,
            last_position_sync: Instant::now(),
            using_remote_spotify: false,
            seeking_preview_ms: None,
            spotify_api: None,
            spotify_profile: None,
            spotify_connecting: false,
            playlists: Vec::new(),
            liked_tracks: Vec::new(),
            recent_tracks: Vec::new(),
            devices: Vec::new(),
            active_playlist_tracks: Vec::new(),
            active_album_tracks: Vec::new(),
            active_album_cover: None,
            last_remote_poll: Instant::now(),
            local_tracks,
            local_scanning: false,
            new_folder_input: String::new(),
            local_filter: String::new(),
            liked_filter: String::new(),
            local_liked_keys,
            wave_active: false,
            wave_loading: false,
            wave_profile,
            wave_seed_track: None,
            wave_source_label: String::new(),
            lastfm_api_key_input: load_lastfm_key_secure().unwrap_or_default(),
            search_input: String::new(),
            search_results: SearchResults::default(),
            search_dirty_at: None,
            search_loading: false,
            show_palette: false,
            palette_query: String::new(),
            artwork: ArtworkCache::default(),
            lyrics: None,
            lyrics_loading: false,
            lyrics_track_key: None,
            available_update: None,
            update_checking: false,
            update_downloading: false,
            update_progress: None,
            update_banner_dismissed: false,
            cached_cache_mb: None,
            show_onboarding: false,
            view: AppView::LikedSongs,
            sort_col: SortColumn::Default,
            sort_asc: true,
            show_eq_popup: false,
            show_devices_popup: false,
            toast: None,
            config_dirty: false,
        };

        // Apply Windows 11 dark titlebar & rounded corners via DWM.
        app.apply_windows11_chrome(cc);

        // Enforce disk cache limit & compute initial cache size off the UI thread.
        app.refresh_cache_size(true);

        // Auto-reconnect Spotify if tokens exist in Windows Credential Manager.
        if !app.config.spotify_client_id.trim().is_empty() {
            if let Some(tokens) = load_tokens_secure() {
                app.connect_with_tokens(tokens);
            }
        }

        // Auto-scan local library in background if empty and folders exist.
        if app.local_tracks.is_empty() && !app.config.local_folders.is_empty() {
            app.start_local_scan();
        }

        // Show the interactive setup wizard automatically on first launch
        // (or until the user configures Spotify + Soloist or clicks "Не показывать снова").
        let soloist_ready = !app.soloist_api_key_input.trim().is_empty()
            && SoloistEngine::find_binary(&app.config.soloist_path, &app.paths.soloist_data_dir)
                .is_some();
        let spotify_ready = !app.config.spotify_client_id.trim().is_empty();
        if !app.config.onboarding_dismissed && !(spotify_ready && soloist_ready) {
            app.show_onboarding = true;
        }

        // Auto-start official Spotify Soloist engine if binary + API key are ready.
        if !app.soloist_api_key_input.trim().is_empty()
            && SoloistEngine::find_binary(&app.config.soloist_path, &app.paths.soloist_data_dir)
                .is_some()
        {
            app.start_soloist();
        }

        // Check GitHub Releases for updates in the background.
        if app.config.auto_check_updates {
            app.check_updates(false);
        }

        app
    }

    #[cfg(windows)]
    fn apply_windows11_chrome(&mut self, cc: &eframe::CreationContext<'_>) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
        };

        if let Ok(handle) = cc.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                let hwnd = win32.hwnd.get() as *mut std::ffi::c_void;
                unsafe {
                    let dark: i32 = 1;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                        &dark as *const _ as *const _,
                        std::mem::size_of::<i32>() as u32,
                    );
                    let corner: i32 = 2; // DWMWCP_ROUND
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                        &corner as *const _ as *const _,
                        std::mem::size_of::<i32>() as u32,
                    );
                }
                if self.config.enable_smtc {
                    self.smtc = SmtcBridge::new(true, Some(hwnd));
                }
                self.smtc_initialized = true;
            }
        }
    }

    #[cfg(not(windows))]
    fn apply_windows11_chrome(&mut self, _cc: &eframe::CreationContext<'_>) {
        self.smtc_initialized = true;
    }

    fn current_track(&self) -> Option<&Track> {
        let idx = self.queue_index?;
        self.queue.get(idx)
    }

    fn check_updates(&mut self, manual: bool) {
        if self.update_checking || self.update_downloading {
            return;
        }
        self.update_checking = true;
        let http = self.http.clone();
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            let result = check_for_update(&http).await.map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::UpdateCheckFinished { manual, result });
        });
    }

    fn refresh_cache_size(&self, enforce_limit: bool) {
        let paths = self.paths.clone();
        let max_mb = self.config.max_cache_mb;
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            let bytes = tokio::task::spawn_blocking(move || {
                if enforce_limit {
                    paths.enforce_cache_limit(max_mb);
                }
                paths.cache_size_bytes()
            })
            .await
            .unwrap_or(0);
            let mb = bytes as f64 / (1024.0 * 1024.0);
            let _ = tx.send(AppEvent::CacheSizeComputed(mb));
        });
    }

    fn apply_proxy_settings(&mut self) {
        let _ = save_proxy_secure(&self.config.proxy_url);
        self.config_dirty = true;
        self.http = build_http_client(&self.config.proxy_url, 20);
        if self.soloist.is_some() || self.soloist_starting {
            self.stop_soloist();
            self.start_soloist();
        }
        #[cfg(feature = "librespot")]
        {
            if let Some(p) = self.embedded_spotify.take() {
                p.shutdown();
            }
            self.embedded_connecting = false;
            self.embedded_active = false;
            self.embedded_last_error = None;
        }
        if self.spotify_api.is_some() {
            if let Some(tokens) = load_tokens_secure() {
                self.connect_with_tokens(tokens);
            }
        }
        let msg = if effective_proxy_url(&self.config.proxy_url).is_some() {
            "Прокси сохранён в Credential Manager и применён."
        } else {
            "Прокси отключён (прямое подключение / системный прокси)."
        };
        self.show_toast(msg, false);
    }

    fn install_available_update(&mut self, info: UpdateInfo) {
        if self.update_downloading {
            return;
        }
        self.update_downloading = true;
        self.update_progress = Some(UpdateProgress::Connecting);
        let configured_proxy = self.config.proxy_url.clone();
        let tx = self.event_tx.clone();
        let (prog_tx, mut prog_rx) = mpsc::unbounded_channel();

        let fwd_tx = self.event_tx.clone();
        self.rt.spawn(async move {
            while let Some(p) = prog_rx.recv().await {
                let _ = fwd_tx.send(AppEvent::UpdateProgress(p));
            }
        });

        self.rt.spawn(async move {
            let result = download_update(&configured_proxy, &info, prog_tx)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::UpdateDownloaded(result));
        });
    }

    fn show_toast(&mut self, message: impl Into<String>, is_error: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            is_error,
            expires_at: Instant::now() + Duration::from_secs(if is_error { 5 } else { 3 }),
        });
    }

    fn start_soloist(&mut self) {
        if self.soloist.is_some() || self.soloist_starting {
            return;
        }
        let key = self.soloist_api_key_input.trim().to_string();
        if key.is_empty() {
            self.soloist_last_error =
                Some("Введи Soloist API Key (из Spotify Developer Dashboard).".to_string());
            return;
        }
        let _ = save_soloist_key_secure(&key);

        let Some(binary) =
            SoloistEngine::find_binary(&self.config.soloist_path, &self.paths.soloist_data_dir)
        else {
            self.soloist_last_error = Some(format!(
                "Не найден soloist.exe. Скачай его в Spotify Developer Dashboard и укажи путь (или положи в {}).",
                self.paths.soloist_data_dir.display()
            ));
            return;
        };

        self.soloist_starting = true;
        self.soloist_last_error = None;
        let device_name = self.config.soloist_device_name.clone();
        let data_dir = self.paths.soloist_data_dir.clone();
        let cache_dir = self.paths.soloist_cache_dir.clone();
        let max_cache_mb = self.config.max_cache_mb;
        let initial_volume = if self.config.muted {
            0.0
        } else {
            self.config.volume
        };
        let proxy_url = effective_proxy_url(&self.config.proxy_url);
        let tx = self.event_tx.clone();
        let (s_tx, mut s_rx) = mpsc::unbounded_channel();

        let fwd_tx = self.event_tx.clone();
        self.rt.spawn(async move {
            while let Some(ev) = s_rx.recv().await {
                let _ = fwd_tx.send(AppEvent::SoloistEvent(ev));
            }
        });

        self.rt.spawn(async move {
            match SoloistEngine::start(
                binary,
                key,
                device_name,
                data_dir,
                cache_dir,
                max_cache_mb,
                initial_volume,
                proxy_url,
                s_tx,
            )
            .await
            {
                Ok(engine) => {
                    let _ = tx.send(AppEvent::SoloistReady(engine));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::SoloistFailed(e.to_string()));
                }
            }
        });
    }

    fn stop_soloist(&mut self) {
        if let Some(mut s) = self.soloist.take() {
            s.stop();
        }
        self.soloist_starting = false;
        self.soloist_active = false;
    }

    fn start_soloist_download(&mut self) {
        if self.soloist_installing {
            return;
        }
        self.soloist_installing = true;
        self.soloist_install_progress = Some(SoloistInstallProgress::Connecting);
        self.soloist_last_error = None;
        let proxy = self.config.proxy_url.clone();
        let data_dir = self.paths.soloist_data_dir.clone();
        let tx = self.event_tx.clone();
        let (prog_tx, mut prog_rx) = mpsc::unbounded_channel();

        let fwd_tx = self.event_tx.clone();
        self.rt.spawn(async move {
            while let Some(p) = prog_rx.recv().await {
                let _ = fwd_tx.send(AppEvent::SoloistInstallProgress(p));
            }
        });

        self.rt.spawn(async move {
            let res = SoloistEngine::download_and_install(&proxy, data_dir, prog_tx)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::SoloistInstalled(res));
        });
    }

    fn pick_and_install_soloist(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Выбери soloist.exe или архив soloist*.zip")
            .add_filter("Spotify Soloist (exe, zip)", &["exe", "zip"])
            .pick_file();
        let Some(src) = picked else {
            return;
        };
        self.install_soloist_path(&src);
    }

    fn auto_import_soloist_from_downloads(&mut self) {
        let Some(found) = SoloistEngine::find_in_downloads() else {
            self.show_toast(
                "В «Загрузках» и на «Рабочем столе» soloist.exe / *.zip не найден.",
                true,
            );
            return;
        };
        self.install_soloist_path(&found);
    }

    fn install_soloist_path(&mut self, src: &std::path::Path) {
        match SoloistEngine::install_from_path(src, &self.paths.soloist_data_dir) {
            Ok(installed) => {
                self.config.soloist_path = installed.to_string_lossy().to_string();
                self.config_dirty = true;
                self.soloist_last_error = None;
                self.show_toast("soloist.exe успешно установлен!", false);
                if !self.soloist_api_key_input.trim().is_empty() {
                    self.start_soloist();
                }
            }
            Err(e) => {
                self.soloist_last_error = Some(e.to_string());
                self.show_toast(format!("Ошибка установки Soloist: {e}"), true);
            }
        }
    }

    fn connect_with_tokens(&mut self, tokens: crate::config::StoredTokens) {
        let api = SpotifyApiClient::new(
            self.http.clone(),
            self.config.spotify_client_id.clone(),
            tokens,
        );
        let tx = self.event_tx.clone();
        self.spotify_connecting = true;
        self.rt.spawn(async move {
            match api.get_me().await {
                Ok(profile) => {
                    let _ = tx.send(AppEvent::SpotifyConnected { api, profile });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::SpotifyAuthError(e.to_string()));
                }
            }
        });
    }

    fn start_spotify_login(&mut self) {
        let client_id = self.config.spotify_client_id.trim().to_string();
        if client_id.is_empty() {
            self.show_toast("Сначала введи Spotify Client ID в настройках.", true);
            return;
        }
        let port = self.config.spotify_redirect_port;
        let http = self.http.clone();
        let tx = self.event_tx.clone();
        self.spotify_connecting = true;
        self.show_toast("Открываю браузер для входа в Spotify...", false);

        self.rt.spawn(async move {
            match login_pkce(&http, &client_id, port).await {
                Ok(tokens) => {
                    let _ = save_tokens_secure(&tokens);
                    let api = SpotifyApiClient::new(http, client_id, tokens);
                    match api.get_me().await {
                        Ok(profile) => {
                            let _ = tx.send(AppEvent::SpotifyConnected { api, profile });
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::SpotifyAuthError(e.to_string()));
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::SpotifyAuthError(e.to_string()));
                }
            }
        });
    }

    fn logout_spotify(&mut self) {
        let _ = delete_tokens_secure();
        self.spotify_api = None;
        self.spotify_profile = None;
        self.playlists.clear();
        self.liked_tracks.clear();
        self.recent_tracks.clear();
        self.devices.clear();
        self.using_remote_spotify = false;
        #[cfg(feature = "librespot")]
        {
            if let Some(p) = self.embedded_spotify.take() {
                p.shutdown();
            }
            self.embedded_connecting = false;
            self.embedded_active = false;
            self.embedded_last_error = None;
        }
        self.show_toast("Отключено от Spotify.", false);
    }

    #[cfg(feature = "librespot")]
    fn connect_embedded_spotify(&mut self) {
        if self.embedded_spotify.is_some() || self.embedded_connecting {
            return;
        }
        let cache_dir = self.paths.librespot_cache_dir.clone();
        if !has_cached_credentials(&cache_dir) {
            self.embedded_last_error = Some(
                "Нажми «Авторизовать аудио-плеер (1 раз)», чтобы Spotik мог играть музыку без официального приложения."
                    .to_string(),
            );
            return;
        }
        self.embedded_connecting = true;
        self.embedded_last_error = None;
        let quality = self.config.audio_quality;
        let volume = self.config.volume;
        let muted = self.config.muted;
        let proxy_url = effective_proxy_url(&self.config.proxy_url);
        let tx = self.event_tx.clone();
        let (ls_tx, mut ls_rx) = mpsc::unbounded_channel();

        let fwd_tx = self.event_tx.clone();
        self.rt.spawn(async move {
            while let Some(ev) = ls_rx.recv().await {
                let _ = fwd_tx.send(AppEvent::LibrespotEvent(ev));
            }
        });

        self.rt.spawn(async move {
            match EmbeddedSpotifyPlayer::connect(
                None, quality, volume, muted, proxy_url, cache_dir, ls_tx,
            )
            .await
            {
                Ok(player) => {
                    let _ = tx.send(AppEvent::LibrespotReady(player));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::LibrespotFailed(e.to_string()));
                }
            }
        });
    }

    #[cfg(feature = "librespot")]
    fn authorize_embedded_spotify(&mut self) {
        if self.embedded_connecting {
            return;
        }
        self.embedded_connecting = true;
        self.embedded_last_error = None;
        self.show_toast("Открываю браузер для разовой авторизации аудио-плеера…", false);

        let http = self.http.clone();
        let quality = self.config.audio_quality;
        let volume = self.config.volume;
        let muted = self.config.muted;
        let proxy_url = effective_proxy_url(&self.config.proxy_url);
        let cache_dir = self.paths.librespot_cache_dir.clone();
        let tx = self.event_tx.clone();
        let (ls_tx, mut ls_rx) = mpsc::unbounded_channel();

        let fwd_tx = self.event_tx.clone();
        self.rt.spawn(async move {
            while let Some(ev) = ls_rx.recv().await {
                let _ = fwd_tx.send(AppEvent::LibrespotEvent(ev));
            }
        });

        self.rt.spawn(async move {
            match login_pkce_librespot(&http).await {
                Ok(tokens) => {
                    match EmbeddedSpotifyPlayer::connect(
                        Some(tokens.access_token),
                        quality,
                        volume,
                        muted,
                        proxy_url,
                        cache_dir,
                        ls_tx,
                    )
                    .await
                    {
                        Ok(player) => {
                            let _ = tx.send(AppEvent::LibrespotReady(player));
                        }
                        Err(e) => {
                            let _ = tx.send(AppEvent::LibrespotFailed(e.to_string()));
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::LibrespotFailed(e.to_string()));
                }
            }
        });
    }

    fn refresh_spotify_library(&mut self) {
        let Some(api) = self.spotify_api.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            if let Ok(p) = api.get_playlists().await {
                let _ = tx.send(AppEvent::PlaylistsLoaded(p));
            }
            if let Ok(liked) = api.get_saved_tracks(100).await {
                let _ = tx.send(AppEvent::LikedTracksLoaded(liked));
            }
            if let Ok(recent) = api.get_recently_played().await {
                let _ = tx.send(AppEvent::RecentTracksLoaded(recent));
            }
            if let Ok(devices) = api.get_devices().await {
                let _ = tx.send(AppEvent::DevicesLoaded(devices));
            }
        });
    }

    fn load_playlist(&mut self, id: String, name: String) {
        self.view = AppView::Playlist {
            id: id.clone(),
            name,
        };
        self.active_playlist_tracks.clear();
        self.sort_col = SortColumn::Default;
        let Some(api) = self.spotify_api.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            match api.get_playlist_tracks(&id).await {
                Ok(tracks) => {
                    let _ = tx.send(AppEvent::PlaylistTracksLoaded { id, tracks });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast {
                        message: format!("Не удалось загрузить плейлист: {}", friendly_spotify_error(&e.to_string())),
                        is_error: true,
                    });
                }
            }
        });
    }

    fn load_album(&mut self, id: String, name: String) {
        self.view = AppView::Album {
            id: id.clone(),
            name,
        };
        self.active_album_tracks.clear();
        self.active_album_cover = None;
        self.sort_col = SortColumn::Default;
        let Some(api) = self.spotify_api.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            match api.get_album_tracks(&id).await {
                Ok((cover_url, tracks)) => {
                    let _ = tx.send(AppEvent::AlbumTracksLoaded {
                        id,
                        cover_url,
                        tracks,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::Toast {
                        message: format!("Не удалось загрузить альбом: {}", friendly_spotify_error(&e.to_string())),
                        is_error: true,
                    });
                }
            }
        });
    }

    fn start_local_scan(&mut self) {
        if self.local_scanning {
            return;
        }
        self.local_scanning = true;
        let folders = self.config.local_folders.clone();
        let covers_dir = self.paths.covers_dir.clone();
        let index_file = self.paths.local_index_file.clone();
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            let tracks = tokio::task::spawn_blocking(move || {
                let scanned = scan_folders(&folders, &covers_dir);
                let _ = save_local_index(&index_file, &scanned);
                scanned
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(AppEvent::LocalScanFinished(tracks));
        });
    }

    fn trigger_search(&mut self, query: String) {
        let q = query.trim().to_string();
        if q.is_empty() {
            self.search_results = SearchResults::default();
            self.search_loading = false;
            return;
        }
        let Some(api) = self.spotify_api.clone() else {
            self.search_results = SearchResults {
                query: q,
                ..Default::default()
            };
            self.search_loading = false;
            return;
        };
        self.search_loading = true;
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            match api.search(&q).await {
                Ok(res) => {
                    let _ = tx.send(AppEvent::SearchCompleted(res));
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::SearchFailed(format!(
                        "Ошибка поиска: {}",
                        friendly_spotify_error(&e.to_string())
                    )));
                }
            }
        });
    }

    fn play_track_list(&mut self, list: Vec<Track>, start_index: usize) {
        if list.is_empty() || start_index >= list.len() {
            return;
        }
        self.wave_active = false;
        self.queue = list;
        self.queue_index = Some(start_index);
        self.play_current_queue_item();
    }

    fn start_wave(&mut self, seed_track: Option<Track>, switch_view: bool) {
        self.wave_active = true;
        self.wave_seed_track = seed_track;
        if switch_view {
            self.view = AppView::Wave;
        }
        self.request_more_wave_tracks(true);
    }

    fn set_wave_mode(&mut self, mode: WaveMode) {
        if self.config.wave_mode == mode {
            return;
        }
        self.config.wave_mode = mode;
        self.config_dirty = true;
        if self.wave_active {
            self.request_more_wave_tracks(true);
        }
    }

    fn save_wave_profile(&self) {
        self.wave_profile.save(&self.paths.wave_profile_file);
    }

    fn dislike_current_wave_track(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        let key = track.key();
        self.wave_profile.record_dislike(&track);
        self.save_wave_profile();
        self.queue.retain(|t| t.key() != key);
        self.show_toast(format!("Не будем предлагать «{}»", track.title), false);
        if let Some(idx) = self.queue_index {
            if idx < self.queue.len() {
                self.play_current_queue_item();
            } else if self.wave_active {
                self.request_more_wave_tracks(true);
            } else {
                self.queue_index = None;
                self.is_playing = false;
            }
        }
    }

    fn request_more_wave_tracks(&mut self, replace_and_play: bool) {
        if self.wave_loading {
            return;
        }
        self.wave_loading = true;
        let api = self.spotify_api.clone();
        let http = self.http.clone();
        let lastfm_key = load_lastfm_key_secure().or_else(|| {
            let k = self.lastfm_api_key_input.trim().to_string();
            if k.is_empty() { None } else { Some(k) }
        });
        let mode = self.config.wave_mode;
        let seed_track = self.wave_seed_track.clone();
        let liked_tracks = self.liked_tracks.clone();
        let recent_tracks = self.recent_tracks.clone();
        let local_tracks = self.local_tracks.clone();
        let profile = self.wave_profile.clone();
        let exclude_keys: HashSet<String> = if replace_and_play {
            HashSet::new()
        } else {
            self.queue.iter().map(|t| t.key()).collect()
        };
        let tx = self.event_tx.clone();

        self.rt.spawn(async move {
            let batch = fetch_wave_batch(
                api,
                http,
                lastfm_key,
                mode,
                seed_track,
                liked_tracks,
                recent_tracks,
                local_tracks,
                profile,
                exclude_keys,
                8,
            )
            .await;
            let _ = tx.send(AppEvent::WaveBatchLoaded {
                batch,
                replace_and_play,
            });
        });
    }

    fn play_current_queue_item(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };

        // Record recent history and My Wave taste profile
        self.wave_profile.record_play(&track);
        self.save_wave_profile();
        let key = track.key();
        self.config.recent_track_keys.retain(|k| k != &key);
        self.config.recent_track_keys.insert(0, key);
        self.config.recent_track_keys.truncate(30);
        self.config_dirty = true;

        // Pre-fetch next batch when My Wave nears the end of the queue.
        if self.wave_active {
            if let Some(idx) = self.queue_index {
                if self.queue.len().saturating_sub(idx + 1) <= 3 {
                    self.request_more_wave_tracks(false);
                }
            }
        }

        self.position_ms = 0;
        self.last_position_sync = Instant::now();
        self.lyrics = None;
        self.lyrics_track_key = None;

        match &track.source {
            TrackSource::Local { path } => {
                self.using_remote_spotify = false;
                if let Some(s) = &self.soloist {
                    s.pause();
                }
                self.soloist_active = false;
                #[cfg(feature = "librespot")]
                {
                    if let Some(p) = &self.embedded_spotify {
                        p.stop();
                    }
                    self.embedded_active = false;
                }
                if let Err(e) = self.local_audio.play_file(path) {
                    self.is_playing = false;
                    self.show_toast(format!("Ошибка воспроизведения: {e}"), true);
                    return;
                }
                self.is_playing = true;
                self.smtc.set_metadata(Some(&track));
                self.smtc.set_playback(true, Some(Duration::ZERO));
            }
            TrackSource::Spotify { uri, .. } => {
                self.local_audio.stop();

                // Primary engine: official Spotify Soloist (24-bit/44.1 kHz Lossless, no AudioKey errors).
                if !self.using_remote_spotify {
                    if let Some(s) = &self.soloist {
                        s.play_uri(uri);
                        self.soloist_active = true;
                        self.is_playing = true;
                        self.smtc.set_metadata(Some(&track));
                        self.smtc.set_playback(true, Some(Duration::ZERO));
                        self.fetch_lyrics_for(&track);
                        return;
                    }
                }

                // Prefer direct embedded librespot playback when not explicitly controlling a remote device.
                #[cfg(feature = "librespot")]
                if !self.using_remote_spotify {
                    if let Some(player) = &self.embedded_spotify {
                        if let Err(e) = player.play_uri(uri, 0) {
                            self.is_playing = false;
                            self.show_toast(format!("Ошибка воспроизведения: {e}"), true);
                            return;
                        }
                        self.embedded_active = true;
                        self.is_playing = true;
                        self.smtc.set_metadata(Some(&track));
                        self.smtc.set_playback(true, Some(Duration::ZERO));
                        self.fetch_lyrics_for(&track);
                        return;
                    } else if self.embedded_connecting {
                        self.show_toast(
                            "Подключаю встроенный плеер Spotik, попробуй через пару секунд...",
                            false,
                        );
                        return;
                    } else if self.spotify_api.is_some() {
                        self.connect_embedded_spotify();
                        self.show_toast(
                            "Запускаю встроенный плеер Spotik (без официального приложения)...",
                            false,
                        );
                        return;
                    }
                }

                let Some(api) = self.spotify_api.clone() else {
                    self.show_toast("Подключи Spotify в разделе «Настройки», чтобы играть треки из облака.", true);
                    return;
                };
                self.using_remote_spotify = true;
                let device_id = self
                    .devices
                    .iter()
                    .find(|d| d.is_active)
                    .or_else(|| self.devices.first())
                    .and_then(|d| d.id.clone());

                let mut uris = vec![uri.clone()];
                if let Some(idx) = self.queue_index {
                    for next_t in self.queue.iter().skip(idx + 1).take(30) {
                        if let TrackSource::Spotify { uri: u, .. } = &next_t.source {
                            uris.push(u.clone());
                        }
                    }
                }

                let tx = self.event_tx.clone();
                self.is_playing = true;
                self.smtc.set_metadata(Some(&track));
                self.smtc.set_playback(true, Some(Duration::ZERO));
                self.rt.spawn(async move {
                    let first_err = match api.play_uris(uris.clone(), device_id.as_deref()).await {
                        Ok(()) => {
                            if let Ok(d) = api.get_devices().await {
                                let _ = tx.send(AppEvent::DevicesLoaded(d));
                            }
                            return;
                        }
                        Err(e) => e.to_string(),
                    };

                    // If Spotify reports NO_ACTIVE_DEVICE (e.g. cached list was empty or stale),
                    // discover available devices and retry once automatically.
                    if first_err.contains("NO_ACTIVE_DEVICE") {
                        if let Ok(devices) = api.get_devices().await {
                            let _ = tx.send(AppEvent::DevicesLoaded(devices.clone()));
                            if let Some(target_id) = devices
                                .iter()
                                .find(|d| d.is_active && !d.is_restricted && d.id.is_some())
                                .or_else(|| devices.iter().find(|d| !d.is_restricted && d.id.is_some()))
                                .and_then(|d| d.id.as_deref())
                            {
                                if api.play_uris(uris, Some(target_id)).await.is_ok() {
                                    return;
                                }
                            }
                        }
                    }

                    let friendly = friendly_spotify_error(&first_err);
                    let _ = tx.send(AppEvent::SpotifyPlaybackError(friendly));
                });
            }
        }

        // Automatically fetch synced lyrics in background.
        self.fetch_lyrics_for(&track);
    }

    fn toggle_play_pause(&mut self) {
        if self.current_track().is_none() {
            if !self.local_tracks.is_empty() {
                self.play_track_list(self.local_tracks.clone(), 0);
            } else if !self.liked_tracks.is_empty() {
                self.play_track_list(self.liked_tracks.clone(), 0);
            }
            return;
        }

        if self.soloist_active {
            if let Some(s) = &self.soloist {
                if self.is_playing {
                    s.pause();
                    self.is_playing = false;
                } else {
                    s.resume();
                    self.is_playing = true;
                }
                self.last_position_sync = Instant::now();
                self.smtc
                    .set_playback(self.is_playing, Some(Duration::from_millis(self.position_ms)));
            }
            return;
        }

        #[cfg(feature = "librespot")]
        if self.embedded_active {
            if let Some(player) = &self.embedded_spotify {
                if self.is_playing {
                    player.pause();
                    self.is_playing = false;
                } else {
                    player.resume();
                    self.is_playing = true;
                }
                self.last_position_sync = Instant::now();
                self.smtc
                    .set_playback(self.is_playing, Some(Duration::from_millis(self.position_ms)));
            }
            return;
        }

        if self.using_remote_spotify {
            if let Some(api) = self.spotify_api.clone() {
                let target_play = !self.is_playing;
                self.is_playing = target_play;
                self.last_position_sync = Instant::now();
                self.smtc
                    .set_playback(self.is_playing, Some(Duration::from_millis(self.position_ms)));
                let tx = self.event_tx.clone();
                self.rt.spawn(async move {
                    let res = if target_play {
                        api.resume().await
                    } else {
                        api.pause().await
                    };
                    if let Err(e) = res {
                        let _ = tx.send(AppEvent::SpotifyPlaybackError(friendly_spotify_error(
                            &e.to_string(),
                        )));
                    }
                });
            }
        } else {
            if self.is_playing {
                self.local_audio.pause();
                self.is_playing = false;
            } else {
                self.local_audio.resume();
                self.is_playing = true;
            }
            self.smtc
                .set_playback(self.is_playing, Some(self.local_audio.position()));
        }
    }

    fn next_track(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        if self.using_remote_spotify {
            if let Some(api) = self.spotify_api.clone() {
                self.rt.spawn(async move {
                    let _ = api.next().await;
                });
                self.last_remote_poll = Instant::now() - Duration::from_secs(10);
            }
            return;
        }

        let Some(idx) = self.queue_index else {
            return;
        };
        // Learn from how long the current track was played.
        if let Some(cur) = self.queue.get(idx).cloned() {
            let dur = cur.duration_ms.max(1);
            if self.position_ms * 100 / dur >= 75 {
                self.wave_profile.record_finish(&cur);
            } else {
                self.wave_profile.record_skip(&cur, self.position_ms);
            }
            self.save_wave_profile();
        }
        let next_idx = if self.config.repeat == RepeatMode::One {
            idx
        } else if self.config.shuffle && self.queue.len() > 1 {
            let mut r = rand::random_range(0..self.queue.len());
            if r == idx {
                r = (r + 1) % self.queue.len();
            }
            r
        } else if idx + 1 < self.queue.len() {
            idx + 1
        } else if self.wave_active {
            self.request_more_wave_tracks(true);
            return;
        } else if self.config.repeat == RepeatMode::All {
            0
        } else {
            if self.soloist_active {
                if let Some(s) = &self.soloist {
                    s.pause();
                }
            } else {
                self.local_audio.stop();
            }
            self.is_playing = false;
            self.position_ms = 0;
            return;
        };

        self.queue_index = Some(next_idx);
        self.play_current_queue_item();
    }

    fn prev_track(&mut self) {
        if self.position_ms > 3_000 {
            self.seek_to_ms(0);
            return;
        }
        if self.using_remote_spotify {
            if let Some(api) = self.spotify_api.clone() {
                self.rt.spawn(async move {
                    let _ = api.previous().await;
                });
                self.last_remote_poll = Instant::now() - Duration::from_secs(10);
            }
            return;
        }
        if let Some(idx) = self.queue_index {
            let prev = if idx > 0 {
                idx - 1
            } else if self.config.repeat == RepeatMode::All {
                self.queue.len().saturating_sub(1)
            } else {
                0
            };
            self.queue_index = Some(prev);
            self.play_current_queue_item();
        }
    }

    fn seek_to_ms(&mut self, target_ms: u64) {
        let clamped = self
            .current_track()
            .map(|t| target_ms.min(t.duration_ms.max(target_ms)))
            .unwrap_or(target_ms);
        self.position_ms = clamped;
        self.last_position_sync = Instant::now();

        if self.using_remote_spotify {
            if let Some(api) = self.spotify_api.clone() {
                self.rt.spawn(async move {
                    let _ = api.seek(clamped).await;
                });
            }
        } else if self.soloist_active {
            if let Some(s) = &self.soloist {
                s.seek(clamped);
            }
        } else {
            #[cfg(feature = "librespot")]
            if self.embedded_active {
                if let Some(player) = &self.embedded_spotify {
                    player.seek(clamped.min(u32::MAX as u64) as u32);
                }
                self.smtc
                    .set_playback(self.is_playing, Some(Duration::from_millis(clamped)));
                return;
            }
            let _ = self.local_audio.seek(Duration::from_millis(clamped));
        }
        self.smtc
            .set_playback(self.is_playing, Some(Duration::from_millis(clamped)));
    }

    fn set_volume(&mut self, vol: f32, muted: bool) {
        self.config.volume = vol.clamp(0.0, 1.0);
        self.config.muted = muted;
        self.config_dirty = true;
        self.local_audio
            .set_volume(self.config.volume, self.config.muted);
        if let Some(s) = &self.soloist {
            s.set_volume(self.config.volume, self.config.muted);
        }
        #[cfg(feature = "librespot")]
        if let Some(player) = &self.embedded_spotify {
            player.set_volume(self.config.volume, self.config.muted);
        }
        if self.using_remote_spotify {
            if let Some(api) = self.spotify_api.clone() {
                let pct = if muted {
                    0
                } else {
                    (self.config.volume * 100.0).round() as u32
                };
                self.rt.spawn(async move {
                    let _ = api.set_volume(pct).await;
                });
            }
        }
    }

    fn toggle_like(&mut self, track: Track) {
        let key = track.key();
        match &track.source {
            TrackSource::Local { .. } => {
                let now_liked = if self.local_liked_keys.contains(&key) {
                    self.local_liked_keys.remove(&key);
                    false
                } else {
                    self.local_liked_keys.insert(key.clone());
                    true
                };
                for t in self.local_tracks.iter_mut() {
                    if t.key() == key {
                        t.liked = now_liked;
                    }
                }
                for t in self.queue.iter_mut() {
                    if t.key() == key {
                        t.liked = now_liked;
                    }
                }
                self.config.local_liked_keys = self.local_liked_keys.iter().cloned().collect();
                self.config_dirty = true;
            }
            TrackSource::Spotify { id, .. } => {
                let new_liked = !track.liked;
                self.wave_profile.record_like(&track, new_liked);
                self.save_wave_profile();
                let id_owned = id.clone();
                for list in [
                    &mut self.liked_tracks,
                    &mut self.active_playlist_tracks,
                    &mut self.active_album_tracks,
                    &mut self.queue,
                ] {
                    for t in list.iter_mut() {
                        if t.key() == key {
                            t.liked = new_liked;
                        }
                    }
                }
                if let Some(api) = self.spotify_api.clone() {
                    let tx = self.event_tx.clone();
                    let revert_to = !new_liked;
                    let key_owned = key.clone();
                    self.rt.spawn(async move {
                        if let Err(e) = api.set_track_liked(&id_owned, new_liked).await {
                            let _ = tx.send(AppEvent::LikeToggleFailed {
                                key: key_owned,
                                revert_to,
                                message: format!(
                                    "Не удалось обновить лайк: {}",
                                    friendly_spotify_error(&e.to_string())
                                ),
                            });
                        }
                    });
                }
            }
        }
    }

    fn fetch_lyrics_for(&mut self, track: &Track) {
        let key = track.key();
        if self.lyrics_track_key.as_deref() == Some(&key) {
            return;
        }
        self.lyrics_track_key = Some(key.clone());
        self.lyrics_loading = true;
        let http = self.http.clone();
        let lyrics_dir = self.paths.lyrics_dir.clone();
        let title = track.title.clone();
        let artist = track.artist.clone();
        let album = track.album.clone();
        let dur = track.duration_ms;
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            let lyrics = fetch_lyrics(&http, &lyrics_dir, &key, &title, &artist, &album, dur)
                .await
                .ok()
                .flatten();
            let _ = tx.send(AppEvent::LyricsLoaded {
                track_key: key,
                lyrics,
            });
        });
    }

    fn dispatch_art_requests(&mut self, keys: Vec<String>) {
        for key in keys {
            let http = self.http.clone();
            let covers_dir = self.paths.covers_dir.clone();
            let tx = self.event_tx.clone();
            self.rt.spawn(async move {
                let art = load_artwork_async(&http, &covers_dir, &key).await;
                let _ = tx.send(AppEvent::ArtworkDecoded { key, art });
            });
        }
    }

    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                AppEvent::SpotifyConnected { api, profile } => {
                    self.spotify_connecting = false;
                    self.show_toast(format!("Подключено как {}", profile.display_name), false);
                    self.spotify_api = Some(api);
                    self.spotify_profile = Some(profile);
                    self.refresh_spotify_library();
                    #[cfg(feature = "librespot")]
                    self.connect_embedded_spotify();
                }
                AppEvent::SpotifyAuthError(err) => {
                    self.spotify_connecting = false;
                    self.show_toast(err, true);
                }
                AppEvent::PlaylistsLoaded(p) => self.playlists = p,
                AppEvent::LikedTracksLoaded(t) => self.liked_tracks = t,
                AppEvent::RecentTracksLoaded(t) => self.recent_tracks = t,
                AppEvent::PlaylistTracksLoaded { id, tracks } => {
                    if let AppView::Playlist { id: active_id, .. } = &self.view {
                        if active_id == &id {
                            self.active_playlist_tracks = tracks;
                        }
                    }
                }
                AppEvent::AlbumTracksLoaded {
                    id,
                    cover_url,
                    tracks,
                } => {
                    if let AppView::Album { id: active_id, .. } = &self.view {
                        if active_id == &id {
                            self.active_album_cover = cover_url;
                            self.active_album_tracks = tracks;
                        }
                    }
                }
                AppEvent::SearchCompleted(res) => {
                    self.search_loading = false;
                    self.search_results = res;
                }
                AppEvent::SearchFailed(msg) => {
                    self.search_loading = false;
                    self.show_toast(msg, true);
                }
                AppEvent::WaveBatchLoaded {
                    batch,
                    replace_and_play,
                } => {
                    self.wave_loading = false;
                    if !batch.source_label.is_empty() {
                        self.wave_source_label = batch.source_label;
                    }
                    if batch.tracks.is_empty() {
                        self.show_toast(
                            "Не удалось подобрать треки для волны. Попробуй войти в Spotify или сменить режим.",
                            true,
                        );
                    } else if replace_and_play {
                        self.queue = batch.tracks;
                        self.queue_index = Some(0);
                        self.play_current_queue_item();
                    } else {
                        self.queue.extend(batch.tracks);
                    }
                }
                AppEvent::LikeToggleFailed {
                    key,
                    revert_to,
                    message,
                } => {
                    for list in [
                        &mut self.liked_tracks,
                        &mut self.active_playlist_tracks,
                        &mut self.active_album_tracks,
                        &mut self.queue,
                    ] {
                        for t in list.iter_mut() {
                            if t.key() == key {
                                t.liked = revert_to;
                            }
                        }
                    }
                    self.show_toast(message, true);
                }
                AppEvent::DevicesLoaded(d) => self.devices = d,
                AppEvent::RemoteStateUpdated(boxed_state) => {
                    let state_opt = *boxed_state;
                    if self.using_remote_spotify {
                        if let Some(st) = state_opt {
                            self.is_playing = st.is_playing;
                            self.position_ms = st.progress_ms;
                            self.config.shuffle = st.shuffle;
                            self.config.repeat = st.repeat;
                            if let Some(dev) = st.device {
                                if let Some(existing) = self
                                    .devices
                                    .iter_mut()
                                    .find(|d| d.id.is_some() && d.id == dev.id)
                                {
                                    existing.is_active = dev.is_active;
                                    existing.volume_percent = dev.volume_percent;
                                }
                            }
                            self.last_position_sync = Instant::now();
                            if let Some(remote_track) = st.track {
                                let changed = self
                                    .current_track()
                                    .map(|c| c.key() != remote_track.key())
                                    .unwrap_or(true);
                                if changed {
                                    self.smtc.set_metadata(Some(&remote_track));
                                    self.fetch_lyrics_for(&remote_track);
                                    if let Some(idx) = self.queue_index {
                                        if idx < self.queue.len() {
                                            self.queue[idx] = remote_track;
                                        }
                                    } else {
                                        self.queue = vec![remote_track];
                                        self.queue_index = Some(0);
                                    }
                                }
                            }
                        }
                    }
                }
                AppEvent::ArtworkDecoded { key, art } => {
                    if let Some(decoded) = art {
                        self.artwork.insert(ctx, decoded);
                    } else {
                        self.artwork.mark_failed(&key);
                    }
                }
                AppEvent::LyricsLoaded { track_key, lyrics } => {
                    if self.lyrics_track_key.as_deref() == Some(&track_key) {
                        self.lyrics = lyrics;
                        self.lyrics_loading = false;
                    }
                }
                AppEvent::LocalScanFinished(mut tracks) => {
                    for t in &mut tracks {
                        if self.local_liked_keys.contains(&t.key()) {
                            t.liked = true;
                        }
                    }
                    let count = tracks.len();
                    self.local_tracks = tracks;
                    self.local_scanning = false;
                    self.show_toast(format!("Проиндексировано {count} локальных треков"), false);
                }
                AppEvent::CacheSizeComputed(mb) => {
                    self.cached_cache_mb = Some(mb);
                }
                AppEvent::UpdateCheckFinished { manual, result } => {
                    self.update_checking = false;
                    match result {
                        Ok(Some(info)) => {
                            let ver = info.version.clone();
                            self.available_update = Some(info);
                            self.update_banner_dismissed = false;
                            self.show_toast(format!("Доступно обновление: Spotik v{ver}"), false);
                        }
                        Ok(None) => {
                            self.available_update = None;
                            if manual {
                                self.show_toast(
                                    format!("У тебя актуальная версия (v{APP_VERSION})."),
                                    false,
                                );
                            }
                        }
                        Err(err) => {
                            if manual {
                                self.show_toast(format!("Не удалось проверить обновления: {err}"), true);
                            }
                        }
                    }
                }
                AppEvent::UpdateProgress(p) => {
                    self.update_progress = Some(p);
                }
                AppEvent::UpdateDownloaded(res) => {
                    match res {
                        Ok(path) => {
                            self.update_progress = Some(UpdateProgress::Installing);
                            if let Err(e) = launch_installer(&path) {
                                self.update_downloading = false;
                                self.update_progress = None;
                                self.show_toast(format!("Не удалось запустить установщик: {e}"), true);
                            } else {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                        Err(err) => {
                            self.update_downloading = false;
                            self.update_progress = None;
                            self.show_toast(format!("Не удалось скачать обновление: {err}"), true);
                        }
                    }
                }
                AppEvent::SoloistReady(engine) => {
                    self.soloist_starting = false;
                    self.soloist_last_error = None;
                    engine.set_volume(self.config.volume, self.config.muted);
                    engine.set_shuffle(self.config.shuffle);
                    engine.set_repeat(self.config.repeat);
                    self.soloist = Some(engine);
                    self.show_toast(
                        "Spotify Soloist запущен — Lossless 24-bit/44.1 kHz готов!",
                        false,
                    );
                }
                AppEvent::SoloistFailed(err) => {
                    self.soloist_starting = false;
                    self.soloist_last_error = Some(err.clone());
                    self.show_toast(format!("Soloist: {err}"), true);
                }
                AppEvent::SoloistInstallProgress(p) => {
                    self.soloist_install_progress = Some(p);
                }
                AppEvent::SoloistInstalled(res) => {
                    self.soloist_installing = false;
                    self.soloist_install_progress = None;
                    match res {
                        Ok(installed) => {
                            self.config.soloist_path = installed.to_string_lossy().to_string();
                            self.config_dirty = true;
                            self.soloist_last_error = None;
                            self.show_toast("Spotify Soloist скачан и установлен!", false);
                            if !self.soloist_api_key_input.trim().is_empty() {
                                self.start_soloist();
                            }
                        }
                        Err(err) => {
                            self.soloist_last_error = Some(err.clone());
                            self.show_toast(format!("Ошибка загрузки Soloist: {err}"), true);
                        }
                    }
                }
                AppEvent::SoloistEvent(ev) => match ev {
                    SoloistEvent::Ready { .. } => {}
                    SoloistEvent::StateChanged {
                        is_playing,
                        position_ms,
                        volume_percent,
                        shuffle,
                        repeat,
                        ..
                    } => {
                        if let Some(p) = is_playing {
                            self.is_playing = p;
                        }
                        if let Some(pos) = position_ms {
                            self.position_ms = pos;
                            self.last_position_sync = Instant::now();
                        }
                        if let Some(vol_pct) = volume_percent {
                            self.config.volume = (vol_pct as f32 / 100.0).clamp(0.0, 1.0);
                        }
                        if let Some(sh) = shuffle {
                            self.config.shuffle = sh;
                        }
                        if let Some(rep) = repeat {
                            self.config.repeat = rep;
                        }
                        self.smtc.set_playback(
                            self.is_playing,
                            Some(Duration::from_millis(self.position_ms)),
                        );
                    }
                    SoloistEvent::Disconnected => {
                        self.soloist_starting = false;
                        self.soloist_active = false;
                        self.soloist = None;
                    }
                    SoloistEvent::Error(msg) => {
                        self.show_toast(msg, true);
                    }
                },
                #[cfg(feature = "librespot")]
                AppEvent::LibrespotReady(player) => {
                    self.embedded_connecting = false;
                    self.embedded_last_error = None;
                    self.embedded_spotify = Some(player);
                    self.show_toast(
                        "Устройство «Spotik» готово и отображается в Spotify Connect!",
                        false,
                    );
                }
                #[cfg(feature = "librespot")]
                AppEvent::LibrespotFailed(err) => {
                    self.embedded_connecting = false;
                    self.embedded_last_error = Some(err.clone());
                    self.show_toast(format!("Встроенный плеер: {err}"), true);
                }
                #[cfg(feature = "librespot")]
                AppEvent::LibrespotEvent(ev) => match ev {
                    LibrespotEvent::Ready => {}
                    LibrespotEvent::Playing { position_ms } => {
                        if self.embedded_active {
                            self.is_playing = true;
                            self.position_ms = position_ms;
                            self.last_position_sync = Instant::now();
                            self.smtc
                                .set_playback(true, Some(Duration::from_millis(position_ms)));
                        }
                    }
                    LibrespotEvent::Paused { position_ms } => {
                        if self.embedded_active {
                            self.is_playing = false;
                            self.position_ms = position_ms;
                            self.last_position_sync = Instant::now();
                            self.smtc
                                .set_playback(false, Some(Duration::from_millis(position_ms)));
                        }
                    }
                    LibrespotEvent::Stopped => {
                        if self.embedded_active {
                            self.is_playing = false;
                        }
                    }
                    LibrespotEvent::EndOfTrack => {
                        if self.embedded_active {
                            self.next_track();
                        }
                    }
                    LibrespotEvent::Error(msg) => {
                        self.show_toast(msg, true);
                    }
                },
                AppEvent::SpotifyPlaybackError(message) => {
                    self.is_playing = false;
                    self.smtc
                        .set_playback(false, Some(Duration::from_millis(self.position_ms)));
                    self.show_toast(message, true);
                }
                AppEvent::Toast { message, is_error } => self.show_toast(message, is_error),
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();

        let (ctrl_k, ctrl_b, esc, space, left, right, ctrl_left, ctrl_right, ctrl_up, ctrl_down, m, l, q) =
            ctx.input(|i| {
                (
                    i.modifiers.ctrl && i.key_pressed(Key::K),
                    i.modifiers.ctrl && i.key_pressed(Key::B),
                    i.key_pressed(Key::Escape),
                    i.key_pressed(Key::Space),
                    i.key_pressed(Key::ArrowLeft) && !i.modifiers.ctrl,
                    i.key_pressed(Key::ArrowRight) && !i.modifiers.ctrl,
                    i.key_pressed(Key::ArrowLeft) && i.modifiers.ctrl,
                    i.key_pressed(Key::ArrowRight) && i.modifiers.ctrl,
                    i.key_pressed(Key::ArrowUp) && i.modifiers.ctrl,
                    i.key_pressed(Key::ArrowDown) && i.modifiers.ctrl,
                    i.key_pressed(Key::M) && !i.modifiers.ctrl,
                    i.key_pressed(Key::L) && !i.modifiers.ctrl,
                    i.key_pressed(Key::Q) && !i.modifiers.ctrl,
                )
            });

        if ctrl_k {
            self.show_palette = !self.show_palette;
            self.palette_query.clear();
            return;
        }
        if ctrl_b {
            self.config.compact_sidebar = !self.config.compact_sidebar;
            self.config_dirty = true;
            return;
        }
        if esc {
            self.show_palette = false;
            self.show_eq_popup = false;
            self.show_devices_popup = false;
            return;
        }
        if typing {
            return;
        }
        if space {
            self.toggle_play_pause();
        } else if left {
            self.seek_to_ms(self.position_ms.saturating_sub(5_000));
        } else if right {
            self.seek_to_ms(self.position_ms.saturating_add(5_000));
        } else if ctrl_left {
            self.prev_track();
        } else if ctrl_right {
            self.next_track();
        } else if ctrl_up {
            self.set_volume(self.config.volume + 0.05, false);
        } else if ctrl_down {
            self.set_volume(self.config.volume - 0.05, false);
        } else if m {
            self.set_volume(self.config.volume, !self.config.muted);
        } else if l {
            self.view = if self.view == AppView::Lyrics {
                AppView::LikedSongs
            } else {
                AppView::Lyrics
            };
        } else if q {
            self.view = if self.view == AppView::Queue {
                AppView::LikedSongs
            } else {
                AppView::Queue
            };
        }
    }

    fn poll_smtc(&mut self) {
        for cmd in self.smtc.poll_commands() {
            match cmd {
                MediaKeyCommand::Play => {
                    if !self.is_playing {
                        self.toggle_play_pause();
                    }
                }
                MediaKeyCommand::Pause => {
                    if self.is_playing {
                        self.toggle_play_pause();
                    }
                }
                MediaKeyCommand::Toggle => self.toggle_play_pause(),
                MediaKeyCommand::Next => self.next_track(),
                MediaKeyCommand::Previous => self.prev_track(),
                MediaKeyCommand::Stop => {
                    self.local_audio.stop();
                    self.is_playing = false;
                }
                MediaKeyCommand::SetPosition(d) => self.seek_to_ms(d.as_millis() as u64),
            }
        }
    }

    fn update_playback_clock(&mut self) {
        if self.soloist_active {
            if self.is_playing {
                let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
                self.position_ms = self.position_ms.saturating_add(elapsed);
                self.last_position_sync = Instant::now();
            }
            return;
        }

        #[cfg(feature = "librespot")]
        if self.embedded_active {
            if self.is_playing {
                let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
                self.position_ms = self.position_ms.saturating_add(elapsed);
                self.last_position_sync = Instant::now();
            }
            return;
        }

        if self.using_remote_spotify {
            if self.is_playing {
                let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
                self.position_ms = self.position_ms.saturating_add(elapsed);
                self.last_position_sync = Instant::now();
            }
            if self.last_remote_poll.elapsed() >= Duration::from_secs(3) {
                self.last_remote_poll = Instant::now();
                if let Some(api) = self.spotify_api.clone() {
                    let tx = self.event_tx.clone();
                    self.rt.spawn(async move {
                        if let Ok(state) = api.get_playback_state().await {
                            let _ = tx.send(AppEvent::RemoteStateUpdated(Box::new(state)));
                        }
                    });
                }
            }
        } else if self.is_playing {
            self.position_ms = self.local_audio.position().as_millis() as u64;
            if self.local_audio.is_finished() {
                self.next_track();
            }
        } else {
            self.local_audio.decay_spectrum();
        }
    }

    fn update_dynamic_accent(&mut self, ctx: &egui::Context) {
        let desired = if self.config.dynamic_accent {
            if let Some(key) = self.current_track().and_then(|t| t.cover_cache_key()) {
                if let Some((_, c)) = self.artwork.get(&key) {
                    c
                } else {
                    PALETTE.accent_default
                }
            } else {
                PALETTE.accent_default
            }
        } else {
            PALETTE.accent_default
        };

        self.target_accent = desired;
        let next = blend(self.accent, self.target_accent, 0.14);
        if next != self.accent {
            self.accent = next;
            apply_theme(ctx, self.accent);
        }
    }

    // ------------------------------------------------------------------
    // UI Panels
    // ------------------------------------------------------------------

    fn draw_sidebar(&mut self, ui: &mut Ui) {
        let compact = self.config.compact_sidebar;
        let active_accent = self.accent;

        ui.add_space(6.0);
        // Brand row + clean collapse/expand toggle
        if !compact {
            ui.horizontal(|ui| {
                let badge_rect = ui.allocate_space(vec2(30.0, 30.0)).1;
                draw_brand_badge(ui, badge_rect, active_accent);
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Spotik")
                        .size(18.5)
                        .strong()
                        .color(PALETTE.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(
                        ui,
                        30.0,
                        Icon::SidebarToggle,
                        PALETTE.text_secondary,
                        "Свернуть меню (Ctrl+B)",
                    )
                    .clicked()
                    {
                        self.config.compact_sidebar = true;
                        self.config_dirty = true;
                    }
                });
            });
        } else {
            ui.vertical_centered(|ui| {
                let (badge_rect, badge_resp) =
                    ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
                draw_brand_badge(ui, badge_rect, active_accent);
                if badge_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if badge_resp
                    .on_hover_text("Развернуть меню (Ctrl+B)")
                    .clicked()
                {
                    self.config.compact_sidebar = false;
                    self.config_dirty = true;
                }
                ui.add_space(8.0);
                if icon_button(
                    ui,
                    32.0,
                    Icon::SidebarToggle,
                    PALETTE.text_secondary,
                    "Развернуть меню (Ctrl+B)",
                )
                .clicked()
                {
                    self.config.compact_sidebar = false;
                    self.config_dirty = true;
                }
            });
        }

        ui.add_space(14.0);

        let nav_items = [
            (AppView::LikedSongs, "Любимые", Icon::Heart { filled: true }),
            (AppView::Wave, "Моя волна", Icon::Wave),
            (AppView::Search, "Поиск", Icon::Search),
            (AppView::Settings, "Настройки", Icon::Settings),
        ];

        for (target, label, icon) in nav_items {
            let active = self.view == target
                || (target == AppView::LikedSongs && self.view == AppView::Home);
            if sidebar_item(ui, compact, active, icon, label, active_accent).clicked() {
                self.view = target;
                self.sort_col = SortColumn::Default;
            }
            ui.add_space(2.0);
        }

        if !compact && !self.playlists.is_empty() {
            ui.add_space(12.0);
            let sep = ui.available_rect_before_wrap();
            ui.painter().line_segment(
                [
                    pos2(sep.left() + 6.0, sep.top()),
                    pos2(sep.right() - 6.0, sep.top()),
                ],
                Stroke::new(1.0, PALETTE.border_subtle),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("ПЛЕЙЛИСТЫ")
                        .size(11.0)
                        .strong()
                        .color(PALETTE.text_muted),
                );
            });
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .id_salt("sidebar_playlists")
                .max_height((ui.available_height() - 56.0).max(90.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let playlists_snapshot = self.playlists.clone();
                    for pl in playlists_snapshot {
                        let active =
                            matches!(&self.view, AppView::Playlist { id, .. } if id == &pl.id);
                        if playlist_item(ui, active, &pl.name, active_accent).clicked() {
                            self.load_playlist(pl.id, pl.name);
                        }
                        ui.add_space(1.0);
                    }
                });
        }

        // Bottom clickable engine status pill
        let (dot_color, label) = if self.soloist_active {
            (active_accent, "Soloist · Lossless")
        } else if self.spotify_api.is_some() {
            (Color32::from_rgb(245, 190, 65), "Spotify Connect")
        } else {
            (PALETTE.text_muted, "Локальный режим")
        };

        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            ui.add_space(2.0);
            if !compact {
                let width = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                ui.painter().rect_filled(
                    rect,
                    8.0,
                    if resp.hovered() {
                        PALETTE.bg_hover
                    } else {
                        PALETTE.bg_surface
                    },
                );
                ui.painter().rect_stroke(
                    rect,
                    8.0,
                    Stroke::new(1.0, PALETTE.border_subtle),
                    egui::StrokeKind::Inside,
                );
                ui.painter()
                    .circle_filled(pos2(rect.left() + 14.0, rect.center().y), 4.0, dot_color);
                ui.painter().text(
                    pos2(rect.left() + 26.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    label,
                    egui::FontId::proportional(12.5),
                    PALETTE.text_secondary,
                );
                if resp.on_hover_text("Открыть настройки аудио").clicked() {
                    self.view = AppView::Settings;
                }
            } else {
                let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    ui.painter().rect_filled(rect, 8.0, PALETTE.bg_hover);
                }
                ui.painter().circle_filled(rect.center(), 5.0, dot_color);
                if resp.on_hover_text(label).clicked() {
                    self.view = AppView::Settings;
                }
            }
        });
    }

    fn draw_main_content(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        match self.view.clone() {
            AppView::Home | AppView::LikedSongs => self.draw_liked(ui, requested_art),
            AppView::Wave => self.draw_wave_view(ui, requested_art),
            AppView::LocalMusic => self.draw_local_music(ui, requested_art),
            AppView::Search => self.draw_search(ui, requested_art),
            AppView::Playlist { name, .. } => self.draw_playlist_view(ui, &name, requested_art),
            AppView::Album { name, .. } => self.draw_album_view(ui, &name, requested_art),
            AppView::Lyrics => self.draw_lyrics_view(ui, requested_art),
            AppView::Queue => self.draw_queue_view(ui),
            AppView::Settings => self.draw_settings_view(ui),
        }
    }

    fn draw_wave_view(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        let accent = self.accent;
        let t = ui.ctx().input(|i| i.time) as f32;
        if self.wave_active && self.is_playing {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }

        // Top mode selector header
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Моя волна")
                        .size(26.0)
                        .strong()
                        .color(PALETTE.text_primary),
                );
                let subtitle = if !self.wave_source_label.is_empty() && self.wave_active {
                    format!(
                        "{}  ·  {}",
                        self.config.wave_mode.description_ru(),
                        self.wave_source_label
                    )
                } else {
                    self.config.wave_mode.description_ru().to_string()
                };
                ui.label(RichText::new(subtitle).size(13.0).color(PALETTE.text_secondary));
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for mode in [WaveMode::Discovery, WaveMode::Balanced, WaveMode::Familiar] {
                    let selected = self.config.wave_mode == mode;
                    let btn = egui::Button::new(
                        RichText::new(mode.label_ru())
                            .size(13.0)
                            .strong()
                            .color(if selected {
                                Color32::from_rgb(10, 12, 14)
                            } else {
                                PALETTE.text_secondary
                            }),
                    )
                    .fill(if selected {
                        accent
                    } else {
                        PALETTE.bg_surface
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if selected {
                            accent
                        } else {
                            PALETTE.border_subtle
                        },
                    ))
                    .corner_radius(16.0);
                    if ui.add(btn).clicked() {
                        self.set_wave_mode(mode);
                    }
                }
            });
        });

        // Optional seed badge
        if let Some(seed) = self.wave_seed_track.clone() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                egui::Frame::NONE
                    .fill(with_alpha(accent, 22))
                    .stroke(Stroke::new(1.0, with_alpha(accent, 80)))
                    .corner_radius(12.0)
                    .inner_margin(Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("По треку: {} — {}", seed.title, seed.artist))
                                    .size(12.0)
                                    .color(accent),
                            );
                            if ui.small_button("×").clicked() {
                                self.wave_seed_track = None;
                                if self.wave_active {
                                    self.request_more_wave_tracks(true);
                                }
                            }
                        });
                    });
            });
        }

        ui.add_space(12.0);

        // Animated Yandex-Music-inspired orb stage
        let stage_h = 270.0;
        let stage_w = ui.available_width();
        let (stage_rect, _) = ui.allocate_exact_size(vec2(stage_w, stage_h), Sense::hover());
        ui.painter().rect_filled(
            stage_rect,
            16.0,
            blend(PALETTE.bg_surface, accent, 0.08),
        );
        ui.painter().rect_stroke(
            stage_rect,
            16.0,
            Stroke::new(1.0, with_alpha(accent, 45)),
            egui::StrokeKind::Inside,
        );

        let orb_center = pos2(stage_rect.center().x, stage_rect.top() + 112.0);
        let pulse = if self.wave_active && self.is_playing {
            (t * 2.2).sin() * 6.0
        } else {
            0.0
        };

        // Ambient concentric animated wave rings
        for ring in 0..4 {
            let rf = ring as f32;
            let phase = t * 1.4 - rf * 0.7;
            let base_r = 66.0 + rf * 24.0 + if self.wave_active && self.is_playing {
                (phase.sin() * 0.5 + 0.5) * 10.0
            } else {
                0.0
            };
            let alpha = (48.0 - rf * 10.0).max(8.0) as u8;
            ui.painter()
                .circle_filled(orb_center, base_r, with_alpha(accent, alpha / 2));
            ui.painter().circle_stroke(
                orb_center,
                base_r,
                Stroke::new(1.4, with_alpha(accent, alpha)),
            );
        }

        // Floating smooth audio wave line behind the orb
        let wave_pts: Vec<egui::Pos2> = (-28..=28)
            .map(|i| {
                let u = i as f32 / 28.0;
                let env = (1.0 - u * u).powf(1.2).max(0.0);
                let amp = if self.wave_active && self.is_playing {
                    20.0 + (t * 3.1 + u * 5.0).sin() * 8.0
                } else {
                    10.0
                };
                let y = orb_center.y + (u * 7.0 + t * if self.wave_active && self.is_playing { 2.6 } else { 0.0 }).sin() * amp * env;
                pos2(orb_center.x + u * (stage_w * 0.42).min(300.0), y)
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            wave_pts,
            Stroke::new(2.0, with_alpha(accent, 95)),
        ));

        // Center orb with album cover when playing in wave mode
        let orb_r = 54.0 + pulse * 0.35;
        let orb_rect = Rect::from_center_size(orb_center, vec2(orb_r * 2.0, orb_r * 2.0));
        let mut drew_cover = false;
        if self.wave_active {
            if let Some(track) = self.current_track().cloned() {
                if let Some(key) = track.cover_cache_key() {
                    if let Some((tex, _)) = self.artwork.get(&key) {
                        egui::Image::from_texture(tex)
                            .corner_radius(CornerRadius::same(orb_r.round() as u8))
                            .paint_at(ui, orb_rect);
                        ui.painter().circle_stroke(orb_center, orb_r, Stroke::new(2.5, accent));
                        drew_cover = true;
                    } else if self.artwork.should_request(&key) {
                        requested_art.push(key);
                    }
                }
            }
        }
        if !drew_cover {
            ui.painter().circle_filled(orb_center, orb_r, accent);
            draw_icon(
                ui,
                Rect::from_center_size(orb_center, vec2(44.0, 44.0)),
                Icon::Wave,
                Color32::from_rgb(10, 12, 14),
            );
        }

        // Now playing text & controls inside stage
        let info_y = stage_rect.top() + 190.0;
        if self.wave_active {
            if let Some(track) = self.current_track().cloned() {
                ui.painter().text(
                    pos2(stage_rect.center().x, info_y),
                    egui::Align2::CENTER_CENTER,
                    &track.title,
                    egui::FontId::new(19.0, egui::FontFamily::Name("Semibold".into())),
                    PALETTE.text_primary,
                );
                ui.painter().text(
                    pos2(stage_rect.center().x, info_y + 22.0),
                    egui::Align2::CENTER_CENTER,
                    &track.artist,
                    egui::FontId::proportional(13.5),
                    PALETTE.text_secondary,
                );

                let btn_y = stage_rect.bottom() - 28.0;
                // Dislike
                let dis_rect = Rect::from_center_size(pos2(stage_rect.center().x - 84.0, btn_y), vec2(38.0, 38.0));
                let dis_resp = ui
                    .interact(dis_rect, ui.scope_id().with("wave_dislike"), Sense::click())
                    .on_hover_text("Не нравится — пропустить и не предлагать");
                if dis_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                ui.painter().circle_filled(
                    dis_rect.center(),
                    18.0,
                    if dis_resp.hovered() {
                        with_alpha(PALETTE.danger, 55)
                    } else {
                        PALETTE.bg_elevated
                    },
                );
                draw_icon(
                    ui,
                    dis_rect.shrink(9.5),
                    Icon::ThumbsDown,
                    if dis_resp.hovered() {
                        PALETTE.danger
                    } else {
                        PALETTE.text_secondary
                    },
                );
                if dis_resp.clicked() {
                    self.dislike_current_wave_track();
                }

                // Play / Pause
                let pp_rect = Rect::from_center_size(pos2(stage_rect.center().x - 24.0, btn_y), vec2(44.0, 44.0));
                let pp_resp = ui.interact(pp_rect, ui.scope_id().with("wave_pp"), Sense::click());
                if pp_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                ui.painter().circle_filled(
                    pp_rect.center(),
                    21.5,
                    if pp_resp.hovered() {
                        blend(accent, Color32::WHITE, 0.14)
                    } else {
                        accent
                    },
                );
                draw_icon(
                    ui,
                    pp_rect.shrink(11.5),
                    if self.is_playing {
                        Icon::Pause
                    } else {
                        Icon::Play
                    },
                    Color32::from_rgb(10, 12, 14),
                );
                if pp_resp.clicked() {
                    self.toggle_play_pause();
                }

                // Next
                let nx_rect = Rect::from_center_size(pos2(stage_rect.center().x + 34.0, btn_y), vec2(38.0, 38.0));
                let nx_resp = ui
                    .interact(nx_rect, ui.scope_id().with("wave_next"), Sense::click())
                    .on_hover_text("Следующий трек");
                if nx_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                ui.painter().circle_filled(
                    nx_rect.center(),
                    18.0,
                    if nx_resp.hovered() {
                        PALETTE.bg_hover
                    } else {
                        PALETTE.bg_elevated
                    },
                );
                draw_icon(ui, nx_rect.shrink(9.5), Icon::Next, PALETTE.text_primary);
                if nx_resp.clicked() {
                    self.next_track();
                }

                // Like
                let lk_rect = Rect::from_center_size(pos2(stage_rect.center().x + 84.0, btn_y), vec2(38.0, 38.0));
                let lk_resp = ui
                    .interact(lk_rect, ui.scope_id().with("wave_like"), Sense::click())
                    .on_hover_text("Нравится — чаще предлагать похожее");
                if lk_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                ui.painter().circle_filled(
                    lk_rect.center(),
                    18.0,
                    if lk_resp.hovered() {
                        with_alpha(accent, 45)
                    } else {
                        PALETTE.bg_elevated
                    },
                );
                draw_icon(
                    ui,
                    lk_rect.shrink(9.5),
                    Icon::Heart {
                        filled: track.liked,
                    },
                    if track.liked {
                        accent
                    } else {
                        PALETTE.text_secondary
                    },
                );
                if lk_resp.clicked() {
                    self.toggle_like(track);
                }
            } else if self.wave_loading {
                ui.painter().text(
                    pos2(stage_rect.center().x, info_y + 20.0),
                    egui::Align2::CENTER_CENTER,
                    "Подбираю треки под твой вкус…",
                    egui::FontId::proportional(15.0),
                    PALETTE.text_secondary,
                );
            }
        } else {
            ui.painter().text(
                pos2(stage_rect.center().x, info_y),
                egui::Align2::CENTER_CENTER,
                "Бесконечный поток под твой вкус",
                egui::FontId::new(16.5, egui::FontFamily::Name("Semibold".into())),
                PALETTE.text_primary,
            );
            let start_rect = Rect::from_center_size(
                pos2(stage_rect.center().x, stage_rect.bottom() - 32.0),
                vec2(220.0, 40.0),
            );
            let start_resp = ui.interact(
                start_rect,
                ui.scope_id().with("wave_start"),
                Sense::click(),
            );
            if start_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            ui.painter().rect_filled(
                start_rect,
                20.0,
                if start_resp.hovered() {
                    blend(accent, Color32::WHITE, 0.14)
                } else {
                    accent
                },
            );
            let label = if self.wave_loading {
                "Подбираю…"
            } else {
                "Запустить Мою волну"
            };
            ui.painter().text(
                start_rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::new(14.0, egui::FontFamily::Name("Semibold".into())),
                Color32::from_rgb(10, 12, 14),
            );
            if start_resp.clicked() && !self.wave_loading {
                self.start_wave(self.wave_seed_track.clone(), false);
            }
        }

        ui.add_space(12.0);

        // Taste learning stats & reset bar
        ui.horizontal(|ui| {
            let stats = format!(
                "Обучение:  ❤ {}   ·   Дослушано: {}   ·   Скипов: {}   ·   Дизлайков: {}",
                self.wave_profile.total_likes,
                self.wave_profile.total_finishes,
                self.wave_profile.total_skips,
                self.wave_profile.total_dislikes
            );
            ui.label(RichText::new(stats).size(12.5).color(PALETTE.text_muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Сбросить вкус").clicked() {
                    self.wave_profile.reset();
                    self.save_wave_profile();
                    self.show_toast("Профиль вкуса «Моей волны» сброшен.", false);
                }
                if self.wave_active && ui.button("Обновить поток").clicked() {
                    self.request_more_wave_tracks(true);
                }
            });
        });

        // Upcoming tracks in wave
        if self.wave_active && !self.queue.is_empty() {
            ui.add_space(10.0);
            ui.label(
                RichText::new("ДАЛЕЕ В ВОЛНЕ")
                    .size(11.0)
                    .strong()
                    .color(PALETTE.text_muted),
            );
            ui.add_space(4.0);
            let start = self.queue_index.map(|i| i + 1).unwrap_or(0);
            let upcoming: Vec<(usize, Track)> = self
                .queue
                .iter()
                .enumerate()
                .skip(start)
                .take(8)
                .map(|(i, t)| (i, t.clone()))
                .collect();
            egui::ScrollArea::vertical()
                .id_salt("wave_upcoming")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (q_idx, tr) in upcoming {
                        let (row, resp) = ui.allocate_exact_size(
                            vec2((ui.available_width() - 8.0).max(200.0), 46.0),
                            Sense::click(),
                        );
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            ui.painter().rect_filled(row, 8.0, PALETTE.bg_hover);
                        }
                        let art = Rect::from_center_size(pos2(row.left() + 26.0, row.center().y), vec2(36.0, 36.0));
                        if let Some(key) = tr.cover_cache_key() {
                            if let Some((tex, _)) = self.artwork.get(&key) {
                                egui::Image::from_texture(tex)
                                    .corner_radius(CornerRadius::same(5))
                                    .paint_at(ui, art);
                            } else {
                                placeholder_art(ui, art, PALETTE.bg_elevated);
                                if self.artwork.should_request(&key) {
                                    requested_art.push(key);
                                }
                            }
                        } else {
                            placeholder_art(ui, art, PALETTE.bg_elevated);
                        }
                        ui.painter().text(
                            pos2(art.right() + 12.0, row.center().y - 7.5),
                            egui::Align2::LEFT_CENTER,
                            &tr.title,
                            egui::FontId::proportional(13.5),
                            PALETTE.text_primary,
                        );
                        ui.painter().text(
                            pos2(art.right() + 12.0, row.center().y + 9.0),
                            egui::Align2::LEFT_CENTER,
                            &tr.artist,
                            egui::FontId::proportional(12.0),
                            PALETTE.text_secondary,
                        );
                        ui.painter().text(
                            pos2(row.right() - 12.0, row.center().y),
                            egui::Align2::RIGHT_CENTER,
                            format_duration_ms(tr.duration_ms),
                            egui::FontId::monospace(12.0),
                            PALETTE.text_muted,
                        );
                        if resp.clicked() {
                            self.queue_index = Some(q_idx);
                            self.play_current_queue_item();
                        }
                    }
                });
        }
    }

    fn draw_liked(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        // Hero banner for Liked Songs (primary screen)
        let avail_w = ui.available_width();
        let hero_h = 96.0;
        let (hero_rect, _) = ui.allocate_exact_size(vec2(avail_w, hero_h), Sense::hover());
        ui.painter().rect_filled(
            hero_rect,
            12.0,
            blend(PALETTE.bg_surface, self.accent, 0.16),
        );
        ui.painter().rect_stroke(
            hero_rect,
            12.0,
            Stroke::new(1.0, with_alpha(self.accent, 55)),
            egui::StrokeKind::Inside,
        );

        let cy = hero_rect.center().y;
        // 62x62 rounded heart emblem
        let badge_rect = Rect::from_center_size(pos2(hero_rect.left() + 48.0, cy), vec2(62.0, 62.0));
        ui.painter().rect_filled(badge_rect, 12.0, self.accent);
        draw_icon(
            ui,
            badge_rect.shrink(16.0),
            Icon::Heart { filled: true },
            Color32::from_rgb(12, 14, 16),
        );

        let title_x = badge_rect.right() + 18.0;
        ui.painter().text(
            pos2(title_x, cy - 11.0),
            egui::Align2::LEFT_CENTER,
            "Любимые треки",
            egui::FontId::new(26.0, egui::FontFamily::Name("Semibold".into())),
            PALETTE.text_primary,
        );

        let mut meta = if self.liked_tracks.is_empty() {
            "Твоя коллекция Spotify".to_string()
        } else {
            format_collection_summary(&self.liked_tracks)
        };
        if let Some(p) = &self.spotify_profile {
            meta.push_str(&format!("  ·  {}", p.display_name));
        }
        ui.painter().text(
            pos2(title_x, cy + 16.0),
            egui::Align2::LEFT_CENTER,
            meta,
            egui::FontId::proportional(13.5),
            PALETTE.text_secondary,
        );

        // Right-aligned hero action buttons
        let mut rx = hero_rect.right() - 18.0;
        if ui
            .put(
                Rect::from_center_size(pos2(rx - 52.0, cy), vec2(104.0, 36.0)),
                egui::Button::new(RichText::new("Обновить").size(13.5))
                    .fill(PALETTE.bg_elevated)
                    .stroke(Stroke::new(1.0, PALETTE.border_strong))
                    .corner_radius(18.0),
            )
            .clicked()
        {
            self.refresh_spotify_library();
        }
        rx -= 114.0;

        if !self.liked_tracks.is_empty() {
            let play_rect = Rect::from_center_size(pos2(rx - 74.0, cy), vec2(148.0, 38.0));
            let play_resp = ui.interact(
                play_rect,
                ui.scope_id().with("liked_play_all"),
                Sense::click(),
            );
            if play_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let bg = if play_resp.hovered() {
                blend(self.accent, Color32::WHITE, 0.14)
            } else {
                self.accent
            };
            ui.painter().rect_filled(play_rect, 19.0, bg);
            draw_icon(
                ui,
                Rect::from_center_size(pos2(play_rect.left() + 26.0, cy), vec2(15.0, 15.0)),
                Icon::Play,
                Color32::from_rgb(10, 10, 12),
            );
            ui.painter().text(
                pos2(play_rect.left() + 42.0, cy),
                egui::Align2::LEFT_CENTER,
                "Слушать всё",
                egui::FontId::new(14.0, egui::FontFamily::Name("Semibold".into())),
                Color32::from_rgb(10, 10, 12),
            );
            if play_resp.clicked() {
                let list = self.liked_tracks.clone();
                self.play_track_list(list, 0);
            }
            rx -= 158.0;
        }

        if (self.spotify_api.is_none() || !self.soloist_active) && rx - title_x > 160.0 {
            if ui
                .put(
                    Rect::from_center_size(pos2(rx - 74.0, cy), vec2(148.0, 36.0)),
                    egui::Button::new(RichText::new("Мастер настройки").size(13.0))
                        .fill(PALETTE.bg_elevated)
                        .stroke(Stroke::new(1.0, PALETTE.border_strong))
                        .corner_radius(18.0),
                )
                .clicked()
            {
                self.show_onboarding = true;
            }
        }

        // Restore layout cursor below the full hero card after `ui.put(...)` calls.
        ui.advance_cursor_after_rect(hero_rect);
        ui.add_space(12.0);

        if self.spotify_api.is_none() {
            egui::Frame::NONE
                .fill(PALETTE.bg_surface)
                .stroke(Stroke::new(1.0, PALETTE.border_subtle))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("Подключи Spotify, чтобы видеть свои любимые треки")
                                .size(16.5)
                                .strong(),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Открой Мастер настройки — подключение и загрузка Soloist займут пару минут.")
                                .size(13.5)
                                .color(PALETTE.text_secondary),
                        );
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Открыть Мастер настройки")
                                            .color(Color32::BLACK)
                                            .strong(),
                                    )
                                    .fill(self.accent)
                                    .corner_radius(18.0),
                                )
                                .clicked()
                            {
                                self.show_onboarding = true;
                            }
                            if ui.button("Перейти в Настройки").clicked() {
                                self.view = AppView::Settings;
                            }
                        });
                    });
                });
            return;
        }

        // Quick inline filter inside Liked Songs
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.liked_filter)
                    .hint_text("Фильтр в любимых: название, исполнитель или альбом...")
                    .desired_width(380.0),
            );
            if !self.liked_filter.is_empty() && ui.button("Очистить").clicked() {
                self.liked_filter.clear();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Команды (Ctrl+K)").clicked() {
                    self.show_palette = true;
                    self.palette_query.clear();
                }
            });
        });
        ui.add_space(10.0);

        let filter_l = self.liked_filter.trim().to_lowercase();
        let tracks: Vec<Track> = if filter_l.is_empty() {
            self.liked_tracks.clone()
        } else {
            self.liked_tracks
                .iter()
                .filter(|t| {
                    t.title.to_lowercase().contains(&filter_l)
                        || t.artist.to_lowercase().contains(&filter_l)
                        || t.album.to_lowercase().contains(&filter_l)
                })
                .cloned()
                .collect()
        };

        let current_key = self.current_track().map(|t| t.key());
        if let Some(act) = show_track_table(
            ui,
            &tracks,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        ) {
            self.handle_track_action(act, tracks);
        }
    }

    fn draw_local_music(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Локальная музыка").size(24.0).strong());
                ui.label(
                    RichText::new(format_collection_summary(&self.local_tracks))
                        .size(12.0)
                        .color(PALETTE.text_muted),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let scan_label = if self.local_scanning {
                    "Сканирование..."
                } else {
                    "Пересканировать"
                };
                if ui
                    .add_enabled(!self.local_scanning, egui::Button::new(scan_label))
                    .clicked()
                {
                    self.start_local_scan();
                }
                if !self.local_tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Слушать всё").color(Color32::BLACK).strong())
                                .fill(self.accent)
                                .corner_radius(16.0),
                        )
                        .clicked()
                {
                    let list = self.local_tracks.clone();
                    self.play_track_list(list, 0);
                }
            });
        });

        ui.add_space(8.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.local_filter)
                .hint_text("Фильтр по названию, исполнителю или альбому...")
                .desired_width(360.0),
        );
        ui.add_space(8.0);

        let filter_l = self.local_filter.trim().to_lowercase();
        let tracks: Vec<Track> = if filter_l.is_empty() {
            self.local_tracks.clone()
        } else {
            self.local_tracks
                .iter()
                .filter(|t| {
                    t.title.to_lowercase().contains(&filter_l)
                        || t.artist.to_lowercase().contains(&filter_l)
                        || t.album.to_lowercase().contains(&filter_l)
                })
                .cloned()
                .collect()
        };

        let current_key = self.current_track().map(|t| t.key());
        if let Some(act) = show_track_table(
            ui,
            &tracks,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        ) {
            self.handle_track_action(act, tracks);
        }
    }

    fn draw_search(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        ui.label(RichText::new("Поиск").size(24.0).strong());
        ui.add_space(8.0);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut self.search_input)
                .hint_text("Поиск треков, исполнителей и альбомов (Spotify + локально)...")
                .desired_width(ui.available_width().min(520.0)),
        );
        if resp.changed() {
            self.search_dirty_at = Some(Instant::now() + Duration::from_millis(320));
        }

        if self.search_loading {
            ui.add_space(6.0);
            ui.label(RichText::new("Поиск...").color(PALETTE.text_muted));
        }

        let q_l = self.search_input.trim().to_lowercase();
        let mut combined = self.search_results.tracks.clone();
        if !q_l.is_empty() {
            for lt in &self.local_tracks {
                if lt.title.to_lowercase().contains(&q_l)
                    || lt.artist.to_lowercase().contains(&q_l)
                    || lt.album.to_lowercase().contains(&q_l)
                {
                    combined.push(lt.clone());
                }
            }
        }

        if !self.search_results.albums.is_empty() {
            ui.add_space(12.0);
            ui.label(
                RichText::new("АЛЬБОМЫ")
                    .size(11.0)
                    .strong()
                    .color(PALETTE.text_muted),
            );
            ui.add_space(4.0);
            egui::ScrollArea::horizontal()
                .id_salt("search_albums")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let albums = self.search_results.albums.clone();
                        for alb in albums {
                            let card = ui.add(
                                egui::Button::new(format!("{}\n{}", alb.name, alb.artist))
                                    .fill(PALETTE.bg_surface)
                                    .stroke(Stroke::new(1.0, PALETTE.border_subtle))
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(vec2(160.0, 56.0)),
                            );
                            if card.clicked() {
                                self.load_album(alb.id, alb.name);
                            }
                        }
                    });
                });
        }

        ui.add_space(14.0);
        let current_key = self.current_track().map(|t| t.key());
        if let Some(act) = show_track_table(
            ui,
            &combined,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        ) {
            self.handle_track_action(act, combined);
        }
    }

    fn draw_playlist_view(&mut self, ui: &mut Ui, name: &str, requested_art: &mut Vec<String>) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(name).size(24.0).strong());
                if !self.active_playlist_tracks.is_empty() {
                    ui.label(
                        RichText::new(format_collection_summary(&self.active_playlist_tracks))
                            .size(12.0)
                            .color(PALETTE.text_muted),
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.active_playlist_tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Слушать всё").color(Color32::BLACK).strong())
                                .fill(self.accent)
                                .corner_radius(16.0),
                        )
                        .clicked()
                {
                    let list = self.active_playlist_tracks.clone();
                    self.play_track_list(list, 0);
                }
            });
        });
        ui.add_space(10.0);
        let tracks = self.active_playlist_tracks.clone();
        let current_key = self.current_track().map(|t| t.key());
        if let Some(act) = show_track_table(
            ui,
            &tracks,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        ) {
            self.handle_track_action(act, tracks);
        }
    }

    fn draw_album_view(&mut self, ui: &mut Ui, name: &str, requested_art: &mut Vec<String>) {
        ui.horizontal(|ui| {
            if let Some(key) = self.active_album_cover.clone() {
                let (rect, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                if let Some((tex, _)) = self.artwork.get(&key) {
                    egui::Image::from_texture(tex)
                        .corner_radius(CornerRadius::same(8))
                        .paint_at(ui, rect);
                } else {
                    placeholder_art(ui, rect, PALETTE.bg_elevated);
                    if self.artwork.should_request(&key) {
                        requested_art.push(key);
                    }
                }
            }
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(name).size(24.0).strong());
                ui.label(
                    RichText::new(format_collection_summary(&self.active_album_tracks))
                        .size(12.0)
                        .color(PALETTE.text_muted),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.active_album_tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Слушать альбом").color(Color32::BLACK).strong())
                                .fill(self.accent)
                                .corner_radius(16.0),
                        )
                        .clicked()
                {
                    let list = self.active_album_tracks.clone();
                    self.play_track_list(list, 0);
                }
            });
        });
        ui.add_space(10.0);
        let tracks = self.active_album_tracks.clone();
        let current_key = self.current_track().map(|t| t.key());
        if let Some(act) = show_track_table(
            ui,
            &tracks,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        ) {
            self.handle_track_action(act, tracks);
        }
    }

    fn draw_lyrics_view(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        let Some(track) = self.current_track().cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Включи любой трек, чтобы увидеть синхронизированный текст")
                        .size(16.0)
                        .color(PALETTE.text_secondary),
                );
            });
            return;
        };

        egui::Frame::NONE
            .fill(blend(PALETTE.bg_surface, self.accent, 0.10))
            .stroke(Stroke::new(1.0, PALETTE.border_subtle))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let art_rect = ui.allocate_space(vec2(48.0, 48.0)).1;
                    if let Some(key) = track.cover_cache_key() {
                        if let Some((tex, _)) = self.artwork.get(&key) {
                            egui::Image::from_texture(tex)
                                .corner_radius(CornerRadius::same(7))
                                .paint_at(ui, art_rect);
                        } else {
                            placeholder_art(ui, art_rect, PALETTE.bg_elevated);
                            if self.artwork.should_request(&key) {
                                requested_art.push(key);
                            }
                        }
                    } else {
                        placeholder_art(ui, art_rect, PALETTE.bg_elevated);
                    }
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(&track.title)
                                .size(19.0)
                                .strong()
                                .color(PALETTE.text_primary),
                        );
                        ui.label(
                            RichText::new(&track.artist)
                                .size(13.0)
                                .color(PALETTE.text_secondary),
                        );
                    });
                    if let Some(ref l) = self.lyrics {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            egui::Frame::NONE
                                .fill(PALETTE.bg_elevated)
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(&l.source)
                                            .size(10.5)
                                            .color(PALETTE.text_muted),
                                    );
                                });
                        });
                    }
                });
            });
        ui.add_space(12.0);

        if self.lyrics_loading {
            ui.label(RichText::new("Загружаю текст из LRCLIB...").color(PALETTE.text_muted));
            return;
        }

        let Some(lyrics) = self.lyrics.clone() else {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.label(
                    RichText::new("Текст для этого трека не найден.")
                        .size(16.0)
                        .color(PALETTE.text_secondary),
                );
                ui.add_space(10.0);
                if ui.button("Повторить").clicked() {
                    self.lyrics_track_key = None;
                    self.fetch_lyrics_for(&track);
                }
            });
            return;
        };

        let active_idx = lyrics.active_line_index(self.position_ms);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(16.0);
                if lyrics.is_synced() {
                    for (i, line) in lyrics.synced.iter().enumerate() {
                        let is_active = active_idx == Some(i);
                        let is_past = active_idx.map(|a| i < a).unwrap_or(false);
                        let color = if is_active {
                            self.accent
                        } else if is_past {
                            PALETTE.text_muted
                        } else {
                            PALETTE.text_secondary
                        };
                        let size = if is_active { 23.0 } else { 17.5 };
                        let frame_resp = egui::Frame::NONE
                            .fill(if is_active {
                                with_alpha(self.accent, 22)
                            } else {
                                Color32::TRANSPARENT
                            })
                            .stroke(if is_active {
                                Stroke::new(1.0, with_alpha(self.accent, 65))
                            } else {
                                Stroke::NONE
                            })
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.set_width((ui.available_width() - 12.0).max(200.0));
                                let txt = RichText::new(&line.text).size(size).color(color);
                                let txt = if is_active { txt.strong() } else { txt };
                                ui.add(egui::Label::new(txt).wrap().sense(Sense::click()))
                            });
                        let r = frame_resp.inner;
                        if r.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if r.clicked() {
                            self.seek_to_ms(line.time_ms);
                        }
                        if is_active {
                            frame_resp.response.scroll_to_me(Some(Align::Center));
                        }
                        ui.add_space(6.0);
                    }
                } else {
                    for line in lyrics.plain.lines() {
                        ui.label(
                            RichText::new(line)
                                .size(17.0)
                                .color(PALETTE.text_secondary),
                        );
                        ui.add_space(4.0);
                    }
                }
                ui.add_space(80.0);
            });
    }

    fn draw_queue_view(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Очередь").size(24.0).strong());
            ui.label(
                RichText::new(format!("{} треков", self.queue.len()))
                    .color(PALETTE.text_muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Очистить").clicked() {
                    self.local_audio.stop();
                    self.queue.clear();
                    self.queue_index = None;
                    self.is_playing = false;
                }
            });
        });
        ui.add_space(12.0);

        if self.queue.is_empty() {
            ui.label(RichText::new("Очередь пуста.").color(PALETTE.text_secondary));
            return;
        }

        let mut play_idx = None;
        let mut remove_idx = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, t) in self.queue.iter().enumerate() {
                    let is_current = self.queue_index == Some(i);
                    ui.horizontal(|ui| {
                        let color = if is_current {
                            self.accent
                        } else {
                            PALETTE.text_primary
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("{} — {}", t.title, t.artist))
                                        .color(color),
                                )
                                .fill(if is_current {
                                    with_alpha(self.accent, 22)
                                } else {
                                    PALETTE.bg_surface
                                })
                                .min_size(vec2(ui.available_width() - 96.0, 34.0)),
                            )
                            .clicked()
                        {
                            play_idx = Some(i);
                        }
                        ui.label(
                            RichText::new(format_duration_ms(t.duration_ms))
                                .monospace()
                                .size(11.5)
                                .color(PALETTE.text_muted),
                        );
                        if ui.small_button("x").clicked() {
                            remove_idx = Some(i);
                        }
                    });
                }
            });

        if let Some(i) = play_idx {
            self.queue_index = Some(i);
            self.play_current_queue_item();
        }
        if let Some(i) = remove_idx {
            self.queue.remove(i);
            if let Some(cur) = self.queue_index {
                if i < cur {
                    self.queue_index = Some(cur - 1);
                } else if i == cur {
                    self.queue_index = if self.queue.is_empty() {
                        None
                    } else {
                        Some(cur.min(self.queue.len() - 1))
                    };
                }
            }
        }
    }

    fn draw_settings_view(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Настройки").size(24.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Открыть мастер настройки").clicked() {
                    self.show_onboarding = true;
                }
            });
        });
        ui.add_space(12.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Spotify Account Card
                section_card(ui, "Аккаунт Spotify", |ui| {
                    if let Some(profile) = self.spotify_profile.clone() {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Вы вошли как {}", profile.display_name))
                                    .strong()
                                    .color(self.accent),
                            );
                            if let Some(prod) = profile.product {
                                ui.label(
                                    RichText::new(format!("({prod})")).color(PALETTE.text_muted),
                                );
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Выйти").clicked() {
                                    self.logout_spotify();
                                }
                                if ui.button("Синхронизировать").clicked() {
                                    self.refresh_spotify_library();
                                }
                            });
                        });
                    } else {
                        ui.label(
                            RichText::new(
                                "Создай приложение в Spotify Developer Dashboard (нужен Premium) и добавь этот Redirect URI:",
                            )
                            .size(12.0)
                            .color(PALETTE.text_secondary),
                        );
                        ui.code(redirect_uri(self.config.spotify_redirect_port));
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label("Client ID:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.config.spotify_client_id)
                                        .desired_width(320.0)
                                        .hint_text("Вставьте ваш Spotify Client ID"),
                                )
                                .changed()
                            {
                                self.config_dirty = true;
                            }
                        });
                        ui.add_space(6.0);
                        if ui
                            .add_enabled(
                                !self.spotify_connecting,
                                egui::Button::new(
                                    RichText::new(if self.spotify_connecting {
                                        "Ожидание браузера..."
                                    } else {
                                        "Войти через Spotify (PKCE)"
                                    })
                                    .color(Color32::BLACK)
                                    .strong(),
                                )
                                .fill(self.accent),
                            )
                            .clicked()
                        {
                            self.start_spotify_login();
                        }
                    }
                });

                ui.add_space(12.0);

                // Local Music Folders
                section_card(ui, "Локальные папки с музыкой", |ui| {
                    let mut remove_idx = None;
                    for (i, folder) in self.config.local_folders.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(folder.to_string_lossy().to_string());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("Удалить").clicked() {
                                    remove_idx = Some(i);
                                }
                            });
                        });
                    }
                    if let Some(i) = remove_idx {
                        self.config.local_folders.remove(i);
                        self.config_dirty = true;
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_folder_input)
                                .desired_width(320.0)
                                .hint_text(r"C:\Users\...\Music"),
                        );
                        if ui.button("Добавить").clicked() {
                            let p = PathBuf::from(self.new_folder_input.trim());
                            if p.exists() && p.is_dir() && !self.config.local_folders.contains(&p) {
                                self.config.local_folders.push(p);
                                self.new_folder_input.clear();
                                self.config_dirty = true;
                                self.start_local_scan();
                            } else {
                                self.show_toast("Укажи существующий путь к папке.", true);
                            }
                        }
                        if ui.button("Сканировать").clicked() {
                            self.start_local_scan();
                        }
                    });
                });

                ui.add_space(12.0);

                // Audio & Appearance
                section_card(ui, "Аудио и интерфейс", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Качество потока:");
                        egui::ComboBox::from_id_salt("audio_quality")
                            .selected_text(self.config.audio_quality.label())
                            .show_ui(ui, |ui| {
                                for q in AudioQuality::all() {
                                    if ui
                                        .selectable_value(
                                            &mut self.config.audio_quality,
                                            q,
                                            q.label(),
                                        )
                                        .changed()
                                    {
                                        self.config_dirty = true;
                                    }
                                }
                            });
                    });
                    if ui
                        .checkbox(
                            &mut self.config.dynamic_accent,
                            "Динамический акцентный цвет из обложки",
                        )
                        .changed()
                    {
                        self.config_dirty = true;
                    }
                    if ui
                        .checkbox(
                            &mut self.config.show_visualizer,
                            "Минималистичный визуализатор звука",
                        )
                        .changed()
                    {
                        self.config_dirty = true;
                    }
                    if ui
                        .checkbox(
                            &mut self.config.enable_smtc,
                            "Медиа-клавиши и SMTC Windows 11",
                        )
                        .changed()
                    {
                        self.config_dirty = true;
                    }
                });

                ui.add_space(12.0);

                // Official Spotify Soloist (Primary Engine)
                section_card(ui, "Spotify Soloist (основной движок)", |ui| {
                    let (status_text, status_color) = if self.soloist.is_some() {
                        (
                            "Активен — Lossless 24-bit/44.1 kHz (без ошибок AudioKey).",
                            self.accent,
                        )
                    } else if self.soloist_starting {
                        ("Запуск soloist.exe и подключение WebSocket…", PALETTE.text_secondary)
                    } else if let Some(ref err) = self.soloist_last_error {
                        (err.as_str(), PALETTE.danger)
                    } else {
                        (
                            "Укажи путь к soloist.exe и Soloist API Key (один раз с сайта Spotify Developers).",
                            PALETTE.text_muted,
                        )
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(status_text)
                                .size(12.0)
                                .color(status_color),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(82.0, 22.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(RichText::new("soloist.exe:").color(PALETTE.text_secondary));
                            },
                        );
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.config.soloist_path)
                                    .desired_width(240.0)
                                    .hint_text("Автопоиск рядом с Spotik"),
                            )
                            .changed()
                        {
                            self.config_dirty = true;
                        }
                        if ui.button("Выбрать…").clicked() {
                            self.pick_and_install_soloist();
                        }
                        if ui.button("Найти в Загрузках").clicked() {
                            self.auto_import_soloist_from_downloads();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(82.0, 22.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(RichText::new("API Key:").color(PALETTE.text_secondary));
                            },
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.soloist_api_key_input)
                                .password(true)
                                .desired_width(340.0)
                                .hint_text("Soloist API Key (хранится в Credential Manager)"),
                        );
                    });
                    ui.add_space(6.0);
                    if self.soloist_installing {
                        draw_soloist_install_progress(
                            ui,
                            self.soloist_install_progress.as_ref(),
                            self.accent,
                        );
                        ui.add_space(6.0);
                    }
                    ui.horizontal(|ui| {
                        if self.soloist.is_some() {
                            if ui.button("Остановить Soloist").clicked() {
                                self.stop_soloist();
                            }
                        } else if ui
                            .add_enabled(
                                !self.soloist_starting && !self.soloist_installing,
                                egui::Button::new(
                                    RichText::new("Запустить Soloist")
                                        .color(Color32::BLACK)
                                        .strong(),
                                )
                                .fill(self.accent),
                            )
                            .clicked()
                        {
                            self.start_soloist();
                        }
                        if ui
                            .add_enabled(
                                !self.soloist_installing,
                                egui::Button::new(if self.soloist_installing {
                                    "Скачивание…"
                                } else {
                                    "Скачать и установить soloist.exe"
                                }),
                            )
                            .clicked()
                        {
                            self.start_soloist_download();
                        }
                        if ui.button("Создать API Key").clicked() {
                            let _ = open::that("https://developer.spotify.com/dashboard");
                        }
                    });
                });

                ui.add_space(12.0);

                // Embedded Spotify Connect receiver status card
                #[cfg(feature = "librespot")]
                section_card(ui, "Встроенный плеер (Spotify Connect)", |ui| {
                    let (status_text, status_color) = if self.embedded_spotify.is_some() {
                        (
                            "Активен — устройство «Spotik» видно в обычном Spotify (ПК и телефон).",
                            self.accent,
                        )
                    } else if self.embedded_connecting {
                        (
                            "Подключение устройства «Spotik» к Spotify Connect…",
                            PALETTE.text_secondary,
                        )
                    } else if let Some(ref err) = self.embedded_last_error {
                        (err.as_str(), PALETTE.danger)
                    } else {
                        ("Не подключён (войди в аккаунт Spotify выше).", PALETTE.text_muted)
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(status_text)
                                .size(12.0)
                                .color(status_color),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.embedded_connecting,
                                egui::Button::new(
                                    RichText::new("Авторизовать аудио-плеер (1 раз)")
                                        .color(Color32::BLACK)
                                        .strong(),
                                )
                                .fill(self.accent),
                            )
                            .clicked()
                        {
                            if let Some(p) = self.embedded_spotify.take() {
                                p.shutdown();
                            }
                            self.embedded_active = false;
                            self.authorize_embedded_spotify();
                        }
                        if ui
                            .add_enabled(
                                self.spotify_api.is_some() && !self.embedded_connecting,
                                egui::Button::new("Переподключить «Spotik»"),
                            )
                            .clicked()
                        {
                            if let Some(p) = self.embedded_spotify.take() {
                                p.shutdown();
                            }
                            self.embedded_active = false;
                            self.connect_embedded_spotify();
                        }
                    });
                });

                #[cfg(feature = "librespot")]
                ui.add_space(12.0);

                // Network & Proxy
                section_card(ui, "Сеть и прокси", |ui| {
                    ui.label(
                        RichText::new(
                            "Необязательно. Используется для Spotify API, встроенного плеера, текстов, обложек и обновлений (HTTP / HTTPS / SOCKS5).",
                        )
                        .size(11.5)
                        .color(PALETTE.text_secondary),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Прокси:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.config.proxy_url)
                                    .password(false)
                                    .desired_width(300.0)
                                    .hint_text("http://логин:пароль@ip:порт или socks5://..."),
                            )
                            .changed()
                        {
                            self.config_dirty = true;
                        }
                        if ui.button("Применить").clicked() {
                            self.apply_proxy_settings();
                        }
                        if !self.config.proxy_url.is_empty() && ui.button("Сброс").clicked() {
                            self.config.proxy_url.clear();
                            self.apply_proxy_settings();
                        }
                    });
                    if let Some(active) = effective_proxy_url(&self.config.proxy_url) {
                        let masked = if let Some(at_idx) = active.find('@') {
                            let scheme_end = active.find("://").map(|i| i + 3).unwrap_or(0);
                            format!("{}***:***{}", &active[..scheme_end], &active[at_idx..])
                        } else {
                            active
                        };
                        ui.label(
                            RichText::new(format!("Активен прокси: {masked}"))
                                .size(11.0)
                                .color(self.accent),
                        );
                    }
                });

                ui.add_space(12.0);

                // My Wave & Last.fm similarity graph
                section_card(ui, "Моя волна и Last.fm (необязательно)", |ui| {
                    ui.label(
                        RichText::new(
                            "«Моя волна» работает сразу без ключей (по твоим лайкам, истории и поиску Spotify). Бесплатный Last.fm API Key включает глубокий подбор похожих артистов и треков.",
                        )
                        .size(12.0)
                        .color(PALETTE.text_secondary),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Last.fm Key:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.lastfm_api_key_input)
                                .password(true)
                                .hint_text("Вставь бесплатный API Key с last.fm/api")
                                .desired_width(260.0),
                        );
                        if ui.button("Сохранить").clicked() {
                            let k = self.lastfm_api_key_input.trim().to_string();
                            match save_lastfm_key_secure(&k) {
                                Ok(_) => self.show_toast(
                                    if k.is_empty() {
                                        "Ключ Last.fm удалён."
                                    } else {
                                        "Ключ Last.fm сохранён в Windows Credential Manager."
                                    },
                                    false,
                                ),
                                Err(e) => self.show_toast(format!("Ошибка сохранения ключа: {e}"), true),
                            }
                        }
                        if ui.button("Получить ключ").clicked() {
                            let _ = open::that("https://www.last.fm/api/account/create");
                        }
                    });
                });

                ui.add_space(12.0);

                // Cache & Storage
                section_card(ui, "Кэш и хранилище", |ui| {
                    let cache_label = match self.cached_cache_mb {
                        Some(mb) => format!("Размер кэша обложек и текстов: {mb:.1} МБ"),
                        None => "Размер кэша обложек и текстов: расчёт…".to_string(),
                    };
                    ui.horizontal(|ui| {
                        ui.label(cache_label);
                        if ui.button("Пересчитать").clicked() {
                            self.cached_cache_mb = None;
                            self.refresh_cache_size(false);
                        }
                        if ui.button("Очистить кэш").clicked() {
                            let _ = self.paths.clear_media_cache();
                            self.artwork.clear();
                            self.cached_cache_mb = Some(0.0);
                            self.show_toast("Кэш обложек и текстов очищен.", false);
                        }
                    });
                    ui.label(
                        RichText::new(format!("Конфиг: {}", self.paths.config_file.display()))
                            .size(11.0)
                            .color(PALETTE.text_muted),
                    );
                });

                ui.add_space(12.0);

                // Updates & Version
                section_card(ui, "Обновления", |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!("Текущая версия: v{APP_VERSION}"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    !self.update_checking && !self.update_downloading,
                                    egui::Button::new(if self.update_checking {
                                        "Проверка..."
                                    } else {
                                        "Проверить обновления"
                                    }),
                                )
                                .clicked()
                            {
                                self.check_updates(true);
                            }
                        });
                    });
                    if ui
                        .checkbox(
                            &mut self.config.auto_check_updates,
                            "Автоматически проверять обновления при запуске",
                        )
                        .changed()
                    {
                        self.config_dirty = true;
                    }
                    if let Some(info) = self.available_update.clone() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!("Доступна новая версия: {}", info.tag_name))
                                .strong()
                                .color(self.accent),
                        );
                        if !info.notes.trim().is_empty() {
                            let preview: String = info.notes.lines().take(5).collect::<Vec<_>>().join("\n");
                            ui.label(RichText::new(preview).size(11.5).color(PALETTE.text_secondary));
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !self.update_downloading,
                                    egui::Button::new(
                                        RichText::new(if self.update_downloading {
                                            "Загрузка..."
                                        } else {
                                            "Скачать и установить"
                                        })
                                        .color(Color32::BLACK)
                                        .strong(),
                                    )
                                    .fill(self.accent),
                                )
                                .clicked()
                            {
                                self.install_available_update(info.clone());
                            }
                            if ui.button("Открыть релиз").clicked() {
                                let _ = open::that(&info.release_url);
                            }
                        });
                    }
                });

                ui.add_space(12.0);

                // Keyboard Shortcuts reference
                section_card(ui, "Горячие клавиши", |ui| {
                    for (k, d) in [
                        ("Space", "Пауза / Воспроизведение"),
                        ("Ctrl + K", "Палитра команд"),
                        ("Ctrl + B", "Свернуть / развернуть левое меню"),
                        ("Left / Right", "Перемотка ±5 сек"),
                        ("Ctrl + Left / Right", "Предыдущий / следующий трек"),
                        ("Ctrl + Up / Down", "Громкость ±5%"),
                        ("M", "Выключить / включить звук"),
                        ("L", "Открыть / скрыть текст песни"),
                        ("Q", "Открыть / скрыть очередь"),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k).monospace().strong().color(self.accent));
                            ui.label(RichText::new(d).color(PALETTE.text_secondary));
                        });
                    }
                });
            });
    }

    fn draw_player_bar(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        let bar_rect = ui.available_rect_before_wrap();
        let full_w = bar_rect.width();
        let cy = bar_rect.center().y;

        let left_w = (full_w * 0.28).clamp(210.0, 360.0);
        let right_w = (full_w * 0.30).clamp(285.0, 380.0);
        let center_left = bar_rect.left() + left_w + 16.0;
        let center_right = bar_rect.right() - right_w - 16.0;
        let center_w = (center_right - center_left).max(260.0);
        let center_cx = (center_left + center_right) * 0.5;

        // Reserve the entire bar space so parent layout stays exact
        ui.allocate_space(vec2(full_w, bar_rect.height()));

        // === LEFT: Artwork + Track Info + Like ===
        let art_size = 56.0;
        let art_rect = Rect::from_center_size(
            pos2(bar_rect.left() + art_size * 0.5, cy),
            vec2(art_size, art_size),
        );
        if let Some(track) = self.current_track().cloned() {
            if let Some(key) = track.cover_cache_key() {
                if let Some((tex, _)) = self.artwork.get(&key) {
                    egui::Image::from_texture(tex)
                        .corner_radius(CornerRadius::same(7))
                        .paint_at(ui, art_rect);
                    ui.painter().rect_stroke(
                        art_rect,
                        7.0,
                        Stroke::new(1.0, PALETTE.border_subtle),
                        egui::StrokeKind::Inside,
                    );
                } else {
                    placeholder_art(ui, art_rect, PALETTE.bg_elevated);
                    if self.artwork.should_request(&key) {
                        requested_art.push(key);
                    }
                }
            } else {
                placeholder_art(ui, art_rect, PALETTE.bg_elevated);
            }

            let like_size = 30.0;
            let text_x = art_rect.right() + 12.0;
            let max_text_w = (bar_rect.left() + left_w - text_x - like_size - 8.0).max(60.0);
            let text_clip = Rect::from_min_max(
                pos2(text_x, cy - 26.0),
                pos2(text_x + max_text_w, cy + 26.0),
            );
            ui.painter().with_clip_rect(text_clip).text(
                pos2(text_x, cy - 9.0),
                egui::Align2::LEFT_CENTER,
                &track.title,
                egui::FontId::new(14.5, egui::FontFamily::Name("Semibold".into())),
                PALETTE.text_primary,
            );
            ui.painter().with_clip_rect(text_clip).text(
                pos2(text_x, cy + 10.0),
                egui::Align2::LEFT_CENTER,
                &track.artist,
                egui::FontId::proportional(12.5),
                PALETTE.text_secondary,
            );

            let like_rect = Rect::from_center_size(
                pos2(bar_rect.left() + left_w - like_size * 0.5, cy),
                vec2(like_size, like_size),
            );
            let like_resp = ui
                .interact(like_rect, ui.scope_id().with("player_like"), Sense::click())
                .on_hover_text("Нравится / Убрать");
            if like_resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(like_rect, 6.0, PALETTE.bg_hover);
            }
            draw_icon(
                ui,
                like_rect.shrink(6.5),
                Icon::Heart {
                    filled: track.liked,
                },
                if track.liked {
                    self.accent
                } else if like_resp.hovered() {
                    PALETTE.text_primary
                } else {
                    PALETTE.text_muted
                },
            );
            if like_resp.clicked() {
                self.toggle_like(track);
            }
        } else {
            placeholder_art(ui, art_rect, PALETTE.bg_elevated);
            ui.painter().text(
                pos2(art_rect.right() + 12.0, cy),
                egui::Align2::LEFT_CENTER,
                "Ничего не играет",
                egui::FontId::proportional(13.5),
                PALETTE.text_muted,
            );
        }

        // === CENTER: Perfectly Centered Transport + Full-Width Seek Bar ===
        let transport_y = cy - 12.0;
        let pp_size = 40.0;
        let pp_rect = Rect::from_center_size(pos2(center_cx, transport_y), vec2(pp_size, pp_size));
        let pp_resp = ui.interact(pp_rect, ui.scope_id().with("player_pp"), Sense::click());
        if pp_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let pp_bg = if pp_resp.hovered() {
            blend(self.accent, Color32::WHITE, 0.16)
        } else {
            self.accent
        };
        ui.painter().circle_filled(pp_rect.center(), 19.5, pp_bg);
        draw_icon(
            ui,
            pp_rect.shrink(10.5),
            if self.is_playing {
                Icon::Pause
            } else {
                Icon::Play
            },
            Color32::from_rgb(10, 10, 12),
        );
        if pp_resp.clicked() {
            self.toggle_play_pause();
        }

        // Helper closure for compact symmetric transport buttons
        let prev_rect = Rect::from_center_size(pos2(center_cx - 46.0, transport_y), vec2(32.0, 32.0));
        let prev_resp = ui
            .interact(prev_rect, ui.scope_id().with("player_prev"), Sense::click())
            .on_hover_text("Назад (Ctrl+Left)");
        if prev_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(prev_rect, 6.0, PALETTE.bg_hover);
        }
        draw_icon(
            ui,
            prev_rect.shrink(6.5),
            Icon::Prev,
            if prev_resp.hovered() {
                PALETTE.text_primary
            } else {
                PALETTE.text_secondary
            },
        );
        if prev_resp.clicked() {
            self.prev_track();
        }

        let next_rect = Rect::from_center_size(pos2(center_cx + 46.0, transport_y), vec2(32.0, 32.0));
        let next_resp = ui
            .interact(next_rect, ui.scope_id().with("player_next"), Sense::click())
            .on_hover_text("Далее (Ctrl+Right)");
        if next_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(next_rect, 6.0, PALETTE.bg_hover);
        }
        draw_icon(
            ui,
            next_rect.shrink(6.5),
            Icon::Next,
            if next_resp.hovered() {
                PALETTE.text_primary
            } else {
                PALETTE.text_secondary
            },
        );
        if next_resp.clicked() {
            self.next_track();
        }

        let shuf_rect = Rect::from_center_size(pos2(center_cx - 88.0, transport_y), vec2(30.0, 30.0));
        let shuf_resp = ui
            .interact(shuf_rect, ui.scope_id().with("player_shuf"), Sense::click())
            .on_hover_text("Перемешать");
        if shuf_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(shuf_rect, 6.0, PALETTE.bg_hover);
        }
        draw_icon(
            ui,
            shuf_rect.shrink(6.5),
            Icon::Shuffle,
            if self.config.shuffle {
                self.accent
            } else if shuf_resp.hovered() {
                PALETTE.text_primary
            } else {
                PALETTE.text_muted
            },
        );
        if shuf_resp.clicked() {
            self.config.shuffle = !self.config.shuffle;
            self.config_dirty = true;
            if self.soloist_active {
                if let Some(s) = &self.soloist {
                    s.set_shuffle(self.config.shuffle);
                }
            } else if self.using_remote_spotify {
                if let Some(api) = self.spotify_api.clone() {
                    let s = self.config.shuffle;
                    self.rt.spawn(async move {
                        let _ = api.set_shuffle(s).await;
                    });
                }
            }
        }

        let rep_rect = Rect::from_center_size(pos2(center_cx + 88.0, transport_y), vec2(30.0, 30.0));
        let rep_resp = ui
            .interact(rep_rect, ui.scope_id().with("player_rep"), Sense::click())
            .on_hover_text("Повтор");
        if rep_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(rep_rect, 6.0, PALETTE.bg_hover);
        }
        let rep_icon = if self.config.repeat == RepeatMode::One {
            Icon::RepeatOne
        } else {
            Icon::Repeat
        };
        draw_icon(
            ui,
            rep_rect.shrink(6.5),
            rep_icon,
            if self.config.repeat != RepeatMode::Off {
                self.accent
            } else if rep_resp.hovered() {
                PALETTE.text_primary
            } else {
                PALETTE.text_muted
            },
        );
        if rep_resp.clicked() {
            self.config.repeat = self.config.repeat.cycle();
            self.config_dirty = true;
            if self.soloist_active {
                if let Some(s) = &self.soloist {
                    s.set_repeat(self.config.repeat);
                }
            } else if self.using_remote_spotify {
                if let Some(api) = self.spotify_api.clone() {
                    let r = self.config.repeat;
                    self.rt.spawn(async move {
                        let _ = api.set_repeat(r).await;
                    });
                }
            }
        }

        // Seek bar row (symmetric full center column)
        let seek_y = cy + 20.0;
        let duration_ms = self.current_track().map(|t| t.duration_ms).unwrap_or(0).max(1);
        let display_ms = self.seeking_preview_ms.unwrap_or(self.position_ms).min(duration_ms);
        let progress = (display_ms as f32 / duration_ms as f32).clamp(0.0, 1.0);

        let time_w = 42.0;
        let seek_bar_w = (center_w - time_w * 2.0 - 20.0).max(100.0);
        let seek_hit = Rect::from_center_size(pos2(center_cx, seek_y), vec2(seek_bar_w, 18.0));
        let seek_resp = ui.interact(
            seek_hit,
            ui.scope_id().with("player_seek"),
            Sense::click_and_drag(),
        );
        let seek_active = seek_resp.hovered() || seek_resp.dragged();
        if seek_active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let track_h = if seek_active { 6.5 } else { 4.5 };
        let track_rect = Rect::from_center_size(seek_hit.center(), vec2(seek_bar_w, track_h));
        ui.painter()
            .rect_filled(track_rect, track_h * 0.5, PALETTE.bg_hover);
        let fill_rect = Rect::from_min_max(
            track_rect.min,
            pos2(
                track_rect.left() + track_rect.width() * progress,
                track_rect.bottom(),
            ),
        );
        ui.painter()
            .rect_filled(fill_rect, track_h * 0.5, self.accent);
        if seek_active {
            ui.painter().circle_filled(
                pos2(fill_rect.right(), track_rect.center().y),
                6.5,
                Color32::WHITE,
            );
        }

        ui.painter().text(
            pos2(seek_hit.left() - 10.0, seek_y),
            egui::Align2::RIGHT_CENTER,
            format_duration_ms(display_ms),
            egui::FontId::monospace(12.0),
            PALETTE.text_muted,
        );
        ui.painter().text(
            pos2(seek_hit.right() + 10.0, seek_y),
            egui::Align2::LEFT_CENTER,
            format_duration_ms(duration_ms),
            egui::FontId::monospace(12.0),
            PALETTE.text_muted,
        );

        if let Some(pos) = seek_resp.interact_pointer_pos() {
            let frac = ((pos.x - seek_hit.left()) / seek_hit.width()).clamp(0.0, 1.0);
            let target_ms = (frac * duration_ms as f32) as u64;
            if seek_resp.dragged() {
                self.seeking_preview_ms = Some(target_ms);
            } else if seek_resp.clicked() || seek_resp.drag_stopped() {
                self.seeking_preview_ms = None;
                self.seek_to_ms(target_ms);
            }
        } else if !seek_resp.dragged() {
            self.seeking_preview_ms = None;
        }

        // === RIGHT: Perfectly Aligned Icons + Custom Volume Slider ===
        let mut rx = bar_rect.right();
        let vol_w = 80.0;
        let vol_hit = Rect::from_center_size(pos2(rx - vol_w * 0.5, cy), vec2(vol_w, 20.0));
        let vol_resp = ui.interact(
            vol_hit,
            ui.scope_id().with("player_vol"),
            Sense::click_and_drag(),
        );
        let vol_active = vol_resp.hovered() || vol_resp.dragged();
        if vol_active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_y.abs() > 1.0 {
                let step = if scroll_y > 0.0 { 0.04 } else { -0.04 };
                self.set_volume(self.config.volume + step, false);
            }
        }
        if let Some(pos) = vol_resp.interact_pointer_pos() {
            if vol_resp.clicked() || vol_resp.dragged() {
                let nv = ((pos.x - vol_hit.left()) / vol_hit.width()).clamp(0.0, 1.0);
                self.set_volume(nv, false);
            }
        }
        let vol_frac = if self.config.muted {
            0.0
        } else {
            self.config.volume.clamp(0.0, 1.0)
        };
        let vh = if vol_active { 6.0 } else { 4.5 };
        let vt = Rect::from_center_size(vol_hit.center(), vec2(vol_w, vh));
        ui.painter().rect_filled(vt, vh * 0.5, PALETTE.bg_hover);
        let vf = Rect::from_min_max(
            vt.min,
            pos2(vt.left() + vt.width() * vol_frac, vt.bottom()),
        );
        ui.painter().rect_filled(vf, vh * 0.5, self.accent);
        ui.painter().circle_filled(
            pos2(vf.right(), vt.center().y),
            if vol_active { 6.5 } else { 5.0 },
            Color32::WHITE,
        );
        rx -= vol_w + 8.0;

        let btn_sz = 28.0;
        let btn_gap = 3.0;

        let right_buttons = [
            (
                "player_mute",
                Icon::Volume {
                    level: self.config.volume,
                    muted: self.config.muted,
                },
                false,
                "Звук / Без звука (M)",
            ),
            (
                "player_dev",
                Icon::Devices,
                self.show_devices_popup || self.using_remote_spotify,
                "Устройства Spotify Connect",
            ),
            (
                "player_eq",
                Icon::Sliders,
                self.show_eq_popup || self.config.eq.enabled,
                "10-полосный эквалайзер и скорость",
            ),
            (
                "player_queue",
                Icon::Queue,
                self.view == AppView::Queue,
                "Очередь воспроизведения (Q)",
            ),
            (
                "player_lyrics",
                Icon::Lyrics,
                self.view == AppView::Lyrics,
                "Текст песни (L)",
            ),
            (
                "player_wave",
                Icon::Wave,
                self.wave_active || self.view == AppView::Wave,
                "Волна по текущему треку",
            ),
        ];

        for (id, icon, active, tooltip) in right_buttons {
            let r = Rect::from_center_size(pos2(rx - btn_sz * 0.5, cy), vec2(btn_sz, btn_sz));
            let resp = ui
                .interact(r, ui.scope_id().with(id), Sense::click())
                .on_hover_text(tooltip);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                ui.painter().rect_filled(r, 6.0, PALETTE.bg_hover);
            }
            draw_icon(
                ui,
                r.shrink(6.5),
                icon,
                if active {
                    self.accent
                } else if resp.hovered() {
                    PALETTE.text_primary
                } else {
                    PALETTE.text_secondary
                },
            );
            if resp.clicked() {
                match id {
                    "player_mute" => self.set_volume(self.config.volume, !self.config.muted),
                    "player_dev" => {
                        self.show_devices_popup = !self.show_devices_popup;
                        self.show_eq_popup = false;
                        if self.show_devices_popup {
                            if let Some(api) = self.spotify_api.clone() {
                                let tx = self.event_tx.clone();
                                self.rt.spawn(async move {
                                    if let Ok(d) = api.get_devices().await {
                                        let _ = tx.send(AppEvent::DevicesLoaded(d));
                                    }
                                });
                            }
                        }
                    }
                    "player_eq" => {
                        self.show_eq_popup = !self.show_eq_popup;
                        self.show_devices_popup = false;
                    }
                    "player_queue" => {
                        self.view = if self.view == AppView::Queue {
                            AppView::LikedSongs
                        } else {
                            AppView::Queue
                        };
                    }
                    "player_lyrics" => {
                        self.view = if self.view == AppView::Lyrics {
                            AppView::LikedSongs
                        } else {
                            AppView::Lyrics
                        };
                    }
                    "player_wave" => {
                        let seed = self.current_track().cloned();
                        self.start_wave(seed, true);
                    }
                    _ => {}
                }
            }
            rx -= btn_sz + btn_gap;
        }

        // Local-only live spectrum visualizer (never shows flat dashes during Soloist/remote playback)
        if self.config.show_visualizer
            && self.is_playing
            && !self.using_remote_spotify
            && !self.soloist_active
        {
            let spec = self.local_audio.spectrum();
            let vis_w = 34.0;
            let vis_h = 20.0;
            let vis_rect = Rect::from_center_size(pos2(rx - vis_w * 0.5 - 4.0, cy), vec2(vis_w, vis_h));
            let bars = 7;
            let bw = 3.0;
            let gap = 1.8;
            for i in 0..bars {
                let v = ((spec[i * 2] + spec[i * 2 + 1]) * 0.5).clamp(0.12, 1.0);
                let h = vis_rect.height() * v;
                let x = vis_rect.left() + i as f32 * (bw + gap);
                let r = Rect::from_min_max(
                    pos2(x, vis_rect.bottom() - h),
                    pos2(x + bw, vis_rect.bottom()),
                );
                ui.painter().rect_filled(r, 1.5, self.accent);
            }
        }
    }

    fn draw_overlays(&mut self, ctx: &egui::Context) {
        // 10-band EQ Popover
        if self.show_eq_popup {
            egui::Window::new("Эквалайзер и скорость")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-20.0, -(PLAYER_BAR_HEIGHT + 12.0)))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .checkbox(&mut self.config.eq.enabled, "Включить 10-полосный EQ")
                            .changed()
                        {
                            self.local_audio.update_eq(&self.config.eq);
                            self.config_dirty = true;
                        }
                        egui::ComboBox::from_id_salt("eq_presets")
                            .selected_text(&self.config.eq.preset_name)
                            .show_ui(ui, |ui| {
                                for (name, bands) in EqSettings::presets() {
                                    if ui
                                        .selectable_label(
                                            self.config.eq.preset_name == name,
                                            name,
                                        )
                                        .clicked()
                                    {
                                        self.config.eq.preset_name = name.to_string();
                                        self.config.eq.bands_db = bands;
                                        self.config.eq.enabled = true;
                                        self.local_audio.update_eq(&self.config.eq);
                                        self.config_dirty = true;
                                    }
                                }
                            });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        for i in 0..10 {
                            ui.vertical(|ui| {
                                ui.set_width(34.0);
                                let mut val = self.config.eq.bands_db[i];
                                if ui
                                    .add(
                                        egui::Slider::new(&mut val, -12.0..=12.0)
                                            .vertical()
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    self.config.eq.bands_db[i] = val;
                                    self.config.eq.preset_name = "Custom".into();
                                    self.config.eq.enabled = true;
                                    self.local_audio.update_eq(&self.config.eq);
                                    self.config_dirty = true;
                                }
                                ui.label(
                                    RichText::new(EQ_BAND_LABELS[i])
                                        .size(10.0)
                                        .color(PALETTE.text_muted),
                                );
                            });
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("Скорость воспроизведения:");
                        let mut spd = self.config.playback_speed;
                        if ui
                            .add(egui::Slider::new(&mut spd, 0.5..=2.0).suffix("x"))
                            .changed()
                        {
                            self.config.playback_speed = spd;
                            self.local_audio.set_speed(spd);
                            self.config_dirty = true;
                        }
                    });
                });
        }

        // Spotify Connect Devices Popover
        if self.show_devices_popup {
            egui::Window::new("Устройства")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::RIGHT_BOTTOM, vec2(-20.0, -(PLAYER_BAR_HEIGHT + 12.0)))
                .show(ctx, |ui| {
                    let embedded_label = {
                        #[cfg(feature = "librespot")]
                        {
                            if self.embedded_spotify.is_some() {
                                "Встроенный плеер Spotik (WASAPI) — готов"
                            } else if self.embedded_connecting {
                                "Встроенный плеер Spotik — подключение..."
                            } else {
                                "Локальный вывод (WASAPI)"
                            }
                        }
                        #[cfg(not(feature = "librespot"))]
                        {
                            "Локальный вывод (WASAPI)"
                        }
                    };
                    if ui
                        .selectable_label(!self.using_remote_spotify, embedded_label)
                        .clicked()
                    {
                        self.using_remote_spotify = false;
                        #[cfg(feature = "librespot")]
                        if self.embedded_spotify.is_none() && self.spotify_api.is_some() {
                            self.connect_embedded_spotify();
                        }
                        self.show_devices_popup = false;
                    }
                    ui.separator();
                    if self.devices.is_empty() {
                        ui.label(
                            RichText::new("Активные устройства Spotify Connect не найдены.")
                                .color(PALETTE.text_muted),
                        );
                        ui.label(
                            RichText::new("Открой Spotify на ПК или телефоне и нажми «Обновить устройства».")
                                .size(11.5)
                                .color(PALETTE.text_secondary),
                        );
                    } else {
                        for d in self.devices.clone() {
                            let label = format!("{} ({})", d.name, d.device_type);
                            if ui.selectable_label(d.is_active, label).clicked() {
                                if let (Some(api), Some(id)) =
                                    (self.spotify_api.clone(), d.id.clone())
                                {
                                    self.using_remote_spotify = true;
                                    self.rt.spawn(async move {
                                        let _ = api.transfer_playback(&id, true).await;
                                    });
                                    self.show_devices_popup = false;
                                }
                            }
                        }
                    }
                    ui.add_space(6.0);
                    if ui.button("Обновить устройства").clicked() {
                        if let Some(api) = self.spotify_api.clone() {
                            let tx = self.event_tx.clone();
                            self.rt.spawn(async move {
                                if let Ok(d) = api.get_devices().await {
                                    let _ = tx.send(AppEvent::DevicesLoaded(d));
                                }
                            });
                        }
                    }
                });
        }

        // Command Palette (Ctrl+K)
        if self.show_palette {
            egui::Window::new("Командная палитра")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .fixed_size(vec2(480.0, 320.0))
                .anchor(egui::Align2::CENTER_TOP, vec2(0.0, 90.0))
                .show(ctx, |ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.palette_query)
                            .hint_text("Перейти к треку, разделу или команде...")
                            .desired_width(f32::INFINITY),
                    );
                    edit.request_focus();
                    ui.separator();
                    let q = self.palette_query.trim().to_lowercase();

                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (label, target) in [
                            ("Перейти: Любимые", AppView::LikedSongs),
                            ("Перейти: Моя волна", AppView::Wave),
                            ("Перейти: Поиск", AppView::Search),
                            ("Перейти: Локальная музыка", AppView::LocalMusic),
                            ("Перейти: Текст песни", AppView::Lyrics),
                            ("Перейти: Очередь", AppView::Queue),
                            ("Перейти: Настройки", AppView::Settings),
                        ] {
                            if (q.is_empty() || label.to_lowercase().contains(&q))
                                && ui.button(label).clicked()
                            {
                                self.view = target;
                                self.show_palette = false;
                            }
                        }
                        if !q.is_empty() {
                            ui.separator();
                            let matches: Vec<(usize, Track)> = self
                                .local_tracks
                                .iter()
                                .enumerate()
                                .filter(|(_, t)| {
                                    t.title.to_lowercase().contains(&q)
                                        || t.artist.to_lowercase().contains(&q)
                                })
                                .take(12)
                                .map(|(i, t)| (i, t.clone()))
                                .collect();
                            for (idx, t) in matches {
                                if ui
                                    .button(format!("Включить: {} — {}", t.title, t.artist))
                                    .clicked()
                                {
                                    self.play_track_list(self.local_tracks.clone(), idx);
                                    self.show_palette = false;
                                }
                            }
                        }
                    });
                });
        }

        // Interactive Step-by-Step Setup Wizard (Onboarding)
        if self.show_onboarding {
            let screen_rect = ctx.content_rect();
            egui::Area::new(egui::Id::unique("onboarding_backdrop"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen_rect.min)
                .show(ctx, |ui| {
                    ui.painter().rect_filled(
                        screen_rect,
                        0.0,
                        Color32::from_rgba_unmultiplied(6, 6, 8, 175),
                    );
                });

            let mut close_wizard = false;
            let mut dismiss_forever = false;

            egui::Window::new("Мастер настройки Spotik")
                .collapsible(false)
                .resizable(false)
                .order(egui::Order::Tooltip)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .fixed_size(vec2(560.0, 470.0))
                .show(ctx, |ui| {
                    let proxy_done = effective_proxy_url(&self.config.proxy_url).is_some();
                    let spotify_done = self.spotify_api.is_some();
                    let soloist_bin_found = SoloistEngine::find_binary(
                        &self.config.soloist_path,
                        &self.paths.soloist_data_dir,
                    )
                    .is_some();
                    let soloist_done = self.soloist.is_some();

                    ui.label(
                        RichText::new("Пошаговое подключение за 2 минуты")
                            .size(16.0)
                            .strong()
                            .color(PALETTE.text_primary),
                    );
                    ui.label(
                        RichText::new(
                            "Выполни пункты ниже — галочки загорятся зелёным автоматически.",
                        )
                        .size(12.0)
                        .color(PALETTE.text_secondary),
                    );
                    ui.add_space(8.0);

                    egui::ScrollArea::vertical()
                        .id_salt("onboarding_scroll")
                        .max_height(355.0)
                        .show(ui, |ui| {
                            // Step 1: Proxy (optional)
                            wizard_step(
                                ui,
                                "1",
                                "Прокси (если Spotify недоступен в твоём регионе)",
                                proxy_done,
                                self.accent,
                                |ui| {
                                    ui.label(
                                        RichText::new(
                                            "Необязательно. Локальная музыка работает и без прокси.",
                                        )
                                        .size(11.5)
                                        .color(PALETTE.text_secondary),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut self.config.proxy_url)
                                                    .desired_width(340.0)
                                                    .hint_text("http://логин:пароль@ip:порт или socks5://..."),
                                            )
                                            .changed()
                                        {
                                            self.config_dirty = true;
                                        }
                                        if ui.button("Применить").clicked() {
                                            self.apply_proxy_settings();
                                        }
                                    });
                                },
                            );

                            ui.add_space(8.0);

                            // Step 2: Spotify Web API
                            wizard_step(
                                ui,
                                "2",
                                "Подключить аккаунт Spotify (плейлисты, любимые, поиск)",
                                spotify_done,
                                self.accent,
                                |ui| {
                                    ui.label(
                                        RichText::new(
                                            "1) Создай приложение в Spotify Dashboard.\n\
                                             2) В Settings → Redirect URIs добавь адрес ниже и нажми Save.\n\
                                             3) Вставь Client ID и нажми «Войти через Spotify».",
                                        )
                                        .size(11.5)
                                        .color(PALETTE.text_secondary),
                                    );
                                    ui.add_space(4.0);
                                    let redir = redirect_uri(self.config.spotify_redirect_port);
                                    ui.horizontal(|ui| {
                                        if ui.button("Открыть Spotify Dashboard").clicked() {
                                            let _ = open::that("https://developer.spotify.com/dashboard");
                                        }
                                        if ui.button("Скопировать Redirect URI").clicked() {
                                            ui.ctx().copy_text(redir.clone());
                                            self.show_toast("Redirect URI скопирован!", false);
                                        }
                                    });
                                    ui.code(&redir);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(
                                                    &mut self.config.spotify_client_id,
                                                )
                                                .desired_width(290.0)
                                                .hint_text("Вставь Client ID"),
                                            )
                                            .changed()
                                        {
                                            self.config_dirty = true;
                                        }
                                        if ui
                                            .add_enabled(
                                                !self.spotify_connecting && !spotify_done,
                                                egui::Button::new(
                                                    RichText::new(if spotify_done {
                                                        "Подключено"
                                                    } else if self.spotify_connecting {
                                                        "Браузер…"
                                                    } else {
                                                        "Войти через Spotify"
                                                    })
                                                    .color(Color32::BLACK)
                                                    .strong(),
                                                )
                                                .fill(self.accent),
                                            )
                                            .clicked()
                                        {
                                            self.start_spotify_login();
                                        }
                                    });
                                },
                            );

                            ui.add_space(8.0);

                            // Step 3: Spotify Soloist
                            wizard_step(
                                ui,
                                "3",
                                "Spotify Soloist (звук без официального Spotify, Lossless 24-bit)",
                                soloist_done,
                                self.accent,
                                |ui| {
                                    ui.label(
                                        RichText::new(
                                            "1) Скачай soloist.exe (Windows x64) и создай Soloist API Key.\n\
                                             2) Положи soloist.exe в папку данных Spotik или укажи путь ниже.\n\
                                             3) Вставь API Key и нажми «Запустить Soloist».",
                                        )
                                        .size(11.5)
                                        .color(PALETTE.text_secondary),
                                    );
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add_enabled(
                                                !self.soloist_installing && !soloist_bin_found,
                                                egui::Button::new(
                                                    RichText::new(if soloist_bin_found {
                                                        "soloist.exe установлен"
                                                    } else if self.soloist_installing {
                                                        "Скачивание…"
                                                    } else {
                                                        "Скачать soloist.exe (1 клик)"
                                                    })
                                                    .color(Color32::BLACK)
                                                    .strong(),
                                                )
                                                .fill(self.accent),
                                            )
                                            .clicked()
                                        {
                                            self.start_soloist_download();
                                        }
                                        if ui.button("Создать API Key").clicked() {
                                            let _ = open::that("https://developer.spotify.com/dashboard");
                                        }
                                        if ui.button("Документация").clicked() {
                                            let _ = open::that(
                                                "https://developer.spotify.com/documentation/soloist",
                                            );
                                        }
                                    });
                                    if self.soloist_installing {
                                        draw_soloist_install_progress(
                                            ui,
                                            self.soloist_install_progress.as_ref(),
                                            self.accent,
                                        );
                                    }
                                    let bin_hint = if soloist_bin_found {
                                        "soloist.exe найден автоматически!"
                                    } else {
                                        "Укажи путь к soloist.exe (или положи в папку данных)"
                                    };
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui_with_layout(
                                            vec2(48.0, 22.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.label("Файл:");
                                            },
                                        );
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(
                                                    &mut self.config.soloist_path,
                                                )
                                                .desired_width(240.0)
                                                .hint_text(bin_hint),
                                            )
                                            .changed()
                                        {
                                            self.config_dirty = true;
                                        }
                                        if ui.button("Выбрать…").clicked() {
                                            self.pick_and_install_soloist();
                                        }
                                        if ui.button("Найти").clicked() {
                                            self.auto_import_soloist_from_downloads();
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        ui.allocate_ui_with_layout(
                                            vec2(48.0, 22.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.label("Ключ:");
                                            },
                                        );
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.soloist_api_key_input)
                                                .password(true)
                                                .desired_width(240.0)
                                                .hint_text("Soloist API Key"),
                                        );
                                        if ui
                                            .add_enabled(
                                                !self.soloist_starting && !soloist_done,
                                                egui::Button::new(
                                                    RichText::new(if soloist_done {
                                                        "Запущен"
                                                    } else if self.soloist_starting {
                                                        "Запуск…"
                                                    } else {
                                                        "Запустить Soloist"
                                                    })
                                                    .color(Color32::BLACK)
                                                    .strong(),
                                                )
                                                .fill(self.accent),
                                            )
                                            .clicked()
                                        {
                                            self.start_soloist();
                                        }
                                    });
                                    if let Some(ref err) = self.soloist_last_error {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(err)
                                                    .size(11.0)
                                                    .color(PALETTE.danger),
                                            )
                                            .wrap(),
                                        );
                                    }
                                },
                            );

                            ui.add_space(6.0);
                        });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Не показывать снова").clicked() {
                            dismiss_forever = true;
                            close_wizard = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Готово").color(Color32::BLACK).strong(),
                                    )
                                    .fill(self.accent),
                                )
                                .clicked()
                            {
                                close_wizard = true;
                            }
                        });
                    });
                });

            if dismiss_forever {
                self.config.onboarding_dismissed = true;
                self.config_dirty = true;
            }
            if close_wizard {
                self.show_onboarding = false;
            }
        }

        // Animated Update Progress Overlay
        if self.update_downloading {
            let t = ctx.input(|i| i.time) as f32;
            let version = self
                .available_update
                .as_ref()
                .map(|u| u.tag_name.as_str())
                .unwrap_or("новой версии");

            // Subtle dark backdrop
            let screen_rect = ctx.content_rect();
            egui::Area::new(egui::Id::unique("update_backdrop"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen_rect.min)
                .show(ctx, |ui| {
                    ui.painter().rect_filled(
                        screen_rect,
                        0.0,
                        Color32::from_rgba_unmultiplied(6, 6, 8, 175),
                    );
                });

            egui::Window::new("Обновление Spotik")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .order(egui::Order::Tooltip)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .fixed_size(vec2(360.0, 150.0))
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(10.0);

                        // Smooth rotating ring spinner
                        let (sp_rect, _) =
                            ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
                        let center = sp_rect.center();
                        let radius = 16.0;
                        ui.painter().circle_stroke(
                            center,
                            radius,
                            Stroke::new(3.0, PALETTE.bg_hover),
                        );
                        let start_angle = t * 5.2;
                        let sweep = 1.9_f32;
                        let segs = 24;
                        let pts: Vec<egui::Pos2> = (0..=segs)
                            .map(|k| {
                                let a = start_angle + sweep * (k as f32 / segs as f32);
                                pos2(center.x + a.cos() * radius, center.y + a.sin() * radius)
                            })
                            .collect();
                        ui.painter()
                            .add(egui::Shape::line(pts, Stroke::new(3.2, self.accent)));

                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(format!("Обновление до {version}"))
                                .size(15.5)
                                .strong()
                                .color(PALETTE.text_primary),
                        );
                        ui.add_space(4.0);

                        let (status_text, frac) = match &self.update_progress {
                            Some(UpdateProgress::Connecting) | None => {
                                ("Подключение к серверу…".to_string(), None)
                            }
                            Some(UpdateProgress::Downloading { downloaded, total }) => {
                                let dl_mb = *downloaded as f64 / (1024.0 * 1024.0);
                                if let Some(tot) = total.filter(|v| *v > 0) {
                                    let tot_mb = tot as f64 / (1024.0 * 1024.0);
                                    let f = (*downloaded as f32 / tot as f32).clamp(0.0, 1.0);
                                    (
                                        format!("Скачивание: {dl_mb:.1} / {tot_mb:.1} МБ ({:.0}%)", f * 100.0),
                                        Some(f),
                                    )
                                } else {
                                    (format!("Скачивание: {dl_mb:.1} МБ…"), None)
                                }
                            }
                            Some(UpdateProgress::Verifying) => {
                                ("Проверка контрольной суммы SHA-256…".to_string(), Some(1.0))
                            }
                            Some(UpdateProgress::Installing) => {
                                ("Установка и перезапуск Spotik…".to_string(), Some(1.0))
                            }
                        };

                        ui.label(
                            RichText::new(status_text)
                                .size(12.0)
                                .color(PALETTE.text_secondary),
                        );
                        ui.add_space(8.0);

                        // Animated progress bar
                        let (bar_rect, _) =
                            ui.allocate_exact_size(vec2(300.0, 6.0), Sense::hover());
                        ui.painter()
                            .rect_filled(bar_rect, 3.0, PALETTE.bg_hover);
                        match frac {
                            Some(f) => {
                                let fill = Rect::from_min_max(
                                    bar_rect.min,
                                    pos2(
                                        bar_rect.left() + bar_rect.width() * f,
                                        bar_rect.bottom(),
                                    ),
                                );
                                ui.painter().rect_filled(fill, 3.0, self.accent);
                            }
                            None => {
                                let w = bar_rect.width() * 0.28;
                                let phase = (t * 1.1).fract();
                                let x0 = bar_rect.left() + (bar_rect.width() - w) * phase;
                                let fill = Rect::from_min_size(
                                    pos2(x0, bar_rect.top()),
                                    vec2(w, bar_rect.height()),
                                );
                                ui.painter().rect_filled(fill, 3.0, self.accent);
                            }
                        }
                        ui.add_space(8.0);
                    });
                });
        }

        // Toast Notification (bottom-right above player bar so it never covers headings)
        if let Some(ref toast) = self.toast {
            if Instant::now() >= toast.expires_at {
                self.toast = None;
            } else {
                let color = if toast.is_error {
                    PALETTE.danger
                } else {
                    self.accent
                };
                egui::Area::new(egui::Id::unique("toast_area"))
                    .order(egui::Order::Tooltip)
                    .anchor(
                        egui::Align2::RIGHT_BOTTOM,
                        vec2(-18.0, -(PLAYER_BAR_HEIGHT + 12.0)),
                    )
                    .show(ctx, |ui| {
                        egui::Frame::NONE
                            .fill(PALETTE.bg_elevated)
                            .stroke(Stroke::new(1.0, color))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(16, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(440.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&toast.message)
                                            .size(12.5)
                                            .color(PALETTE.text_primary),
                                    )
                                    .wrap(),
                                );
                            });
                    });
            }
        }
    }

    fn handle_track_action(&mut self, act: TrackAction, list: Vec<Track>) {
        match act {
            TrackAction::PlayAt(idx) => self.play_track_list(list, idx),
            TrackAction::AddToQueue(track) => {
                self.queue.push(track.clone());
                self.show_toast(format!("Добавлено в очередь: \"{}\"", track.title), false);
            }
            TrackAction::ToggleLike(track) => self.toggle_like(track),
            TrackAction::StartWaveFrom(track) => self.start_wave(Some(track), true),
        }
    }
}

impl eframe::App for SpotikApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        self.process_events(&ctx);
        self.poll_smtc();
        self.handle_shortcuts(&ctx);
        self.update_playback_clock();
        self.update_dynamic_accent(&ctx);

        // Debounced search trigger
        if let Some(when) = self.search_dirty_at {
            if Instant::now() >= when {
                self.search_dirty_at = None;
                let q = self.search_input.clone();
                self.trigger_search(q);
            } else {
                ctx.request_repaint_after(Duration::from_millis(80));
            }
        }

        let mut requested_art = Vec::new();
        let sidebar_w = if self.config.compact_sidebar {
            SIDEBAR_WIDTH_COMPACT
        } else {
            SIDEBAR_WIDTH
        };

        // Bottom player bar
        egui::Panel::bottom("player_bar")
            .exact_size(PLAYER_BAR_HEIGHT)
            .frame(
                egui::Frame::NONE
                    .fill(PALETTE.bg_player)
                    .stroke(Stroke::new(1.0, PALETTE.border_subtle))
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ui, |ui| {
                self.draw_player_bar(ui, &mut requested_art);
            });

        // Left navigation sidebar
        egui::Panel::left("sidebar")
            .exact_size(sidebar_w)
            .frame(
                egui::Frame::NONE
                    .fill(PALETTE.bg_sidebar)
                    .stroke(Stroke::new(1.0, PALETTE.border_subtle))
                    .inner_margin(Margin::symmetric(10, 10)),
            )
            .show(ui, |ui| {
                self.draw_sidebar(ui);
            });

        // Main content area
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(PALETTE.bg_base)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ui, |ui| {
                if let Some(info) = self.available_update.clone() {
                    if !self.update_banner_dismissed {
                        egui::Frame::NONE
                            .fill(blend(PALETTE.bg_surface, self.accent, 0.16))
                            .stroke(Stroke::new(1.0, self.accent))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "Доступен Spotik {} (сейчас установлена v{APP_VERSION})",
                                            info.tag_name
                                        ))
                                        .size(12.5)
                                        .strong(),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button("Скрыть").clicked() {
                                            self.update_banner_dismissed = true;
                                        }
                                        if ui
                                            .add_enabled(
                                                !self.update_downloading,
                                                egui::Button::new(if self.update_downloading {
                                                    "Загрузка..."
                                                } else {
                                                    "Обновить сейчас"
                                                }),
                                            )
                                            .clicked()
                                        {
                                            self.install_available_update(info);
                                        }
                                    });
                                });
                            });
                        ui.add_space(10.0);
                    }
                }
                self.draw_main_content(ui, &mut requested_art);
            });

        self.draw_overlays(&ctx);

        if !requested_art.is_empty() {
            self.dispatch_art_requests(requested_art);
        }

        // Persist config if changed
        if self.config_dirty {
            self.config_dirty = false;
            let _ = self.paths.save_config(&self.config);
        }

        // Smart repaint scheduling for near-0% idle CPU on Windows 11.
        if self.update_downloading || self.soloist_installing {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if self.is_playing {
            let interval = if self.config.show_visualizer && !self.using_remote_spotify {
                66 // ~15 FPS smooth minimalist visualizer & seek bar
            } else {
                250
            };
            ctx.request_repaint_after(Duration::from_millis(interval));
        } else if self.toast.is_some() || self.accent != self.target_accent {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }

    fn on_exit(&mut self) {
        self.stop_soloist();
        let _ = self.paths.save_config(&self.config);
    }
}

fn sidebar_item(
    ui: &mut Ui,
    compact: bool,
    active: bool,
    icon: Icon,
    label: &str,
    accent: Color32,
) -> egui::Response {
    let height = 38.0;
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if active {
        ui.painter()
            .rect_filled(rect, 8.0, with_alpha(accent, 28));
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(rect.left() + 3.0, rect.top() + 9.0), vec2(3.0, height - 18.0)),
            1.5,
            accent,
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, PALETTE.bg_hover);
    }

    let fg = if active {
        accent
    } else if resp.hovered() {
        PALETTE.text_primary
    } else {
        PALETTE.text_secondary
    };

    let icon_cx = if compact {
        rect.center().x
    } else {
        rect.left() + 23.0
    };
    let icon_rect = Rect::from_center_size(pos2(icon_cx, rect.center().y), vec2(19.0, 19.0));
    draw_icon(ui, icon_rect, icon, fg);

    if !compact {
        ui.painter().text(
            pos2(rect.left() + 44.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::new(14.5, egui::FontFamily::Name("Semibold".into())),
            fg,
        );
    }
    resp.on_hover_text(if compact { label } else { "" })
}

fn playlist_item(ui: &mut Ui, active: bool, name: &str, accent: Color32) -> egui::Response {
    let height = 33.0;
    let width = (ui.available_width() - 4.0).max(40.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if active {
        ui.painter()
            .rect_filled(rect, 7.0, with_alpha(accent, 24));
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(rect.left() + 3.0, rect.top() + 8.0), vec2(3.0, height - 16.0)),
            1.5,
            accent,
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 7.0, PALETTE.bg_hover);
    }
    let fg = if active {
        accent
    } else if resp.hovered() {
        PALETTE.text_primary
    } else {
        PALETTE.text_secondary
    };
    let text_x = rect.left() + 12.0;
    let clip = Rect::from_min_max(
        pos2(text_x, rect.top()),
        pos2(rect.right() - 8.0, rect.bottom()),
    );
    ui.painter().with_clip_rect(clip).text(
        pos2(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        name,
        egui::FontId::proportional(13.5),
        fg,
    );
    resp.on_hover_text(name)
}

fn friendly_spotify_error(raw: &str) -> String {
    if raw.contains("ограничил доступ к этому плейлисту") {
        raw.to_string()
    } else if raw.contains("NO_ACTIVE_DEVICE") {
        "Нет активного устройства Spotify. Открой Spotify на ПК или телефоне и нажми иконку устройств."
            .to_string()
    } else if raw.contains("PREMIUM_REQUIRED") {
        "Для управления воспроизведением через Spotify Connect нужен Premium.".to_string()
    } else if raw.contains("403") {
        "Spotify отклонил действие (проверь подписку Premium и права приложения).".to_string()
    } else if raw.contains("401") {
        "Сессия Spotify истекла. Войди заново в разделе «Настройки».".to_string()
    } else {
        raw.to_string()
    }
}

fn draw_soloist_install_progress(
    ui: &mut Ui,
    progress: Option<&SoloistInstallProgress>,
    accent: Color32,
) {
    let (label, frac) = match progress {
        Some(SoloistInstallProgress::Connecting) | None => {
            ("Подключение к CDN Spotify…".to_string(), None)
        }
        Some(SoloistInstallProgress::Downloading { downloaded, total }) => {
            let dl_mb = *downloaded as f64 / (1024.0 * 1024.0);
            if let Some(tot) = total.filter(|v| *v > 0) {
                let tot_mb = tot as f64 / (1024.0 * 1024.0);
                let f = (*downloaded as f32 / tot as f32).clamp(0.0, 1.0);
                (
                    format!("Скачивание Soloist: {dl_mb:.1} / {tot_mb:.1} МБ ({:.0}%)", f * 100.0),
                    Some(f),
                )
            } else {
                (format!("Скачивание Soloist: {dl_mb:.1} МБ…"), None)
            }
        }
        Some(SoloistInstallProgress::Extracting) => {
            ("Распаковка soloist.exe…".to_string(), Some(1.0))
        }
    };
    ui.label(RichText::new(label).size(11.5).color(PALETTE.text_secondary));
    let bar_w = (ui.available_width() - 8.0).clamp(160.0, 440.0);
    let (bar_rect, _) = ui.allocate_exact_size(vec2(bar_w, 5.0), Sense::hover());
    ui.painter().rect_filled(bar_rect, 2.5, PALETTE.bg_hover);
    match frac {
        Some(f) => {
            let fill = Rect::from_min_max(
                bar_rect.min,
                pos2(bar_rect.left() + bar_rect.width() * f, bar_rect.bottom()),
            );
            ui.painter().rect_filled(fill, 2.5, accent);
        }
        None => {
            let t = ui.ctx().input(|i| i.time) as f32;
            let w = bar_rect.width() * 0.28;
            let x0 = bar_rect.left() + (bar_rect.width() - w) * (t * 1.1).fract();
            let fill = Rect::from_min_size(pos2(x0, bar_rect.top()), vec2(w, bar_rect.height()));
            ui.painter().rect_filled(fill, 2.5, accent);
        }
    }
}

fn wizard_step(
    ui: &mut Ui,
    num: &str,
    title: &str,
    done: bool,
    accent: Color32,
    body: impl FnOnce(&mut Ui),
) {
    let border = if done {
        with_alpha(accent, 140)
    } else {
        PALETTE.border_subtle
    };
    egui::Frame::NONE
        .fill(PALETTE.bg_surface)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let badge_bg = if done { accent } else { PALETTE.bg_elevated };
                let badge_fg = if done {
                    Color32::BLACK
                } else {
                    PALETTE.text_secondary
                };
                let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 10.5, badge_bg);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if done { "✓" } else { num },
                    egui::FontId::proportional(12.0),
                    badge_fg,
                );
                ui.label(
                    RichText::new(title)
                        .size(13.0)
                        .strong()
                        .color(if done { accent } else { PALETTE.text_primary }),
                );
            });
            ui.add_space(4.0);
            body(ui);
        });
}

fn format_collection_summary(tracks: &[Track]) -> String {
    let count = tracks.len();
    let total_sec: u64 = tracks.iter().map(|t| t.duration_ms / 1000).sum();
    let hours = total_sec / 3600;
    let mins = (total_sec % 3600) / 60;
    let word = russian_tracks_word(count);
    if total_sec == 0 {
        format!("{count} {word}")
    } else if hours > 0 {
        format!("{count} {word} · {hours} ч {mins} мин")
    } else {
        format!("{count} {word} · {mins} мин")
    }
}

fn russian_tracks_word(n: usize) -> &'static str {
    let m100 = n % 100;
    let m10 = n % 10;
    if (11..=14).contains(&m100) {
        "треков"
    } else {
        match m10 {
            1 => "трек",
            2..=4 => "трека",
            _ => "треков",
        }
    }
}

fn section_card(ui: &mut Ui, title: &str, body: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(PALETTE.bg_surface)
        .stroke(Stroke::new(1.0, PALETTE.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 12.0).max(220.0));
            ui.label(
                RichText::new(title)
                    .size(14.5)
                    .strong()
                    .color(PALETTE.text_primary),
            );
            ui.add_space(6.0);
            body(ui);
        });
}
