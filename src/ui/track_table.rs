use egui::{Color32, Rect, RichText, Sense, Ui, vec2};

use crate::cache::ArtworkCache;
use crate::models::{SortColumn, Track, format_duration_ms};
use crate::theme::{PALETTE, with_alpha};
use crate::ui::icons::{Icon, draw_icon, placeholder_art};

pub enum TrackAction {
    PlayAt(usize),
    AddToQueue(Track),
    ToggleLike(Track),
    StartWaveFrom(Track),
}

/// Caches filtered & sorted row indices across frames so `show_track_table` performs
/// zero cloning, zero filtering, and zero sorting on steady-state 60 FPS renders.
#[derive(Default)]
pub struct TrackTableCache {
    source_ptr: usize,
    source_len: usize,
    source_gen: u64,
    filter: String,
    sort_col: SortColumn,
    sort_asc: bool,
    pub indices: Vec<usize>,
}

impl TrackTableCache {
    pub fn ensure(
        &mut self,
        tracks: &[Track],
        source_gen: u64,
        filter: &str,
        sort_col: SortColumn,
        sort_asc: bool,
    ) -> &[usize] {
        let ptr = tracks.as_ptr() as usize;
        let len = tracks.len();
        let trimmed = filter.trim();
        if self.source_ptr == ptr
            && self.source_len == len
            && self.source_gen == source_gen
            && self.sort_col == sort_col
            && self.sort_asc == sort_asc
            && self.filter == trimmed
        {
            return &self.indices;
        }

        self.source_ptr = ptr;
        self.source_len = len;
        self.source_gen = source_gen;
        self.sort_col = sort_col;
        self.sort_asc = sort_asc;
        self.filter.clear();
        self.filter.push_str(trimmed);

        self.indices.clear();
        if trimmed.is_empty() {
            self.indices.extend(0..len);
        } else {
            let needle = trimmed.to_lowercase();
            for (i, t) in tracks.iter().enumerate() {
                if t.title.to_lowercase().contains(&needle)
                    || t.artist.to_lowercase().contains(&needle)
                    || t.album.to_lowercase().contains(&needle)
                {
                    self.indices.push(i);
                }
            }
        }

        if sort_col != SortColumn::Default {
            match sort_col {
                SortColumn::Duration => {
                    self.indices.sort_by(|&a, &b| {
                        let ord = tracks[a].duration_ms.cmp(&tracks[b].duration_ms);
                        if sort_asc { ord } else { ord.reverse() }
                    });
                }
                SortColumn::Title | SortColumn::Artist | SortColumn::Album => {
                    let mut keyed: Vec<(usize, String)> = self
                        .indices
                        .iter()
                        .map(|&idx| {
                            let s = match sort_col {
                                SortColumn::Title => tracks[idx].title.to_lowercase(),
                                SortColumn::Artist => tracks[idx].artist.to_lowercase(),
                                SortColumn::Album => tracks[idx].album.to_lowercase(),
                                _ => String::new(),
                            };
                            (idx, s)
                        })
                        .collect();
                    keyed.sort_by(|a, b| {
                        let ord = a.1.cmp(&b.1);
                        if sort_asc { ord } else { ord.reverse() }
                    });
                    self.indices.clear();
                    self.indices.extend(keyed.into_iter().map(|(idx, _)| idx));
                }
                SortColumn::Default => {}
            }
        }

        &self.indices
    }
}

/// High-performance virtualized track list (`ScrollArea::show_rows`).
/// Smoothly handles 10,000+ tracks with zero per-frame cloning or re-sorting.
#[allow(clippy::too_many_arguments)]
pub fn show_track_table(
    ui: &mut Ui,
    tracks: &[Track],
    source_gen: u64,
    filter: &str,
    table_cache: &mut TrackTableCache,
    current_track_key: Option<&str>,
    is_playing: bool,
    accent: Color32,
    sort_col: &mut SortColumn,
    sort_asc: &mut bool,
    artwork: &mut ArtworkCache,
    requested_art: &mut Vec<String>,
) -> Option<TrackAction> {
    let mut action = None;

    let indices = table_cache.ensure(tracks, source_gen, filter, *sort_col, *sort_asc);

    if indices.is_empty() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Нет треков для отображения")
                    .size(15.0)
                    .color(PALETTE.text_secondary),
            );
        });
        return None;
    }

    let total_w = (ui.available_width() - 16.0).max(260.0);
    let idx_w = 38.0;
    let like_w = 36.0;
    let dur_w = 62.0;
    let rem_w = (total_w - idx_w - like_w - dur_w - 30.0).max(200.0);
    let title_w = rem_w * 0.45;
    let artist_w = rem_w * 0.28;
    let album_w = rem_w * 0.27;

    // Header row — aligned using the exact same column x-coordinates as the data rows.
    let (header_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
    let mut hx = header_rect.left() + 8.0;
    let hcy = header_rect.center().y;

    header_cell(ui, Rect::from_min_max(egui::pos2(hx, header_rect.top()), egui::pos2(hx + idx_w, header_rect.bottom())), "#", false, egui::Align2::CENTER_CENTER, SortColumn::Default, sort_col, sort_asc);
    hx += idx_w + 6.0;
    header_cell(ui, Rect::from_min_max(egui::pos2(hx, header_rect.top()), egui::pos2(hx + title_w, header_rect.bottom())), "НАЗВАНИЕ", true, egui::Align2::LEFT_CENTER, SortColumn::Title, sort_col, sort_asc);
    hx += title_w + 6.0;
    header_cell(ui, Rect::from_min_max(egui::pos2(hx, header_rect.top()), egui::pos2(hx + artist_w, header_rect.bottom())), "ИСПОЛНИТЕЛЬ", true, egui::Align2::LEFT_CENTER, SortColumn::Artist, sort_col, sort_asc);
    hx += artist_w + 6.0;
    header_cell(ui, Rect::from_min_max(egui::pos2(hx, header_rect.top()), egui::pos2(hx + album_w, header_rect.bottom())), "АЛЬБОМ", true, egui::Align2::LEFT_CENTER, SortColumn::Album, sort_col, sort_asc);
    hx += album_w + 6.0 + like_w + 6.0;
    header_cell(ui, Rect::from_min_max(egui::pos2(hx, header_rect.top()), egui::pos2(hx + dur_w - 8.0, header_rect.bottom())), "ВРЕМЯ", true, egui::Align2::RIGHT_CENTER, SortColumn::Duration, sort_col, sort_asc);
    let _ = hcy;
    ui.add_space(4.0);
    let sep_rect = ui.available_rect_before_wrap();
    ui.painter().line_segment(
        [
            egui::pos2(sep_rect.left(), sep_rect.top()),
            egui::pos2(sep_rect.right() - 12.0, sep_rect.top()),
        ],
        egui::Stroke::new(1.0, PALETTE.border_subtle),
    );
    ui.add_space(4.0);

    let row_height = 56.0;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, row_height, indices.len(), |ui, row_range| {
            for visible_row in row_range {
                let real_idx = indices[visible_row];
                let track = &tracks[real_idx];
                let is_current = track.matches_key(current_track_key);

                let (full_row_rect, resp) = ui.allocate_exact_size(
                    vec2(ui.available_width(), row_height),
                    Sense::click(),
                );
                let row_rect = Rect::from_min_max(
                    full_row_rect.min,
                    egui::pos2(full_row_rect.right() - 12.0, full_row_rect.bottom()),
                );

                if resp.hovered() {
                    ui.painter()
                        .rect_filled(row_rect, 8.0, PALETTE.bg_hover);
                } else if is_current {
                    ui.painter()
                        .rect_filled(row_rect, 8.0, with_alpha(accent, 26));
                }

                let mut x = row_rect.left() + 8.0;
                let cy = row_rect.center().y;

                // Track # or animated 3-bar equalizer when currently playing
                let num_rect = Rect::from_center_size(egui::pos2(x + idx_w * 0.5, cy), vec2(24.0, 24.0));
                if resp.hovered() {
                    draw_icon(
                        ui,
                        num_rect.shrink(4.0),
                        if is_current && is_playing {
                            Icon::Pause
                        } else {
                            Icon::Play
                        },
                        accent,
                    );
                } else if is_current && is_playing {
                    let t = ui.ctx().input(|i| i.time) as f32;
                    for b in 0..3 {
                        let phase = t * 5.2 + b as f32 * 1.6;
                        let h = 5.0 + (phase.sin() * 0.5 + 0.5) * 11.0;
                        let bx = num_rect.center().x - 6.0 + b as f32 * 4.8;
                        let br = Rect::from_min_max(
                            egui::pos2(bx, cy + 7.5 - h),
                            egui::pos2(bx + 3.0, cy + 7.5),
                        );
                        ui.painter().rect_filled(br, 1.5, accent);
                    }
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
                } else if is_current {
                    draw_icon(ui, num_rect.shrink(5.0), Icon::Play, accent);
                } else {
                    ui.painter().text(
                        egui::pos2(x + idx_w * 0.5, cy),
                        egui::Align2::CENTER_CENTER,
                        format!("{}", visible_row + 1),
                        egui::FontId::proportional(13.0),
                        PALETTE.text_muted,
                    );
                }
                x += idx_w + 6.0;

                // Rounded mini artwork thumbnail (zero widget overhead)
                let art_size = 42.0;
                let art_rect = Rect::from_center_size(egui::pos2(x + art_size * 0.5, cy), vec2(art_size, art_size));
                if let Some(cache_key) = track.cover_cache_key_cow() {
                    if let Some((tex, _)) = artwork.get(cache_key.as_ref()) {
                        egui::Image::from_texture(tex)
                            .corner_radius(egui::CornerRadius::same(6))
                            .paint_at(ui, art_rect);
                    } else {
                        placeholder_art(ui, art_rect, PALETTE.bg_elevated);
                        if artwork.should_request(cache_key.as_ref()) {
                            requested_art.push(cache_key.into_owned());
                        }
                    }
                } else {
                    placeholder_art(ui, art_rect, PALETTE.bg_elevated);
                }

                // Title (clean: omit repetitive "Spotify" label; show local codec info only)
                let text_x = x + art_size + 12.0;
                let max_title_w = (title_w - art_size - 16.0).max(60.0);
                let title_color = if is_current {
                    accent
                } else {
                    PALETTE.text_primary
                };
                let local_sub = track
                    .codec_info
                    .as_deref()
                    .filter(|c| !c.eq_ignore_ascii_case("Spotify") && !c.trim().is_empty());
                if let Some(codec) = local_sub {
                    draw_clipped_text(
                        ui,
                        egui::pos2(text_x, cy - 8.5),
                        max_title_w,
                        &track.title,
                        14.5,
                        title_color,
                    );
                    draw_clipped_text(
                        ui,
                        egui::pos2(text_x, cy + 9.5),
                        max_title_w,
                        codec,
                        11.5,
                        PALETTE.text_muted,
                    );
                } else {
                    draw_clipped_text(
                        ui,
                        egui::pos2(text_x, cy),
                        max_title_w,
                        &track.title,
                        14.5,
                        title_color,
                    );
                }
                x += title_w + 6.0;

                // Artist
                draw_clipped_text(
                    ui,
                    egui::pos2(x, cy),
                    artist_w - 6.0,
                    &track.artist,
                    13.5,
                    PALETTE.text_secondary,
                );
                x += artist_w + 6.0;

                // Album
                draw_clipped_text(
                    ui,
                    egui::pos2(x, cy),
                    album_w - 6.0,
                    &track.album,
                    13.0,
                    PALETTE.text_muted,
                );
                x += album_w + 6.0;

                // Like button
                let like_rect = Rect::from_center_size(egui::pos2(x + like_w * 0.5, cy), vec2(26.0, 26.0));
                let like_resp = ui.interact(like_rect, ui.scope_id().with(("like", real_idx)), Sense::click());
                let heart_color = if track.liked {
                    accent
                } else if like_resp.hovered() || resp.hovered() {
                    PALETTE.text_secondary
                } else {
                    Color32::TRANSPARENT
                };
                draw_icon(
                    ui,
                    like_rect.shrink(4.5),
                    Icon::Heart {
                        filled: track.liked,
                    },
                    heart_color,
                );
                if like_resp.clicked() {
                    action = Some(TrackAction::ToggleLike(track.clone()));
                }
                x += like_w + 6.0;

                // Duration
                ui.painter().text(
                    egui::pos2(x + dur_w - 8.0, cy),
                    egui::Align2::RIGHT_CENTER,
                    format_duration_ms(track.duration_ms),
                    egui::FontId::monospace(12.5),
                    PALETTE.text_muted,
                );

                // Row click plays track (index in the displayed/filtered order)
                if resp.clicked() && !like_resp.clicked() {
                    action = Some(TrackAction::PlayAt(visible_row));
                }

                // Right-click context menu
                resp.context_menu(|ui| {
                    if ui.button("Воспроизвести").clicked() {
                        action = Some(TrackAction::PlayAt(visible_row));
                        ui.close();
                    }
                    if ui.button("Добавить в очередь").clicked() {
                        action = Some(TrackAction::AddToQueue(track.clone()));
                        ui.close();
                    }
                    if ui.button("Запустить волну по треку").clicked() {
                        action = Some(TrackAction::StartWaveFrom(track.clone()));
                        ui.close();
                    }
                    let like_label = if track.liked {
                        "Убрать из любимых"
                    } else {
                        "В любимые треки"
                    };
                    if ui.button(like_label).clicked() {
                        action = Some(TrackAction::ToggleLike(track.clone()));
                        ui.close();
                    }
                });
            }
        });

    action
}

#[allow(clippy::too_many_arguments)]
fn header_cell(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    sortable: bool,
    align: egui::Align2,
    col: SortColumn,
    active_col: &mut SortColumn,
    sort_asc: &mut bool,
) {
    let text = if sortable && *active_col == col {
        if *sort_asc {
            format!("{label} ^")
        } else {
            format!("{label} v")
        }
    } else {
        label.to_string()
    };

    let resp = if sortable {
        ui.interact(rect, ui.scope_id().with(("hdr", label)), Sense::click())
    } else {
        ui.interact(rect, ui.scope_id().with(("hdr", label)), Sense::hover())
    };

    let color = if sortable && *active_col == col {
        PALETTE.text_primary
    } else if sortable && resp.hovered() {
        PALETTE.text_secondary
    } else {
        PALETTE.text_muted
    };

    let anchor = match align {
        egui::Align2::LEFT_CENTER => egui::pos2(rect.left(), rect.center().y),
        egui::Align2::RIGHT_CENTER => egui::pos2(rect.right(), rect.center().y),
        _ => rect.center(),
    };
    ui.painter().text(
        anchor,
        align,
        text,
        egui::FontId::proportional(11.0),
        color,
    );

    if sortable && resp.clicked() {
        if *active_col == col {
            *sort_asc = !*sort_asc;
        } else {
            *active_col = col;
            *sort_asc = true;
        }
    }
}

fn draw_clipped_text(
    ui: &Ui,
    left_center: egui::Pos2,
    max_w: f32,
    text: &str,
    size: f32,
    color: Color32,
) {
    let clip = Rect::from_min_max(
        egui::pos2(left_center.x, left_center.y - size),
        egui::pos2(left_center.x + max_w, left_center.y + size),
    );
    ui.painter().with_clip_rect(clip).text(
        left_center,
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(size),
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TrackSource;

    fn mk(id: &str, title: &str, artist: &str, dur: u64) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: "Album".into(),
            album_id: None,
            artist_id: None,
            duration_ms: dur,
            track_number: None,
            year: None,
            cover_url: None,
            cover_path: None,
            liked: false,
            source: TrackSource::Spotify {
                uri: format!("spotify:track:{id}"),
                id: id.into(),
            },
            codec_info: None,
        }
    }

    #[test]
    fn track_table_cache_filters_and_sorts_accurately() {
        let tracks = vec![
            mk("1", "Zebra", "Beta", 200_000),
            mk("2", "Alpha", "Gamma", 120_000),
            mk("3", "Middle", "Alpha", 300_000),
        ];
        let mut cache = TrackTableCache::default();

        // Sort by Title ascending
        let idx = cache.ensure(&tracks, 1, "", SortColumn::Title, true);
        assert_eq!(idx, &[1, 2, 0]);

        // Filter by "alpha" (matches title of #1 and artist of #2) sorted by duration desc
        let idx = cache.ensure(&tracks, 1, "alpha", SortColumn::Duration, false);
        assert_eq!(idx, &[2, 1]);
    }
}
