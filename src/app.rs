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
    AppConfig, AppPaths, delete_tokens_secure, load_proxy_secure, load_soloist_key_secure,
    load_tokens_secure, save_proxy_secure, save_soloist_key_secure, save_tokens_secure,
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
    local_liked_keys: HashSet<String>,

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
            local_liked_keys,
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
            view: AppView::Home,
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
                        message: format!("Failed to load playlist: {e}"),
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
                        message: format!("Failed to load album: {e}"),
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
                    let _ = tx.send(AppEvent::Toast {
                        message: format!("Search error: {e}"),
                        is_error: true,
                    });
                }
            }
        });
    }

    fn play_track_list(&mut self, list: Vec<Track>, start_index: usize) {
        if list.is_empty() || start_index >= list.len() {
            return;
        }
        self.queue = list;
        self.queue_index = Some(start_index);
        self.play_current_queue_item();
    }

    fn play_current_queue_item(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };

        // Record recent history
        let key = track.key();
        self.config.recent_track_keys.retain(|k| k != &key);
        self.config.recent_track_keys.insert(0, key);
        self.config.recent_track_keys.truncate(30);
        self.config_dirty = true;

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
                    self.rt.spawn(async move {
                        if let Err(e) = api.set_track_liked(&id_owned, new_liked).await {
                            let _ = tx.send(AppEvent::Toast {
                                message: format!("Could not update liked track: {e}"),
                                is_error: true,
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

        let (ctrl_k, esc, space, left, right, ctrl_left, ctrl_right, ctrl_up, ctrl_down, m, l, q) =
            ctx.input(|i| {
                (
                    i.modifiers.ctrl && i.key_pressed(Key::K),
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
                AppView::Home
            } else {
                AppView::Lyrics
            };
        } else if q {
            self.view = if self.view == AppView::Queue {
                AppView::Home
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
        // Brand row + collapse toggle
        ui.horizontal(|ui| {
            if !compact {
                let badge_rect = ui.allocate_space(vec2(26.0, 26.0)).1;
                draw_brand_badge(ui, badge_rect, active_accent);
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Spotik")
                        .size(16.5)
                        .strong()
                        .color(PALETTE.text_primary),
                );
            } else {
                let badge_rect = ui.allocate_space(vec2(24.0, 24.0)).1;
                draw_brand_badge(ui, badge_rect, active_accent);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(
                    ui,
                    26.0,
                    Icon::SidebarToggle,
                    PALETTE.text_secondary,
                    "Свернуть / развернуть меню",
                )
                .clicked()
                {
                    self.config.compact_sidebar = !self.config.compact_sidebar;
                    self.config_dirty = true;
                }
            });
        });

        ui.add_space(12.0);

        let nav_items = [
            (AppView::Home, "Главная", Icon::Home),
            (AppView::Search, "Поиск", Icon::Search),
            (AppView::LikedSongs, "Любимые", Icon::Heart { filled: true }),
            (AppView::LocalMusic, "Локальные", Icon::Folder),
            (AppView::Lyrics, "Текст", Icon::Lyrics),
            (AppView::Queue, "Очередь", Icon::Queue),
            (AppView::Settings, "Настройки", Icon::Settings),
        ];

        for (target, label, icon) in nav_items {
            let active = self.view == target;
            if sidebar_item(ui, compact, active, icon, label, active_accent).clicked() {
                self.view = target;
                self.sort_col = SortColumn::Default;
            }
        }

        if !compact && !self.playlists.is_empty() {
            ui.add_space(10.0);
            let sep = ui.available_rect_before_wrap();
            ui.painter().line_segment(
                [pos2(sep.left() + 4.0, sep.top()), pos2(sep.right() - 4.0, sep.top())],
                Stroke::new(1.0, PALETTE.border_subtle),
            );
            ui.add_space(10.0);
            ui.label(
                RichText::new("ПЛЕЙЛИСТЫ")
                    .size(10.0)
                    .strong()
                    .color(PALETTE.text_muted),
            );
            ui.add_space(4.0);

            egui::ScrollArea::vertical()
                .id_salt("sidebar_playlists")
                .max_height((ui.available_height() - 36.0).max(80.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let playlists_snapshot = self.playlists.clone();
                    for pl in playlists_snapshot {
                        let active = matches!(&self.view, AppView::Playlist { id, .. } if id == &pl.id);
                        let resp = ui.add(
                            egui::Button::new(
                                RichText::new(&pl.name).size(12.5).color(if active {
                                    active_accent
                                } else {
                                    PALETTE.text_secondary
                                }),
                            )
                            .fill(if active {
                                with_alpha(active_accent, 22)
                            } else {
                                Color32::TRANSPARENT
                            })
                            .corner_radius(CornerRadius::same(7))
                            .frame(true)
                            .min_size(vec2(ui.available_width(), 28.0)),
                        );
                        if resp.clicked() {
                            self.load_playlist(pl.id, pl.name);
                        }
                    }
                });
        }

        // Bottom engine status pill
        if !compact {
            ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                let (dot_color, label) = if self.soloist_active {
                    (active_accent, "Soloist · Lossless")
                } else if self.spotify_api.is_some() {
                    (Color32::from_rgb(245, 190, 65), "Spotify Connect")
                } else {
                    (PALETTE.text_muted, "Локальный режим")
                };
                egui::Frame::NONE
                    .fill(PALETTE.bg_surface)
                    .stroke(Stroke::new(1.0, PALETTE.border_subtle))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let dr = ui.allocate_space(vec2(8.0, 8.0)).1;
                            ui.painter().circle_filled(dr.center(), 3.5, dot_color);
                            ui.label(RichText::new(label).size(11.0).color(PALETTE.text_secondary));
                        });
                    });
            });
        }
    }

    fn draw_main_content(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        match self.view.clone() {
            AppView::Home => self.draw_home(ui, requested_art),
            AppView::LikedSongs => self.draw_liked(ui, requested_art),
            AppView::LocalMusic => self.draw_local_music(ui, requested_art),
            AppView::Search => self.draw_search(ui, requested_art),
            AppView::Playlist { name, .. } => self.draw_playlist_view(ui, &name, requested_art),
            AppView::Album { name, .. } => self.draw_album_view(ui, &name, requested_art),
            AppView::Lyrics => self.draw_lyrics_view(ui, requested_art),
            AppView::Queue => self.draw_queue_view(ui),
            AppView::Settings => self.draw_settings_view(ui),
        }
    }

    fn draw_home(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        // Minimalist hero header with accent tint
        let header_rect = ui.available_rect_before_wrap();
        let hero_h = 72.0;
        let bg_rect = Rect::from_min_size(header_rect.min, vec2(header_rect.width(), hero_h));
        ui.painter().rect_filled(
            bg_rect,
            10.0,
            blend(PALETTE.bg_surface, self.accent, 0.14),
        );
        ui.painter().rect_stroke(
            bg_rect,
            10.0,
            Stroke::new(1.0, PALETTE.border_subtle),
            egui::StrokeKind::Inside,
        );

        ui.allocate_ui_with_layout(vec2(header_rect.width(), hero_h), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.add_space(16.0);
                let greeting = match &self.spotify_profile {
                    Some(p) => format!("С возвращением, {}", p.display_name),
                    None => "Твоя музыка, без лишнего".to_string(),
                };
                ui.label(
                    RichText::new(greeting)
                        .size(20.0)
                        .strong()
                        .color(PALETTE.text_primary),
                );
                let sub = format!(
                    "Локальных треков: {}  ·  В Spotify: {}",
                    self.local_tracks.len(),
                    self.liked_tracks.len()
                );
                ui.label(RichText::new(sub).size(12.0).color(PALETTE.text_secondary));
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(18.0);
                if self.spotify_api.is_none() {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Подключить Spotify").color(Color32::BLACK).strong(),
                            )
                            .fill(self.accent)
                            .corner_radius(16.0),
                        )
                        .clicked()
                    {
                        self.view = AppView::Settings;
                    }
                }
                if ui.button("Команды (Ctrl+K)").clicked() {
                    self.show_palette = true;
                    self.palette_query.clear();
                }
                if ui.button("Мастер настройки").clicked() {
                    self.show_onboarding = true;
                }
            });
        });

        ui.add_space(12.0);

        // Quick-access navigation cards
        let gap = ui.spacing().item_spacing.x;
        let avail_w = (ui.available_width() - gap * 3.0).max(320.0);
        let card_w = (avail_w / 4.0).max(110.0);
        ui.horizontal(|ui| {
            let cards = [
                (
                    AppView::LikedSongs,
                    Icon::Heart { filled: true },
                    "Любимые",
                    format!("{} треков", self.liked_tracks.len()),
                ),
                (
                    AppView::LocalMusic,
                    Icon::Folder,
                    "Локальные",
                    format!("{} файлов", self.local_tracks.len()),
                ),
                (
                    AppView::Lyrics,
                    Icon::Lyrics,
                    "Текст песни",
                    if self.lyrics.is_some() {
                        "Доступен".to_string()
                    } else {
                        "LRCLIB".to_string()
                    },
                ),
                (
                    AppView::Queue,
                    Icon::Queue,
                    "Очередь",
                    format!("{} в списке", self.queue.len()),
                ),
            ];
            for (target, icon, title, subtitle) in cards {
                if quick_card(ui, vec2(card_w, 58.0), icon, title, &subtitle, self.accent).clicked()
                {
                    self.view = target;
                    self.sort_col = SortColumn::Default;
                }
            }
        });

        ui.add_space(14.0);

        if !self.recent_tracks.is_empty() {
            ui.label(
                RichText::new("НЕДАВНО ПРОСЛУШАННЫЕ")
                    .size(11.0)
                    .strong()
                    .color(PALETTE.text_muted),
            );
            ui.add_space(6.0);
            let tracks = self.recent_tracks.clone();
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
        } else if !self.local_tracks.is_empty() {
            ui.label(
                RichText::new("ИЗ ЛОКАЛЬНОЙ БИБЛИОТЕКИ")
                    .size(11.0)
                    .strong()
                    .color(PALETTE.text_muted),
            );
            ui.add_space(6.0);
            let tracks = self.local_tracks.iter().take(50).cloned().collect::<Vec<_>>();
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
        } else {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Начни слушать прямо сейчас")
                        .size(18.0)
                        .strong()
                        .color(PALETTE.text_primary),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(
                        "Подключи аккаунт Spotify или добавь папку с локальной музыкой (FLAC, MP3, OGG, M4A, WAV).",
                    )
                    .color(PALETTE.text_secondary),
                );
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui.button("Открыть настройки").clicked() {
                        self.view = AppView::Settings;
                    }
                    if ui.button("Сканировать папку").clicked() {
                        self.start_local_scan();
                    }
                });
            });
        }
    }

    fn draw_liked(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Любимые треки").size(24.0).strong());
                if !self.liked_tracks.is_empty() {
                    ui.label(
                        RichText::new(format_collection_summary(&self.liked_tracks))
                            .size(12.0)
                            .color(PALETTE.text_muted),
                    );
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Обновить").clicked() {
                    self.refresh_spotify_library();
                }
                if !self.liked_tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Слушать всё").color(Color32::BLACK).strong())
                                .fill(self.accent)
                                .corner_radius(16.0),
                        )
                        .clicked()
                {
                    let list = self.liked_tracks.clone();
                    self.play_track_list(list, 0);
                }
            });
        });
        ui.add_space(10.0);

        if self.spotify_api.is_none() {
            ui.label(
                RichText::new("Войди в Spotify в разделе «Настройки», чтобы синхронизировать любимые треки.")
                    .color(PALETTE.text_secondary),
            );
            return;
        }

        let tracks = self.liked_tracks.clone();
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
        let total_w = ui.available_width();
        let left_w = (total_w * 0.27).clamp(180.0, 310.0);
        let right_w = (total_w * 0.29).clamp(225.0, 320.0);
        let center_w = (total_w - left_w - right_w - 24.0).max(200.0);

        ui.horizontal_centered(|ui| {
            // LEFT: Artwork + Track info + Like
            ui.allocate_ui_with_layout(
                vec2(left_w, PLAYER_BAR_HEIGHT - 12.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let art_rect = ui.allocate_space(vec2(52.0, 52.0)).1;
                    if let Some(track) = self.current_track().cloned() {
                        if let Some(key) = track.cover_cache_key() {
                            if let Some((tex, _)) = self.artwork.get(&key) {
                                egui::Image::from_texture(tex)
                                    .corner_radius(CornerRadius::same(6))
                                    .paint_at(ui, art_rect);
                                ui.painter().rect_stroke(
                                    art_rect,
                                    6.0,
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

                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.set_max_width(left_w - 102.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&track.title)
                                        .size(13.5)
                                        .strong()
                                        .color(PALETTE.text_primary),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&track.artist)
                                        .size(12.0)
                                        .color(PALETTE.text_secondary),
                                )
                                .truncate(),
                            );
                        });
                        if icon_button(
                            ui,
                            28.0,
                            Icon::Heart {
                                filled: track.liked,
                            },
                            if track.liked {
                                self.accent
                            } else {
                                PALETTE.text_muted
                            },
                            "Нравится / Убрать",
                        )
                        .clicked()
                        {
                            self.toggle_like(track);
                        }
                    } else {
                        placeholder_art(ui, art_rect, PALETTE.bg_elevated);
                        ui.add_space(6.0);
                        ui.label(RichText::new("Ничего не играет").color(PALETTE.text_muted));
                    }
                },
            );

            // CENTER: Transport controls + interactive seek bar
            ui.allocate_ui_with_layout(
                vec2(center_w, PLAYER_BAR_HEIGHT - 12.0),
                Layout::top_down(Align::Center),
                |ui| {
                    ui.horizontal(|ui| {
                        let pad = ((center_w - 200.0) * 0.5).max(0.0);
                        ui.add_space(pad);

                        if icon_button(
                            ui,
                            28.0,
                            Icon::Shuffle,
                            if self.config.shuffle {
                                self.accent
                            } else {
                                PALETTE.text_muted
                            },
                            "Перемешать",
                        )
                        .clicked()
                        {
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

                        if icon_button(
                            ui,
                            30.0,
                            Icon::Prev,
                            PALETTE.text_secondary,
                            "Назад (Ctrl+Left)",
                        )
                        .clicked()
                        {
                            self.prev_track();
                        }

                        // Primary Play/Pause pill
                        let (pp_rect, pp_resp) =
                            ui.allocate_exact_size(vec2(38.0, 38.0), Sense::click());
                        let pp_bg = if pp_resp.hovered() {
                            blend(self.accent, Color32::WHITE, 0.16)
                        } else {
                            self.accent
                        };
                        ui.painter().circle_filled(pp_rect.center(), 18.0, pp_bg);
                        draw_icon(
                            ui,
                            pp_rect.shrink(9.5),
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

                        if icon_button(
                            ui,
                            30.0,
                            Icon::Next,
                            PALETTE.text_secondary,
                            "Далее (Ctrl+Right)",
                        )
                        .clicked()
                        {
                            self.next_track();
                        }

                        let rep_icon = if self.config.repeat == RepeatMode::One {
                            Icon::RepeatOne
                        } else {
                            Icon::Repeat
                        };
                        if icon_button(
                            ui,
                            28.0,
                            rep_icon,
                            if self.config.repeat != RepeatMode::Off {
                                self.accent
                            } else {
                                PALETTE.text_muted
                            },
                            "Повтор",
                        )
                        .clicked()
                        {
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
                    });

                    // Seek bar row
                    let duration_ms = self
                        .current_track()
                        .map(|t| t.duration_ms)
                        .unwrap_or(0)
                        .max(1);
                    let display_ms = self.seeking_preview_ms.unwrap_or(self.position_ms).min(duration_ms);
                    let progress = display_ms as f32 / duration_ms as f32;

                    ui.horizontal(|ui| {
                        let time_w = 36.0;
                        let (l_rect, _) = ui.allocate_exact_size(vec2(time_w, 16.0), Sense::hover());
                        ui.painter().text(
                            pos2(l_rect.right(), l_rect.center().y),
                            egui::Align2::RIGHT_CENTER,
                            format_duration_ms(display_ms),
                            egui::FontId::monospace(10.5),
                            PALETTE.text_muted,
                        );

                        let bar_w = (center_w - time_w * 2.0 - 20.0).max(80.0);
                        let (bar_rect, bar_resp) =
                            ui.allocate_exact_size(vec2(bar_w, 16.0), Sense::click_and_drag());
                        let active = bar_resp.hovered() || bar_resp.dragged();
                        if active {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let track_h = if active { 6.0 } else { 4.0 };
                        let track_rect = Rect::from_center_size(
                            bar_rect.center(),
                            vec2(bar_rect.width(), track_h),
                        );
                        ui.painter().rect_filled(track_rect, track_h * 0.5, PALETTE.bg_hover);
                        let fill_rect = Rect::from_min_max(
                            track_rect.min,
                            pos2(
                                track_rect.left() + track_rect.width() * progress,
                                track_rect.bottom(),
                            ),
                        );
                        ui.painter().rect_filled(fill_rect, track_h * 0.5, self.accent);
                        if active {
                            ui.painter().circle_filled(
                                pos2(fill_rect.right(), track_rect.center().y),
                                6.5,
                                Color32::WHITE,
                            );
                        }

                        if let Some(pos) = bar_resp.interact_pointer_pos() {
                            let frac = ((pos.x - bar_rect.left()) / bar_rect.width()).clamp(0.0, 1.0);
                            let target_ms = (frac * duration_ms as f32) as u64;
                            if bar_resp.dragged() {
                                self.seeking_preview_ms = Some(target_ms);
                            } else if bar_resp.clicked() || bar_resp.drag_stopped() {
                                self.seeking_preview_ms = None;
                                self.seek_to_ms(target_ms);
                            }
                        } else if !bar_resp.dragged() {
                            self.seeking_preview_ms = None;
                        }

                        let (r_rect, _) = ui.allocate_exact_size(vec2(time_w, 16.0), Sense::hover());
                        ui.painter().text(
                            pos2(r_rect.left(), r_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format_duration_ms(duration_ms),
                            egui::FontId::monospace(10.5),
                            PALETTE.text_muted,
                        );
                    });
                },
            );

            // RIGHT: Visualizer + Lyrics + Queue + EQ + Devices + Volume
            ui.allocate_ui_with_layout(
                vec2(right_w, PLAYER_BAR_HEIGHT - 12.0),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().slider_width = 82.0;
                    // Volume slider
                    let mut vol = if self.config.muted {
                        0.0
                    } else {
                        self.config.volume
                    };
                    let vol_resp = ui.add(
                        egui::Slider::new(&mut vol, 0.0..=1.0)
                            .show_value(false)
                            .trailing_fill(true),
                    );
                    if vol_resp.changed() {
                        self.set_volume(vol, false);
                    }
                    if vol_resp.hovered() {
                        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                        if scroll_y.abs() > 1.0 {
                            let step = if scroll_y > 0.0 { 0.04 } else { -0.04 };
                            self.set_volume(self.config.volume + step, false);
                        }
                    }
                    if icon_button(
                        ui,
                        24.0,
                        Icon::Volume {
                            level: self.config.volume,
                            muted: self.config.muted,
                        },
                        PALETTE.text_secondary,
                        "Звук / Без звука (M)",
                    )
                    .clicked()
                    {
                        self.set_volume(self.config.volume, !self.config.muted);
                    }

                    if icon_button(
                        ui,
                        24.0,
                        Icon::Devices,
                        if self.show_devices_popup || self.using_remote_spotify {
                            self.accent
                        } else {
                            PALETTE.text_muted
                        },
                        "Устройства Spotify Connect",
                    )
                    .clicked()
                    {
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

                    if icon_button(
                        ui,
                        24.0,
                        Icon::Sliders,
                        if self.show_eq_popup || self.config.eq.enabled {
                            self.accent
                        } else {
                            PALETTE.text_muted
                        },
                        "10-полосный эквалайзер и скорость",
                    )
                    .clicked()
                    {
                        self.show_eq_popup = !self.show_eq_popup;
                        self.show_devices_popup = false;
                    }

                    if icon_button(
                        ui,
                        24.0,
                        Icon::Queue,
                        if self.view == AppView::Queue {
                            self.accent
                        } else {
                            PALETTE.text_muted
                        },
                        "Очередь воспроизведения",
                    )
                    .clicked()
                    {
                        self.view = if self.view == AppView::Queue {
                            AppView::Home
                        } else {
                            AppView::Queue
                        };
                    }

                    if icon_button(
                        ui,
                        24.0,
                        Icon::Lyrics,
                        if self.view == AppView::Lyrics {
                            self.accent
                        } else {
                            PALETTE.text_muted
                        },
                        "Текст песни (LRCLIB)",
                    )
                    .clicked()
                    {
                        self.view = if self.view == AppView::Lyrics {
                            AppView::Home
                        } else {
                            AppView::Lyrics
                        };
                    }

                    if self.config.show_visualizer && self.is_playing && !self.using_remote_spotify
                    {
                        let spec = self.local_audio.spectrum();
                        let (vis_rect, _) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::hover());
                        let bars = 7;
                        let bw = 3.0;
                        let gap = 1.5;
                        for i in 0..bars {
                            let v = ((spec[i * 2] + spec[i * 2 + 1]) * 0.5).clamp(0.08, 1.0);
                            let h = vis_rect.height() * v;
                            let x = vis_rect.left() + i as f32 * (bw + gap);
                            let r = Rect::from_min_max(
                                pos2(x, vis_rect.bottom() - h),
                                pos2(x + bw, vis_rect.bottom()),
                            );
                            ui.painter().rect_filled(r, 1.5, self.accent);
                        }
                    }
                },
            );
        });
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
                            ("Перейти: Главная", AppView::Home),
                            ("Перейти: Любимые", AppView::LikedSongs),
                            ("Перейти: Локальная музыка", AppView::LocalMusic),
                            ("Перейти: Текст", AppView::Lyrics),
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
    let height = 34.0;
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if active {
        ui.painter()
            .rect_filled(rect, 7.0, with_alpha(accent, 26));
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(rect.left() + 2.0, rect.top() + 8.0), vec2(3.0, height - 16.0)),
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

    let icon_rect = Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(17.0, 17.0));
    draw_icon(ui, icon_rect, icon, fg);

    if !compact {
        ui.painter().text(
            pos2(rect.left() + 38.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.5),
            fg,
        );
    }
    resp.on_hover_text(if compact { label } else { "" })
}

fn friendly_spotify_error(raw: &str) -> String {
    if raw.contains("NO_ACTIVE_DEVICE") {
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

fn quick_card(
    ui: &mut Ui,
    size: egui::Vec2,
    icon: Icon,
    title: &str,
    subtitle: &str,
    accent: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let fill = if resp.hovered() {
        blend(PALETTE.bg_elevated, accent, 0.12)
    } else {
        PALETTE.bg_surface
    };
    let border = if resp.hovered() {
        with_alpha(accent, 110)
    } else {
        PALETTE.border_subtle
    };
    let p = ui.painter();
    p.rect_filled(rect, 9.0, fill);
    p.rect_stroke(rect, 9.0, Stroke::new(1.0, border), egui::StrokeKind::Inside);

    let icon_center = pos2(rect.left() + 26.0, rect.center().y);
    p.circle_filled(icon_center, 15.0, with_alpha(accent, if resp.hovered() { 42 } else { 26 }));
    draw_icon(
        ui,
        Rect::from_center_size(icon_center, vec2(16.0, 16.0)),
        icon,
        accent,
    );

    let tx = rect.left() + 50.0;
    p.text(
        pos2(tx, rect.center().y - 7.5),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::new(13.0, egui::FontFamily::Name("Semibold".into())),
        PALETTE.text_primary,
    );
    p.text(
        pos2(tx, rect.center().y + 9.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        egui::FontId::proportional(11.0),
        PALETTE.text_muted,
    );

    resp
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
