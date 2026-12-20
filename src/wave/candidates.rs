use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::models::{Track, TrackSource};
use crate::spotify::api::SpotifyApiClient;
use crate::wave::embedding::{
    TimeOfDay, TrackFeatures, WaveActivity, WaveContext, WaveGenre, WaveLanguage, WaveMood,
    primary_artist, split_artists,
};
use crate::wave::profile::{
    BANDIT_DIM, NoveltyBucket, WaveMode, WaveProfile, jitter_seed, now_unix, pseudo_jitter,
};
use crate::wave::rerank::{diversify_and_order, score_candidates};

const LASTFM_API_BASE: &str = "https://ws.audioscrobbler.com/2.0/";
const DEEZER_API_BASE: &str = "https://api.deezer.com";
const RECCOBEATS_API_BASE: &str = "https://api.reccobeats.com/v1";
const MAX_CACHED_FEATURES: usize = 2500;

/// Metadata attached to each recommended track for UI explanation & online bandit feedback.
#[derive(Debug, Clone)]
pub struct WaveTrackMeta {
    pub bucket: NoveltyBucket,
    pub bandit_x: [f32; BANDIT_DIM],
    pub reason_ru: String,
    pub features: Option<TrackFeatures>,
}

#[derive(Debug, Clone)]
pub struct WaveBatch {
    pub tracks: Vec<Track>,
    pub meta_by_key: HashMap<String, WaveTrackMeta>,
    pub source_label: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FeatureCacheDisk {
    entries: HashMap<String, TrackFeatures>,
}

pub fn load_feature_cache(path: &Path) -> HashMap<String, TrackFeatures> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str::<FeatureCacheDisk>(&raw)
        .map(|d| d.entries)
        .unwrap_or_default()
}

pub fn save_feature_cache(path: &Path, map: &HashMap<String, TrackFeatures>) {
    let mut entries = map.clone();
    if entries.len() > MAX_CACHED_FEATURES {
        let mut keys_by_age: Vec<(String, i64)> = entries
            .iter()
            .map(|(k, v)| (k.clone(), v.updated_at_unix))
            .collect();
        keys_by_age.sort_by_key(|(_, ts)| *ts);
        let drop_n = entries.len() - MAX_CACHED_FEATURES;
        for (k, _) in keys_by_age.into_iter().take(drop_n) {
            entries.remove(&k);
        }
    }
    let disk = FeatureCacheDisk { entries };
    if let Ok(raw) = serde_json::to_string(&disk) {
        let _ = crate::config::write_atomic(path, raw.as_bytes());
    }
}

/// Full hybrid recommendation pipeline:
/// 1. Multi-source parallel candidate retrieval (Last.fm + Deezer Artist Radio + Context Spotify Search + Library)
/// 2. Opportunistic batch audio-feature enrichment via ReccoBeats (zero API key, disk-cached)
/// 3. Dual-Horizon + LinUCB + Thompson Sampling + Context Anchor scoring
/// 4. Fast Greedy MAP DPP + MMR diversity reranking & smooth transition ordering
/// 5. Background cover-art prefetching for instant UI presentation
#[allow(clippy::too_many_arguments)]
pub async fn fetch_wave_batch(
    api: Option<SpotifyApiClient>,
    http: Client,
    lastfm_key: Option<String>,
    mode: WaveMode,
    context: WaveContext,
    seed_track: Option<Track>,
    liked_tracks: Vec<Track>,
    recent_tracks: Vec<Track>,
    local_tracks: Vec<Track>,
    mut profile: WaveProfile,
    exclude_keys: HashSet<String>,
    feature_cache_path: PathBuf,
    covers_dir: PathBuf,
    target_count: usize,
) -> WaveBatch {
    let tod = TimeOfDay::current();
    let cache_path_load = feature_cache_path.clone();
    let mut features_map = tokio::task::spawn_blocking(move || load_feature_cache(&cache_path_load))
        .await
        .unwrap_or_default();

    // Bootstrap cold-start taste centroids from the user's library if needed.
    profile.bootstrap_from_library(&liked_tracks, &recent_tracks, &features_map);

    let mut known_keys: HashSet<String> = liked_tracks.iter().map(|t| t.key()).collect();
    let mut known_artists: HashSet<String> = HashSet::new();
    for t in liked_tracks.iter().chain(recent_tracks.iter()).chain(local_tracks.iter()) {
        known_keys.insert(t.key());
        for a in split_artists(&t.artist) {
            known_artists.insert(a);
        }
    }

    let seed_artists = profile.pick_seed_artists(
        &liked_tracks,
        &recent_tracks,
        seed_track.as_ref(),
        5,
    );

    let mut candidates: Vec<Track> = Vec::new();
    let mut used_lastfm = false;
    let mut used_deezer = false;
    let mut used_reccobeats = false;

    if let Some(api_client) = api {
        // Run Last.fm similarity + Deezer Artist Radio (zero-key!) in parallel.
        let lfm_fut = async {
            if let Some(ref key) = lastfm_key
                && !key.trim().is_empty()
            {
                fetch_lastfm_queries(
                    &http,
                    key.trim(),
                    seed_track.as_ref(),
                    &seed_artists,
                    &liked_tracks,
                )
                .await
            } else {
                Vec::new()
            }
        };

        let deezer_seed = seed_track
            .as_ref()
            .and_then(|t| primary_artist(&t.artist))
            .or_else(|| seed_artists.first().cloned());
        let deezer_fut = async {
            if let Some(ref artist) = deezer_seed {
                fetch_deezer_radio_queries(&http, artist).await
            } else {
                Vec::new()
            }
        };

        let (lfm_queries, deezer_queries) = tokio::join!(lfm_fut, deezer_fut);

        // Combine unique external similarity queries + contextual Spotify search queries.
        let mut search_queries: Vec<String> = Vec::new();
        let mut q_seen: HashSet<String> = HashSet::new();

        if !lfm_queries.is_empty() {
            used_lastfm = true;
            for q in lfm_queries.into_iter().take(4) {
                if q_seen.insert(q.to_lowercase()) {
                    search_queries.push(q);
                }
            }
        }
        if !deezer_queries.is_empty() {
            used_deezer = true;
            for q in deezer_queries.into_iter().take(4) {
                if q_seen.insert(q.to_lowercase()) {
                    search_queries.push(q);
                }
            }
        }

        // Contextual search queries tailored to Mood / Activity / Genre / Language.
        for cq in build_context_queries(context, &seed_artists, seed_track.as_ref()) {
            if q_seen.insert(cq.to_lowercase()) {
                search_queries.push(cq);
            }
        }

        // Fallback artist seed queries so we always have a rich candidate pool.
        for a in seed_artists.iter().take(3) {
            if search_queries.len() >= 8 {
                break;
            }
            if q_seen.insert(a.to_lowercase()) {
                search_queries.push(a.clone());
            }
        }

        let futs = search_queries.into_iter().take(8).map(|q| {
            let api = api_client.clone();
            async move { api.search(&q).await }
        });
        for res in futures_util::future::join_all(futs).await.into_iter().flatten() {
            candidates.extend(res.tracks);
        }
    }

    // Mix in user's own library & local music according to WaveMode.
    match mode {
        WaveMode::Familiar => {
            candidates.extend(liked_tracks);
            candidates.extend(recent_tracks);
            candidates.extend(local_tracks);
        }
        WaveMode::Balanced => {
            candidates.extend(liked_tracks.into_iter().take(50));
            candidates.extend(recent_tracks.into_iter().take(20));
            candidates.extend(local_tracks.into_iter().take(25));
        }
        WaveMode::Discovery => {
            // Still include a few library/local items only if external pool is small.
            if candidates.len() < target_count * 2 {
                candidates.extend(liked_tracks.into_iter().take(25));
                candidates.extend(local_tracks.into_iter().take(25));
            }
        }
    }

    // Opportunistic batch audio-feature enrichment via ReccoBeats (zero-key, 3s timeout).
    let uncached_spotify: Vec<(String, String)> = candidates
        .iter()
        .filter_map(|t| {
            let TrackSource::Spotify { id, .. } = &t.source else {
                return None;
            };
            let key = t.key();
            if features_map.contains_key(&key) {
                None
            } else {
                Some((id.clone(), key))
            }
        })
        .take(36)
        .collect();

    if !uncached_spotify.is_empty() {
        let fetched = fetch_reccobeats_audio_features(&http, &uncached_spotify).await;
        if !fetched.is_empty() {
            used_reccobeats = true;
            for (k, feat) in fetched {
                features_map.insert(k, feat);
            }
            let to_save = features_map.clone();
            let path_save = feature_cache_path.clone();
            tokio::task::spawn_blocking(move || save_feature_cache(&path_save, &to_save));
        }
    }

    // Score with Dual-Horizon + Shared LinUCB + Thompson Sampling + Context + LogQ Debiasing.
    let scored = score_candidates(
        candidates,
        &features_map,
        &profile,
        &known_keys,
        &known_artists,
        &exclude_keys,
        mode,
        context,
        tod,
    );

    // Rerank with Fast Greedy MAP DPP + MMR + Smooth Tempo/Energy Transitions.
    let recent_art_vec: Vec<String> = profile.recent_artists.iter().cloned().collect();
    let final_candidates = diversify_and_order(scored, target_count, &recent_art_vec, mode);

    // Prefetch cover art for the first 4 upcoming tracks into disk cache so UI displays them instantly.
    let prefetch_urls: Vec<String> = final_candidates
        .iter()
        .take(4)
        .filter_map(|c| c.track.cover_url.clone())
        .collect();
    if !prefetch_urls.is_empty() {
        let pf_http = http.clone();
        let pf_dir = covers_dir.clone();
        tokio::spawn(async move {
            let futs = prefetch_urls.into_iter().map(|url| {
                let c = pf_http.clone();
                let d = pf_dir.clone();
                async move {
                    let path = crate::cache::disk_cache_path(&d, &url);
                    if !path.exists()
                        && let Ok(resp) = c.get(&url).timeout(Duration::from_secs(5)).send().await
                        && resp.status().is_success()
                        && let Ok(bytes) = resp.bytes().await
                    {
                        let _ = tokio::fs::write(&path, &bytes).await;
                    }
                }
            });
            let _ = futures_util::future::join_all(futs).await;
        });
    }

    let mut tracks = Vec::with_capacity(final_candidates.len());
    let mut meta_by_key = HashMap::with_capacity(final_candidates.len());
    for cand in final_candidates {
        let key = cand.track.key();
        meta_by_key.insert(
            key,
            WaveTrackMeta {
                bucket: cand.bucket,
                bandit_x: cand.bandit_x,
                reason_ru: cand.reason_ru,
                features: cand.features,
            },
        );
        tracks.push(cand.track);
    }

    let mut sources = Vec::new();
    if used_reccobeats {
        sources.push("Audio-AI");
    }
    if used_lastfm {
        sources.push("Last.fm");
    }
    if used_deezer {
        sources.push("Deezer Graph");
    }
    let has_spotify = tracks
        .iter()
        .any(|t| matches!(t.source, TrackSource::Spotify { .. }));
    if has_spotify {
        sources.push("Spotify");
    } else {
        sources.push("Локальная медиатека");
    }
    let source_label = format!("Wave v2 · {}", sources.join(" + "));

    WaveBatch {
        tracks,
        meta_by_key,
        source_label,
    }
}

fn build_context_queries(
    ctx: WaveContext,
    seed_artists: &[String],
    seed_track: Option<&Track>,
) -> Vec<String> {
    let mut queries = Vec::new();
    let primary_seed = seed_track
        .and_then(|t| primary_artist(&t.artist))
        .or_else(|| seed_artists.first().cloned());

    let mut parts: Vec<&str> = Vec::new();
    if let Some(kw) = ctx.genre.tag_tokens().first() {
        parts.push(kw);
    }
    if let Some(kw) = ctx.mood.search_keywords().first() {
        parts.push(kw);
    }
    if let Some(kw) = ctx.activity.search_keywords().first() {
        parts.push(kw);
    }
    match ctx.language {
        WaveLanguage::Russian => parts.push("russian"),
        WaveLanguage::Instrumental => parts.push("instrumental"),
        _ => {}
    }

    if !parts.is_empty() {
        queries.push(parts.join(" "));
        if let Some(ref art) = primary_seed {
            queries.push(format!("{art} {}", parts[0]));
        }
    }

    // Extra Russian-native query when Russian language is explicitly selected.
    if ctx.language == WaveLanguage::Russian {
        let ru_genre = match ctx.genre {
            WaveGenre::HipHop => "русский рэп",
            WaveGenre::Rock => "русский рок",
            WaveGenre::Pop => "русская поп музыка",
            WaveGenre::Electronic => "русская электроника",
            WaveGenre::Indie => "русский инди",
            _ => match ctx.mood {
                WaveMood::Chill => "русский чилл",
                WaveMood::Melancholic => "грустные русские песни",
                WaveMood::Energetic => "энергичная русская музыка",
                _ => match ctx.activity {
                    WaveActivity::Workout => "русская музыка для тренировок",
                    _ => "русские хиты",
                },
            },
        };
        queries.push(ru_genre.to_string());
    }

    queries
}

/// Fetches Spotify-compatible audio features from ReccoBeats public API (no API key required).
async fn fetch_reccobeats_audio_features(
    http: &Client,
    id_key_pairs: &[(String, String)],
) -> Vec<(String, TrackFeatures)> {
    let mut out = Vec::new();
    if id_key_pairs.is_empty() {
        return out;
    }
    let id_to_key: HashMap<&str, &str> = id_key_pairs
        .iter()
        .map(|(id, k)| (id.as_str(), k.as_str()))
        .collect();
    let ids_param: String = id_key_pairs
        .iter()
        .map(|(id, _)| id.as_str())
        .collect::<Vec<_>>()
        .join(",");

    let url = format!("{RECCOBEATS_API_BASE}/audio-features?ids={ids_param}");
    let Ok(resp) = http
        .get(&url)
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(3))
        .send()
        .await
    else {
        return out;
    };
    if !resp.status().is_success() {
        return out;
    }
    let Ok(v) = resp.json::<Value>().await else {
        return out;
    };
    let items = v["content"]
        .as_array()
        .or_else(|| v.as_array());
    let Some(list) = items else {
        return out;
    };

    let now = now_unix();
    for item in list {
        // ReccoBeats returns `href` containing the Spotify ID or `id`.
        let spotify_id = item["href"]
            .as_str()
            .and_then(|h| h.rsplit('/').next())
            .or_else(|| item["id"].as_str());
        let Some(sid) = spotify_id else {
            continue;
        };
        let Some(&track_key) = id_to_key.get(sid) else {
            continue;
        };
        let feat = TrackFeatures {
            tempo: item["tempo"].as_f64().map(|x| x as f32),
            energy: item["energy"].as_f64().map(|x| x as f32),
            valence: item["valence"].as_f64().map(|x| x as f32),
            danceability: item["danceability"].as_f64().map(|x| x as f32),
            acousticness: item["acousticness"].as_f64().map(|x| x as f32),
            instrumentalness: item["instrumentalness"].as_f64().map(|x| x as f32),
            speechiness: item["speechiness"].as_f64().map(|x| x as f32),
            loudness_db: item["loudness"].as_f64().map(|x| x as f32),
            tags: Vec::new(),
            similar_artists: Vec::new(),
            popularity_hint: None,
            updated_at_unix: now,
        };
        out.push((track_key.to_string(), feat));
    }
    out
}

/// Fetches similar tracks from Deezer's free public Artist Radio API (zero API key required).
async fn fetch_deezer_radio_queries(http: &Client, artist_name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let search_url = format!(
        "{DEEZER_API_BASE}/search/artist?q={}&limit=1",
        enc(artist_name)
    );
    let Ok(resp) = http
        .get(&search_url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    else {
        return out;
    };
    let Ok(v) = resp.json::<Value>().await else {
        return out;
    };
    let Some(artist_id) = v["data"][0]["id"].as_u64() else {
        return out;
    };

    let radio_url = format!("{DEEZER_API_BASE}/artist/{artist_id}/radio?limit=15");
    let Ok(resp) = http
        .get(&radio_url)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    else {
        return out;
    };
    let Ok(rv) = resp.json::<Value>().await else {
        return out;
    };
    let Some(list) = rv["data"].as_array() else {
        return out;
    };

    let mut seen = HashSet::new();
    for item in list {
        let title = item["title"].as_str().unwrap_or_default().trim();
        let art = item["artist"]["name"].as_str().unwrap_or_default().trim();
        if !title.is_empty() && !art.is_empty() {
            let q = format!("{art} {title}");
            if seen.insert(q.to_lowercase()) {
                out.push(q);
            }
        }
    }

    let seed = jitter_seed();
    out.sort_by(|a, b| {
        pseudo_jitter(b, seed)
            .partial_cmp(&pseudo_jitter(a, seed))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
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

    let anchor_track = seed_track.or_else(|| {
        if liked_tracks.is_empty() {
            None
        } else {
            let idx = (jitter_seed() as usize) % liked_tracks.len().min(30);
            liked_tracks.get(idx)
        }
    });

    if let Some(t) = anchor_track
        && let Some(artist) = primary_artist(&t.artist)
    {
        let url = format!(
            "{LASTFM_API_BASE}?method=track.getSimilar&artist={}&track={}&api_key={}&format=json&limit=14",
            enc(&artist),
            enc(&t.title),
            enc(api_key)
        );
        if let Ok(resp) = http.get(&url).timeout(Duration::from_secs(4)).send().await
            && let Ok(v) = resp.json::<Value>().await
            && let Some(list) = v["similartracks"]["track"].as_array()
        {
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

    if out.len() < 6
        && let Some(artist) = seed_artists.first()
    {
        let url = format!(
            "{LASTFM_API_BASE}?method=artist.getSimilar&artist={}&api_key={}&format=json&limit=10",
            enc(artist),
            enc(api_key)
        );
        if let Ok(resp) = http.get(&url).timeout(Duration::from_secs(4)).send().await
            && let Ok(v) = resp.json::<Value>().await
            && let Some(list) = v["similarartists"]["artist"].as_array()
        {
            for item in list {
                let art = item["name"].as_str().unwrap_or_default().trim();
                if !art.is_empty() && seen.insert(art.to_lowercase()) {
                    out.push(art.to_string());
                }
            }
        }
    }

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
