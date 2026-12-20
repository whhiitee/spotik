use super::*;

impl SpotikApp {
    pub(super) fn draw_player_bar(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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
            } else if self.using_remote_spotify
                && let Some(api) = self.spotify_api.clone() {
                    let s = self.config.shuffle;
                    self.rt.spawn(async move {
                        let _ = api.set_shuffle(s).await;
                    });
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
            } else if self.using_remote_spotify
                && let Some(api) = self.spotify_api.clone() {
                    let r = self.config.repeat;
                    self.rt.spawn(async move {
                        let _ = api.set_repeat(r).await;
                    });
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
        if let Some(pos) = vol_resp.interact_pointer_pos()
            && (vol_resp.clicked() || vol_resp.dragged()) {
                let nv = ((pos.x - vol_hit.left()) / vol_hit.width()).clamp(0.0, 1.0);
                self.set_volume(nv, false);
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
                        if self.show_devices_popup
                            && let Some(api) = self.spotify_api.clone() {
                                let tx = self.event_tx.clone();
                                self.rt.spawn(async move {
                                    if let Ok(d) = api.get_devices().await {
                                        let _ = tx.send(AppEvent::DevicesLoaded(d));
                                    }
                                });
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

}
