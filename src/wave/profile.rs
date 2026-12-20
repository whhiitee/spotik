use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::Track;
use crate::wave::embedding::{
    EMBED_DIM, Embedding, TimeOfDay, TrackFeatures, blend_normalized, compute_track_embedding,
    dot64, l2_norm, l2_normalize, primary_artist, split_artists,
};

const MAX_RECENT_KEYS: usize = 120;
const MAX_RECENT_ARTISTS: usize = 16;
const MAX_LONG_CENTROIDS: usize = 4;
const SESSION_HALF_LIFE_MINS: f32 = 45.0;

/// Novelty buckets balanced by discounted Thompson Sampling (Beta-Bernoulli).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoveltyBucket {
    Familiar = 0,
    KnownArtistNew = 1,
    SimilarArtist = 2,
    WildcardDiscovery = 3,
}

impl NoveltyBucket {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Familiar => "Знакомый хит",
            Self::KnownArtistNew => "Новое у любимого артиста",
            Self::SimilarArtist => "Похожее звучание",
            Self::WildcardDiscovery => "Свежее открытие",
        }
    }
}

/// Number of features in the online LinUCB contextual ranker.
pub const BANDIT_DIM: usize = 10;

/// Online Shared LinUCB with Sherman-Morrison O(d^2) rank-1 updates and exponential forgetting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinUcbRanker {
    /// Flattened `BANDIT_DIM x BANDIT_DIM` inverse covariance matrix `A^{-1}`.
    pub a_inv: Vec<f32>,
    /// Reward accumulator `b` of length `BANDIT_DIM`.
    pub b: Vec<f32>,
    pub updates: u32,
}

impl Default for LinUcbRanker {
    fn default() -> Self {
        let mut a_inv = vec![0.0_f32; BANDIT_DIM * BANDIT_DIM];
        for i in 0..BANDIT_DIM {
            a_inv[i * BANDIT_DIM + i] = 1.0; // lambda = 1.0
        }
        // Prior weights scaled consistently with rewards in [-1.0, +1.0] so positive listens
        // (+1.0) reinforce matching features and skips (-1.0) suppress them.
        let b = vec![
            0.22,  // 0: sim_long (max centroid similarity)
            0.28,  // 1: sim_short (session mood similarity)
            -0.35, // 2: sim_neg (session aversion similarity)
            0.26,  // 3: context_match (mood/activity/genre/lang anchor)
            0.10,  // 4: tod_match (time-of-day centroid)
            0.18,  // 5: artist_affinity
            0.14,  // 6: track_affinity
            0.08,  // 7: novelty_known_artist
            0.06,  // 8: novelty_new_artist
            0.05,  // 9: logq_debias
        ];
        Self {
            a_inv,
            b,
            updates: 0,
        }
    }
}

impl LinUcbRanker {
    fn ensure_valid(&mut self) {
        if self.a_inv.len() != BANDIT_DIM * BANDIT_DIM || self.b.len() != BANDIT_DIM {
            *self = Self::default();
        }
    }

    /// Computes `(mean_score, exploration_bonus)` for feature vector `x`.
    pub fn score(&self, x: &[f32; BANDIT_DIM], exploration_c: f32) -> (f32, f32) {
        if self.a_inv.len() != BANDIT_DIM * BANDIT_DIM || self.b.len() != BANDIT_DIM {
            return (0.0, 0.0);
        }
        // theta = A^{-1} * b
        let mut theta = [0.0_f32; BANDIT_DIM];
        for i in 0..BANDIT_DIM {
            let row = &self.a_inv[i * BANDIT_DIM..(i + 1) * BANDIT_DIM];
            let mut acc = 0.0_f32;
            for j in 0..BANDIT_DIM {
                acc += row[j] * self.b[j];
            }
            theta[i] = acc;
        }

        let mut mean = 0.0_f32;
        let mut quad = 0.0_f32;
        for i in 0..BANDIT_DIM {
            mean += theta[i] * x[i];
            let row = &self.a_inv[i * BANDIT_DIM..(i + 1) * BANDIT_DIM];
            let mut ax_i = 0.0_f32;
            for j in 0..BANDIT_DIM {
                ax_i += row[j] * x[j];
            }
            quad += x[i] * ax_i;
        }
        let ucb = exploration_c * quad.max(0.0).sqrt();
        (mean, ucb)
    }

    /// Online Sherman-Morrison rank-1 update with forgetting factor `gamma = 0.995`.
    pub fn update(&mut self, x: &[f32; BANDIT_DIM], reward: f32) {
        self.ensure_valid();
        let gamma = 0.995_f32;
        let inv_gamma = 1.0 / gamma;

        let mut ax = [0.0_f32; BANDIT_DIM];
        let mut x_ax = 0.0_f32;
        for i in 0..BANDIT_DIM {
            let row = &self.a_inv[i * BANDIT_DIM..(i + 1) * BANDIT_DIM];
            let mut acc = 0.0_f32;
            for j in 0..BANDIT_DIM {
                acc += row[j] * x[j];
            }
            ax[i] = acc;
            x_ax += x[i] * acc;
        }

        let denom = (gamma + x_ax).max(1e-4);
        for i in 0..BANDIT_DIM {
            let row = &mut self.a_inv[i * BANDIT_DIM..(i + 1) * BANDIT_DIM];
            let axi = ax[i];
            for j in 0..BANDIT_DIM {
                row[j] = (row[j] - (axi * ax[j]) / denom) * inv_gamma;
            }
            self.b[i] = self.b[i] * gamma + reward * x[i];
        }
        self.updates = self.updates.saturating_add(1);
    }
}

/// Discounted Beta-Bernoulli Thompson Sampling over the 4 novelty buckets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BucketBandit {
    pub alpha: [f32; 4],
    pub beta: [f32; 4],
}

impl Default for BucketBandit {
    fn default() -> Self {
        Self {
            alpha: [2.5, 2.2, 2.0, 1.5],
            beta: [1.5, 1.8, 2.0, 2.2],
        }
    }
}

impl BucketBandit {
    pub fn update(&mut self, bucket: NoveltyBucket, reward_neg1_to_pos1: f32) {
        let y = ((reward_neg1_to_pos1 + 1.0) * 0.5).clamp(0.0, 1.0);
        let idx = bucket as usize;
        let rho = 0.97_f32;
        self.alpha[idx] = (self.alpha[idx] * rho + y).clamp(0.5, 40.0);
        self.beta[idx] = (self.beta[idx] * rho + (1.0 - y)).clamp(0.5, 40.0);
    }

    #[allow(dead_code)]
    pub fn mean(&self, bucket: NoveltyBucket) -> f32 {
        let i = bucket as usize;
        self.alpha[i] / (self.alpha[i] + self.beta[i]).max(1e-4)
    }

    /// Lightweight Marsaglia-Tsang-free Beta approximation using Normal/Wilson spread
    /// (zero extra crates, deterministic-friendly, fast).
    pub fn sample_bonus(&self, bucket: NoveltyBucket, jitter_0_to_1: f32) -> f32 {
        let i = bucket as usize;
        let a = self.alpha[i].max(0.5);
        let b = self.beta[i].max(0.5);
        let n = a + b;
        let mean = a / n;
        let std = ((a * b) / (n * n * (n + 1.0))).sqrt();
        // Map uniform jitter [0,1] into roughly [-1.5, +1.5] sigma around posterior mean.
        let z = (jitter_0_to_1 - 0.5) * 3.0;
        (mean + z * std).clamp(0.0, 1.0)
    }
}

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
            WaveMode::Familiar => "Проверенные треки и любимые артисты с мягкими новинками",
            WaveMode::Balanced => "Умный баланс любимых хитов, новых треков и свежих открытий",
            WaveMode::Discovery => "Максимум новых треков и незнакомых исполнителей по твоему вкусу",
        }
    }
}

/// Persistent taste profile combining ARGUS, Sona, and Yambda-5B principles:
/// - Multi-centroid long-term taste + time-of-day centroids
/// - Fast-decaying short-term session vector + negative aversion vector
/// - Continuous `played_ratio_pct` (including >100% loop/rewind) & `is_organic` weighting
/// - Two-level online bandits (Bucket Thompson Sampling + Shared LinUCB)
#[derive(Debug, Clone, Serialize, Deserialize)]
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

    // --- Wave v2 Dual-Horizon Embeddings (Sona + ARGUS) ---
    pub long_centroids: Vec<Vec<f32>>,
    pub tod_centroids: Vec<Vec<f32>>,
    pub short_vec: Vec<f32>,
    pub neg_vec: Vec<f32>,
    pub last_session_unix: i64,
    pub session_positive_streak: u32,
    pub consecutive_skips: u32,

    // --- Online Contextual Bandits ---
    pub linucb: LinUcbRanker,
    pub bucket_bandit: BucketBandit,
}

impl Default for WaveProfile {
    fn default() -> Self {
        Self {
            artist_scores: HashMap::new(),
            track_scores: HashMap::new(),
            disliked_keys: HashSet::new(),
            recent_keys: VecDeque::new(),
            recent_artists: VecDeque::new(),
            total_likes: 0,
            total_finishes: 0,
            total_skips: 0,
            total_dislikes: 0,
            long_centroids: Vec::new(),
            tod_centroids: vec![vec![0.0; EMBED_DIM]; 4],
            short_vec: vec![0.0; EMBED_DIM],
            neg_vec: vec![0.0; EMBED_DIM],
            last_session_unix: 0,
            session_positive_streak: 0,
            consecutive_skips: 0,
            linucb: LinUcbRanker::default(),
            bucket_bandit: BucketBandit::default(),
        }
    }
}

impl WaveProfile {
    pub fn load(path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(path)
            && let Ok(mut p) = serde_json::from_str::<WaveProfile>(&raw)
        {
            p.ensure_dimensions();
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

    fn ensure_dimensions(&mut self) {
        if self.short_vec.len() != EMBED_DIM {
            self.short_vec = vec![0.0; EMBED_DIM];
        }
        if self.neg_vec.len() != EMBED_DIM {
            self.neg_vec = vec![0.0; EMBED_DIM];
        }
        if self.tod_centroids.len() != 4 {
            self.tod_centroids = vec![vec![0.0; EMBED_DIM]; 4];
        }
        for c in &mut self.tod_centroids {
            if c.len() != EMBED_DIM {
                *c = vec![0.0; EMBED_DIM];
            }
        }
        self.long_centroids.retain(|c| c.len() == EMBED_DIM);
        self.linucb.ensure_valid();
    }

    /// Applies wall-clock half-life decay to the short-term session vector (45 min half-life)
    /// and clears stale session aversion when returning after a break.
    fn decay_session_if_needed(&mut self) {
        self.ensure_dimensions();
        let now = now_unix();
        if self.last_session_unix > 0 && now > self.last_session_unix {
            let elapsed_mins = (now - self.last_session_unix) as f32 / 60.0;
            if elapsed_mins > 1.0 {
                let gamma = 0.5_f32.powf(elapsed_mins / SESSION_HALF_LIFE_MINS);
                let long_anchor = self.primary_long_centroid();
                for i in 0..EMBED_DIM {
                    self.short_vec[i] = self.short_vec[i] * gamma + long_anchor[i] * (1.0 - gamma);
                    self.neg_vec[i] *= gamma * 0.7;
                }
                if elapsed_mins > 30.0 {
                    self.consecutive_skips = 0;
                    self.session_positive_streak = 0;
                }
            }
        }
        self.last_session_unix = now;
    }

    pub fn primary_long_centroid(&self) -> Embedding {
        if let Some(first) = self.long_centroids.first() {
            return slice_to_embed(first);
        }
        [0.0; EMBED_DIM]
    }

    pub fn short_embedding(&self) -> Embedding {
        slice_to_embed(&self.short_vec)
    }

    pub fn neg_embedding(&self) -> Embedding {
        slice_to_embed(&self.neg_vec)
    }

    pub fn tod_embedding(&self, tod: TimeOfDay) -> Embedding {
        self.tod_centroids
            .get(tod.index())
            .map(|v| slice_to_embed(v))
            .unwrap_or([0.0; EMBED_DIM])
    }

    /// Max cosine similarity to any of the user's multi-centroid long-term taste clusters.
    pub fn long_term_similarity(&self, emb: &Embedding) -> f32 {
        if self.long_centroids.is_empty() {
            return 0.0;
        }
        self.long_centroids
            .iter()
            .map(|c| dot64(&slice_to_embed(c), emb))
            .fold(f32::NEG_INFINITY, f32::max)
            .clamp(-1.0, 1.0)
    }

    /// Adaptive short-term weight based on session drift (ARGUS / Sona).
    pub fn dynamic_short_weight(&self) -> f32 {
        let short = self.short_embedding();
        if l2_norm(&short) < 1e-4 {
            return 0.0;
        }
        let drift = (1.0 - self.long_term_similarity(&short)).clamp(0.0, 1.5);
        let streak_boost = (self.session_positive_streak.min(6) as f32) * 0.04;
        (0.38 + drift * 0.22 + streak_boost).clamp(0.35, 0.78)
    }

    /// Adaptive softmax temperature for exploration (ARGUS):
    /// rises on steady positive listens, tightens immediately on consecutive skips.
    pub fn adaptive_temperature(&self, mode: WaveMode) -> f32 {
        let base: f32 = match mode {
            WaveMode::Familiar => 0.25,
            WaveMode::Balanced => 0.45,
            WaveMode::Discovery => 0.70,
        };
        if self.consecutive_skips >= 2 {
            (base * 0.45).max(0.15)
        } else {
            let streak = (self.session_positive_streak.min(8) as f32) * 0.04;
            (base + streak).min(1.1)
        }
    }

    /// Updates multi-centroid long-term taste, time-of-day centroid, and short-term/aversion vectors.
    fn update_vectors(&mut self, emb: &Embedding, reward: f32, is_organic: bool) {
        self.decay_session_if_needed();
        if l2_norm(emb) < 1e-5 {
            return;
        }
        let organic_mult = if is_organic { 1.6 } else { 1.0 };

        if reward > 0.0 {
            self.consecutive_skips = 0;
            self.session_positive_streak = self.session_positive_streak.saturating_add(1);

            // 1. Update closest long-term centroid or spawn a new cluster (up to MAX_LONG_CENTROIDS).
            let alpha_long = (0.04 * reward * organic_mult).clamp(0.01, 0.22);
            if self.long_centroids.is_empty() {
                self.long_centroids.push(emb.to_vec());
            } else {
                let mut best_idx = 0;
                let mut best_sim = f32::NEG_INFINITY;
                for (i, c) in self.long_centroids.iter().enumerate() {
                    let sim = dot64(&slice_to_embed(c), emb);
                    if sim > best_sim {
                        best_sim = sim;
                        best_idx = i;
                    }
                }
                if best_sim < 0.32 && self.long_centroids.len() < MAX_LONG_CENTROIDS {
                    self.long_centroids.push(emb.to_vec());
                } else {
                    let cur = slice_to_embed(&self.long_centroids[best_idx]);
                    let updated = blend_normalized(&cur, emb, alpha_long);
                    self.long_centroids[best_idx] = updated.to_vec();
                }
            }

            // 2. Update Time-of-Day centroid (ARGUS seasonality/context).
            let tod_idx = TimeOfDay::current().index();
            let cur_tod = slice_to_embed(&self.tod_centroids[tod_idx]);
            let upd_tod = blend_normalized(&cur_tod, emb, (0.08 * reward * organic_mult).clamp(0.02, 0.25));
            self.tod_centroids[tod_idx] = upd_tod.to_vec();

            // 3. Fast short-term session mood adaptation.
            let alpha_short = (0.28 * reward).clamp(0.10, 0.50);
            let cur_short = self.short_embedding();
            self.short_vec = blend_normalized(&cur_short, emb, alpha_short).to_vec();

            // Gently decay session aversion on positive listen.
            for x in &mut self.neg_vec {
                *x *= 0.82;
            }
        } else if reward < 0.0 {
            let strength = (-reward).clamp(0.1, 1.5);
            self.session_positive_streak = 0;
            self.consecutive_skips = self.consecutive_skips.saturating_add(1);

            // 1. Update fast session aversion vector.
            let cur_neg = self.neg_embedding();
            self.neg_vec = blend_normalized(&cur_neg, emb, (0.45 * strength).clamp(0.2, 0.65)).to_vec();

            // 2. Push short-term vector away from skipped/disliked track in feature space.
            let cur_short = self.short_embedding();
            if l2_norm(&cur_short) > 1e-4 {
                let proj = dot64(&cur_short, emb).max(0.0);
                let push = (0.35 * strength * (0.4 + proj)).min(0.6);
                let mut shifted = [0.0_f32; EMBED_DIM];
                for i in 0..EMBED_DIM {
                    shifted[i] = cur_short[i] - push * emb[i];
                }
                self.short_vec = l2_normalize(shifted).to_vec();
            }
        }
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

    /// Yambda-5B continuous completion-ratio feedback (`played_ratio_pct` can exceed `1.0` on loops/rewinds).
    pub fn record_listen_outcome(
        &mut self,
        track: &Track,
        features: Option<&TrackFeatures>,
        played_ratio: f32,
        is_organic: bool,
        bucket: Option<NoveltyBucket>,
        bandit_features: Option<&[f32; BANDIT_DIM]>,
    ) {
        let reward = yambda_completion_reward(played_ratio);
        let organic_mult = if is_organic { 1.5 } else { 1.0 };

        if played_ratio >= 0.50 {
            self.total_finishes = self.total_finishes.saturating_add(1);
        } else if played_ratio < 0.25 {
            self.total_skips = self.total_skips.saturating_add(1);
        }

        bump_score(&mut self.track_scores, track.key(), reward * 1.4 * organic_mult);
        for (idx, artist) in split_artists(&track.artist).into_iter().enumerate() {
            let w = if idx == 0 { 0.75 } else { 0.40 };
            bump_score(&mut self.artist_scores, artist, reward * w * organic_mult);
        }

        let emb = compute_track_embedding(track, features);
        self.update_vectors(&emb, reward, is_organic);

        let clamped_r = reward.clamp(-1.0, 1.0);
        if let Some(b) = bucket {
            self.bucket_bandit.update(b, clamped_r);
        }
        if let Some(x) = bandit_features {
            self.linucb.update(x, clamped_r);
        }
    }

    #[cfg(test)]
    pub fn record_like(&mut self, track: &Track, liked: bool) {
        self.record_like_with_features(track, None, liked, None, None);
    }

    pub fn record_like_with_features(
        &mut self,
        track: &Track,
        features: Option<&TrackFeatures>,
        liked: bool,
        bucket: Option<NoveltyBucket>,
        bandit_features: Option<&[f32; BANDIT_DIM]>,
    ) {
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

        let emb = compute_track_embedding(track, features);
        let reward = if liked { 1.3 } else { -0.25 };
        self.update_vectors(&emb, reward, true);

        if let Some(b) = bucket {
            self.bucket_bandit.update(b, if liked { 1.0 } else { -0.3 });
        }
        if let Some(x) = bandit_features {
            self.linucb.update(x, if liked { 1.0 } else { -0.3 });
        }
    }

    #[allow(dead_code)]
    pub fn record_finish(&mut self, track: &Track) {
        self.record_listen_outcome(track, None, 0.95, false, None, None);
    }

    #[allow(dead_code)]
    pub fn record_skip(&mut self, track: &Track, position_ms: u64) {
        let dur = track.duration_ms.max(1) as f32;
        let ratio = (position_ms as f32 / dur).clamp(0.0, 1.0);
        if ratio < 0.35 || position_ms < 25_000 {
            self.record_listen_outcome(track, None, ratio.min(0.12), false, None, None);
        }
    }

    #[cfg(test)]
    pub fn record_dislike(&mut self, track: &Track) {
        self.record_dislike_with_features(track, None, None, None);
    }

    pub fn record_dislike_with_features(
        &mut self,
        track: &Track,
        features: Option<&TrackFeatures>,
        bucket: Option<NoveltyBucket>,
        bandit_features: Option<&[f32; BANDIT_DIM]>,
    ) {
        let key = track.key();
        self.disliked_keys.insert(key.clone());
        self.total_dislikes = self.total_dislikes.saturating_add(1);
        bump_score(&mut self.track_scores, key, -5.0);
        if let Some(primary) = primary_artist(&track.artist) {
            bump_score(&mut self.artist_scores, primary, -2.0);
        }
        let emb = compute_track_embedding(track, features);
        self.update_vectors(&emb, -1.4, false);

        if let Some(b) = bucket {
            self.bucket_bandit.update(b, -1.0);
        }
        if let Some(x) = bandit_features {
            self.linucb.update(x, -1.0);
        }
    }

    /// Cold-start bootstrap: builds initial multi-centroid long-term taste from liked & recent tracks
    /// if the user has not yet accumulated embedding centroids.
    pub fn bootstrap_from_library(
        &mut self,
        liked: &[Track],
        recent: &[Track],
        features_map: &HashMap<String, TrackFeatures>,
    ) {
        self.ensure_dimensions();
        if !self.long_centroids.is_empty() {
            return;
        }
        for t in recent.iter().take(15).chain(liked.iter().take(45)) {
            let f = features_map.get(&t.key());
            let emb = compute_track_embedding(t, f);
            self.update_vectors(&emb, 0.7, true);
        }
        // Don't inflate streak from offline bootstrap.
        self.session_positive_streak = 0;
        self.consecutive_skips = 0;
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
                *weights.entry(a).or_insert(0.0) += 14.0;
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
                *weights.entry(artist.clone()).or_insert(0.0) += *sc * 0.85;
            }
        }

        let mut ranked: Vec<(String, f32)> = weights
            .into_iter()
            .filter(|(name, _)| !name.is_empty() && name != "unknown artist")
            .collect();
        let seed = jitter_seed();
        ranked.sort_by(|(na, wa), (nb, wb)| {
            let ja = pseudo_jitter(na, seed) * 3.2;
            let jb = pseudo_jitter(nb, seed) * 3.2;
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

    #[cfg(test)]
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
        score
    }
}

/// Yambda-5B completion ratio reward curve.
pub fn yambda_completion_reward(played_ratio: f32) -> f32 {
    if played_ratio < 0.15 {
        -1.0
    } else if played_ratio < 0.50 {
        -0.25
    } else if played_ratio < 0.85 {
        0.60
    } else if played_ratio <= 1.05 {
        1.00
    } else {
        // Rewinds / loops (>100%) are high-conviction positive signals in Yambda-5B.
        (1.0 + 0.3 * played_ratio.ln()).min(1.6)
    }
}

fn bump_score(map: &mut HashMap<String, f32>, key: String, delta: f32) {
    let entry = map.entry(key).or_insert(0.0);
    *entry = (*entry + delta).clamp(-10.0, 20.0);
}

fn slice_to_embed(slice: &[f32]) -> Embedding {
    let mut out = [0.0_f32; EMBED_DIM];
    let n = slice.len().min(EMBED_DIM);
    out[..n].copy_from_slice(&slice[..n]);
    out
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn jitter_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(42)
}

pub fn pseudo_jitter(text: &str, seed: u64) -> f32 {
    let mut hash: u64 = seed ^ 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ((hash >> 40) as f32) / ((1u32 << 24) as f32)
}
