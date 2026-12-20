use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::Track;
use crate::wave::embedding::{
    EMBED_DIM, Embedding, TimeOfDay, TrackFeatures, blend_normalized, compute_track_embedding,
    dot_embed, l2_norm, l2_normalize, primary_artist, split_artists, splitmix64,
};

const MAX_RECENT_KEYS: usize = 120;
const MAX_RECENT_ARTISTS: usize = 16;
const MAX_LONG_CENTROIDS: usize = 4;
const MAX_SESSION_EVENTS: usize = 32;
const MAX_STAGING_CLUSTERS: usize = 8;
const MAX_TRANSITION_NODES: usize = 256;
const MAX_TRANSITION_EDGES: usize = 16;
const SESSION_GAP_SECS: i64 = 45 * 60;
const STAGING_TTL_SECS: i64 = 14 * 24 * 3600;

/// Novelty buckets balanced by per-mode discounted Thompson Sampling (Beta-Bernoulli).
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

/// Number of non-redundant features in the Prior-Leaking Ridge LinUCB ranker.
/// 0: sim_long, 1: seq_attn, 2: liked_nn, 3: trans_aff, 4: sim_ctx, 5: sim_tod, 6: artist_aff, 7: logq_debias
pub const BANDIT_DIM: usize = 8;
const RIDGE_LAMBDA: f32 = 1.0;

pub const PRIOR_THETA: [f32; BANDIT_DIM] = [
    0.18, // 0: sim_long (multi-centroid long-term taste)
    0.30, // 1: seq_attn (target-aware sequential attention: S_pos - 2.2 * S_neg)
    0.32, // 2: liked_nn (top-3 nearest-neighbor similarity to liked tracks)
    0.14, // 3: trans_aff (first-order transition graph affinity)
    0.26, // 4: sim_ctx (explicit mood/activity/genre/language anchor)
    0.08, // 5: sim_tod (time-of-day centroid)
    0.12, // 6: artist_aff (normalized artist affinity)
    0.06, // 7: logq_debias (Sona popularity debiasing)
];

/// Pre-solved LinUCB parameters for a single ranking batch (computed once via Cholesky).
#[derive(Debug, Clone)]
pub struct SolvedLinUcb {
    pub theta: [f32; BANDIT_DIM],
    pub a_inv: [[f32; BANDIT_DIM]; BANDIT_DIM],
}

impl SolvedLinUcb {
    #[inline]
    pub fn score(&self, x: &[f32; BANDIT_DIM], exploration_c: f32) -> (f32, f32) {
        let mut mean = 0.0_f32;
        let mut quad = 0.0_f32;
        for i in 0..BANDIT_DIM {
            mean += self.theta[i] * x[i];
            let mut ax_i = 0.0_f32;
            for j in 0..BANDIT_DIM {
                ax_i += self.a_inv[i][j] * x[j];
            }
            quad += x[i] * ax_i;
        }
        let ucb = exploration_c * quad.max(0.0).sqrt();
        (mean, ucb)
    }
}

/// Online Shared LinUCB using Prior-Leaking Ridge Forgetting:
///   A_t = gamma * A_{t-1} + (1 - gamma) * lambda * I + x * x^T
///   b_t = gamma * b_{t-1} + (1 - gamma) * lambda * theta_0 + r * x
/// Guarantees A_t >= lambda * I forever (zero covariance windup, exact SPD).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LinUcbRanker {
    /// Flattened `BANDIT_DIM x BANDIT_DIM` SPD precision matrix `A`.
    pub a_mat: Vec<f32>,
    /// Reward accumulator `b` of length `BANDIT_DIM`.
    pub b: Vec<f32>,
    pub updates: u32,
}

impl Default for LinUcbRanker {
    fn default() -> Self {
        let mut a_mat = vec![0.0_f32; BANDIT_DIM * BANDIT_DIM];
        let mut b = vec![0.0_f32; BANDIT_DIM];
        for i in 0..BANDIT_DIM {
            a_mat[i * BANDIT_DIM + i] = RIDGE_LAMBDA;
            b[i] = RIDGE_LAMBDA * PRIOR_THETA[i];
        }
        Self {
            a_mat,
            b,
            updates: 0,
        }
    }
}

impl LinUcbRanker {
    pub fn ensure_valid(&mut self) {
        if self.a_mat.len() != BANDIT_DIM * BANDIT_DIM
            || self.b.len() != BANDIT_DIM
            || self.a_mat.iter().any(|x| !x.is_finite())
            || self.b.iter().any(|x| !x.is_finite())
        {
            *self = Self::default();
        }
    }

    /// Cholesky factorization (`L L^T = A`) once per batch to obtain `theta = A^{-1} b` and `A^{-1}`.
    pub fn solve(&self) -> SolvedLinUcb {
        if self.a_mat.len() != BANDIT_DIM * BANDIT_DIM || self.b.len() != BANDIT_DIM {
            return Self::default().solve();
        }

        let mut l = [[0.0_f32; BANDIT_DIM]; BANDIT_DIM];
        for i in 0..BANDIT_DIM {
            for j in 0..=i {
                let mut sum = self.a_mat[i * BANDIT_DIM + j];
                for k in 0..j {
                    sum -= l[i][k] * l[j][k];
                }
                if i == j {
                    l[i][j] = sum.max(1e-4).sqrt();
                } else {
                    l[i][j] = sum / l[j][j];
                }
            }
        }

        // Solve L * y = b, then L^T * theta = y
        let mut y = [0.0_f32; BANDIT_DIM];
        for i in 0..BANDIT_DIM {
            let mut sum = self.b[i];
            for k in 0..i {
                sum -= l[i][k] * y[k];
            }
            y[i] = sum / l[i][i];
        }
        let mut theta = [0.0_f32; BANDIT_DIM];
        for i in (0..BANDIT_DIM).rev() {
            let mut sum = y[i];
            for k in (i + 1)..BANDIT_DIM {
                sum -= l[k][i] * theta[k];
            }
            theta[i] = sum / l[i][i];
        }

        // Compute A^{-1} = L^{-T} L^{-1} column by column
        let mut a_inv = [[0.0_f32; BANDIT_DIM]; BANDIT_DIM];
        #[allow(clippy::needless_range_loop)]
        for col in 0..BANDIT_DIM {
            let mut z = [0.0_f32; BANDIT_DIM];
            for i in col..BANDIT_DIM {
                let mut sum = if i == col { 1.0 } else { 0.0 };
                for k in col..i {
                    sum -= l[i][k] * z[k];
                }
                z[i] = sum / l[i][i];
            }
            let mut x = [0.0_f32; BANDIT_DIM];
            for i in (0..BANDIT_DIM).rev() {
                let mut sum = z[i];
                for k in (i + 1)..BANDIT_DIM {
                    sum -= l[k][i] * x[k];
                }
                x[i] = sum / l[i][i];
            }
            for i in 0..BANDIT_DIM {
                a_inv[i][col] = x[i];
            }
        }

        SolvedLinUcb { theta, a_inv }
    }

    #[cfg(test)]
    pub fn score(&self, x: &[f32; BANDIT_DIM], exploration_c: f32) -> (f32, f32) {
        self.solve().score(x, exploration_c)
    }

    /// Prior-leaking ridge update: strictly bounded eigenvalues, zero windup.
    pub fn update(&mut self, x: &[f32; BANDIT_DIM], reward: f32) {
        self.ensure_valid();
        let gamma = 0.992_f32;
        let leak = (1.0 - gamma) * RIDGE_LAMBDA;

        for i in 0..BANDIT_DIM {
            let xi = x[i];
            let row = i * BANDIT_DIM;
            for j in 0..BANDIT_DIM {
                let diag = if i == j { leak } else { 0.0 };
                self.a_mat[row + j] = self.a_mat[row + j] * gamma + diag + xi * x[j];
            }
            self.b[i] = self.b[i] * gamma + leak * PRIOR_THETA[i] + reward * xi;
        }
        self.updates = self.updates.saturating_add(1);
    }
}

/// Discounted Beta-Bernoulli Thompson Sampling over the 4 novelty buckets.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BucketBandit {
    pub alpha: [f32; 4],
    pub beta: [f32; 4],
}

impl Default for BucketBandit {
    fn default() -> Self {
        Self {
            alpha: [2.4, 2.3, 2.2, 1.6],
            beta: [1.6, 1.7, 1.8, 2.1],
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

    /// Draws ONE Thompson sample per bucket per batch using Box-Muller Normal approximation
    /// around the Beta posterior (eliminates per-track order-statistic bias).
    pub fn sample_all_buckets(&self, seed: u64) -> [f32; 4] {
        let mut out = [0.0_f32; 4];
        for i in 0..4 {
            let a = self.alpha[i].max(0.5);
            let b = self.beta[i].max(0.5);
            let n = a + b;
            let mean = a / n;
            let std = ((a * b) / (n * n * (n + 1.0))).sqrt();
            let u1 = (((splitmix64(seed ^ (i as u64 * 0x9e37_79b9)) >> 40) as f32)
                / ((1u32 << 24) as f32))
                .clamp(1e-5, 1.0 - 1e-5);
            let u2 = (((splitmix64(seed ^ ((i as u64 + 17) * 0xbf58_476d)) >> 40) as f32)
                / ((1u32 << 24) as f32))
                .clamp(1e-5, 1.0 - 1e-5);
            let z = (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos();
            out[i] = (mean + z.clamp(-2.0, 2.0) * std).clamp(0.0, 1.0);
        }
        out
    }
}

/// Ordered sequential session event for Target-Aware Scaled Dot-Product Attention (SASRec / DIN / ARGUS).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub track_key: String,
    pub primary_artist: Option<String>,
    pub embedding: Vec<f32>,
    /// Signed feedback in [-1.0, +1.0].
    pub reward: f32,
    pub timestamp_unix: i64,
}

/// Staging cluster for Gated Mood vs. Taste Separation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagingCluster {
    pub centroid: Vec<f32>,
    pub plays: u32,
    pub organic_plays: u32,
    pub likes: u32,
    pub session_ids: Vec<u32>,
    pub last_unix: i64,
}

/// Compact first-order directed transition graph for track-to-track and artist-to-artist affinity.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TransitionGraph {
    pub track_edges: HashMap<String, Vec<(String, f32)>>,
    pub artist_edges: HashMap<String, Vec<(String, f32)>>,
    pub track_out: HashMap<String, f32>,
    pub track_in: HashMap<String, f32>,
    pub artist_out: HashMap<String, f32>,
    pub artist_in: HashMap<String, f32>,
}

impl TransitionGraph {
    pub fn record_transition(
        &mut self,
        prev_key: &str,
        curr_key: &str,
        prev_art: Option<&str>,
        curr_art: Option<&str>,
        weight: f32,
    ) {
        if prev_key != curr_key && !prev_key.is_empty() && !curr_key.is_empty() {
            add_edge(
                &mut self.track_edges,
                &mut self.track_out,
                &mut self.track_in,
                prev_key,
                curr_key,
                weight,
            );
        }
        if let (Some(pa), Some(ca)) = (prev_art, curr_art)
            && pa != ca
            && !pa.is_empty()
            && !ca.is_empty()
        {
            add_edge(
                &mut self.artist_edges,
                &mut self.artist_out,
                &mut self.artist_in,
                pa,
                ca,
                weight,
            );
        }
    }

    pub fn score_candidate(
        &self,
        recent_positives: &[(String, Option<String>)],
        cand_key: &str,
        cand_art: Option<&str>,
    ) -> f32 {
        let mut total = 0.0_f32;
        let mut decay = 1.0_f32;
        for (prev_k, prev_a) in recent_positives.iter().take(3) {
            let t_aff = lookup_cosine_aff(
                &self.track_edges,
                &self.track_out,
                &self.track_in,
                prev_k,
                cand_key,
            );
            let a_aff = match (prev_a.as_deref(), cand_art) {
                (Some(pa), Some(ca)) => lookup_cosine_aff(
                    &self.artist_edges,
                    &self.artist_out,
                    &self.artist_in,
                    pa,
                    ca,
                ),
                _ => 0.0,
            };
            total += decay * (0.65 * t_aff + 0.35 * a_aff);
            decay *= 0.65;
        }
        total.clamp(0.0, 1.5)
    }
}

fn add_edge(
    edges: &mut HashMap<String, Vec<(String, f32)>>,
    out_deg: &mut HashMap<String, f32>,
    in_deg: &mut HashMap<String, f32>,
    from: &str,
    to: &str,
    weight: f32,
) {
    if edges.len() >= MAX_TRANSITION_NODES && !edges.contains_key(from) {
        return;
    }
    let list = edges.entry(from.to_string()).or_default();
    if let Some((_, w)) = list.iter_mut().find(|(dst, _)| dst == to) {
        *w = (*w * 0.96 + weight).min(50.0);
    } else {
        list.push((to.to_string(), weight));
        if list.len() > MAX_TRANSITION_EDGES {
            list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            list.truncate(MAX_TRANSITION_EDGES);
        }
    }
    *out_deg.entry(from.to_string()).or_insert(0.0) += weight;
    *in_deg.entry(to.to_string()).or_insert(0.0) += weight;
}

fn lookup_cosine_aff(
    edges: &HashMap<String, Vec<(String, f32)>>,
    out_deg: &HashMap<String, f32>,
    in_deg: &HashMap<String, f32>,
    from: &str,
    to: &str,
) -> f32 {
    let Some(list) = edges.get(from) else {
        return 0.0;
    };
    let Some((_, c)) = list.iter().find(|(dst, _)| dst == to) else {
        return 0.0;
    };
    let co = out_deg.get(from).copied().unwrap_or(0.0);
    let ci = in_deg.get(to).copied().unwrap_or(0.0);
    const SMOOTH: f32 = 3.0;
    (*c / ((co + SMOOTH) * (ci + SMOOTH)).sqrt()).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WaveMode {
    Familiar,
    #[default]
    Balanced,
    Discovery,
}

impl WaveMode {
    pub fn index(self) -> usize {
        match self {
            WaveMode::Familiar => 0,
            WaveMode::Balanced => 1,
            WaveMode::Discovery => 2,
        }
    }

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

/// Persistent taste profile combining ARGUS, Sona, SASRec, and Yambda-5B:
/// - Multi-centroid long-term taste (spherical k-means + gated promotion from StagingBuffer)
/// - Target-Aware Sequential Attention over last 32 session events (split positive / negative)
/// - First-order TransitionGraph for session trajectory continuity
/// - Prior-Leaking Ridge LinUCB + per-mode BucketBandit (zero covariance windup)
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

    // --- Wave v3 Dual-Horizon & Sequential Modeling ---
    pub long_centroids: Vec<Vec<f32>>,
    pub tod_centroids: Vec<Vec<f32>>,
    pub short_vec: Vec<f32>,
    pub session_events: VecDeque<SessionEvent>,
    pub staging_clusters: Vec<StagingCluster>,
    pub transitions: TransitionGraph,
    pub current_session_id: u32,
    pub last_session_unix: i64,
    pub session_positive_streak: u32,
    pub consecutive_skips: u32,
    pub bootstrapped_liked_count: usize,
    pub recent_seed_ids: VecDeque<String>,

    // --- Online Contextual Bandits ---
    pub linucb: LinUcbRanker,
    pub mode_bucket_bandits: Vec<BucketBandit>,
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
            session_events: VecDeque::new(),
            staging_clusters: Vec::new(),
            transitions: TransitionGraph::default(),
            current_session_id: 1,
            last_session_unix: 0,
            session_positive_streak: 0,
            consecutive_skips: 0,
            bootstrapped_liked_count: 0,
            recent_seed_ids: VecDeque::new(),
            linucb: LinUcbRanker::default(),
            mode_bucket_bandits: vec![BucketBandit::default(); 3],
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

    pub fn ensure_dimensions(&mut self) {
        if self.short_vec.len() != EMBED_DIM {
            self.short_vec = vec![0.0; EMBED_DIM];
        }
        if self.tod_centroids.len() != 4 {
            self.tod_centroids = vec![vec![0.0; EMBED_DIM]; 4];
        }
        for c in &mut self.tod_centroids {
            if c.len() != EMBED_DIM {
                *c = vec![0.0; EMBED_DIM];
            }
        }
        // Gracefully migrate from older 64-dim profiles by clearing mismatched vectors.
        self.long_centroids.retain(|c| c.len() == EMBED_DIM);
        self.session_events.retain(|e| e.embedding.len() == EMBED_DIM);
        self.staging_clusters.retain(|c| c.centroid.len() == EMBED_DIM);
        if self.mode_bucket_bandits.len() != 3 {
            self.mode_bucket_bandits = vec![BucketBandit::default(); 3];
        }
        self.linucb.ensure_valid();
    }

    pub fn bucket_bandit(&self, mode: WaveMode) -> &BucketBandit {
        self.mode_bucket_bandits
            .get(mode.index())
            .unwrap_or(&self.mode_bucket_bandits[0])
    }

    pub fn bucket_bandit_mut(&mut self, mode: WaveMode) -> &mut BucketBandit {
        self.ensure_dimensions();
        &mut self.mode_bucket_bandits[mode.index()]
    }

    /// Detects session boundaries (> 45 min gap), increments `current_session_id`,
    /// decays ephemeral mood smoothly toward the nearest long-term centroid, and prunes stale staging clusters.
    pub fn advance_session_clock(&mut self, now: i64) {
        self.ensure_dimensions();
        if self.last_session_unix > 0 && now > self.last_session_unix {
            let elapsed_secs = now - self.last_session_unix;
            if elapsed_secs > SESSION_GAP_SECS {
                self.current_session_id = self.current_session_id.saturating_add(1);
                self.session_positive_streak = 0;
                self.consecutive_skips = 0;
                self.short_vec = vec![0.0; EMBED_DIM];
            } else if elapsed_secs > 60 {
                let elapsed_mins = elapsed_secs as f32 / 60.0;
                let gamma = 0.5_f32.powf(elapsed_mins / 45.0);
                let cur_short = self.short_embedding();
                if l2_norm(&cur_short) > 1e-4 {
                    let anchor = self.nearest_long_centroid(&cur_short);
                    if l2_norm(&anchor) > 1e-4 {
                        self.short_vec = blend_normalized(&anchor, &cur_short, gamma).to_vec();
                    }
                }
            }
        }
        self.staging_clusters
            .retain(|c| now.saturating_sub(c.last_unix) <= STAGING_TTL_SECS);
        self.last_session_unix = now;
    }

    pub fn nearest_long_centroid(&self, probe: &Embedding) -> Embedding {
        if self.long_centroids.is_empty() {
            return [0.0; EMBED_DIM];
        }
        let mut best = slice_to_embed(&self.long_centroids[0]);
        let mut best_sim = f32::NEG_INFINITY;
        for c in &self.long_centroids {
            let e = slice_to_embed(c);
            let s = dot_embed(&e, probe);
            if s > best_sim {
                best_sim = s;
                best = e;
            }
        }
        best
    }

    pub fn short_embedding(&self) -> Embedding {
        slice_to_embed(&self.short_vec)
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
            .map(|c| dot_embed(&slice_to_embed(c), emb))
            .fold(f32::NEG_INFINITY, f32::max)
            .clamp(-1.0, 1.0)
    }

    /// Target-Aware Scaled Dot-Product Attention (SASRec / DIN / ARGUS) over last `L <= 32` session events.
    /// Splits positive attention `I+` from targeted negative repulsion `I-` so multi-intent sessions,
    /// sudden pivots, and fast skips work with zero antipodal drift.
    pub fn seq_attention_score(&self, cand_emb: &Embedding, now: i64) -> (f32, f32) {
        if self.session_events.is_empty() {
            return (0.0, 0.0);
        }
        let len = self.session_events.len();
        const TAU_POS: f32 = 0.20;
        const THETA_NEG: f32 = 0.25;
        const TIME_HALF_LIFE_SECS: f32 = 1800.0;
        const POS_GAMMA: f32 = 0.78;

        let mut pos_logits: Vec<(f32, f32, f32)> = Vec::new(); // (z_i, r_i, sim_pos)
        let mut max_z = f32::NEG_INFINITY;
        let mut s_neg = 0.0_f32;

        for (idx, ev) in self.session_events.iter().enumerate() {
            if ev.embedding.len() != EMBED_DIM {
                continue;
            }
            let age_secs = now.saturating_sub(ev.timestamp_unix).max(0) as f32;
            let time_decay = (-std::f32::consts::LN_2 * age_secs / TIME_HALF_LIFE_SECS).exp();
            let pos_decay = POS_GAMMA.powi((len - 1 - idx) as i32);
            let rho = (time_decay * pos_decay).max(1e-4);

            let ev_emb = slice_to_embed(&ev.embedding);
            let sim = dot_embed(cand_emb, &ev_emb);

            if ev.reward > 0.0 {
                let z = sim / TAU_POS + rho.ln();
                if z > max_z {
                    max_z = z;
                }
                pos_logits.push((z, ev.reward, sim.max(0.0)));
            } else if ev.reward < 0.0 {
                let rep = rho * ev.reward.abs() * (sim - THETA_NEG).max(0.0);
                if rep > s_neg {
                    s_neg = rep;
                }
            }
        }

        let s_pos = if pos_logits.is_empty() {
            0.0
        } else {
            let mut denom = 0.0_f32;
            let mut num = 0.0_f32;
            for (z, r, sim_pos) in pos_logits {
                let w = (z - max_z).exp();
                denom += w;
                num += w * r * sim_pos;
            }
            if denom > 1e-6 { num / denom } else { 0.0 }
        };

        (s_pos, s_neg)
    }

    /// Returns up to 3 most recent positive `(track_key, primary_artist)` pairs for transition scoring.
    pub fn recent_positive_pairs(&self) -> Vec<(String, Option<String>)> {
        self.session_events
            .iter()
            .rev()
            .filter(|e| e.reward > 0.4)
            .take(3)
            .map(|e| (e.track_key.clone(), e.primary_artist.clone()))
            .collect()
    }

    /// Adaptive short-term mood weight based on session coherence & positive streak (0..0.55).
    pub fn dynamic_short_weight(&self) -> f32 {
        let pos: Vec<Embedding> = self
            .session_events
            .iter()
            .rev()
            .filter(|e| e.reward > 0.4 && e.embedding.len() == EMBED_DIM)
            .take(3)
            .map(|e| slice_to_embed(&e.embedding))
            .collect();
        if pos.is_empty() {
            return 0.0;
        }
        let n_pos = self.session_positive_streak.max(pos.len() as u32) as f32;
        let coh = if pos.len() >= 2 {
            let mut sum = 0.0_f32;
            let mut cnt = 0.0_f32;
            for i in 0..pos.len() {
                for j in (i + 1)..pos.len() {
                    sum += dot_embed(&pos[i], &pos[j]);
                    cnt += 1.0;
                }
            }
            sum / cnt.max(1.0)
        } else {
            0.55
        };
        let coh_factor = ((coh - 0.25) / 0.50).clamp(0.25, 1.0);
        0.55 * (1.0 - (-n_pos / 3.0).exp()) * coh_factor
    }

    /// Adaptive softmax temperature for exploration (ARGUS):
    /// rises on steady positive listens, tightens immediately on consecutive skips.
    pub fn adaptive_temperature(&self, mode: WaveMode) -> f32 {
        let base: f32 = match mode {
            WaveMode::Familiar => 0.22,
            WaveMode::Balanced => 0.40,
            WaveMode::Discovery => 0.65,
        };
        if self.consecutive_skips >= 2 {
            (base * 0.45).max(0.14)
        } else {
            let streak = (self.session_positive_streak.min(8) as f32) * 0.035;
            (base + streak).min(0.95)
        }
    }

    /// Three-tier gated mood vs. taste update:
    /// - Always records into `session_events` (for `SeqAttn`) and updates ephemeral `short_vec`.
    /// - Only updates `long_centroids` directly if in-taste (`a_long >= 0.55`) AND no temporary context filter is overriding taste;
    ///   otherwise stages into `staging_clusters` and promotes only after multi-session or organic confirmation!
    #[allow(clippy::too_many_arguments)]
    pub fn observe_event(
        &mut self,
        track_key: &str,
        artist_opt: Option<String>,
        emb: &Embedding,
        reward: f32,
        is_organic: bool,
        is_explicit_like: bool,
        has_context_filter: bool,
        is_real_skip: bool,
        now: i64,
    ) {
        self.advance_session_clock(now);
        if l2_norm(emb) < 1e-5 {
            return;
        }

        // Record first-order transition if previous positive event was in the same session.
        if reward >= 0.55
            && let Some(prev) = self
                .session_events
                .iter()
                .rev()
                .find(|e| e.reward >= 0.55 && now.saturating_sub(e.timestamp_unix) <= 1800)
        {
            let prev_k = prev.track_key.clone();
            let prev_a = prev.primary_artist.clone();
            self.transitions.record_transition(
                &prev_k,
                track_key,
                prev_a.as_deref(),
                artist_opt.as_deref(),
                reward.clamp(0.5, 1.5),
            );
        }

        // Push ordered event into sequential attention buffer.
        self.session_events.push_back(SessionEvent {
            track_key: track_key.to_string(),
            primary_artist: artist_opt,
            embedding: emb.to_vec(),
            reward: reward.clamp(-1.0, 1.0),
            timestamp_unix: now,
        });
        while self.session_events.len() > MAX_SESSION_EVENTS {
            self.session_events.pop_front();
        }

        if reward > 0.0 {
            self.consecutive_skips = 0;
            self.session_positive_streak = self.session_positive_streak.saturating_add(1);

            // Always update ephemeral session mood vector.
            let cur_short = self.short_embedding();
            self.short_vec =
                blend_normalized(&cur_short, emb, (0.25 * reward).clamp(0.10, 0.45)).to_vec();

            // Update Time-of-Day centroid gently.
            let tod_idx = TimeOfDay::current().index();
            let cur_tod = slice_to_embed(&self.tod_centroids[tod_idx]);
            self.tod_centroids[tod_idx] =
                blend_normalized(&cur_tod, emb, (0.05 * reward).clamp(0.02, 0.12)).to_vec();

            // Gated Long-Term Taste Update (prevents temporary mood shifts from corrupting long-term taste!).
            let a_long = self.long_term_similarity(emb);
            if self.long_centroids.is_empty() && (is_organic || is_explicit_like) {
                self.long_centroids.push(emb.to_vec());
            } else if !has_context_filter && a_long >= 0.55 && !self.long_centroids.is_empty() {
                // Branch 1: In-Taste reinforcement (gentle step).
                let best_idx = self.best_long_centroid_index(emb);
                let cur = slice_to_embed(&self.long_centroids[best_idx]);
                let eta = (0.03 * reward * if is_organic { 1.4 } else { 1.0 }).clamp(0.01, 0.06);
                self.long_centroids[best_idx] = blend_normalized(&cur, emb, eta).to_vec();
            } else {
                // Branch 2: Off-Taste / Temporary Mood -> Staging Buffer with Promotion Gate.
                self.stage_and_maybe_promote(emb, is_organic, is_explicit_like, now);
            }
        } else if is_real_skip {
            self.session_positive_streak = 0;
            self.consecutive_skips = self.consecutive_skips.saturating_add(1);
        }
    }

    fn best_long_centroid_index(&self, emb: &Embedding) -> usize {
        let mut best_idx = 0;
        let mut best_sim = f32::NEG_INFINITY;
        for (i, c) in self.long_centroids.iter().enumerate() {
            let s = dot_embed(&slice_to_embed(c), emb);
            if s > best_sim {
                best_sim = s;
                best_idx = i;
            }
        }
        best_idx
    }

    fn stage_and_maybe_promote(
        &mut self,
        emb: &Embedding,
        is_organic: bool,
        is_explicit_like: bool,
        now: i64,
    ) {
        let sid = self.current_session_id;
        let mut matched_idx = None;
        let mut best_sim = 0.62_f32;
        for (i, sc) in self.staging_clusters.iter().enumerate() {
            let s = dot_embed(&slice_to_embed(&sc.centroid), emb);
            if s >= best_sim {
                best_sim = s;
                matched_idx = Some(i);
            }
        }

        let idx = if let Some(i) = matched_idx {
            let sc = &mut self.staging_clusters[i];
            let cur = slice_to_embed(&sc.centroid);
            sc.centroid = blend_normalized(&cur, emb, 0.25).to_vec();
            sc.plays = sc.plays.saturating_add(1);
            if is_organic {
                sc.organic_plays = sc.organic_plays.saturating_add(1);
            }
            if is_explicit_like {
                sc.likes = sc.likes.saturating_add(1);
            }
            if !sc.session_ids.contains(&sid) {
                sc.session_ids.push(sid);
            }
            sc.last_unix = now;
            i
        } else {
            if self.staging_clusters.len() >= MAX_STAGING_CLUSTERS {
                // Evict stalest cluster
                if let Some((evict_i, _)) = self
                    .staging_clusters
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, c)| c.last_unix)
                {
                    self.staging_clusters.remove(evict_i);
                }
            }
            self.staging_clusters.push(StagingCluster {
                centroid: emb.to_vec(),
                plays: 1,
                organic_plays: if is_organic { 1 } else { 0 },
                likes: if is_explicit_like { 1 } else { 0 },
                session_ids: vec![sid],
                last_unix: now,
            });
            self.staging_clusters.len() - 1
        };

        let sc = &self.staging_clusters[idx];
        let sessions = sc.session_ids.len();
        let confirmed = (sessions >= 2 && sc.plays >= 3)
            || (sessions >= 2 && sc.likes >= 2)
            || sc.organic_plays >= 3;

        if confirmed {
            let promoted = slice_to_embed(&sc.centroid);
            let eta = (0.04 * sessions.max(1) as f32).min(0.15);
            self.staging_clusters.remove(idx);
            if self.long_centroids.len() < MAX_LONG_CENTROIDS {
                self.long_centroids.push(promoted.to_vec());
            } else {
                let target_idx = self.best_long_centroid_index(&promoted);
                let cur = slice_to_embed(&self.long_centroids[target_idx]);
                self.long_centroids[target_idx] = blend_normalized(&cur, &promoted, eta).to_vec();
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

    /// Yambda-5B continuous completion-ratio feedback (`played_ratio` can exceed `1.0` on loops/rewinds).
    #[allow(clippy::too_many_arguments)]
    pub fn record_listen_outcome(
        &mut self,
        track: &Track,
        features: Option<&TrackFeatures>,
        played_ratio: f32,
        is_organic: bool,
        has_context_filter: bool,
        mode: WaveMode,
        bucket: Option<NoveltyBucket>,
        bandit_features: Option<&[f32; BANDIT_DIM]>,
    ) {
        let reward = yambda_completion_reward(played_ratio);
        let organic_mult = if is_organic { 1.5 } else { 1.0 };
        let is_real_skip = played_ratio < 0.25;

        if played_ratio >= 0.50 {
            self.total_finishes = self.total_finishes.saturating_add(1);
        } else if is_real_skip {
            self.total_skips = self.total_skips.saturating_add(1);
        }

        bump_score(&mut self.track_scores, track.key(), reward * 1.4 * organic_mult);
        for (idx, artist) in split_artists(&track.artist).into_iter().enumerate() {
            let w = if idx == 0 { 0.75 } else { 0.40 };
            bump_score(&mut self.artist_scores, artist, reward * w * organic_mult);
        }

        let emb = compute_track_embedding(track, features);
        self.observe_event(
            &track.key(),
            primary_artist(&track.artist),
            &emb,
            reward,
            is_organic,
            false,
            has_context_filter,
            is_real_skip,
            now_unix(),
        );

        let clamped_r = reward.clamp(-1.0, 1.0);
        if let Some(b) = bucket {
            self.bucket_bandit_mut(mode).update(b, clamped_r);
        }
        if let Some(x) = bandit_features {
            self.linucb.update(x, clamped_r);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_like_with_features(
        &mut self,
        track: &Track,
        features: Option<&TrackFeatures>,
        liked: bool,
        has_context_filter: bool,
        mode: WaveMode,
        bucket: Option<NoveltyBucket>,
        bandit_features: Option<&[f32; BANDIT_DIM]>,
    ) {
        let key = track.key();
        // Symmetric like/unlike prevents score farming and never increments consecutive_skips.
        let delta_t = if liked { 2.5 } else { -2.5 };
        let delta_a = if liked { 1.5 } else { -1.5 };
        if liked {
            self.disliked_keys.remove(&key);
            self.total_likes = self.total_likes.saturating_add(1);
        } else {
            self.total_likes = self.total_likes.saturating_sub(1);
        }
        bump_score(&mut self.track_scores, key.clone(), delta_t);
        for artist in split_artists(&track.artist) {
            bump_score(&mut self.artist_scores, artist, delta_a);
        }

        let emb = compute_track_embedding(track, features);
        if liked {
            self.observe_event(
                &key,
                primary_artist(&track.artist),
                &emb,
                1.0,
                true,
                true,
                has_context_filter,
                false,
                now_unix(),
            );
        }

        if let Some(b) = bucket {
            self.bucket_bandit_mut(mode)
                .update(b, if liked { 1.0 } else { -0.4 });
        }
        if let Some(x) = bandit_features {
            self.linucb.update(x, if liked { 1.0 } else { -0.4 });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_dislike_with_features(
        &mut self,
        track: &Track,
        features: Option<&TrackFeatures>,
        has_context_filter: bool,
        mode: WaveMode,
        bucket: Option<NoveltyBucket>,
        bandit_features: Option<&[f32; BANDIT_DIM]>,
    ) {
        let key = track.key();
        self.disliked_keys.insert(key.clone());
        self.total_dislikes = self.total_dislikes.saturating_add(1);
        bump_score(&mut self.track_scores, key.clone(), -5.0);
        for (idx, artist) in split_artists(&track.artist).into_iter().enumerate() {
            let w = if idx == 0 { -2.0 } else { -1.0 };
            bump_score(&mut self.artist_scores, artist, w);
        }
        let emb = compute_track_embedding(track, features);
        self.observe_event(
            &key,
            primary_artist(&track.artist),
            &emb,
            -1.0,
            false,
            false,
            has_context_filter,
            true,
            now_unix(),
        );

        if let Some(b) = bucket {
            self.bucket_bandit_mut(mode).update(b, -1.0);
        }
        if let Some(x) = bandit_features {
            self.linucb.update(x, -1.0);
        }
    }

    /// 3-iteration Spherical K-Means bootstrap over liked & recent tracks.
    /// Runs when `long_centroids` is empty OR when liked library grew significantly (>= 8 new likes),
    /// and NEVER pollutes `tod_centroids` or `short_vec`!
    pub fn bootstrap_from_library(
        &mut self,
        liked: &[Track],
        recent: &[Track],
        features_map: &HashMap<String, TrackFeatures>,
    ) {
        self.ensure_dimensions();
        let should_run = self.long_centroids.is_empty()
            || (liked.len() >= 4
                && liked.len().abs_diff(self.bootstrapped_liked_count) >= 8);
        if !should_run {
            return;
        }

        let embeddings: Vec<Embedding> = liked
            .iter()
            .take(80)
            .chain(recent.iter().take(20))
            .map(|t| compute_track_embedding(t, features_map.get(&t.key())))
            .filter(|e| l2_norm(e) > 1e-4)
            .collect();

        if embeddings.is_empty() {
            return;
        }

        let k = (embeddings.len() / 5).clamp(1, MAX_LONG_CENTROIDS);
        // Farthest-point initialization (k-means++ deterministic)
        let mut centroids: Vec<Embedding> = Vec::with_capacity(k);
        centroids.push(embeddings[0]);
        while centroids.len() < k {
            let mut farthest_idx = 0;
            let mut min_max_sim = f32::INFINITY;
            for (i, e) in embeddings.iter().enumerate() {
                let max_sim = centroids
                    .iter()
                    .map(|c| dot_embed(c, e))
                    .fold(f32::NEG_INFINITY, f32::max);
                if max_sim < min_max_sim {
                    min_max_sim = max_sim;
                    farthest_idx = i;
                }
            }
            centroids.push(embeddings[farthest_idx]);
        }

        // 3 spherical k-means refinement iterations
        for _ in 0..3 {
            let mut sums = vec![[0.0_f32; EMBED_DIM]; k];
            let mut counts = vec![0usize; k];
            for e in &embeddings {
                let mut best_c = 0;
                let mut best_s = f32::NEG_INFINITY;
                for (ci, c) in centroids.iter().enumerate() {
                    let s = dot_embed(c, e);
                    if s > best_s {
                        best_s = s;
                        best_c = ci;
                    }
                }
                counts[best_c] += 1;
                for d in 0..EMBED_DIM {
                    sums[best_c][d] += e[d];
                }
            }
            for ci in 0..k {
                if counts[ci] > 0 {
                    centroids[ci] = l2_normalize(sums[ci]);
                }
            }
        }

        self.long_centroids = centroids.into_iter().map(|c| c.to_vec()).collect();
        self.bootstrapped_liked_count = liked.len();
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
                *weights.entry(a).or_insert(0.0) += 2.0;
            }
        }
        for t in liked.iter().take(80) {
            for a in split_artists(&t.artist) {
                *weights.entry(a).or_insert(0.0) += 1.2;
            }
        }
        // Apply both positive AND negative artist_scores so disliked artists are suppressed.
        for (artist, sc) in &self.artist_scores {
            *weights.entry(artist.clone()).or_insert(0.0) += *sc * 0.85;
        }

        let seed = jitter_seed();
        let mut ranked: Vec<(String, f32)> = weights
            .into_iter()
            .filter(|(name, w)| !name.is_empty() && name != "unknown artist" && *w > 0.2)
            .map(|(name, w)| {
                // Log-dampen dominant artists so they don't permanently monopolize seed_artists[0].
                let damped = (1.0 + w).ln() + pseudo_jitter(&name, seed) * 1.4;
                (name, damped)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        ranked
            .into_iter()
            .take(max_count)
            .map(|(name, _)| name)
            .collect()
    }

    #[cfg(test)]
    pub fn record_like(&mut self, track: &Track, liked: bool) {
        self.record_like_with_features(track, None, liked, false, WaveMode::Balanced, None, None);
    }

    #[cfg(test)]
    pub fn record_skip(&mut self, track: &Track, position_ms: u64) {
        let dur = track.duration_ms.max(1) as f32;
        let ratio = (position_ms as f32 / dur).clamp(0.0, 1.0);
        if ratio < 0.35 || position_ms < 25_000 {
            self.record_listen_outcome(
                track,
                None,
                ratio.min(0.12),
                false,
                false,
                WaveMode::Balanced,
                None,
                None,
            );
        }
    }

    #[cfg(test)]
    pub fn record_dislike(&mut self, track: &Track) {
        self.record_dislike_with_features(track, None, false, WaveMode::Balanced, None, None);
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
        (1.0 + 0.3 * played_ratio.ln()).min(1.6)
    }
}

fn bump_score(map: &mut HashMap<String, f32>, key: String, delta: f32) {
    let entry = map.entry(key).or_insert(0.0);
    *entry = (*entry + delta).clamp(-10.0, 20.0);
}

pub fn slice_to_embed(slice: &[f32]) -> Embedding {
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
    ((splitmix64(hash) >> 40) as f32) / ((1u32 << 24) as f32)
}
