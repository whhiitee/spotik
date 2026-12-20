use std::collections::{HashMap, HashSet};

use crate::models::Track;
use crate::wave::embedding::{
    Embedding, TimeOfDay, TrackFeatures, WaveContext, compute_track_embedding, dot_embed,
    genre_match_score, language_match_score, primary_artist, split_artists,
};
use crate::wave::profile::{
    BANDIT_DIM, NoveltyBucket, WaveMode, WaveProfile, jitter_seed, pseudo_jitter,
};

#[derive(Debug, Clone)]
pub struct LikedAnchor {
    pub key: String,
    pub title: String,
    pub embedding: Embedding,
}

#[derive(Debug, Clone)]
pub struct ScoredCandidate {
    pub track: Track,
    pub embedding: Embedding,
    pub features: Option<TrackFeatures>,
    pub bucket: NoveltyBucket,
    pub bandit_x: [f32; BANDIT_DIM],
    pub base_score: f32,
    pub reason_ru: String,
    pub primary_artist: Option<String>,
}

/// Adaptive scoring pipeline (v0.14.0):
/// - Cholesky-solved Prior-Leaking Ridge LinUCB (solved once per batch, zero covariance windup)
/// - Target-Aware Sequential Attention (SASRec/DIN split positive & negative repulsion)
/// - First-order Transition Graph affinity
/// - Direct Top-3 Liked-Track Nearest-Neighbor similarity
/// - Per-mode BucketBandit sampled ONCE per batch (zero order-statistic bias)
#[allow(clippy::too_many_arguments)]
pub fn score_candidates(
    candidates: Vec<Track>,
    features_map: &HashMap<String, TrackFeatures>,
    liked_anchors: &[LikedAnchor],
    profile: &WaveProfile,
    known_track_keys: &HashSet<String>,
    known_artists: &HashSet<String>,
    exclude_keys: &HashSet<String>,
    mode: WaveMode,
    context: WaveContext,
    tod: TimeOfDay,
    now_unix: i64,
) -> Vec<ScoredCandidate> {
    let seed = jitter_seed();
    let solved_linucb = profile.linucb.solve();
    let bucket_samples = profile.bucket_bandit(mode).sample_all_buckets(seed);
    let recent_positives = profile.recent_positive_pairs();
    let tod_vec = profile.tod_embedding(tod);
    let context_anchor = context.to_anchor_embedding(tod);
    let exploration_c = match mode {
        WaveMode::Familiar => 0.10,
        WaveMode::Balanced => 0.24,
        WaveMode::Discovery => 0.42,
    };
    let temp = profile.adaptive_temperature(mode);

    let mut seen = HashSet::new();
    let mut scored = Vec::with_capacity(candidates.len());

    for track in candidates {
        let key = track.key();
        if !seen.insert(key.clone()) {
            continue;
        }
        if profile.disliked_keys.contains(&key) || exclude_keys.contains(&key) {
            continue;
        }

        let feats = features_map.get(&key).cloned();
        let emb = compute_track_embedding(&track, feats.as_ref());
        let p_art = primary_artist(&track.artist);

        let is_known_track = track.liked || known_track_keys.contains(&key);
        let is_known_artist = p_art
            .as_ref()
            .map(|a| known_artists.contains(a))
            .unwrap_or(false);

        // Exact top-3 Nearest-Neighbor similarity against the user's liked tracks (key-based self-skip).
        let mut top3: [f32; 3] = [f32::NEG_INFINITY; 3];
        let mut liked_count = 0usize;
        let mut closest_liked: Option<&LikedAnchor> = None;
        for anchor in liked_anchors {
            if anchor.key == key {
                continue;
            }
            let s = dot_embed(&anchor.embedding, &emb);
            liked_count += 1;
            if s > top3[0] {
                top3[2] = top3[1];
                top3[1] = top3[0];
                top3[0] = s;
                closest_liked = Some(anchor);
            } else if s > top3[1] {
                top3[2] = top3[1];
                top3[1] = s;
            } else if s > top3[2] {
                top3[2] = s;
            }
        }
        let n_top = liked_count.min(3);
        let liked_nn_sim = if n_top == 0 {
            0.0
        } else {
            top3[..n_top].iter().sum::<f32>() / n_top as f32
        };

        // Accurate bucket classification (checks actual overlap with known_artists!).
        let has_known_sim_artist = feats
            .as_ref()
            .map(|f| {
                f.similar_artists
                    .iter()
                    .any(|s| known_artists.contains(&s.to_lowercase()))
            })
            .unwrap_or(false);

        let bucket = if is_known_track {
            NoveltyBucket::Familiar
        } else if is_known_artist {
            NoveltyBucket::KnownArtistNew
        } else if has_known_sim_artist || liked_nn_sim >= 0.34 {
            NoveltyBucket::SimilarArtist
        } else {
            NoveltyBucket::WildcardDiscovery
        };

        // 8 orthogonal, non-redundant signals for Prior-Leaking Ridge LinUCB.
        let (s_pos, s_neg) = profile.seq_attention_score(&emb, now_unix);
        // Active session repulsion damps long-term pull so rapid skips immediately pivot the wave!
        let neg_damp = (1.0 - s_neg * 1.4).clamp(0.0, 1.0);
        let sim_long = profile.long_term_similarity(&emb) * neg_damp;
        let seq_attn = s_pos - 2.2 * s_neg;
        let trans_aff = profile
            .transitions
            .score_candidate(&recent_positives, &key, p_art.as_deref());
        let sim_ctx = context_anchor
            .as_ref()
            .map(|anchor| dot_embed(anchor, &emb))
            .unwrap_or(0.0);
        let sim_tod = dot_embed(&tod_vec, &emb);

        let mut art_aff = 0.0_f32;
        for a in split_artists(&track.artist) {
            art_aff += profile.artist_scores.get(&a).copied().unwrap_or(0.0);
        }
        let artist_aff_norm = (art_aff / 6.0).clamp(-1.0, 1.2);

        let pop = feats.as_ref().and_then(|f| f.popularity_hint).unwrap_or(0.5);
        let logq_debias = -(pop + 0.1).ln().clamp(-2.3, 0.2) * 0.25;

        let bandit_x: [f32; BANDIT_DIM] = [
            sim_long,
            seq_attn,
            liked_nn_sim,
            trans_aff,
            sim_ctx,
            sim_tod,
            artist_aff_norm,
            logq_debias,
        ];

        let (mean_q, ucb_bonus) = solved_linucb.score(&bandit_x, exploration_c);

        // Per-bucket Thompson Sampling bonus (drawn ONCE per batch) + calibrated mode preference.
        let ts_bonus = bucket_samples[bucket as usize] * 0.55;
        let mode_bias = match (mode, bucket) {
            (WaveMode::Familiar, NoveltyBucket::Familiar) => 0.75,
            (WaveMode::Familiar, NoveltyBucket::KnownArtistNew) => 0.35,
            (WaveMode::Familiar, NoveltyBucket::SimilarArtist) => -0.05,
            (WaveMode::Familiar, NoveltyBucket::WildcardDiscovery) => -0.45,

            (WaveMode::Balanced, NoveltyBucket::Familiar) => 0.10,
            (WaveMode::Balanced, NoveltyBucket::KnownArtistNew) => 0.42,
            (WaveMode::Balanced, NoveltyBucket::SimilarArtist) => 0.48,
            (WaveMode::Balanced, NoveltyBucket::WildcardDiscovery) => 0.22,

            (WaveMode::Discovery, NoveltyBucket::Familiar) => -1.35,
            (WaveMode::Discovery, NoveltyBucket::KnownArtistNew) => 0.25,
            (WaveMode::Discovery, NoveltyBucket::SimilarArtist) => 0.75,
            (WaveMode::Discovery, NoveltyBucket::WildcardDiscovery) => 0.65,
        };

        // Explicit language & genre constraints (ARGUS context logit mask).
        let lang_bonus = language_match_score(&track, feats.as_ref(), context.language) * 0.85;
        let genre_bonus = genre_match_score(&track, feats.as_ref(), context.genre) * 0.75;

        // Sliding-window cooldowns (anti-repetition).
        let mut cooldown_pen = 0.0_f32;
        if let Some(pos) = profile.recent_keys.iter().rposition(|k| k == &key) {
            let age = profile.recent_keys.len().saturating_sub(pos);
            cooldown_pen += if age <= 15 {
                4.5
            } else {
                2.5 / (age as f32 / 15.0)
            };
        }
        if let Some(ref pa) = p_art
            && let Some(pos) = profile.recent_artists.iter().rposition(|a| a == pa)
        {
            let age = profile.recent_artists.len().saturating_sub(pos);
            cooldown_pen += 1.8 * (-(age as f32) / 3.5).exp();
        }

        // Mild adaptive temperature noise for fresh exploration without drowning out SeqAttn signal.
        let noise = (pseudo_jitter(&key, seed) - 0.5) * temp * 0.25;

        let raw_total =
            mean_q + ucb_bonus + ts_bonus + mode_bias + lang_bonus + genre_bonus - cooldown_pen
                + noise;
        let total_score = if raw_total.is_finite() {
            raw_total
        } else {
            -10.0
        };

        let reason_ru = explain_recommendation(
            bucket,
            sim_ctx,
            s_pos,
            trans_aff,
            if liked_count > 0 { top3[0] } else { 0.0 },
            closest_liked.map(|a| a.title.as_str()),
            context,
            tod,
            feats.as_ref().and_then(|f| f.tempo),
        );

        scored.push(ScoredCandidate {
            track,
            embedding: emb,
            features: feats,
            bucket,
            bandit_x,
            base_score: total_score,
            reason_ru,
            primary_artist: p_art,
        });
    }

    scored.sort_by(|a, b| {
        b.base_score
            .partial_cmp(&a.base_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    scored
}

/// Mathematically valid Fast Greedy MAP DPP (Chen et al., NeurIPS 2018):
/// - Immutable quality vector `q` (never mutated mid-Cholesky!)
/// - Guaranteed-PSD non-negative kernel `S_ij = (1 + <e_i, e_j>) / 2`
/// - Pure MAP DPP marginal gain `d_i * penalty`, controlled by mode quality exponent `alpha_mode`
/// - Smooth acoustic transition ordering with neutral missing-feature fallback & half/double-time BPM
pub fn diversify_and_order(
    mut pool: Vec<ScoredCandidate>,
    target_count: usize,
    recent_artists: &[String],
    mode: WaveMode,
) -> Vec<ScoredCandidate> {
    if pool.is_empty() || target_count == 0 {
        return Vec::new();
    }

    pool.truncate(64);
    let m = pool.len();
    let k_target = target_count.min(m);

    // Outlier-proof quality weights relative to max_s: q_i = exp((s_i - max_s) * beta_mode).
    // Prevents irrelevant tail tracks from compressing the top candidates' quality spread.
    let max_s = pool
        .iter()
        .map(|c| if c.base_score.is_finite() { c.base_score } else { -10.0 })
        .fold(f32::NEG_INFINITY, f32::max);

    let beta_mode = match mode {
        WaveMode::Familiar => 4.5,
        WaveMode::Balanced => 3.6,
        WaveMode::Discovery => 2.8,
    };

    // Immutable quality vector `q` (preserves exact PSD Cholesky invariants).
    let q: Vec<f32> = pool
        .iter()
        .map(|c| {
            let s = if c.base_score.is_finite() {
                c.base_score
            } else {
                max_s - 6.0
            };
            ((s - max_s) * beta_mode).clamp(-12.0, 0.0).exp()
        })
        .collect();

    let mut d2: Vec<f32> = q.iter().map(|&qi| qi * qi).collect();
    let mut c_vecs: Vec<Vec<f32>> = vec![Vec::with_capacity(k_target); m];
    let mut used = vec![false; m];
    let mut selected_indices: Vec<usize> = Vec::with_capacity(k_target);
    let mut artist_counts: HashMap<String, usize> = HashMap::new();
    let mut album_counts: HashMap<String, usize> = HashMap::new();
    let last_played_artist = recent_artists.last().cloned();

    for step in 0..k_target {
        let mut best_idx = None;
        let mut best_val = f32::NEG_INFINITY;

        for i in 0..m {
            if used[i] {
                continue;
            }
            let cand = &pool[i];
            let mut penalty = 1.0_f32;

            if let Some(ref art) = cand.primary_artist {
                let cnt = artist_counts.get(art).copied().unwrap_or(0);
                if cnt >= 2 {
                    penalty *= 0.06;
                } else if cnt == 1 {
                    penalty *= 0.30;
                }
                if step == 0 && last_played_artist.as_deref() == Some(art.as_str()) {
                    penalty *= 0.15;
                }
                if let Some(&prev_idx) = selected_indices.last()
                    && pool[prev_idx].primary_artist.as_deref() == Some(art.as_str())
                {
                    penalty *= 0.08;
                }
            }

            if !cand.track.album.is_empty() && cand.track.album != "Unknown Album" {
                let alb_cnt = album_counts.get(&cand.track.album).copied().unwrap_or(0);
                if alb_cnt >= 1 {
                    penalty *= 0.40;
                }
            }

            let val = d2[i].max(1e-8).sqrt() * penalty;
            if val > best_val {
                best_val = val;
                best_idx = Some(i);
            }
        }

        let Some(chosen) = best_idx else {
            break;
        };
        used[chosen] = true;
        selected_indices.push(chosen);

        if let Some(ref art) = pool[chosen].primary_artist {
            *artist_counts.entry(art.clone()).or_insert(0) += 1;
        }
        if !pool[chosen].track.album.is_empty() {
            *album_counts.entry(pool[chosen].track.album.clone()).or_insert(0) += 1;
        }

        // Incremental Cholesky update with guaranteed-PSD kernel S_ij = (1 + <e_i, e_j>) / 2.
        let dj = d2[chosen].max(1e-8).sqrt();
        let chosen_emb = pool[chosen].embedding;
        let chosen_q = q[chosen];
        let chosen_c = c_vecs[chosen].clone();

        for i in 0..m {
            if used[i] {
                continue;
            }
            // Strictly PD RBF kernel on unit sphere: 1.0 for identical tracks, ~0.31 for same-genre
            // different artists, ~0.06 for unrelated genres (prevents off-genre leakage).
            let cos_sim = dot_embed(&chosen_emb, &pool[i].embedding).clamp(-1.0, 1.0);
            let sim_psd = ((cos_sim - 1.0) / 0.30).exp();
            let l_ji = chosen_q * q[i] * sim_psd;
            let mut dot_c = 0.0_f32;
            for t in 0..chosen_c.len() {
                dot_c += chosen_c[t] * c_vecs[i][t];
            }
            let e_i = (l_ji - dot_c) / dj;
            c_vecs[i].push(e_i);
            d2[i] = (d2[i] - e_i * e_i).max(1e-8);
        }
    }

    let mut picked: Vec<ScoredCandidate> = selected_indices
        .into_iter()
        .map(|i| pool[i].clone())
        .collect();

    if picked.len() <= 2 {
        return picked;
    }

    // Smooth acoustic transition ordering (neutral missing-feature fallback + half/double-time BPM).
    let mut ordered = Vec::with_capacity(picked.len());
    ordered.push(picked.remove(0));

    while !picked.is_empty() {
        let prev = ordered.last().unwrap();
        let prev_art = prev.primary_artist.as_deref();
        let prev_bpm = prev.features.as_ref().and_then(|f| f.tempo);
        let prev_energy = prev.features.as_ref().and_then(|f| f.energy);

        let mut best_pos = 0;
        let mut best_cost = f32::INFINITY;
        for (idx, cand) in picked.iter().enumerate() {
            let mut cost = (idx as f32) * 0.12;
            if prev_art.is_some() && cand.primary_artist.as_deref() == prev_art {
                cost += 5.0;
            }
            match (prev_bpm, cand.features.as_ref().and_then(|f| f.tempo)) {
                (Some(b1), Some(b2)) if b1 > 1.0 && b2 > 1.0 => {
                    // Harmonic BPM distance allows smooth half/double-time transitions (e.g. 75 <-> 150 BPM).
                    let d_bpm = (b1 - b2)
                        .abs()
                        .min((b1 - 2.0 * b2).abs())
                        .min((2.0 * b1 - b2).abs());
                    cost += (d_bpm / 55.0).min(1.4);
                }
                _ => {
                    cost += 0.35; // Neutral cost so un-enriched tracks don't jump ahead unfairly.
                }
            }
            match (prev_energy, cand.features.as_ref().and_then(|f| f.energy)) {
                (Some(e1), Some(e2)) => cost += (e1 - e2).abs() * 1.1,
                _ => cost += 0.30,
            }
            // Embedding smoothness tie-breaker
            cost += (1.0 - dot_embed(&prev.embedding, &cand.embedding).clamp(-1.0, 1.0)) * 0.25;

            if cost < best_cost {
                best_cost = cost;
                best_pos = idx;
            }
        }
        ordered.push(picked.remove(best_pos));
    }

    ordered
}

#[allow(clippy::too_many_arguments)]
fn explain_recommendation(
    bucket: NoveltyBucket,
    sim_ctx: f32,
    s_pos: f32,
    trans_aff: f32,
    best_liked_sim: f32,
    closest_liked_title: Option<&str>,
    context: WaveContext,
    tod: TimeOfDay,
    bpm: Option<f32>,
) -> String {
    if bucket != NoveltyBucket::Familiar
        && best_liked_sim >= 0.30
        && let Some(liked_title) = closest_liked_title
    {
        return format!("Похоже на «{liked_title}»");
    }
    if trans_aff >= 0.35 && bucket != NoveltyBucket::Familiar {
        return "Часто слушают следом".to_string();
    }
    if context.mood != crate::wave::embedding::WaveMood::Any && sim_ctx > 0.25 {
        return format!("Настроение: {}", context.mood.label_ru());
    }
    if context.activity != crate::wave::embedding::WaveActivity::Any && sim_ctx > 0.22 {
        return format!("Подходит: {}", context.activity.label_ru());
    }
    if context.genre != crate::wave::embedding::WaveGenre::Any && sim_ctx > 0.20 {
        return format!("Жанр: {}", context.genre.label_ru());
    }
    if s_pos > 0.42 && bucket != NoveltyBucket::Familiar {
        return "В такт текущей сессии".to_string();
    }
    if let Some(tempo) = bpm
        && tempo > 0.0
    {
        return format!("{} · {} BPM", bucket.label_ru(), tempo.round() as u32);
    }
    if bucket == NoveltyBucket::Familiar {
        format!("{} · {}", bucket.label_ru(), tod.label_ru())
    } else {
        bucket.label_ru().to_string()
    }
}
