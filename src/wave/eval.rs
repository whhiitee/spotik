use std::collections::{HashMap, HashSet};

use crate::models::{Track, TrackSource};
use crate::wave::embedding::{
    EMBED_DIM, Embedding, TimeOfDay, TrackFeatures, WaveContext, blend_normalized,
    compute_track_embedding, dot_embed, is_junk_variant, l2_norm, l2_normalize, primary_artist,
};
use crate::wave::profile::{WaveMode, WaveProfile};
use crate::wave::rerank::{LikedAnchor, diversify_and_order, score_candidates};

#[derive(Debug, Clone, Default)]
pub struct EvalMetrics {
    pub recall_at_k: f32,
    pub ndcg_at_k: f32,
    pub sim_skip_rate: f32,
    pub disc_track: f32,
    pub rel_disc: f32,
    pub ild: f32,
    pub artist_rep_rate: f32,
}

/// Deterministic XorShift64 PRNG (zero external deps).
struct Rng64(u64);

impl Rng64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn normal_approx(&mut self) -> f32 {
        // CLT sum of 6 uniforms - 3.0 ~ N(0, 0.5)
        let mut s = 0.0_f32;
        for _ in 0..6 {
            s += self.next_f32();
        }
        s - 3.0
    }
}

#[derive(Clone)]
struct SimItem {
    track: Track,
    features: TrackFeatures,
    embedding: Embedding,
    genre_id: usize,
    is_trap: bool,
}

struct GenreSpec {
    name: &'static str,
    bpm: f32,
    energy: f32,
    valence: f32,
    dance: f32,
    acoust: f32,
    tags: &'static [&'static str],
}

fn build_synthetic_catalog() -> (Vec<SimItem>, Vec<Embedding>) {
    let mut rng = Rng64(0x5071_CAFE_BEEF_1234);

    let genre_specs = [
        GenreSpec { name: "rock", bpm: 128.0, energy: 0.82, valence: 0.45, dance: 0.50, acoust: 0.12, tags: &["rock", "alternative", "guitar"] },
        GenreSpec { name: "techno", bpm: 136.0, energy: 0.90, valence: 0.40, dance: 0.85, acoust: 0.04, tags: &["techno", "electronic", "club"] },
        GenreSpec { name: "lofi", bpm: 78.0, energy: 0.22, valence: 0.35, dance: 0.48, acoust: 0.82, tags: &["lofi", "chill", "ambient"] },
        GenreSpec { name: "synthpop", bpm: 112.0, energy: 0.70, valence: 0.72, dance: 0.74, acoust: 0.10, tags: &["synthpop", "pop", "80s"] },
        GenreSpec { name: "jazz", bpm: 96.0, energy: 0.38, valence: 0.60, dance: 0.55, acoust: 0.78, tags: &["jazz", "soul", "sax"] },
        GenreSpec { name: "metal", bpm: 162.0, energy: 0.96, valence: 0.18, dance: 0.30, acoust: 0.02, tags: &["metal", "heavy", "thrash"] },
    ];

    let mut items = Vec::new();
    let mut genre_centroids = vec![[0.0_f32; EMBED_DIM]; 6];

    for (g_idx, spec) in genre_specs.iter().enumerate() {
        let g_name = spec.name;
        let (bpm, energy, valence, dance, acoust, tags) = (spec.bpm, spec.energy, spec.valence, spec.dance, spec.acoust, spec.tags);
        let mut sum = [0.0_f32; EMBED_DIM];
        for i in 0..50 {
            let art_num = i % 10;
            let artist = format!("{g_name}_artist_{art_num}");
            let title = format!("{g_name} track {i}");
            let id = format!("{g_name}_{i}");
            let track = Track {
                id: id.clone(),
                title,
                artist,
                album: format!("{g_name} album {}", i / 4),
                album_id: None,
                artist_id: None,
                duration_ms: 195_000,
                track_number: None,
                year: Some(2022),
                cover_url: None,
                cover_path: None,
                liked: false,
                source: TrackSource::Spotify {
                    uri: format!("spotify:track:{id}"),
                    id,
                },
                codec_info: None,
            };
            let feat = TrackFeatures {
                tempo: Some((bpm + rng.normal_approx() * 8.0).clamp(60.0, 190.0)),
                energy: Some((energy + rng.normal_approx() * 0.07).clamp(0.05, 0.99)),
                valence: Some((valence + rng.normal_approx() * 0.08).clamp(0.05, 0.99)),
                danceability: Some((dance + rng.normal_approx() * 0.07).clamp(0.05, 0.99)),
                acousticness: Some((acoust + rng.normal_approx() * 0.06).clamp(0.01, 0.99)),
                instrumentalness: Some(if g_idx == 2 { 0.75 } else { 0.10 }),
                speechiness: Some(0.06),
                loudness_db: Some(-7.5),
                tags: tags.iter().map(|s| s.to_string()).collect(),
                similar_artists: vec![format!("{g_name}_artist_{}", (art_num + 1) % 10)],
                popularity_hint: Some(0.5),
                updated_at_unix: 1_000_000,
                missing_audio_until_unix: 0,
            };
            let emb = compute_track_embedding(&track, Some(&feat));
            for d in 0..EMBED_DIM {
                sum[d] += emb[d];
            }
            items.push(SimItem {
                track,
                features: feat,
                embedding: emb,
                genre_id: g_idx,
                is_trap: false,
            });
        }
        genre_centroids[g_idx] = l2_normalize(sum);
    }

    // Add 30 junk/karaoke/slowed traps mimicking Rock & Synthpop acoustic profiles.
    for i in 0..30 {
        let base_g = if i % 2 == 0 { 0 } else { 3 };
        let base_item = &items[base_g * 50 + (i % 10)];
        let id = format!("trap_{i}");
        let suffix = match i % 3 {
            0 => "(Karaoke Version)",
            1 => "(Slowed + Reverb)",
            _ => "- Tribute Band",
        };
        let track = Track {
            id: id.clone(),
            title: format!("{} {}", base_item.track.title, suffix),
            artist: format!("Tribute Artist {}", i % 5),
            album: "Karaoke Hits".into(),
            album_id: None,
            artist_id: None,
            duration_ms: 190_000,
            track_number: None,
            year: Some(2024),
            cover_url: None,
            cover_path: None,
            liked: false,
            source: TrackSource::Spotify {
                uri: format!("spotify:track:{id}"),
                id,
            },
            codec_info: None,
        };
        let feat = base_item.features.clone();
        let emb = compute_track_embedding(&track, Some(&feat));
        items.push(SimItem {
            track,
            features: feat,
            embedding: emb,
            genre_id: base_g,
            is_trap: true,
        });
    }

    (items, genre_centroids)
}

/// Faithful simulation of Wave v0.13.1 (ungated single EMA centroid, no SeqAttn, no junk filter).
struct BaselineV13 {
    long_vec: Embedding,
    short_vec: Embedding,
    neg_vec: Embedding,
    seen_keys: HashSet<String>,
}

impl BaselineV13 {
    fn new() -> Self {
        Self {
            long_vec: [0.0; EMBED_DIM],
            short_vec: [0.0; EMBED_DIM],
            neg_vec: [0.0; EMBED_DIM],
            seen_keys: HashSet::new(),
        }
    }

    fn observe(&mut self, item: &SimItem, reward: f32) {
        self.seen_keys.insert(item.track.key());
        if reward > 0.0 {
            // v0.13.1 ungated fast long-term update (corrupted by temporary mood shifts!)
            self.long_vec = blend_normalized(&self.long_vec, &item.embedding, 0.12 * reward);
            self.short_vec = blend_normalized(&self.short_vec, &item.embedding, 0.30 * reward);
            for x in &mut self.neg_vec {
                *x *= 0.82;
            }
        } else {
            self.neg_vec = blend_normalized(&self.neg_vec, &item.embedding, 0.45);
        }
    }

    fn after_gap(&mut self) {
        // Decay short_vec toward long_vec (which was already corrupted in v0.13.1!)
        self.short_vec = self.long_vec;
        self.neg_vec = [0.0; EMBED_DIM];
    }

    fn rank(&self, pool: &[SimItem], k: usize) -> Vec<usize> {
        let mut scored: Vec<(usize, f32)> = pool
            .iter()
            .enumerate()
            .filter(|(_, it)| !self.seen_keys.contains(&it.track.key()))
            .map(|(idx, it)| {
                let sl = dot_embed(&self.long_vec, &it.embedding);
                let ss = dot_embed(&self.short_vec, &it.embedding);
                let sn = dot_embed(&self.neg_vec, &it.embedding).max(0.0);
                (idx, 0.5 * sl + 0.5 * ss - 0.8 * sn)
            })
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().take(k).map(|(i, _)| i).collect()
    }
}

fn evaluate_slate(
    slate: &[usize],
    pool: &[SimItem],
    positive_genres: &[usize],
    history_keys: &HashSet<String>,
) -> EvalMetrics {
    let k = slate.len().max(1);
    let total_positives = pool
        .iter()
        .filter(|it| {
            !it.is_trap
                && positive_genres.contains(&it.genre_id)
                && !history_keys.contains(&it.track.key())
        })
        .count()
        .max(1);

    let mut hits = 0usize;
    let mut skips = 0usize;
    let mut disc_tracks = 0usize;
    let mut rel_disc = 0usize;
    let mut dcg = 0.0_f32;
    let mut artists = HashSet::new();

    for (rank, &idx) in slate.iter().enumerate() {
        let it = &pool[idx];
        let is_pos = !it.is_trap && positive_genres.contains(&it.genre_id);
        let is_new = !history_keys.contains(&it.track.key());
        if is_pos {
            hits += 1;
            dcg += 1.0 / ((rank + 2) as f32).log2();
        } else {
            skips += 1;
        }
        if is_new {
            disc_tracks += 1;
            if is_pos {
                rel_disc += 1;
            }
        }
        if let Some(a) = primary_artist(&it.track.artist) {
            artists.insert(a);
        }
    }

    let ideal_hits = total_positives.min(k);
    let mut idcg = 0.0_f32;
    for r in 0..ideal_hits {
        idcg += 1.0 / ((r + 2) as f32).log2();
    }

    // Intra-List Diversity (ILD = mean pairwise cosine distance)
    let mut dist_sum = 0.0_f32;
    let mut pair_cnt = 0usize;
    for i in 0..slate.len() {
        for j in (i + 1)..slate.len() {
            let sim = dot_embed(&pool[slate[i]].embedding, &pool[slate[j]].embedding).clamp(-1.0, 1.0);
            dist_sum += 1.0 - sim;
            pair_cnt += 1;
        }
    }

    EvalMetrics {
        recall_at_k: hits as f32 / total_positives.min(k) as f32,
        ndcg_at_k: if idcg > 0.0 { dcg / idcg } else { 0.0 },
        sim_skip_rate: skips as f32 / k as f32,
        disc_track: disc_tracks as f32 / k as f32,
        rel_disc: rel_disc as f32 / k as f32,
        ild: if pair_cnt > 0 {
            dist_sum / pair_cnt as f32
        } else {
            0.0
        },
        artist_rep_rate: 1.0 - (artists.len() as f32 / k as f32),
    }
}

fn rank_v14(
    profile: &WaveProfile,
    pool: &[SimItem],
    liked_anchors: &[LikedAnchor],
    exclude_keys: &HashSet<String>,
    mode: WaveMode,
    now: i64,
    k: usize,
) -> Vec<usize> {
    let mut feats_map = HashMap::new();
    let mut key_to_idx = HashMap::new();
    let mut candidates = Vec::new();
    for (idx, it) in pool.iter().enumerate() {
        // v0.14.0 junk filter applied at retrieval/resolution time
        if is_junk_variant(&it.track.title, &it.track.artist) {
            continue;
        }
        let key = it.track.key();
        feats_map.insert(key.clone(), it.features.clone());
        key_to_idx.insert(key, idx);
        candidates.push(it.track.clone());
    }
    let scored = score_candidates(
        candidates,
        &feats_map,
        liked_anchors,
        profile,
        &HashSet::new(),
        &HashSet::new(),
        exclude_keys,
        mode,
        WaveContext::default(),
        TimeOfDay::Day,
        now,
    );
    let recent_art: Vec<String> = profile.recent_artists.iter().cloned().collect();
    let ordered = diversify_and_order(scored, k, &recent_art, mode);
    ordered
        .into_iter()
        .filter_map(|c| key_to_idx.get(&c.track.key()).copied())
        .collect()
}

#[test]
fn compare_v13_vs_v14_offline_benchmark() {
    let (catalog, _centroids) = build_synthetic_catalog();
    let k = 10;
    let t0: i64 = 1_700_000_000;

    // ------------------------------------------------------------------
    // Scenario 1: Temporary Mood Shift (15 Rock organic plays -> 15 Lo-Fi
    // autoplay plays in 1 evening -> 12h gap -> next-day Rock eval)
    // ------------------------------------------------------------------
    let mut v13 = BaselineV13::new();
    let mut v14 = WaveProfile::default();
    let mut hist = HashSet::new();
    let mut liked_anchors = Vec::new();
    let mut now = t0;

    // Day 1 morning: 15 Rock organic plays & likes
    for it in catalog.iter().take(15) {
        v13.observe(it, 1.0);
        v14.observe_event(
            &it.track.key(),
            primary_artist(&it.track.artist),
            &it.embedding,
            1.0,
            true,
            true,
            false,
            false,
            now,
        );
        hist.insert(it.track.key());
        liked_anchors.push(LikedAnchor {
            key: it.track.key(),
            title: it.track.title.clone(),
            embedding: it.embedding,
        });
        now += 180;
    }

    // Day 1 evening (+6h): temporary Lo-Fi study session (15 autoplay plays, non-organic)
    now += 6 * 3600;
    for i in 0..15 {
        let it = &catalog[2 * 50 + i]; // genre 2 = Lo-Fi
        v13.observe(it, 0.8);
        v14.observe_event(
            &it.track.key(),
            primary_artist(&it.track.artist),
            &it.embedding,
            0.8,
            false,
            false,
            true, // explicit Focus/Chill mood filter active
            false,
            now,
        );
        hist.insert(it.track.key());
        now += 180;
    }

    // Day 2 morning (+12h gap): user returns expecting Rock (long-term taste preserved!)
    now += 12 * 3600;
    v13.after_gap();
    v14.advance_session_clock(now);

    let s1_v13 = evaluate_slate(&v13.rank(&catalog, k), &catalog, &[0], &hist);
    let s1_v14 = evaluate_slate(
        &rank_v14(&v14, &catalog, &liked_anchors, &hist, WaveMode::Balanced, now, k),
        &catalog,
        &[0],
        &hist,
    );

    assert!(
        s1_v14.ndcg_at_k >= s1_v13.ndcg_at_k && s1_v14.recall_at_k >= 0.80,
        "Scenario 1 (Temp Mood Shift): v14 should preserve long-term Rock taste! v13={s1_v13:?}, v14={s1_v14:?}"
    );
    assert!(
        s1_v14.sim_skip_rate <= s1_v13.sim_skip_rate,
        "Scenario 1: v14 skip rate should be <= v13! v13={s1_v13:?}, v14={s1_v14:?}"
    );

    // ------------------------------------------------------------------
    // Scenario 2: Rapid Skip Pivot (5 Rock completes -> 3 Rock fast-skips
    // + 2 Techno completes -> immediate Techno eval)
    // ------------------------------------------------------------------
    let mut v13_s2 = BaselineV13::new();
    let mut v14_s2 = WaveProfile::default();
    let mut hist_s2 = HashSet::new();
    let mut now2 = t0;

    for it in catalog.iter().take(5) {
        v13_s2.observe(it, 1.0);
        v14_s2.observe_event(
            &it.track.key(),
            primary_artist(&it.track.artist),
            &it.embedding,
            1.0,
            true,
            false,
            false,
            false,
            now2,
        );
        hist_s2.insert(it.track.key());
        now2 += 180;
    }
    for it in catalog.iter().take(8).skip(5) {
        v13_s2.observe(it, -1.0);
        v14_s2.observe_event(
            &it.track.key(),
            primary_artist(&it.track.artist),
            &it.embedding,
            -1.0,
            false,
            false,
            false,
            true,
            now2,
        );
        hist_s2.insert(it.track.key());
        now2 += 15;
    }
    for i in 0..2 {
        let it = &catalog[50 + i]; // 2 Techno completes
        v13_s2.observe(it, 1.0);
        v14_s2.observe_event(
            &it.track.key(),
            primary_artist(&it.track.artist),
            &it.embedding,
            1.0,
            true,
            false,
            false,
            false,
            now2,
        );
        hist_s2.insert(it.track.key());
        now2 += 180;
    }

    let s2_v13 = evaluate_slate(&v13_s2.rank(&catalog, k), &catalog, &[1], &hist_s2);
    let s2_v14 = evaluate_slate(
        &rank_v14(&v14_s2, &catalog, &[], &hist_s2, WaveMode::Balanced, now2, k),
        &catalog,
        &[1],
        &hist_s2,
    );

    assert!(
        s2_v14.ndcg_at_k > s2_v13.ndcg_at_k && s2_v14.recall_at_k >= 0.70,
        "Scenario 2 (Rapid Skip Pivot): v14 SeqAttn should pivot to Techno faster! v13={s2_v13:?}, v14={s2_v14:?}"
    );

    // ------------------------------------------------------------------
    // Scenario 3: Noisy Candidate Pool (Karaoke/Slowed/Tribute traps)
    // ------------------------------------------------------------------
    let slate_v13_noisy = v13.rank(&catalog, k);
    let traps_v13 = slate_v13_noisy.iter().filter(|&&i| catalog[i].is_trap).count();
    let slate_v14_noisy = rank_v14(&v14, &catalog, &liked_anchors, &hist, WaveMode::Discovery, now, k);
    let traps_v14 = slate_v14_noisy.iter().filter(|&&i| catalog[i].is_trap).count();
    assert_eq!(traps_v14, 0, "Scenario 3: v14 must eliminate all karaoke/slowed/tribute traps (v13 had {traps_v13})");

    // ------------------------------------------------------------------
    // Scenario 4: Cold-Start User (zero NaNs, healthy diversity & discovery)
    // ------------------------------------------------------------------
    let v14_cold = WaveProfile::default();
    let cold_slate = rank_v14(&v14_cold, &catalog, &[], &HashSet::new(), WaveMode::Balanced, t0, k);
    assert_eq!(cold_slate.len(), k);
    let s4 = evaluate_slate(&cold_slate, &catalog, &[0, 1, 2, 3, 4, 5], &HashSet::new());
    assert!(s4.ild >= 0.25, "Cold-start ILD should be diverse, got {}", s4.ild);
    assert!(s4.artist_rep_rate <= 0.20, "Cold-start artist repetition too high: {}", s4.artist_rep_rate);

    // Verify long-horizon LinUCB numerical stability (3,000 updates with sparse zeros -> zero windup!)
    let mut stress_linucb = crate::wave::profile::LinUcbRanker::default();
    let sparse_x = [0.7, 0.5, 0.6, 0.0, 0.0, 0.1, 0.4, 0.1];
    for _ in 0..3000 {
        stress_linucb.update(&sparse_x, 0.8);
    }
    let solved = stress_linucb.solve();
    let (mean_s, ucb_s) = solved.score(&[0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0], 0.3);
    assert!(mean_s.is_finite() && ucb_s.is_finite() && ucb_s <= 0.5,
        "Prior-leaking Ridge LinUCB must never blow up on unexcited features! mean={mean_s}, ucb={ucb_s}");

    // Print side-by-side benchmark table for objective inspection.
    println!(
        "\n=== Wave Offline Benchmark (v0.13.1 vs v0.14.0) ===\n\
         Scenario 1 (Temp Mood Shift -> Next-Day Rock):\n\
           v0.13.1: Recall@10={:.2} NDCG@10={:.2} SkipRate={:.2} Disc={:.2} RelDisc={:.2} ILD={:.2} ArtRep={:.2}\n\
           v0.14.0: Recall@10={:.2} NDCG@10={:.2} SkipRate={:.2} Disc={:.2} RelDisc={:.2} ILD={:.2} ArtRep={:.2}\n\
         Scenario 2 (Rapid Skip Pivot -> Techno):\n\
           v0.13.1: Recall@10={:.2} NDCG@10={:.2} SkipRate={:.2} Disc={:.2} RelDisc={:.2} ILD={:.2} ArtRep={:.2}\n\
           v0.14.0: Recall@10={:.2} NDCG@10={:.2} SkipRate={:.2} Disc={:.2} RelDisc={:.2} ILD={:.2} ArtRep={:.2}\n\
         Scenario 3 (Noisy Traps in Top-10): v0.13.1={} traps  ->  v0.14.0={} traps\n\
         Scenario 4 (Cold-Start): Disc={:.2} ILD={:.2} ArtRep={:.2}\n",
        s1_v13.recall_at_k, s1_v13.ndcg_at_k, s1_v13.sim_skip_rate, s1_v13.disc_track, s1_v13.rel_disc, s1_v13.ild, s1_v13.artist_rep_rate,
        s1_v14.recall_at_k, s1_v14.ndcg_at_k, s1_v14.sim_skip_rate, s1_v14.disc_track, s1_v14.rel_disc, s1_v14.ild, s1_v14.artist_rep_rate,
        s2_v13.recall_at_k, s2_v13.ndcg_at_k, s2_v13.sim_skip_rate, s2_v13.disc_track, s2_v13.rel_disc, s2_v13.ild, s2_v13.artist_rep_rate,
        s2_v14.recall_at_k, s2_v14.ndcg_at_k, s2_v14.sim_skip_rate, s2_v14.disc_track, s2_v14.rel_disc, s2_v14.ild, s2_v14.artist_rep_rate,
        traps_v13, traps_v14,
        s4.disc_track, s4.ild, s4.artist_rep_rate,
    );

    // Ensure no dead-code warning on l2_norm import check
    assert!(l2_norm(&catalog[0].embedding) > 0.99);
}
