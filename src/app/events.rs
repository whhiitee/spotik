use super::*;

impl SpotikApp {
    pub(super) fn check_updates(&mut self, manual: bool) {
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

    pub(super) fn refresh_cache_size(&self, enforce_limit: bool) {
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

    pub(super) fn apply_proxy_settings(&mut self) {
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
        if self.spotify_api.is_some()
            && let Some(tokens) = load_tokens_secure() {
                self.connect_with_tokens(tokens);
            }
        let msg = if effective_proxy_url(&self.config.proxy_url).is_some() {
            "Прокси сохранён в Credential Manager и применён."
        } else {
            "Прокси отключён (прямое подключение / системный прокси)."
        };
        self.show_toast(msg, false);
    }

    pub(super) fn install_available_update(&mut self, info: UpdateInfo) {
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

    pub(super) fn show_toast(&mut self, message: impl Into<String>, is_error: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            is_error,
            expires_at: Instant::now() + Duration::from_secs(if is_error { 5 } else { 3 }),
        });
    }

    pub(super) fn start_soloist(&mut self) {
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

    pub(super) fn stop_soloist(&mut self) {
        if let Some(mut s) = self.soloist.take() {
            s.stop();
        }
        self.soloist_starting = false;
        self.soloist_active = false;
    }

    pub(super) fn start_soloist_download(&mut self) {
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

    pub(super) fn pick_and_install_soloist(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Выбери soloist.exe или архив soloist*.zip")
            .add_filter("Spotify Soloist (exe, zip)", &["exe", "zip"])
            .pick_file();
        let Some(src) = picked else {
            return;
        };
        self.install_soloist_path(&src);
    }

    pub(super) fn auto_import_soloist_from_downloads(&mut self) {
        let Some(found) = SoloistEngine::find_in_downloads() else {
            self.show_toast(
                "В «Загрузках» и на «Рабочем столе» soloist.exe / *.zip не найден.",
                true,
            );
            return;
        };
        self.install_soloist_path(&found);
    }

    pub(super) fn install_soloist_path(&mut self, src: &std::path::Path) {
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

    pub(super) fn connect_with_tokens(&mut self, tokens: crate::config::StoredTokens) {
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

    pub(super) fn start_spotify_login(&mut self) {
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

    pub(super) fn logout_spotify(&mut self) {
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
    pub(super) fn connect_embedded_spotify(&mut self) {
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
    pub(super) fn authorize_embedded_spotify(&mut self) {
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

    pub(super) fn refresh_spotify_library(&mut self) {
        let Some(api) = self.spotify_api.clone() else {
            return;
        };
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            let (playlists, liked, recent, devices) = tokio::join!(
                api.get_playlists(),
                api.get_saved_tracks(500),
                api.get_recently_played(),
                api.get_devices(),
            );
            if let Ok(p) = playlists {
                let _ = tx.send(AppEvent::PlaylistsLoaded(p));
            }
            if let Ok(l) = liked {
                let _ = tx.send(AppEvent::LikedTracksLoaded(l));
            }
            if let Ok(r) = recent {
                let _ = tx.send(AppEvent::RecentTracksLoaded(r));
            }
            if let Ok(d) = devices {
                let _ = tx.send(AppEvent::DevicesLoaded(d));
            }
        });
    }

    pub(super) fn load_playlist(&mut self, id: String, name: String) {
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

    pub(super) fn load_album(&mut self, id: String, name: String) {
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

    pub(super) fn start_local_scan(&mut self) {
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
                let scanned = scan_folders(&folders, &covers_dir, &index_file);
                let _ = save_local_index(&index_file, &scanned);
                scanned
            })
            .await
            .unwrap_or_default();
            let _ = tx.send(AppEvent::LocalScanFinished(tracks));
        });
    }

    pub(super) fn trigger_search(&mut self, query: String) {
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
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            match api.search(&q).await {
                Ok(results) => {
                    let _ = tx.send(AppEvent::SearchCompleted { seq, results });
                }
                Err(e) => {
                    let _ = tx.send(AppEvent::SearchFailed {
                        seq,
                        message: format!(
                            "Ошибка поиска: {}",
                            friendly_spotify_error(&e.to_string())
                        ),
                    });
                }
            }
        });
    }

    pub(super) fn process_events(&mut self, ctx: &egui::Context) {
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
                AppEvent::LikedTracksLoaded(t) => {
                    self.liked_tracks = t;
                    self.library_gen = self.library_gen.wrapping_add(1);
                }
                AppEvent::RecentTracksLoaded(t) => self.recent_tracks = t,
                AppEvent::PlaylistTracksLoaded { id, tracks } => {
                    if let AppView::Playlist { id: active_id, .. } = &self.view
                        && active_id == &id
                    {
                        self.active_playlist_tracks = tracks;
                        self.library_gen = self.library_gen.wrapping_add(1);
                    }
                }
                AppEvent::AlbumTracksLoaded {
                    id,
                    cover_url,
                    tracks,
                } => {
                    if let AppView::Album { id: active_id, .. } = &self.view
                        && active_id == &id
                    {
                        self.active_album_cover = cover_url;
                        self.active_album_tracks = tracks;
                        self.library_gen = self.library_gen.wrapping_add(1);
                    }
                }
                AppEvent::SearchCompleted { seq, results } => {
                    if seq == self.search_seq {
                        self.search_loading = false;
                        self.search_results = results;
                        self.library_gen = self.library_gen.wrapping_add(1);
                    }
                }
                AppEvent::SearchFailed { seq, message } => {
                    if seq == self.search_seq {
                        self.search_loading = false;
                        self.show_toast(message, true);
                    }
                }
                AppEvent::WaveBatchLoaded {
                    seq,
                    batch,
                    replace_and_play,
                } => {
                    // Ignore stale or superseded wave responses (prevents hijacking playlist playback).
                    if seq != self.wave_seq || !self.wave_active {
                        return;
                    }
                    self.wave_loading = false;
                    if !batch.source_label.is_empty() {
                        self.wave_source_label = batch.source_label;
                    }
                    for sid in batch.used_seed_ids {
                        self.wave_profile.recent_seed_ids.retain(|s| s != &sid);
                        self.wave_profile.recent_seed_ids.push_back(sid);
                        while self.wave_profile.recent_seed_ids.len() > 15 {
                            self.wave_profile.recent_seed_ids.pop_front();
                        }
                    }

                    if batch.tracks.is_empty() {
                        self.wave_empty_backoff_until =
                            Some(Instant::now() + Duration::from_secs(20));
                        if replace_and_play {
                            self.show_toast(
                                "Не удалось подобрать треки для волны. Попробуй сменить фильтры или проверить Spotify.",
                                true,
                            );
                        }
                    } else if replace_and_play {
                        self.wave_empty_backoff_until = None;
                        self.wave_meta = batch.meta_by_key;
                        self.queue = batch.tracks;
                        self.queue_index = Some(0);
                        self.current_track_is_organic = false;
                        self.play_current_queue_item();
                    } else {
                        self.wave_empty_backoff_until = None;
                        self.wave_meta.extend(batch.meta_by_key);
                        self.queue.extend(batch.tracks);

                        // Trim old played queue history (>30 tracks behind current) to bound memory.
                        if let Some(idx) = self.queue_index
                            && idx > 30
                        {
                            let drop_n = idx - 30;
                            self.queue.drain(..drop_n);
                            self.queue_index = Some(idx - drop_n);
                            let live_keys: HashSet<String> =
                                self.queue.iter().map(|t| t.key()).collect();
                            self.wave_meta.retain(|k, _| live_keys.contains(k));
                        }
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
                    if self.using_remote_spotify
                        && let Some(st) = state_opt {
                            self.is_playing = st.is_playing;
                            self.position_ms = st.progress_ms;
                            self.config.shuffle = st.shuffle;
                            self.config.repeat = st.repeat;
                            if let Some(dev) = st.device
                                && let Some(existing) = self
                                    .devices
                                    .iter_mut()
                                    .find(|d| d.id.is_some() && d.id == dev.id)
                                {
                                    existing.is_active = dev.is_active;
                                    existing.volume_percent = dev.volume_percent;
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
                    self.library_gen = self.library_gen.wrapping_add(1);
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
                    SoloistEvent::EndOfTrack => {
                        if self.soloist_active {
                            self.next_track();
                        }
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

}
