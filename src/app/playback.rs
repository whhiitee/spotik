use super::*;

impl SpotikApp {
    pub(super) fn play_track_list(&mut self, list: Vec<Track>, start_index: usize) {
        if list.is_empty() || start_index >= list.len() {
            return;
        }
        self.wave_active = false;
        self.wave_loading = false;
        self.wave_seq = self.wave_seq.wrapping_add(1);
        self.current_track_is_organic = true;
        self.queue = list;
        self.queue_index = Some(start_index);
        self.play_current_queue_item();
    }

    pub(super) fn start_wave(&mut self, seed_track: Option<Track>, switch_view: bool) {
        self.wave_active = true;
        self.current_track_is_organic = false;
        self.wave_seed_track = seed_track;
        if switch_view {
            self.view = AppView::Wave;
        }
        self.request_more_wave_tracks(true);
    }

    pub(super) fn set_wave_mode(&mut self, mode: WaveMode) {
        if self.config.wave_mode == mode {
            return;
        }
        self.config.wave_mode = mode;
        self.config_dirty = true;
        if self.wave_active {
            self.request_more_wave_tracks(true);
        }
    }

    pub(super) fn set_wave_context(&mut self, ctx: WaveContext) {
        if self.config.wave_context == ctx {
            return;
        }
        self.config.wave_context = ctx;
        self.config_dirty = true;
        if self.wave_active {
            self.request_more_wave_tracks(true);
        }
    }

    pub(super) fn save_wave_profile(&self) {
        let profile = self.wave_profile.clone();
        let path = self.paths.wave_profile_file.clone();
        self.rt.spawn_blocking(move || {
            profile.save(&path);
        });
    }

    pub(super) fn dislike_current_wave_track(&mut self) {
        let Some(track) = self.current_track().cloned() else {
            return;
        };
        let key = track.key();
        let meta = self.wave_meta.get(&key).cloned();
        self.wave_profile.record_dislike_with_features(
            &track,
            meta.as_ref().and_then(|m| m.features.as_ref()),
            self.config.wave_context.has_filters(),
            self.config.wave_mode,
            meta.as_ref().map(|m| m.bucket),
            meta.as_ref().map(|m| &m.bandit_x),
        );
        self.save_wave_profile();
        self.queue.retain(|t| t.key() != key);
        self.show_toast(
            format!("Не будем предлагать «{}» — перестраиваю волну", track.title),
            false,
        );
        if let Some(idx) = self.queue_index {
            // Immediately drop stale unplayed tail beyond 1 upcoming track so new session aversion takes effect.
            if self.wave_active && self.queue.len() > idx + 2 {
                self.queue.truncate(idx + 2);
                self.request_more_wave_tracks(false);
            }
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

    pub(super) fn request_more_wave_tracks(&mut self, replace_and_play: bool) {
        if !replace_and_play {
            if self.wave_loading {
                return;
            }
            if let Some(until) = self.wave_empty_backoff_until
                && Instant::now() < until
            {
                return;
            }
        }
        // Explicit user actions (replace_and_play = true) always supersede any in-flight preload!
        self.wave_seq = self.wave_seq.wrapping_add(1);
        let seq = self.wave_seq;
        self.wave_loading = true;
        let api = self.spotify_api.clone();
        let http = self.http.clone();
        let lastfm_key = load_lastfm_key_secure().or_else(|| {
            let k = self.lastfm_api_key_input.trim().to_string();
            if k.is_empty() { None } else { Some(k) }
        });
        let mode = self.config.wave_mode;
        let context = self.config.wave_context;
        let seed_track = self.wave_seed_track.clone();
        let liked_tracks = self.liked_tracks.clone();
        let recent_tracks = self.recent_tracks.clone();
        let local_tracks = self.local_tracks.clone();
        let profile = self.wave_profile.clone();

        let mut exclude_keys: HashSet<String> = self
            .config
            .recent_track_keys
            .iter()
            .take(15)
            .cloned()
            .collect();
        if let Some(cur) = self.current_track() {
            exclude_keys.insert(cur.key());
        }
        if !replace_and_play {
            for t in &self.queue {
                exclude_keys.insert(t.key());
            }
        }
        if let Some(ref st) = seed_track {
            exclude_keys.remove(&st.key());
        }

        let feature_cache_path = self.paths.wave_features_cache_file.clone();
        let covers_dir = self.paths.covers_dir.clone();
        let tx = self.event_tx.clone();

        self.rt.spawn(async move {
            let batch = fetch_wave_batch(
                api,
                http,
                lastfm_key,
                mode,
                context,
                seed_track,
                liked_tracks,
                recent_tracks,
                local_tracks,
                profile,
                exclude_keys,
                feature_cache_path,
                covers_dir,
                10,
            )
            .await;
            let _ = tx.send(AppEvent::WaveBatchLoaded {
                seq,
                batch,
                replace_and_play,
            });
        });
    }

    pub(super) fn play_current_queue_item(&mut self) {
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

        // Pre-fetch next batch when My Wave nears the end of the queue (<= 4 remaining).
        if self.wave_active
            && let Some(idx) = self.queue_index
            && self.queue.len().saturating_sub(idx + 1) <= 4
        {
            self.request_more_wave_tracks(false);
        }

        self.position_ms = 0;
        self.track_accumulated_listen_ms = 0;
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
                if !self.using_remote_spotify
                    && let Some(s) = &self.soloist {
                        s.play_uri(uri);
                        self.soloist_active = true;
                        self.soloist_track_started_at = Instant::now();
                        self.is_playing = true;
                        self.smtc.set_metadata(Some(&track));
                        self.smtc.set_playback(true, Some(Duration::ZERO));
                        self.fetch_lyrics_for(&track);
                        return;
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
                    if first_err.contains("NO_ACTIVE_DEVICE")
                        && let Ok(devices) = api.get_devices().await {
                            let _ = tx.send(AppEvent::DevicesLoaded(devices.clone()));
                            if let Some(target_id) = devices
                                .iter()
                                .find(|d| d.is_active && !d.is_restricted && d.id.is_some())
                                .or_else(|| devices.iter().find(|d| !d.is_restricted && d.id.is_some()))
                                .and_then(|d| d.id.as_deref())
                                && api.play_uris(uris, Some(target_id)).await.is_ok() {
                                    return;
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

    pub(super) fn toggle_play_pause(&mut self) {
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

    pub(super) fn next_track(&mut self) {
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
        // Yambda-5B continuous completion-ratio feedback using actual listened duration
        // (avoids faking 100% completion when user seeks forward then skips).
        if let Some(cur) = self.queue.get(idx).cloned() {
            let dur = cur.duration_ms.max(1) as f32;
            let listened = self.track_accumulated_listen_ms as f32;
            let played_ratio = listened / dur;
            let key = cur.key();
            let meta = self.wave_meta.get(&key).cloned();
            self.wave_profile.record_listen_outcome(
                &cur,
                meta.as_ref().and_then(|m| m.features.as_ref()),
                played_ratio,
                self.current_track_is_organic,
                self.config.wave_context.has_filters(),
                self.config.wave_mode,
                meta.as_ref().map(|m| m.bucket),
                meta.as_ref().map(|m| &m.bandit_x),
            );
            self.save_wave_profile();

            // Rapid consecutive skips in My Wave immediately pivot the unplayed queue tail.
            if self.wave_active
                && self.wave_profile.consecutive_skips >= 2
                && self.queue.len() > idx + 2
            {
                self.queue.truncate(idx + 2);
                self.request_more_wave_tracks(false);
            }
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

    pub(super) fn prev_track(&mut self) {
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

    pub(super) fn seek_to_ms(&mut self, target_ms: u64) {
        let clamped = self
            .current_track()
            .map(|t| {
                if t.duration_ms > 0 {
                    target_ms.min(t.duration_ms)
                } else {
                    target_ms
                }
            })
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

    pub(super) fn set_volume(&mut self, vol: f32, muted: bool) {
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
        if self.using_remote_spotify
            && let Some(api) = self.spotify_api.clone() {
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

    pub(super) fn toggle_like(&mut self, track: Track) {
        let key = track.key();
        let meta = self.wave_meta.get(&key).cloned();
        match &track.source {
            TrackSource::Local { .. } => {
                let now_liked = if self.local_liked_keys.contains(&key) {
                    self.local_liked_keys.remove(&key);
                    false
                } else {
                    self.local_liked_keys.insert(key.clone());
                    true
                };
                self.wave_profile.record_like_with_features(
                    &track,
                    meta.as_ref().and_then(|m| m.features.as_ref()),
                    now_liked,
                    self.config.wave_context.has_filters(),
                    self.config.wave_mode,
                    meta.as_ref().map(|m| m.bucket),
                    meta.as_ref().map(|m| &m.bandit_x),
                );
                self.save_wave_profile();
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
                self.library_gen = self.library_gen.wrapping_add(1);
                self.config.local_liked_keys = self.local_liked_keys.iter().cloned().collect();
                self.config_dirty = true;
            }
            TrackSource::Spotify { id, .. } => {
                let new_liked = !track.liked;
                self.wave_profile.record_like_with_features(
                    &track,
                    meta.as_ref().and_then(|m| m.features.as_ref()),
                    new_liked,
                    self.config.wave_context.has_filters(),
                    self.config.wave_mode,
                    meta.as_ref().map(|m| m.bucket),
                    meta.as_ref().map(|m| &m.bandit_x),
                );
                self.save_wave_profile();
                let id_owned = id.clone();
                if new_liked {
                    if !self.liked_tracks.iter().any(|t| t.key() == key) {
                        let mut liked_copy = track.clone();
                        liked_copy.liked = true;
                        self.liked_tracks.insert(0, liked_copy);
                    }
                } else {
                    self.liked_tracks.retain(|t| t.key() != key);
                }
                self.library_gen = self.library_gen.wrapping_add(1);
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

    pub(super) fn fetch_lyrics_for(&mut self, track: &Track) {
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

    pub(super) fn dispatch_art_requests(&mut self, keys: Vec<String>) {
        for key in keys {
            let http = self.http.clone();
            let covers_dir = self.paths.covers_dir.clone();
            let tx = self.event_tx.clone();
            let sem = Arc::clone(&self.art_semaphore);
            self.rt.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                let art = load_artwork_async(&http, &covers_dir, &key).await;
                let _ = tx.send(AppEvent::ArtworkDecoded { key, art });
            });
        }
    }

    pub(super) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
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

    pub(super) fn poll_smtc(&mut self) {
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

    pub(super) fn update_playback_clock(&mut self) {
        if self.soloist_active {
            if self.is_playing {
                let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
                self.position_ms = self.position_ms.saturating_add(elapsed);
                self.track_accumulated_listen_ms =
                    self.track_accumulated_listen_ms.saturating_add(elapsed);
                self.last_position_sync = Instant::now();
                if let Some(dur) = self.current_track().map(|t| t.duration_ms).filter(|&d| d > 0)
                    && self.soloist_track_started_at.elapsed() >= Duration::from_secs(2)
                    && self.position_ms >= dur.saturating_add(600)
                {
                    self.next_track();
                }
            }
            return;
        }

        #[cfg(feature = "librespot")]
        if self.embedded_active {
            if self.is_playing {
                let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
                self.position_ms = self.position_ms.saturating_add(elapsed);
                self.track_accumulated_listen_ms =
                    self.track_accumulated_listen_ms.saturating_add(elapsed);
                self.last_position_sync = Instant::now();
            }
            return;
        }

        if self.using_remote_spotify {
            if self.is_playing {
                let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
                self.position_ms = self.position_ms.saturating_add(elapsed);
                self.track_accumulated_listen_ms =
                    self.track_accumulated_listen_ms.saturating_add(elapsed);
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
            let elapsed = self.last_position_sync.elapsed().as_millis() as u64;
            self.track_accumulated_listen_ms =
                self.track_accumulated_listen_ms.saturating_add(elapsed);
            self.last_position_sync = Instant::now();
            self.position_ms = self.local_audio.position().as_millis() as u64;
            if self.local_audio.is_finished() {
                self.next_track();
            }
        } else {
            self.last_position_sync = Instant::now();
            self.local_audio.decay_spectrum();
        }
    }

    pub(super) fn update_dynamic_accent(&mut self, ctx: &egui::Context) {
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


    pub(super) fn handle_track_action(&mut self, act: TrackAction, list: Vec<Track>) {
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
