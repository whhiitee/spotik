use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::models::{Track, TrackSource};
use crate::spotify::api::SpotifyApiClient;
use crate::wave::embedding::{
    TimeOfDay, TrackFeatures, WaveActivity, WaveContext, WaveGenre, WaveLanguage, WaveMood,
    canonical_title, compute_track_embedding, dot_embed, is_junk_variant, l2_norm, primary_artist,
    split_artists,
};
use crate::wave::profile::{
    BANDIT_DIM, NoveltyBucket, WaveMode, WaveProfile, jitter_seed, now_unix, pseudo_jitter,
};
use crate::wave::rerank::{LikedAnchor, diversify_and_order, score_candidates};

const LASTFM_API_BASE: &str = "https://ws.audioscrobbler.com/2.0/";
const DEEZER_API_BASE: &str = "https://api.deezer.com";
const RECCOBEATS_API_BASE: &str = "https://api.reccobeats.com/v1";
const MAX_CACHED_FEATURES: usize = 3000;
const NEGATIVE_AUDIO_TTL_SECS: i64 = 7 * 24 * 3600;
const DEEZER_ARTIST_TTL_SECS: i64 = 7 * 24 * 3600;
const GRAPH_CACHE_TTL_SECS: i64 = 24 * 3600;
const CIRCUIT_OPEN_SECS: i64 = 180;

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
    pub used_seed_ids: Vec<String>,
    pub source_label: String,
}

/// Lightweight lock-free per-provider circuit breaker (trips for 3 min after 2 consecutive failures).
struct CircuitBreaker {
    failures: AtomicU32,
    open_until_unix: AtomicI64,
}

impl CircuitBreaker {
    const fn new() -> Self {
        Self {
            failures: AtomicU32::new(0),
            open_until_unix: AtomicI64::new(0),
        }
    }

    fn is_open(&self) -> bool {
        now_unix() < self.open_until_unix.load(Ordering::Relaxed)
    }

    fn record_success(&self) {
        self.failures.store(0, Ordering::Relaxed);
        self.open_until_unix.store(0, Ordering::Relaxed);
    }

    fn record_failure(&self) {
        let f = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
        if f >= 2 {
            self.open_until_unix
                .store(now_unix() + CIRCUIT_OPEN_SECS, Ordering::Relaxed);
            self.failures.store(0, Ordering::Relaxed);
        }
    }
}

static CB_RECCOBEATS: CircuitBreaker = CircuitBreaker::new();
static CB_DEEZER: CircuitBreaker = CircuitBreaker::new();
static CB_LASTFM: CircuitBreaker = CircuitBreaker::new();

type TrackPair = (String, String);
type DeezerGraphEntry = (Vec<TrackPair>, Vec<String>, i64);
type LastfmGraphEntry = (Vec<TrackPair>, i64);

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct WaveDiskCache {
    entries: HashMap<String, TrackFeatures>,
    deezer_artist_ids: HashMap<String, (u64, i64)>,
    /// artist_id -> (radio (artist, title) pairs, related artist names, updated_at_unix)
    deezer_graphs: HashMap<u64, DeezerGraphEntry>,
    /// anchor_key -> ((artist, title) pairs, updated_at_unix)
    lastfm_graphs: HashMap<String, LastfmGraphEntry>,
}

static MEM_CACHE: OnceLock<Mutex<Option<WaveDiskCache>>> = OnceLock::new();

fn load_wave_cache(path: &Path) -> WaveDiskCache {
    let lock = MEM_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        if let Some(ref cached) = *guard {
            return cached.clone();
        }
        let loaded = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<WaveDiskCache>(&raw).ok())
            .unwrap_or_default();
        *guard = Some(loaded.clone());
        return loaded;
    }
    WaveDiskCache::default()
}

fn save_wave_cache(path: &Path, mut cache: WaveDiskCache) {
    if cache.entries.len() > MAX_CACHED_FEATURES {
        let mut keys_by_age: Vec<(String, i64)> = cache
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.updated_at_unix))
            .collect();
        keys_by_age.sort_by_key(|(_, ts)| *ts);
        let drop_n = cache.entries.len() - MAX_CACHED_FEATURES;
        for (k, _) in keys_by_age.into_iter().take(drop_n) {
            cache.entries.remove(&k);
        }
    }
    if cache.deezer_graphs.len() > 300 {
        let now = now_unix();
        cache
            .deezer_graphs
            .retain(|_, (_, _, ts)| now.saturating_sub(*ts) < GRAPH_CACHE_TTL_SECS);
    }
    if cache.lastfm_graphs.len() > 300 {
        let now = now_unix();
        cache
            .lastfm_graphs
            .retain(|_, (_, ts)| now.saturating_sub(*ts) < GRAPH_CACHE_TTL_SECS);
    }

    let lock = MEM_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(cache.clone());
    }

    if let Ok(raw) = serde_json::to_string(&cache) {
        let _ = crate::config::write_atomic(path, raw.as_bytes());
    }
}

/// Full hybrid recommendation pipeline v0.14.0:
/// 1. Intelligent session-, cluster-, and context-aware seed selection from the full liked library
/// 2. Parallel multi-source retrieval (ReccoBeats Neural Recs + Deezer Related/Radio + Last.fm + Context)
///    with in-memory/disk TTL caches & per-provider circuit breakers
/// 3. Strict exact-track resolution (`type=track`, token-overlap verification, junk/karaoke filtering)
/// 4. Deduplicated audio-feature enrichment with 7-day negative caching
/// 5. Prior-Leaking Ridge LinUCB + Target-Aware Sequential Attention + Liked-NN + Transition Graph scoring
/// 6. Mathematically PSD Fast Greedy MAP DPP + smooth transition ordering + async cover prefetch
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
    let now = now_unix();
    let cache_path_load = feature_cache_path.clone();
    let mut disk_cache = tokio::task::spawn_blocking(move || load_wave_cache(&cache_path_load))
        .await
        .unwrap_or_default();

    // Refresh long-term spherical k-means centroids from library when empty or library grew.
    profile.bootstrap_from_library(&liked_tracks, &recent_tracks, &disk_cache.entries);

    let mut known_keys: HashSet<String> = liked_tracks.iter().map(|t| t.key()).collect();
    let mut known_artists: HashSet<String> = HashSet::new();
    for t in liked_tracks
        .iter()
        .chain(recent_tracks.iter())
        .chain(local_tracks.iter())
    {
        known_keys.insert(t.key());
        for a in split_artists(&t.artist) {
            known_artists.insert(a);
        }
    }

    // Intelligent seed selection anchored on active session mood, taste clusters & context!
    let (liked_seed_ids, deezer_seed_artists) = pick_intelligent_seeds(
        &liked_tracks,
        &recent_tracks,
        seed_track.as_ref(),
        &profile,
        &disk_cache.entries,
        context,
        tod,
    );
    let negative_seed_ids: Vec<String> = profile
        .disliked_keys
        .iter()
        .filter_map(|k| k.strip_prefix("spotify:track:").map(String::from))
        .take(5)
        .collect();
    let seed_artists =
        profile.pick_seed_artists(&liked_tracks, &recent_tracks, seed_track.as_ref(), 6);

    // Enrich up to 20 uncached liked tracks (skipping 7-day negative tombstones).
    let uncached_liked: Vec<(String, String)> = liked_tracks
        .iter()
        .take(80)
        .filter_map(|t| {
            let TrackSource::Spotify { id, .. } = &t.source else {
                return None;
            };
            let k = t.key();
            if let Some(f) = disk_cache.entries.get(&k)
                && (f.has_audio() || f.missing_audio_until_unix > now)
            {
                return None;
            }
            Some((id.clone(), k))
        })
        .take(20)
        .collect();

    let mut candidates: Vec<Track> = Vec::new();
    let mut used_lastfm = false;
    let mut used_deezer = false;
    let mut used_reccobeats = false;
    let mut cache_dirty = false;

    if let Some(api_client) = api {
        // Stage 1: Parallel external graph retrieval + liked feature enrichment (with circuit breakers).
        let recco_rec_fut = async {
            if !liked_seed_ids.is_empty() && !CB_RECCOBEATS.is_open() {
                fetch_reccobeats_recommendations(&http, &liked_seed_ids, &negative_seed_ids, context)
                    .await
            } else {
                Vec::new()
            }
        };

        let liked_feat_fut = async {
            if !uncached_liked.is_empty() && !CB_RECCOBEATS.is_open() {
                fetch_reccobeats_audio_features(&http, &uncached_liked).await
            } else {
                HashMap::new()
            }
        };

        let lfm_cache_snapshot = disk_cache.lastfm_graphs.clone();
        let lfm_fut = async {
            if let Some(ref key) = lastfm_key
                && !key.trim().is_empty()
                && !CB_LASTFM.is_open()
            {
                fetch_lastfm_pairs(
                    &http,
                    key.trim(),
                    seed_track.as_ref(),
                    &seed_artists,
                    &liked_tracks,
                    &lfm_cache_snapshot,
                    now,
                )
                .await
            } else {
                (Vec::new(), None)
            }
        };

        let dz_ids_snap = disk_cache.deezer_artist_ids.clone();
        let dz_graphs_snap = disk_cache.deezer_graphs.clone();
        let deezer_fut = async {
            if CB_DEEZER.is_open() {
                return Vec::new();
            }
            let futs = deezer_seed_artists.iter().map(|art| {
                fetch_deezer_similar(&http, art, &dz_ids_snap, &dz_graphs_snap, now)
            });
            futures_util::future::join_all(futs).await
        };

        let (recco_recs, liked_feats, (lfm_pairs, lfm_new_entry), dz_results) =
            tokio::join!(recco_rec_fut, liked_feat_fut, lfm_fut, deezer_fut);

        // Merge liked audio features + write negative tombstones for unknown IDs.
        if !uncached_liked.is_empty() && !CB_RECCOBEATS.is_open() {
            if !liked_feats.is_empty() {
                used_reccobeats = true;
            }
            for (_, key) in &uncached_liked {
                if let Some(feat) = liked_feats.get(key) {
                    disk_cache.entries.insert(key.clone(), feat.clone());
                    cache_dirty = true;
                } else {
                    let entry = disk_cache.entries.entry(key.clone()).or_default();
                    if !entry.has_audio() {
                        entry.missing_audio_until_unix = now + NEGATIVE_AUDIO_TTL_SECS;
                        entry.updated_at_unix = now;
                        cache_dirty = true;
                    }
                }
            }
        }

        if let Some((k, pairs)) = lfm_new_entry {
            disk_cache.lastfm_graphs.insert(k, (pairs, now));
            cache_dirty = true;
        }

        let mut exact_pairs: Vec<(String, String)> = Vec::new();
        let mut broad_queries: Vec<String> = Vec::new();
        let mut pair_seen: HashSet<String> = HashSet::new();
        let mut broad_seen: HashSet<String> = HashSet::new();

        for dz in dz_results {
            if let Some((art_l, id)) = dz.new_artist_id {
                disk_cache.deezer_artist_ids.insert(art_l, (id, now));
                cache_dirty = true;
            }
            if let Some((id, radio, rel)) = dz.new_graph {
                disk_cache.deezer_graphs.insert(id, (radio, rel, now));
                cache_dirty = true;
            }
            if !dz.radio_pairs.is_empty() || !dz.related_artists.is_empty() {
                used_deezer = true;
            }
            for (art, title) in dz.radio_pairs.into_iter().take(3) {
                let k = format!("{}::{}", art.to_lowercase(), canonical_title(&title));
                if pair_seen.insert(k) {
                    exact_pairs.push((art, title));
                }
            }
            for rel_art in dz.related_artists.into_iter().take(2) {
                if broad_seen.insert(rel_art.to_lowercase()) {
                    broad_queries.push(rel_art);
                }
            }
        }

        if !lfm_pairs.is_empty() {
            used_lastfm = true;
            for (art, title) in lfm_pairs.into_iter().take(4) {
                let k = format!("{}::{}", art.to_lowercase(), canonical_title(&title));
                if pair_seen.insert(k) {
                    exact_pairs.push((art, title));
                }
            }
        }

        for cq in build_context_queries(context, &seed_artists, seed_track.as_ref()) {
            if broad_seen.insert(cq.to_lowercase()) {
                broad_queries.push(cq);
            }
        }
        if exact_pairs.is_empty() && broad_queries.len() < 3 {
            for a in seed_artists.iter().take(3) {
                if broad_seen.insert(a.to_lowercase()) {
                    broad_queries.push(a.clone());
                }
            }
        }

        // Filter ReccoBeats recs against exclude_keys/disliked_keys BEFORE .take(12)!
        let filtered_recco: Vec<ReccoRec> = recco_recs
            .into_iter()
            .filter(|rec| {
                if let Some(ref sid) = rec.spotify_id {
                    let uri = format!("spotify:track:{sid}");
                    if exclude_keys.contains(&uri) || profile.disliked_keys.contains(&uri) {
                        return false;
                    }
                }
                !is_junk_variant(&rec.title, &rec.artist)
            })
            .take(12)
            .collect();
        if !filtered_recco.is_empty() {
            used_reccobeats = true;
        }

        // Stage 2 (Collapsed!): Resolve ReccoBeats IDs, exact (artist, title) pairs, and broad queries IN PARALLEL!
        let recco_resolve_fut = futures_util::future::join_all(filtered_recco.into_iter().map(|rec| {
            let api = api_client.clone();
            async move {
                if let Some(ref sid) = rec.spotify_id
                    && let Ok(Some(tr)) = api.get_track(sid).await
                    && !is_junk_variant(&tr.title, &tr.artist)
                {
                    return Some(tr);
                }
                if !rec.artist.is_empty() && !rec.title.is_empty() {
                    return resolve_exact_track(&api, &rec.artist, &rec.title).await;
                }
                None
            }
        }));

        let exact_resolve_fut = futures_util::future::join_all(
            exact_pairs.into_iter().take(6).map(|(art, title)| {
                let api = api_client.clone();
                async move { resolve_exact_track(&api, &art, &title).await }
            }),
        );

        let broad_resolve_fut =
            futures_util::future::join_all(broad_queries.into_iter().take(5).map(|q| {
                let api = api_client.clone();
                async move {
                    api.search_tracks(&q, 6)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|t| !is_junk_variant(&t.title, &t.artist))
                        .collect::<Vec<_>>()
                }
            }));

        let (recco_tracks, exact_tracks, broad_batches) =
            tokio::join!(recco_resolve_fut, exact_resolve_fut, broad_resolve_fut);

        for tr in recco_tracks.into_iter().flatten() {
            candidates.push(tr);
        }
        for tr in exact_tracks.into_iter().flatten() {
            candidates.push(tr);
        }
        for batch in broad_batches {
            candidates.extend(batch);
        }
    }

    // Mix in user's own library & local music according to WaveMode.
    match mode {
        WaveMode::Familiar => {
            candidates.extend(liked_tracks.iter().cloned());
            candidates.extend(recent_tracks);
            candidates.extend(local_tracks);
        }
        WaveMode::Balanced => {
            candidates.extend(liked_tracks.iter().take(35).cloned());
            candidates.extend(recent_tracks.into_iter().take(15));
            candidates.extend(local_tracks.into_iter().take(20));
        }
        WaveMode::Discovery => {
            if candidates.len() < target_count * 2 {
                candidates.extend(liked_tracks.iter().take(20).cloned());
                candidates.extend(local_tracks.into_iter().take(20));
            }
        }
    }

    // Deduplicate by both exact key AND canonical (primary_artist, canonical_title) BEFORE audio enrichment!
    let mut dedup_keys: HashSet<String> = HashSet::new();
    let mut dedup_canon: HashSet<String> = HashSet::new();
    let mut clean_candidates: Vec<Track> = Vec::with_capacity(candidates.len());
    for t in candidates {
        let key = t.key();
        if exclude_keys.contains(&key) || profile.disliked_keys.contains(&key) {
            continue;
        }
        if !dedup_keys.insert(key) {
            continue;
        }
        let canon = format!(
            "{}::{}",
            primary_artist(&t.artist).unwrap_or_default(),
            canonical_title(&t.title)
        );
        if !dedup_canon.insert(canon) {
            continue;
        }
        clean_candidates.push(t);
    }

    // Stage 3: Enrich remaining uncached candidate tracks with ReccoBeats audio features.
    let uncached_candidates: Vec<(String, String)> = clean_candidates
        .iter()
        .filter_map(|t| {
            let TrackSource::Spotify { id, .. } = &t.source else {
                return None;
            };
            let key = t.key();
            if let Some(f) = disk_cache.entries.get(&key)
                && (f.has_audio() || f.missing_audio_until_unix > now)
            {
                return None;
            }
            Some((id.clone(), key))
        })
        .take(36)
        .collect();

    if !uncached_candidates.is_empty() && !CB_RECCOBEATS.is_open() {
        let fetched = fetch_reccobeats_audio_features(&http, &uncached_candidates).await;
        if !fetched.is_empty() {
            used_reccobeats = true;
        }
        for (_, key) in &uncached_candidates {
            if let Some(feat) = fetched.get(key) {
                disk_cache.entries.insert(key.clone(), feat.clone());
                cache_dirty = true;
            } else {
                let entry = disk_cache.entries.entry(key.clone()).or_default();
                if !entry.has_audio() {
                    entry.missing_audio_until_unix = now + NEGATIVE_AUDIO_TTL_SECS;
                    entry.updated_at_unix = now;
                    cache_dirty = true;
                }
            }
        }
    }

    if cache_dirty {
        let to_save = disk_cache.clone();
        let path_save = feature_cache_path.clone();
        tokio::task::spawn_blocking(move || save_wave_cache(&path_save, to_save));
    }

    // Build direct Liked-Track Anchor embeddings across up to 80 liked tracks.
    let liked_anchors: Vec<LikedAnchor> = liked_tracks
        .iter()
        .take(80)
        .map(|t| {
            let emb = compute_track_embedding(t, disk_cache.entries.get(&t.key()));
            LikedAnchor {
                key: t.key(),
                title: t.title.clone(),
                embedding: emb,
            }
        })
        .collect();

    // Score with Prior-Leaking Ridge LinUCB + Target-Aware Sequential Attention + Liked-NN + Transition Graph.
    let scored = score_candidates(
        clean_candidates,
        &disk_cache.entries,
        &liked_anchors,
        &profile,
        &known_keys,
        &known_artists,
        &exclude_keys,
        mode,
        context,
        tod,
        now,
    );

    // Rerank with mathematically PSD Fast Greedy MAP DPP + smooth tempo/energy transitions.
    let recent_art_vec: Vec<String> = profile.recent_artists.iter().cloned().collect();
    let final_candidates = diversify_and_order(scored, target_count, &recent_art_vec, mode);

    // Non-blocking async cover-art prefetch for top 4 upcoming tracks.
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
                    if !tokio::fs::try_exists(&path).await.unwrap_or(true)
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
    let source_label = format!("Wave v3 · {}", sources.join(" + "));

    WaveBatch {
        tracks,
        meta_by_key,
        used_seed_ids: liked_seed_ids,
        source_label,
    }
}

/// Resolves a specific `(artist, title)` pair via `type=track` search (`limit=3`),
/// verifying normalized token overlap and rejecting karaoke/tribute/slowed junk.
async fn resolve_exact_track(api: &SpotifyApiClient, artist: &str, title: &str) -> Option<Track> {
    if is_junk_variant(title, artist) {
        return None;
    }
    let query = format!("{artist} {title}");
    let results = api.search_tracks(&query, 3).await.ok()?;
    let target_title = canonical_title(title);
    let target_artist = primary_artist(artist).unwrap_or_else(|| artist.to_lowercase());

    let mut best: Option<(f32, Track)> = None;
    for tr in results {
        if is_junk_variant(&tr.title, &tr.artist) {
            continue;
        }
        let cand_title = canonical_title(&tr.title);
        let cand_artist = primary_artist(&tr.artist).unwrap_or_default();
        let t_sim = token_dice(&target_title, &cand_title);
        let a_sim = token_dice(&target_artist, &cand_artist);
        let combined = 0.55 * t_sim + 0.45 * a_sim;
        if t_sim >= 0.45
            && a_sim >= 0.45
            && combined >= 0.55
            && best.as_ref().map(|(s, _)| combined > *s).unwrap_or(true)
        {
            best = Some((combined, tr));
        }
    }
    best.map(|(_, tr)| tr)
}

/// Token-level Dice similarity coefficient in `[0.0, 1.0]`.
pub fn token_dice(a: &str, b: &str) -> f32 {
    if a == b && !a.is_empty() {
        return 1.0;
    }
    let ta: HashSet<&str> = a
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    let tb: HashSet<&str> = b
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f32;
    (2.0 * inter) / (ta.len() + tb.len()) as f32
}

/// Intelligent seed selection anchored on current session mood, taste clusters, and active context
/// across the FULL liked library (with recent-seed rotation and artist deduplication).
fn pick_intelligent_seeds(
    liked_tracks: &[Track],
    recent_tracks: &[Track],
    seed_track: Option<&Track>,
    profile: &WaveProfile,
    features_map: &HashMap<String, TrackFeatures>,
    context: WaveContext,
    tod: TimeOfDay,
) -> (Vec<String>, Vec<String>) {
    let mut seed_ids: Vec<String> = Vec::new();
    let mut deezer_artists: Vec<String> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut used_artists: HashSet<String> = HashSet::new();

    if let Some(st) = seed_track {
        if let TrackSource::Spotify { id, .. } = &st.source {
            used_ids.insert(id.clone());
            seed_ids.push(id.clone());
        }
        if let Some(p) = primary_artist(&st.artist) {
            used_artists.insert(p.clone());
            deezer_artists.push(p);
        }
    }

    let ctx_anchor = context.to_anchor_embedding(tod);
    let short_vec = profile.short_embedding();
    let has_short = l2_norm(&short_vec) > 1e-4;
    let seed = jitter_seed();

    // Score every liked track across the entire library (not just take(60)!).
    let mut scored_liked: Vec<(f32, String, Option<String>)> = liked_tracks
        .iter()
        .filter_map(|t| {
            let TrackSource::Spotify { id, .. } = &t.source else {
                return None;
            };
            let key = t.key();
            if profile.disliked_keys.contains(&key) {
                return None;
            }
            let emb = compute_track_embedding(t, features_map.get(&key));
            let ctx_sim = ctx_anchor
                .as_ref()
                .map(|a| dot_embed(a, &emb))
                .unwrap_or(0.0);
            let sess_sim = if has_short {
                dot_embed(&short_vec, &emb)
            } else {
                profile.long_term_similarity(&emb)
            };
            let art_aff = primary_artist(&t.artist)
                .and_then(|a| profile.artist_scores.get(&a).copied())
                .unwrap_or(0.0)
                .clamp(-3.0, 6.0)
                / 6.0;
            let recent_seed_pen = if profile.recent_seed_ids.contains(id) {
                -1.2
            } else {
                0.0
            };
            let jitter = pseudo_jitter(id, seed) * 0.55;
            let score = 0.45 * ctx_sim + 0.35 * sess_sim + 0.20 * art_aff + recent_seed_pen + jitter;
            Some((score, id.clone(), primary_artist(&t.artist)))
        })
        .collect();

    scored_liked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    for (_, id, art) in scored_liked {
        if seed_ids.len() >= 5 && deezer_artists.len() >= 3 {
            break;
        }
        if let Some(ref a) = art
            && !used_artists.insert(a.clone())
        {
            continue;
        }
        if seed_ids.len() < 5 && used_ids.insert(id.clone()) {
            seed_ids.push(id);
        }
        if deezer_artists.len() < 3
            && let Some(a) = art
            && !a.is_empty()
            && a != "unknown artist"
        {
            deezer_artists.push(a);
        }
    }

    // Fallback to recent tracks if liked library was sparse.
    if deezer_artists.len() < 3 {
        for t in recent_tracks.iter().take(20) {
            if deezer_artists.len() >= 3 {
                break;
            }
            if let Some(a) = primary_artist(&t.artist)
                && !a.is_empty()
                && a != "unknown artist"
                && used_artists.insert(a.clone())
            {
                deezer_artists.push(a);
            }
        }
    }

    (seed_ids, deezer_artists)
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

struct ReccoRec {
    spotify_id: Option<String>,
    title: String,
    artist: String,
}

/// Calls ReccoBeats neural track recommendation API using deduplicated acoustic target params
/// (fixes HTTP 400 when combining e.g. Energetic + Workout).
async fn fetch_reccobeats_recommendations(
    http: &Client,
    seed_ids: &[String],
    negative_ids: &[String],
    context: WaveContext,
) -> Vec<ReccoRec> {
    let mut out = Vec::new();
    if seed_ids.is_empty() {
        return out;
    }

    let mut params: Vec<(&str, String)> = Vec::new();
    params.push(("size", "25".to_string()));
    for id in seed_ids.iter().take(5) {
        params.push(("seeds", id.clone()));
    }
    for neg in negative_ids.iter().take(5) {
        params.push(("negativeSeeds", neg.clone()));
    }

    // Deduplicate scalar acoustic targets (activity refines mood cleanly instead of duplicate keys).
    let mut targets: HashMap<&str, f32> = HashMap::new();
    match context.mood {
        WaveMood::Energetic => {
            targets.insert("energy", 0.85);
            targets.insert("danceability", 0.72);
        }
        WaveMood::Chill => {
            targets.insert("energy", 0.30);
            targets.insert("acousticness", 0.60);
        }
        WaveMood::Melancholic => {
            targets.insert("valence", 0.20);
            targets.insert("energy", 0.38);
        }
        WaveMood::Happy => {
            targets.insert("valence", 0.85);
            targets.insert("energy", 0.70);
        }
        WaveMood::Focus => {
            targets.insert("instrumentalness", 0.75);
            targets.insert("energy", 0.35);
        }
        WaveMood::Any => {}
    }
    match context.activity {
        WaveActivity::Workout => {
            targets.insert("energy", 0.90);
        }
        WaveActivity::Sleep => {
            targets.insert("energy", 0.18);
            targets.insert("acousticness", 0.75);
        }
        WaveActivity::Party => {
            targets.insert("danceability", 0.85);
        }
        _ => {}
    }
    for (k, v) in targets {
        params.push((k, format!("{v:.2}")));
    }

    let Ok(resp) = http
        .get(format!("{RECCOBEATS_API_BASE}/track/recommendation"))
        .header("Accept", "application/json")
        .query(&params)
        .timeout(Duration::from_secs(3))
        .send()
        .await
    else {
        CB_RECCOBEATS.record_failure();
        return out;
    };
    if !resp.status().is_success() {
        if resp.status().is_server_error() || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
        {
            CB_RECCOBEATS.record_failure();
        }
        return out;
    }
    let Ok(v) = resp.json::<Value>().await else {
        return out;
    };
    CB_RECCOBEATS.record_success();

    let items = v["content"].as_array().or_else(|| v.as_array());
    let Some(list) = items else {
        return out;
    };

    for item in list {
        let title = item["trackTitle"]
            .as_str()
            .or_else(|| item["name"].as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let artist = item["artists"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|a| a["name"].as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let spotify_id = item["href"]
            .as_str()
            .and_then(|h| h.rsplit('/').next())
            .map(|s| s.split('?').next().unwrap_or(s).to_string())
            .filter(|s| s.len() >= 16);

        if spotify_id.is_some() || (!title.is_empty() && !artist.is_empty()) {
            out.push(ReccoRec {
                spotify_id,
                title,
                artist,
            });
        }
    }
    out
}

async fn fetch_reccobeats_audio_features(
    http: &Client,
    id_key_pairs: &[(String, String)],
) -> HashMap<String, TrackFeatures> {
    let mut out = HashMap::new();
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
        CB_RECCOBEATS.record_failure();
        return out;
    };
    if !resp.status().is_success() {
        if resp.status().is_server_error() || resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
        {
            CB_RECCOBEATS.record_failure();
        }
        return out;
    }
    let Ok(v) = resp.json::<Value>().await else {
        return out;
    };
    CB_RECCOBEATS.record_success();

    let items = v["content"].as_array().or_else(|| v.as_array());
    let Some(list) = items else {
        return out;
    };

    let now = now_unix();
    for item in list {
        let spotify_id = item["href"]
            .as_str()
            .and_then(|h| h.rsplit('/').next())
            .map(|s| s.split('?').next().unwrap_or(s))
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
            missing_audio_until_unix: 0,
        };
        out.insert(track_key.to_string(), feat);
    }
    out
}

struct DeezerResult {
    radio_pairs: Vec<TrackPair>,
    related_artists: Vec<String>,
    new_artist_id: Option<(String, u64)>,
    new_graph: Option<(u64, Vec<TrackPair>, Vec<String>)>,
}

/// Fetches similar tracks & artists from Deezer with artist-name verification, self-artist
/// filtering, TTL caching, and circuit breaker protection.
async fn fetch_deezer_similar(
    http: &Client,
    artist_name: &str,
    cached_ids: &HashMap<String, (u64, i64)>,
    cached_graphs: &HashMap<u64, DeezerGraphEntry>,
    now: i64,
) -> DeezerResult {
    let empty = DeezerResult {
        radio_pairs: Vec::new(),
        related_artists: Vec::new(),
        new_artist_id: None,
        new_graph: None,
    };
    let art_lower = artist_name.trim().to_lowercase();
    if art_lower.is_empty() {
        return empty;
    }

    let mut new_artist_id = None;
    let artist_id = if let Some(&(id, ts)) = cached_ids.get(&art_lower)
        && now.saturating_sub(ts) < DEEZER_ARTIST_TTL_SECS
    {
        id
    } else {
        let search_url = format!("{DEEZER_API_BASE}/search/artist?q={}&limit=3", enc(artist_name));
        let Ok(resp) = http.get(&search_url).timeout(Duration::from_secs(2)).send().await else {
            CB_DEEZER.record_failure();
            return empty;
        };
        if !resp.status().is_success() {
            CB_DEEZER.record_failure();
            return empty;
        }
        let Ok(v) = resp.json::<Value>().await else {
            return empty;
        };
        if v.get("error").is_some() {
            CB_DEEZER.record_failure();
            return empty;
        }
        CB_DEEZER.record_success();

        // Verify artist name matches closely (prevents wrong-artist pollution).
        let matched = v["data"].as_array().and_then(|arr| {
            arr.iter().find_map(|item| {
                let name = item["name"].as_str()?;
                let id = item["id"].as_u64()?;
                if token_dice(&art_lower, &name.to_lowercase()) >= 0.60 {
                    Some(id)
                } else {
                    None
                }
            })
        });
        let Some(id) = matched else {
            return empty;
        };
        new_artist_id = Some((art_lower.clone(), id));
        id
    };

    if let Some((radio, related, ts)) = cached_graphs.get(&artist_id)
        && now.saturating_sub(*ts) < GRAPH_CACHE_TTL_SECS
    {
        return DeezerResult {
            radio_pairs: shuffle_with_jitter(radio.clone()),
            related_artists: related.clone(),
            new_artist_id,
            new_graph: None,
        };
    }

    let radio_url = format!("{DEEZER_API_BASE}/artist/{artist_id}/radio?limit=14");
    let related_url = format!("{DEEZER_API_BASE}/artist/{artist_id}/related?limit=6");
    let (radio_res, related_res) = tokio::join!(
        http.get(&radio_url).timeout(Duration::from_secs(2)).send(),
        http.get(&related_url).timeout(Duration::from_secs(2)).send(),
    );

    let mut radio_pairs = Vec::new();
    let mut related_artists = Vec::new();
    let mut seen_pair = HashSet::new();
    let mut seen_art = HashSet::new();

    if let Ok(resp) = radio_res
        && resp.status().is_success()
        && let Ok(rv) = resp.json::<Value>().await
        && rv.get("error").is_none()
        && let Some(list) = rv["data"].as_array()
    {
        for item in list {
            let title = item["title"].as_str().unwrap_or_default().trim();
            let art = item["artist"]["name"].as_str().unwrap_or_default().trim();
            // Strictly exclude the seed artist's own tracks so Deezer Radio discovers OTHER similar artists!
            if !title.is_empty()
                && !art.is_empty()
                && art.to_lowercase() != art_lower
                && !is_junk_variant(title, art)
            {
                let k = format!("{}::{}", art.to_lowercase(), title.to_lowercase());
                if seen_pair.insert(k) {
                    radio_pairs.push((art.to_string(), title.to_string()));
                }
            }
        }
    }

    if let Ok(resp) = related_res
        && resp.status().is_success()
        && let Ok(rv) = resp.json::<Value>().await
        && rv.get("error").is_none()
        && let Some(list) = rv["data"].as_array()
    {
        for item in list {
            let art = item["name"].as_str().unwrap_or_default().trim();
            if !art.is_empty()
                && art.to_lowercase() != art_lower
                && seen_art.insert(art.to_lowercase())
            {
                related_artists.push(art.to_string());
            }
        }
    }

    let new_graph = if !radio_pairs.is_empty() || !related_artists.is_empty() {
        Some((artist_id, radio_pairs.clone(), related_artists.clone()))
    } else {
        None
    };

    DeezerResult {
        radio_pairs: shuffle_with_jitter(radio_pairs),
        related_artists,
        new_artist_id,
        new_graph,
    }
}

async fn fetch_lastfm_pairs(
    http: &Client,
    api_key: &str,
    seed_track: Option<&Track>,
    seed_artists: &[String],
    liked_tracks: &[Track],
    cached: &HashMap<String, LastfmGraphEntry>,
    now: i64,
) -> (Vec<TrackPair>, Option<(String, Vec<TrackPair>)>) {
    let anchor_track = seed_track.or_else(|| {
        if liked_tracks.is_empty() {
            None
        } else {
            let idx = (jitter_seed() as usize) % liked_tracks.len().min(40);
            liked_tracks.get(idx)
        }
    });

    let Some(t) = anchor_track else {
        return (Vec::new(), None);
    };
    let Some(artist) = primary_artist(&t.artist) else {
        return (Vec::new(), None);
    };
    let cache_key = format!("{}::{}", artist, t.title.to_lowercase());
    if let Some((pairs, ts)) = cached.get(&cache_key)
        && now.saturating_sub(*ts) < GRAPH_CACHE_TTL_SECS
    {
        return (shuffle_with_jitter(pairs.clone()), None);
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let url = format!(
        "{LASTFM_API_BASE}?method=track.getSimilar&artist={}&track={}&api_key={}&format=json&limit=12",
        enc(&artist),
        enc(&t.title),
        enc(api_key)
    );
    match http.get(&url).timeout(Duration::from_secs(3)).send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(v) = resp.json::<Value>().await {
                if v.get("error").is_some() {
                    CB_LASTFM.record_failure();
                    return (Vec::new(), None);
                }
                CB_LASTFM.record_success();
                if let Some(list) = v["similartracks"]["track"].as_array() {
                    for item in list {
                        let name = item["name"].as_str().unwrap_or_default().trim();
                        let art = item["artist"]["name"].as_str().unwrap_or_default().trim();
                        if !name.is_empty()
                            && !art.is_empty()
                            && !is_junk_variant(name, art)
                            && seen.insert(format!("{}::{}", art.to_lowercase(), name.to_lowercase()))
                        {
                            out.push((art.to_string(), name.to_string()));
                        }
                    }
                }
            }
        }
        _ => {
            CB_LASTFM.record_failure();
            return (Vec::new(), None);
        }
    }

    // If track.getSimilar returned too few items, supplement with top track of similar artists.
    if out.len() < 4
        && let Some(seed_art) = seed_artists.first()
    {
        let url2 = format!(
            "{LASTFM_API_BASE}?method=artist.getSimilar&artist={}&api_key={}&format=json&limit=6",
            enc(seed_art),
            enc(api_key)
        );
        if let Ok(resp) = http.get(&url2).timeout(Duration::from_secs(2)).send().await
            && resp.status().is_success()
            && let Ok(v) = resp.json::<Value>().await
            && v.get("error").is_none()
            && let Some(list) = v["similarartists"]["artist"].as_array()
        {
            for item in list {
                let art = item["name"].as_str().unwrap_or_default().trim();
                if !art.is_empty()
                    && seen.insert(art.to_lowercase())
                {
                    out.push((art.to_string(), String::new()));
                }
            }
        }
    }

    let new_entry = if !out.is_empty() {
        Some((cache_key, out.clone()))
    } else {
        None
    };
    (shuffle_with_jitter(out), new_entry)
}

fn shuffle_with_jitter(mut pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    let seed = jitter_seed();
    pairs.sort_by(|a, b| {
        let ka = format!("{}::{}", a.0, a.1);
        let kb = format!("{}::{}", b.0, b.1);
        pseudo_jitter(&kb, seed)
            .partial_cmp(&pseudo_jitter(&ka, seed))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    pairs
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}
