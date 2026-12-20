use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::Track;
use crate::spotify::api::SpotifyApiClient;

const LASTFM_API_BASE: &str = "https://ws.audioscrobbler.com/2.0/";
const MAX_RECENT_KEYS: usize = 80;
const MAX_RECENT_ARTISTS: usize = 6;
const QUICK_SKIP_THRESHOLD_MS: u64 = 25_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WaveMode {
    Familiar,
    #[default]
    Balanced,
    Discovery,
}

impl WaveMode {
    pub fn label_ru(self) -> &'static str {
        match self {
            WaveMode::Familiar => "Любимое",
            WaveMode::Balanced => "Вперемешку",
            WaveMode::Discovery => "Незнакомое",
        }
    }

    pub fn description_ru(self) -> &'static str {
        match self {
            WaveMode::Familiar => "В основном проверенные треки из твоей библиотеки",
            WaveMode::Balanced => "Гармония знакомых хитов и свежих открытий",
            WaveMode::Discovery => "Только новые треки, которых ещё нет в любимых",
        }
    }
}

/// Persistent taste profile learned locally from likes, full listens, quick skips, and dislikes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveProfile {
    pub artist_scores: HashMap<String, f32>,
    pub track_scores: HashMap<String, f32>,
    pub disliked_keys: HashSet<String>,
    pub recent_keys: VecDeque<String>,
    pub recent_artists: VecDeque<String>,
    pub total_likes: u32,
    pub total_finishes: u32,
    pub total_skips: u32,
    pub total_dislikes: u32,
}

impl WaveProfile {
    pub fn load(path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(path)
            && let Ok(p) = serde_json::from_str::<WaveProfile>(&raw) {
                return p;
            }
        Self::default()
    }

    pub fn save(&self, path: &Path) {
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = crate::config::write_atomic(path, raw.as_bytes());
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn record_play(&mut self, track: &Track) {
        let key = track.key();
        self.recent_keys.retain(|k| k != &key);
        self.recent_keys.push_back(key);
        while self.recent_keys.len() > MAX_RECENT_KEYS {
            self.recent_keys.pop_front();
        }
        if let Some(primary) = primary_artist(&track.artist) {
            self.recent_artists.retain(|a| a != &primary);
            self.recent_artists.push_back(primary);
            while self.recent_artists.len() > MAX_RECENT_ARTISTS {
                self.recent_artists.pop_front();
            }
        }
    }

    pub fn record_like(&mut self, track: &Track, liked: bool) {
        let key = track.key();
        let delta_t = if liked { 2.5 } else { -1.0 };
        let delta_a = if liked { 1.5 } else { -0.5 };
        if liked {
            self.disliked_keys.remove(&key);
            self.total_likes = self.total_likes.saturating_add(1);
        }
        bump_score(&mut self.track_scores, key, delta_t);
        for artist in split_artists(&track.artist) {
            bump_score(&mut self.artist_scores, artist, delta_a);
        }
    }

    pub fn record_finish(&mut self, track: &Track) {
        self.total_finishes = self.total_finishes.saturating_add(1);
        bump_score(&mut self.track_scores, track.key(), 1.5);
        for artist in split_artists(&track.artist) {
            bump_score(&mut self.artist_scores, artist, 0.8);
        }
    }

    pub fn record_skip(&mut self, track: &Track, position_ms: u64) {
        if position_ms < QUICK_SKIP_THRESHOLD_MS {
            self.total_skips = self.total_skips.saturating_add(1);
            bump_score(&mut self.track_scores, track.key(), -1.2);
            if let Some(primary) = primary_artist(&track.artist) {
                bump_score(&mut self.artist_scores, primary, -0.5);
            }
        }
    }

    pub fn record_dislike(&mut self, track: &Track) {
        let key = track.key();
        self.disliked_keys.insert(key.clone());
        self.total_dislikes = self.total_dislikes.saturating_add(1);
        bump_score(&mut self.track_scores, key, -5.0);
        if let Some(primary) = primary_artist(&track.artist) {
            bump_score(&mut self.artist_scores, primary, -2.0);
        }
    }

    pub fn score_track(&self, track: &Track, known_keys: &HashSet<String>, mode: WaveMode) -> f32 {
        let key = track.key();
        if self.disliked_keys.contains(&key) {
            return -1000.0;
        }
        let mut score = self.track_scores.get(&key).copied().unwrap_or(0.0);
        for artist in split_artists(&track.artist) {
            score += self.artist_scores.get(&artist).copied().unwrap_or(0.0) * 0.7;
        }
        if track.liked {
            score += match mode {
                WaveMode::Familiar => 3.5,
                WaveMode::Balanced => 1.0,
                WaveMode::Discovery => -5.0,
            };
        } else if !known_keys.contains(&key) {
            score += match mode {
                WaveMode::Familiar => -1.5,
                WaveMode::Balanced => 1.5,
                WaveMode::Discovery => 4.0,
            };
        }
        if self.recent_keys.contains(&key) {
            score -= 8.0;
        }
        if let Some(primary) = primary_artist(&track.artist)
            && let Some(pos) = self.recent_artists.iter().rposition(|a| a == &primary) {
                let recency = self.recent_artists.len() - pos;
                score -= 2.5 / recency as f32;
            }
        score
    }

    pub fn pick_seed_artists(
        &self,
        liked: &[Track],
        recent: &[Track],
        seed_track: Option<&Track>,
        max_count: usize,
    ) -> Vec<String> {
        let mut weights: HashMap<String, f32> = HashMap::new();
        if let Some(st) = seed_track {
            for a in split_artists(&st.artist) {
                *weights.entry(a).or_insert(0.0) += 12.0;
            }
        }
        for t in recent.iter().take(20) {
            for a in split_artists(&t.artist) {
                *weights.entry(a).or_insert(0.0) += 2.2;
            }
        }
        for t in liked.iter().take(60) {
            for a in split_artists(&t.artist) {
                *weights.entry(a).or_insert(0.0) += 1.4;
            }
        }
        for (artist, sc) in &self.artist_scores {
            if *sc > 0.0 {
                *weights.entry(artist.clone()).or_insert(0.0) += *sc * 0.8;
            }
        }

        let mut ranked: Vec<(String, f32)> = weights
            .into_iter()
            .filter(|(name, _)| !name.is_empty() && name != "unknown artist")
            .collect();
        let seed = jitter_seed();
        ranked.sort_by(|(na, wa), (nb, wb)| {
            let ja = pseudo_jitter(na, seed) * 3.0;
            let jb = pseudo_jitter(nb, seed) * 3.0;
            (wb + jb)
                .partial_cmp(&(wa + ja))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked
            .into_iter()
            .take(max_count)
            .map(|(name, _)| name)
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct WaveBatch {
    pub tracks: Vec<Track>,
    pub source_label: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn fetch_wave_batch(
    api: Option<SpotifyApiClient>,
    http: Client,
    lastfm_key: Option<String>,
    mode: WaveMode,
    seed_track: Option<Track>,
    liked_tracks: Vec<Track>,
    recent_tracks: Vec<Track>,
    local_tracks: Vec<Track>,
    profile: WaveProfile,
    exclude_keys: HashSet<String>,
    target_count: usize,
) -> WaveBatch {
    let mut known_keys: HashSet<String> = liked_tracks.iter().map(|t| t.key()).collect();
    for t in &recent_tracks {
        known_keys.insert(t.key());
    }

    let mut candidates: Vec<Track> = Vec::new();
    let mut used_lastfm = false;

    let seed_artists = profile.pick_seed_artists(
        &liked_tracks,
        &recent_tracks,
        seed_track.as_ref(),
        4,
    );

    if let Some(api_client) = api {
        // 1. Try Last.fm similarity graph when API key is configured.
        if let Some(lfm_key) = lastfm_key.filter(|k| !k.trim().is_empty()) {
            let lfm_queries = fetch_lastfm_queries(
                &http,
                lfm_key.trim(),
                seed_track.as_ref(),
                &seed_artists,
                &liked_tracks,
            )
            .await;
            if !lfm_queries.is_empty() {
                used_lastfm = true;
                let futs = lfm_queries.into_iter().take(6).map(|q| {
                    let api = api_client.clone();
                    async move { api.search(&q).await }
                });
                for res in futures_util::future::join_all(futs).await.into_iter().flatten() {
                    candidates.extend(res.tracks.into_iter().take(4));
                }
            }
        }

        // 2. Smart Spotify Search fallback (works with zero extra keys, honors limit=10).
        if candidates.len() < target_count * 2 {
            let mut search_queries: Vec<String> = Vec::new();
            for a in seed_artists.iter().take(3) {
                search_queries.push(a.clone());
            }
            if let Some(st) = seed_track.as_ref()
                && let Some(p) = primary_artist(&st.artist)
                && !search_queries.contains(&p)
            {
                search_queries.insert(0, p);
            }
            let futs = search_queries.into_iter().take(3).map(|q| {
                let api = api_client.clone();
                async move { api.search(&q).await }
            });
            for res in futures_util::future::join_all(futs).await.into_iter().flatten() {
                candidates.extend(res.tracks);
            }
        }
    }

    // 3. Include familiar tracks from the user's own library depending on WaveMode.
    match mode {
        WaveMode::Familiar => {
            candidates.extend(liked_tracks);
            candidates.extend(recent_tracks);
            candidates.extend(local_tracks);
        }
        WaveMode::Balanced => {
            candidates.extend(liked_tracks.into_iter().take(40));
            candidates.extend(local_tracks.into_iter().take(20));
        }
        WaveMode::Discovery => {
            // Only fall back to local/liked if search returned nothing.
            if candidates.is_empty() {
                candidates.extend(liked_tracks);
                candidates.extend(local_tracks);
            }
        }
    }

    // Deduplicate, filter disliked / excluded / already-queued, and filter out known tracks in Discovery mode.
    let mut seen: HashSet<String> = HashSet::new();
    let mut filtered: Vec<Track> = Vec::new();
    for t in candidates {
        let key = t.key();
        if !seen.insert(key.clone()) {
            continue;
        }
        if profile.disliked_keys.contains(&key) || exclude_keys.contains(&key) {
            continue;
        }
        if mode == WaveMode::Discovery && known_keys.contains(&key) && filtered.len() >= 2 {
            continue;
        }
        filtered.push(t);
    }

    // Precompute scores once (avoids O(N log N) string/vec allocations during sort).
    let seed = jitter_seed();
    let mut scored: Vec<(f32, Track)> = filtered
        .into_iter()
        .map(|t| {
            let s = profile.score_track(&t, &known_keys, mode) + pseudo_jitter(&t.key(), seed) * 2.2;
            (s, t)
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let filtered: Vec<Track> = scored.into_iter().map(|(_, t)| t).collect();

    // Avoid placing the same primary artist back-to-back.
    let mut picked: Vec<Track> = Vec::with_capacity(target_count);
    let mut deferred: Vec<Track> = Vec::new();
    let mut last_artist = profile.recent_artists.back().cloned();

    for t in filtered {
        if picked.len() >= target_count {
            break;
        }
        let artist = primary_artist(&t.artist);
        if artist.is_some() && artist == last_artist {
            deferred.push(t);
            continue;
        }
        last_artist = artist;
        picked.push(t);
    }
    for t in deferred {
        if picked.len() >= target_count {
            break;
        }
        picked.push(t);
    }

    let source_label = if used_lastfm {
        "Last.fm + Spotify".to_string()
    } else if picked.iter().any(|t| matches!(t.source, crate::models::TrackSource::Spotify { .. })) {
        "Умный микс · Spotify".to_string()
    } else {
        "Локальная волна".to_string()
    };

    WaveBatch {
        tracks: picked,
        source_label,
    }
}

async fn fetch_lastfm_queries(
    http: &Client,
    api_key: &str,
    seed_track: Option<&Track>,
    seed_artists: &[String],
    liked_tracks: &[Track],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // Try track.getSimilar on the seed track or a recent liked track.
    let anchor_track = seed_track.or_else(|| {
        if liked_tracks.is_empty() {
            None
        } else {
            let idx = (jitter_seed() as usize) % liked_tracks.len().min(30);
            liked_tracks.get(idx)
        }
    });

    if let Some(t) = anchor_track
        && let Some(artist) = primary_artist(&t.artist) {
            let url = format!(
                "{LASTFM_API_BASE}?method=track.getSimilar&artist={}&track={}&api_key={}&format=json&limit=14",
                enc(&artist),
                enc(&t.title),
                enc(api_key)
            );
            if let Ok(resp) = http.get(&url).send().await
                && let Ok(v) = resp.json::<Value>().await
                    && let Some(list) = v["similartracks"]["track"].as_array() {
                        for item in list {
                            let name = item["name"].as_str().unwrap_or_default().trim();
                            let art = item["artist"]["name"].as_str().unwrap_or_default().trim();
                            if !name.is_empty() && !art.is_empty() {
                                let q = format!("{art} {name}");
                                if seen.insert(q.to_lowercase()) {
                                    out.push(q);
                                }
                            }
                        }
                    }
        }

    // Supplement with artist.getSimilar for the top seed artist.
    if out.len() < 6
        && let Some(artist) = seed_artists.first() {
            let url = format!(
                "{LASTFM_API_BASE}?method=artist.getSimilar&artist={}&api_key={}&format=json&limit=10",
                enc(artist),
                enc(api_key)
            );
            if let Ok(resp) = http.get(&url).send().await
                && let Ok(v) = resp.json::<Value>().await
                    && let Some(list) = v["similarartists"]["artist"].as_array() {
                        for item in list {
                            let art = item["name"].as_str().unwrap_or_default().trim();
                            if !art.is_empty() && seen.insert(art.to_lowercase()) {
                                out.push(art.to_string());
                            }
                        }
                    }
        }

    // Shuffle slightly using jitter_seed so repeated waves pick fresh tracks.
    let seed = jitter_seed();
    out.sort_by(|a, b| {
        pseudo_jitter(b, seed)
            .partial_cmp(&pseudo_jitter(a, seed))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn bump_score(map: &mut HashMap<String, f32>, key: String, delta: f32) {
    let entry = map.entry(key).or_insert(0.0);
    *entry = (*entry + delta).clamp(-10.0, 20.0);
}

pub fn split_artists(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = raw.to_lowercase();
    for part in lower
        .replace(" feat. ", ",")
        .replace(" ft. ", ",")
        .replace(" & ", ",")
        .split(',')
    {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|s| s == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub fn primary_artist(raw: &str) -> Option<String> {
    split_artists(raw).into_iter().next()
}

fn jitter_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(42)
}

fn pseudo_jitter(text: &str, seed: u64) -> f32 {
    let mut hash: u64 = seed ^ 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ((hash >> 40) as f32) / ((1u32 << 24) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::TrackSource;

    fn sample_track(id: &str, title: &str, artist: &str, liked: bool) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: "Album".to_string(),
            album_id: None,
            artist_id: None,
            duration_ms: 180_000,
            track_number: None,
            year: None,
            cover_url: None,
            cover_path: None,
            liked,
            source: TrackSource::Spotify {
                uri: format!("spotify:track:{id}"),
                id: id.to_string(),
            },
            codec_info: None,
        }
    }

    #[test]
    fn splits_featured_artists_cleanly() {
        assert_eq!(
            split_artists("Yeat feat. Lil Uzi Vert, Travis Scott"),
            vec!["yeat", "lil uzi vert", "travis scott"]
        );
    }

    #[test]
    fn profile_learns_from_likes_skips_and_dislikes() {
        let mut p = WaveProfile::default();
        let t = sample_track("1", "Song A", "Yeat", false);
        let known = HashSet::new();

        p.record_like(&t, true);
        let after_like = p.score_track(&t, &known, WaveMode::Balanced);
        assert!(after_like > 3.0);

        p.record_skip(&t, 10_000);
        assert_eq!(p.total_skips, 1);
        assert!(p.score_track(&t, &known, WaveMode::Balanced) < after_like);

        p.record_dislike(&t);
        assert!(p.score_track(&t, &known, WaveMode::Balanced) < -500.0);
    }
}
