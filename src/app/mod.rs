mod events;
mod overlays;
mod playback;
mod player_bar;
mod settings_view;
mod views;

use egui::{
    Align, Color32, CornerRadius, Key, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, pos2,
    vec2,
};
use std::collections::{HashMap, HashSet};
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
use crate::ui::track_table::{TrackAction, TrackTableCache, show_track_table};
use crate::ui::wave_shader::{
    WaveUniforms, color32_to_rgb, init_wave_gpu, paint_wave_gpu, synthesize_musical_spectrum,
};
use crate::updater::{
    APP_VERSION, UpdateInfo, UpdateProgress, build_http_client, check_for_update,
    download_update, effective_proxy_url, launch_installer,
};
use crate::wave::{
    TimeOfDay, WaveActivity, WaveBatch, WaveContext, WaveGenre, WaveLanguage, WaveMode, WaveMood,
    WaveProfile, WaveTrackMeta, fetch_wave_batch,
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
    SearchCompleted {
        seq: u64,
        results: SearchResults,
    },
    SearchFailed {
        seq: u64,
        message: String,
    },
    WaveBatchLoaded {
        seq: u64,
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

    // My Wave ("Моя волна" v3 — ARGUS/Sona/SASRec/Yambda hybrid + GPU visualization)
    wave_active: bool,
    wave_loading: bool,
    wave_seq: u64,
    wave_empty_backoff_until: Option<Instant>,
    wave_profile: WaveProfile,
    wave_seed_track: Option<Track>,
    wave_source_label: String,
    wave_meta: HashMap<String, WaveTrackMeta>,
    wave_gpu_ready: bool,
    wave_play_smooth: f32,
    wave_energy_smooth: f32,
    wave_bass_smooth: f32,
    track_accumulated_listen_ms: u64,
    current_track_is_organic: bool,
    lastfm_api_key_input: String,

    // Search & Command Palette
    search_input: String,
    search_results: SearchResults,
    search_dirty_at: Option<Instant>,
    search_loading: bool,
    search_seq: u64,
    show_palette: bool,
    palette_query: String,

    // Lyrics & Caches
    artwork: ArtworkCache,
    art_semaphore: Arc<tokio::sync::Semaphore>,
    table_cache: TrackTableCache,
    library_gen: u64,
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
    config_dirty_since: Option<Instant>,
    soloist_track_started_at: Instant,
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

        let wave_gpu_ready = cc
            .wgpu_render_state
            .as_ref()
            .map(init_wave_gpu)
            .unwrap_or(false);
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
            wave_seq: 0,
            wave_empty_backoff_until: None,
            wave_profile,
            wave_seed_track: None,
            wave_source_label: String::new(),
            wave_meta: HashMap::new(),
            wave_gpu_ready,
            wave_play_smooth: 0.0,
            wave_energy_smooth: 0.0,
            wave_bass_smooth: 0.0,
            track_accumulated_listen_ms: 0,
            current_track_is_organic: true,
            lastfm_api_key_input: load_lastfm_key_secure().unwrap_or_default(),
            search_input: String::new(),
            search_results: SearchResults::default(),
            search_dirty_at: None,
            search_loading: false,
            search_seq: 0,
            show_palette: false,
            palette_query: String::new(),
            artwork: ArtworkCache::default(),
            art_semaphore: Arc::new(tokio::sync::Semaphore::new(6)),
            table_cache: TrackTableCache::default(),
            library_gen: 1,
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
            config_dirty_since: None,
            soloist_track_started_at: Instant::now(),
        };

        // Apply Windows 11 dark titlebar & rounded corners via DWM.
        app.apply_windows11_chrome(cc);

        // Enforce disk cache limit & compute initial cache size off the UI thread.
        app.refresh_cache_size(true);

        // Auto-reconnect Spotify if tokens exist in Windows Credential Manager.
        if !app.config.spotify_client_id.trim().is_empty()
            && let Some(tokens) = load_tokens_secure() {
                app.connect_with_tokens(tokens);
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

        if let Ok(handle) = cc.window_handle()
            && let RawWindowHandle::Win32(win32) = handle.as_raw() {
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

    #[cfg(not(windows))]
    fn apply_windows11_chrome(&mut self, _cc: &eframe::CreationContext<'_>) {
        self.smtc_initialized = true;
    }

    fn current_track(&self) -> Option<&Track> {
        let idx = self.queue_index?;
        self.queue.get(idx)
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
                if let Some(info) = self.available_update.clone()
                    && !self.update_banner_dismissed {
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
                self.draw_main_content(ui, &mut requested_art);
            });

        self.draw_overlays(&ctx);

        if !requested_art.is_empty() {
            self.dispatch_art_requests(requested_art);
        }

        // Debounced config persistence (avoids writing to disk 60x/sec while dragging sliders).
        if self.config_dirty {
            let since = *self.config_dirty_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_millis(500) {
                self.config_dirty = false;
                self.config_dirty_since = None;
                let paths = self.paths.clone();
                let cfg = self.config.clone();
                self.rt.spawn_blocking(move || {
                    let _ = paths.save_config(&cfg);
                });
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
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
