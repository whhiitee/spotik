use std::collections::{HashMap, HashSet};

use crate::models::Track;
use crate::wave::embedding::{
    Embedding, TimeOfDay, TrackFeatures, WaveContext, compute_track_embedding, dot64,
    genre_match_score, language_match_score, primary_artist, split_artists,
};
use crate::wave::profile::{
    BANDIT_DIM, NoveltyBucket, WaveMode, WaveProfile, jitter_seed, pseudo_jitter,
};

#[derive(Debug, Clone)]
pub struct LikedAnchor {
    pub title: String,
    pub artist: String,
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

/// Scores every candidate with Liked-Library Nearest-Neighbor Similarity + Dual-Horizon +
/// Shared LinUCB + Bucket Thompson Sampling + LogQ Popularity Debiasing + Context Anchor.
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
) -> Vec<ScoredCandidate> {
    let seed = jitter_seed();
    let short_vec = profile.short_embedding();
    let neg_vec = profile.neg_embedding();
    let tod_vec = profile.tod_embedding(tod);
    let w_short = profile.dynamic_short_weight();
    let context_anchor = context.to_anchor_embedding(tod);
    let exploration_c = match mode {
        WaveMode::Familiar => 0.12,
        WaveMode::Balanced => 0.28,
        WaveMode::Discovery => 0.48,
    };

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

        let bucket = if is_known_track {
            NoveltyBucket::Familiar
        } else if is_known_artist {
            NoveltyBucket::KnownArtistNew
        } else if feats
            .as_ref()
            .map(|f| !f.similar_artists.is_empty())
            .unwrap_or(false)
            || profile.long_term_similarity(&emb) > 0.25
        {
            NoveltyBucket::SimilarArtist
        } else {
            NoveltyBucket::WildcardDiscovery
        };

        let sim_long = profile.long_term_similarity(&emb);
        let sim_short = dot64(&short_vec, &emb);
        let sim_neg = dot64(&neg_vec, &emb).max(0.0);
        let sim_tod = dot64(&tod_vec, &emb);
        let sim_ctx = context_anchor
            .as_ref()
            .map(|anchor| dot64(anchor, &emb))
            .unwrap_or(0.0);

        // Direct Nearest-Neighbor similarity against the user's liked tracks!
        // Finds top-3 closest liked tracks so recommendations stay tightly anchored to liked taste.
        let mut best_liked_sims: [f32; 3] = [-1.0; 3];
        let mut closest_liked: Option<&LikedAnchor> = None;
        for anchor in liked_anchors {
            // Avoid trivial self-match when explaining a liked track itself.
            if is_known_track && anchor.title == track.title && anchor.artist == track.artist {
                continue;
            }
            let s = dot64(&anchor.embedding, &emb);
            if s > best_liked_sims[0] {
                best_liked_sims[2] = best_liked_sims[1];
                best_liked_sims[1] = best_liked_sims[0];
                best_liked_sims[0] = s;
                closest_liked = Some(anchor);
            } else if s > best_liked_sims[1] {
                best_liked_sims[2] = best_liked_sims[1];
                best_liked_sims[1] = s;
            } else if s > best_liked_sims[2] {
                best_liked_sims[2] = s;
            }
        }
        let valid_liked_sims: Vec<f32> = best_liked_sims.into_iter().filter(|&s| s > -0.5).collect();
        let liked_nn_sim = if valid_liked_sims.is_empty() {
            sim_long
        } else {
            valid_liked_sims.iter().sum::<f32>() / valid_liked_sims.len() as f32
        };

        // Artist & track affinity normalized to roughly [-1, 1]
        let mut art_aff = 0.0_f32;
        for a in split_artists(&track.artist) {
            art_aff += profile.artist_scores.get(&a).copied().unwrap_or(0.0);
        }
        let art_aff_norm = (art_aff / 6.0).clamp(-1.0, 1.5);
        let trk_aff_norm = (profile.track_scores.get(&key).copied().unwrap_or(0.0) / 5.0).clamp(-1.0, 1.5);

        // LogQ popularity debiasing (Sona): favor niche/tail items in Discovery/Balanced.
        let pop = feats.as_ref().and_then(|f| f.popularity_hint).unwrap_or(0.5);
        let logq_debias = -(pop + 0.1).ln().clamp(-2.3, 0.2) * 0.25;

        let effective_long = sim_long.max(liked_nn_sim);
        let bandit_x: [f32; BANDIT_DIM] = [
            effective_long * (1.0 - w_short),
            sim_short * w_short,
            sim_neg,
            sim_ctx,
            sim_tod,
            art_aff_norm,
            trk_aff_norm,
            if bucket == NoveltyBucket::KnownArtistNew { 1.0 } else { 0.0 },
            if matches!(bucket, NoveltyBucket::SimilarArtist | NoveltyBucket::WildcardDiscovery) {
                1.0
            } else {
                0.0
            },
            logq_debias,
        ];

        let (mean_q, ucb_bonus) = profile.linucb.score(&bandit_x, exploration_c);

        // Mode-specific novelty balance + bucket Thompson sampling bonus.
        let bucket_jitter = pseudo_jitter(&key, seed ^ 0x517c_c1b7_2722_0a95);
        let ts_bonus = profile.bucket_bandit.sample_bonus(bucket, bucket_jitter) * 0.85;
        let mode_bias = match (mode, bucket) {
            (WaveMode::Familiar, NoveltyBucket::Familiar) => 1.7,
            (WaveMode::Familiar, NoveltyBucket::KnownArtistNew) => 0.9,
            (WaveMode::Familiar, NoveltyBucket::SimilarArtist) => 0.1,
            (WaveMode::Familiar, NoveltyBucket::WildcardDiscovery) => -0.8,

            (WaveMode::Balanced, NoveltyBucket::Familiar) => 0.35,
            (WaveMode::Balanced, NoveltyBucket::KnownArtistNew) => 1.05,
            (WaveMode::Balanced, NoveltyBucket::SimilarArtist) => 1.25,
            (WaveMode::Balanced, NoveltyBucket::WildcardDiscovery) => 0.65,

            (WaveMode::Discovery, NoveltyBucket::Familiar) => -3.2,
            (WaveMode::Discovery, NoveltyBucket::KnownArtistNew) => 0.7,
            (WaveMode::Discovery, NoveltyBucket::SimilarArtist) => 1.8,
            (WaveMode::Discovery, NoveltyBucket::WildcardDiscovery) => 1.5,
        };

        // Strong direct pull toward the user's liked tracks so recommendations truly resemble liked songs.
        let liked_pull = if !liked_anchors.is_empty() {
            liked_nn_sim * 2.8
        } else {
            0.0
        };

        // Explicit language & genre constraints (ARGUS context logit mask).
        let lang_bonus = language_match_score(&track, feats.as_ref(), context.language);
        let genre_bonus = genre_match_score(&track, feats.as_ref(), context.genre);

        // Sliding-window cooldowns (anti-repetition).
        let mut cooldown_pen = 0.0_f32;
        if let Some(pos) = profile.recent_keys.iter().rposition(|k| k == &key) {
            let age = profile.recent_keys.len().saturating_sub(pos);
            cooldown_pen += if age <= 15 { 6.0 } else { 3.5 / (age as f32 / 15.0) };
        }
        if let Some(ref pa) = p_art
            && let Some(pos) = profile.recent_artists.iter().rposition(|a| a == pa)
        {
            let age = profile.recent_artists.len().saturating_sub(pos);
            cooldown_pen += 2.6 * (-(age as f32) / 3.5).exp();
        }

        // Subtle stochasticity scaled by ARGUS adaptive temperature.
        let temp = profile.adaptive_temperature(mode);
        let noise = (pseudo_jitter(&key, seed) - 0.5) * temp * 1.1;

        let total_score = mean_q
            + ucb_bonus
            + ts_bonus
            + mode_bias
            + liked_pull
            + lang_bonus
            + genre_bonus
            - cooldown_pen
            + noise;

        let reason_ru = explain_recommendation(
            bucket,
            sim_ctx,
            sim_short,
            best_liked_sims[0],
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

/// Fast Greedy MAP DPP + MMR Diversity Reranker (Chen et al., NeurIPS 2018) with
/// artist/album spacing and smooth tempo/energy transition ordering.
pub fn diversify_and_order(
    mut pool: Vec<ScoredCandidate>,
    target_count: usize,
    recent_artists: &[String],
    mode: WaveMode,
) -> Vec<ScoredCandidate> {
    if pool.is_empty() || target_count == 0 {
        return Vec::new();
    }

    // Keep top M=96 candidates for sub-millisecond O(K^2 * M) DPP selection.
    pool.truncate(96);
    let m = pool.len();
    let k_target = target_count.min(m);

    // Normalize base scores into positive quality weights q_i = exp(alpha * norm_score).
    let max_s = pool.iter().map(|c| c.base_score).fold(f32::NEG_INFINITY, f32::max);
    let min_s = pool.iter().map(|c| c.base_score).fold(f32::INFINITY, f32::min);
    let span = (max_s - min_s).max(1e-3);
    let diversity_lambda = match mode {
        WaveMode::Familiar => 0.76,
        WaveMode::Balanced => 0.68,
        WaveMode::Discovery => 0.60,
    };

    let mut q: Vec<f32> = pool
        .iter()
        .map(|c| {
            let norm = (c.base_score - min_s) / span; // [0, 1]
            (norm * 2.2).exp()
        })
        .collect();

    // Incremental Cholesky state for Fast Greedy MAP DPP.
    let mut d2: Vec<f32> = q.iter().map(|&qi| qi * qi).collect();
    let mut c_vecs: Vec<Vec<f32>> = vec![Vec::with_capacity(k_target); m];
    let mut used = vec![false; m];
    let mut selected_indices: Vec<usize> = Vec::with_capacity(k_target);
    let mut artist_counts: HashMap<String, usize> = HashMap::new();
    let mut album_counts: HashMap<String, usize> = HashMap::new();

    // Soft-penalize the very last played artist from entering slot 0.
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

            // Artist spacing & quota (max 2 per batch, avoid immediate back-to-back).
            if let Some(ref art) = cand.primary_artist {
                let cnt = artist_counts.get(art).copied().unwrap_or(0);
                if cnt >= 2 {
                    penalty *= 0.08;
                } else if cnt == 1 {
                    penalty *= 0.35;
                }
                if step == 0 && last_played_artist.as_deref() == Some(art.as_str()) {
                    penalty *= 0.15;
                }
                if let Some(&prev_idx) = selected_indices.last()
                    && pool[prev_idx].primary_artist.as_deref() == Some(art.as_str())
                {
                    penalty *= 0.10;
                }
            }

            // Album streak cap
            if !cand.track.album.is_empty() && cand.track.album != "Unknown Album" {
                let alb_cnt = album_counts.get(&cand.track.album).copied().unwrap_or(0);
                if alb_cnt >= 1 {
                    penalty *= 0.45;
                }
            }

            // Combine DPP marginal gain with MMR relevance blend.
            let dpp_gain = d2[i].max(1e-6);
            let mmr_rel = q[i];
            let val = (diversity_lambda * mmr_rel + (1.0 - diversity_lambda) * dpp_gain.sqrt()) * penalty;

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

        // Update DPP Cholesky factors for remaining candidates.
        let dj = d2[chosen].max(1e-6).sqrt();
        let chosen_emb = pool[chosen].embedding;
        let chosen_q = q[chosen];
        let chosen_c = c_vecs[chosen].clone();

        for i in 0..m {
            if used[i] {
                continue;
            }
            let sim = dot64(&chosen_emb, &pool[i].embedding).clamp(0.0, 1.0);
            let l_ji = chosen_q * q[i] * sim;
            let mut dot_c = 0.0_f32;
            for t in 0..chosen_c.len() {
                dot_c += chosen_c[t] * c_vecs[i][t];
            }
            let e_i = (l_ji - dot_c) / dj;
            c_vecs[i].push(e_i);
            d2[i] = (d2[i] - e_i * e_i).max(1e-6);
        }
        // Slight quality damping for identical-artist remaining tracks.
        if let Some(ref art) = pool[chosen].primary_artist {
            for i in 0..m {
                if !used[i] && pool[i].primary_artist.as_deref() == Some(art.as_str()) {
                    q[i] *= 0.6;
                }
            }
        }
    }

    // Extract selected candidates and apply smooth acoustic transition ordering
    // (keeps slot 0 as highest-conviction track, then chains smoothly by energy/BPM without artist repeats).
    let mut picked: Vec<ScoredCandidate> = selected_indices
        .into_iter()
        .map(|i| pool[i].clone())
        .collect();

    if picked.len() <= 2 {
        return picked;
    }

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
            let mut cost = (idx as f32) * 0.12; // Preserve approximate relevance rank
            if prev_art.is_some() && cand.primary_artist.as_deref() == prev_art {
                cost += 5.0; // Strong anti-repeat
            }
            if let (Some(b1), Some(b2)) = (prev_bpm, cand.features.as_ref().and_then(|f| f.tempo)) {
                cost += ((b1 - b2).abs() / 60.0).min(1.5);
            }
            if let (Some(e1), Some(e2)) = (prev_energy, cand.features.as_ref().and_then(|f| f.energy)) {
                cost += (e1 - e2).abs() * 1.2;
            }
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
    sim_short: f32,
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
    if context.mood != crate::wave::embedding::WaveMood::Any && sim_ctx > 0.25 {
        return format!("Настроение: {}", context.mood.label_ru());
    }
    if context.activity != crate::wave::embedding::WaveActivity::Any && sim_ctx > 0.22 {
        return format!("Подходит: {}", context.activity.label_ru());
    }
    if context.genre != crate::wave::embedding::WaveGenre::Any && sim_ctx > 0.20 {
        return format!("Жанр: {}", context.genre.label_ru());
    }
    if sim_short > 0.45 && bucket != NoveltyBucket::Familiar {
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
