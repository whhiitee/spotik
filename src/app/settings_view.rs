use super::*;

impl SpotikApp {
    pub(super) fn draw_settings_view(&mut self, ui: &mut Ui) {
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

}
