use super::*;

impl SpotikApp {
    pub(super) fn draw_overlays(&mut self, ctx: &egui::Context) {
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
                            if ui.selectable_label(d.is_active, label).clicked()
                                && let (Some(api), Some(id)) =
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
                    ui.add_space(6.0);
                    if ui.button("Обновить устройства").clicked()
                        && let Some(api) = self.spotify_api.clone() {
                            let tx = self.event_tx.clone();
                            self.rt.spawn(async move {
                                if let Ok(d) = api.get_devices().await {
                                    let _ = tx.send(AppEvent::DevicesLoaded(d));
                                }
                            });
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

}
