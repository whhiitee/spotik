use super::*;

impl SpotikApp {
    pub(super) fn draw_sidebar(&mut self, ui: &mut Ui) {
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

    pub(super) fn draw_main_content(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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

    pub(super) fn draw_wave_view(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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
        if self.wave_active
            && let Some(track) = self.current_track().cloned()
                && let Some(key) = track.cover_cache_key() {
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

    pub(super) fn draw_liked(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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

        if (self.spotify_api.is_none() || !self.soloist_active) && rx - title_x > 160.0
            && ui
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

        let current_key = self.current_track().map(|t| t.key());
        let act = show_track_table(
            ui,
            &self.liked_tracks,
            self.library_gen,
            &self.liked_filter,
            &mut self.table_cache,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        );
        if let Some(act) = act {
            let ordered: Vec<Track> = self
                .table_cache
                .indices
                .iter()
                .filter_map(|&i| self.liked_tracks.get(i).cloned())
                .collect();
            self.handle_track_action(act, ordered);
        }
    }

    pub(super) fn draw_local_music(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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

        let current_key = self.current_track().map(|t| t.key());
        let act = show_track_table(
            ui,
            &self.local_tracks,
            self.library_gen,
            &self.local_filter,
            &mut self.table_cache,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        );
        if let Some(act) = act {
            let ordered: Vec<Track> = self
                .table_cache
                .indices
                .iter()
                .filter_map(|&i| self.local_tracks.get(i).cloned())
                .collect();
            self.handle_track_action(act, ordered);
        }
    }

    pub(super) fn draw_search(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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
        let act = show_track_table(
            ui,
            &combined,
            self.library_gen,
            "",
            &mut self.table_cache,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        );
        if let Some(act) = act {
            let ordered: Vec<Track> = self
                .table_cache
                .indices
                .iter()
                .filter_map(|&i| combined.get(i).cloned())
                .collect();
            self.handle_track_action(act, ordered);
        }
    }

    pub(super) fn draw_playlist_view(&mut self, ui: &mut Ui, name: &str, requested_art: &mut Vec<String>) {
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
        let current_key = self.current_track().map(|t| t.key());
        let act = show_track_table(
            ui,
            &self.active_playlist_tracks,
            self.library_gen,
            "",
            &mut self.table_cache,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        );
        if let Some(act) = act {
            let ordered: Vec<Track> = self
                .table_cache
                .indices
                .iter()
                .filter_map(|&i| self.active_playlist_tracks.get(i).cloned())
                .collect();
            self.handle_track_action(act, ordered);
        }
    }

    pub(super) fn draw_album_view(&mut self, ui: &mut Ui, name: &str, requested_art: &mut Vec<String>) {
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
        let current_key = self.current_track().map(|t| t.key());
        let act = show_track_table(
            ui,
            &self.active_album_tracks,
            self.library_gen,
            "",
            &mut self.table_cache,
            current_key.as_deref(),
            self.is_playing,
            self.accent,
            &mut self.sort_col,
            &mut self.sort_asc,
            &mut self.artwork,
            requested_art,
        );
        if let Some(act) = act {
            let ordered: Vec<Track> = self
                .table_cache
                .indices
                .iter()
                .filter_map(|&i| self.active_album_tracks.get(i).cloned())
                .collect();
            self.handle_track_action(act, ordered);
        }
    }

    pub(super) fn draw_lyrics_view(&mut self, ui: &mut Ui, requested_art: &mut Vec<String>) {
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

    pub(super) fn draw_queue_view(&mut self, ui: &mut Ui) {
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

}
