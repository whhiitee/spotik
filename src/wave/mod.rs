pub mod candidates;
pub mod embedding;
#[cfg(test)]
mod eval;
pub mod profile;
pub mod rerank;

pub use candidates::{WaveBatch, WaveTrackMeta, fetch_wave_batch};
pub use embedding::{
    TimeOfDay, WaveActivity, WaveContext, WaveGenre, WaveLanguage, WaveMood,
};
pub use profile::{WaveMode, WaveProfile};

#[cfg(test)]
mod tests {
    use super::embedding::{
        TrackFeatures, compute_track_embedding, detect_language_tag, dot64, split_artists,
    };
    use super::profile::{BANDIT_DIM, LinUcbRanker, NoveltyBucket, yambda_completion_reward};
    use super::rerank::{LikedAnchor, diversify_and_order, score_candidates};
    use super::*;
    use crate::models::{Track, TrackSource};
    use std::collections::{HashMap, HashSet};

    fn sample_track(id: &str, title: &str, artist: &str, liked: bool) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: format!("Album {id}"),
            album_id: None,
            artist_id: None,
            duration_ms: 180_000,
            track_number: None,
            year: Some(2024),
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

    #[test]
    fn yambda_completion_reward_handles_skips_and_loops() {
        assert!(yambda_completion_reward(0.05) <= -0.9);
        assert!(yambda_completion_reward(0.30) < 0.0);
        assert!(yambda_completion_reward(0.65) > 0.5);
        assert!(yambda_completion_reward(0.95) >= 0.99);
        // Rewinds / loops (>100%) score higher than a single normal listen.
        assert!(yambda_completion_reward(1.8) > yambda_completion_reward(0.95));
    }

    #[test]
    fn embeddings_cluster_similar_audio_and_detect_language() {
        let ru_track = sample_track("ru1", "Ночной город", "Кино", false);
        let en_track = sample_track("en1", "Night City", "Kavinsky", false);
        assert_eq!(detect_language_tag(&ru_track, None), "lang:ru");
        assert_eq!(detect_language_tag(&en_track, None), "lang:foreign");

        let f_chill = TrackFeatures {
            tempo: Some(82.0),
            energy: Some(0.25),
            valence: Some(0.35),
            acousticness: Some(0.8),
            tags: vec!["ambient".into(), "chill".into()],
            ..Default::default()
        };
        let f_hype = TrackFeatures {
            tempo: Some(150.0),
            energy: Some(0.95),
            valence: Some(0.60),
            acousticness: Some(0.05),
            tags: vec!["phonk".into(), "workout".into()],
            ..Default::default()
        };

        let e1 = compute_track_embedding(&sample_track("a", "Calm 1", "A1", false), Some(&f_chill));
        let e2 = compute_track_embedding(&sample_track("b", "Calm 2", "A2", false), Some(&f_chill));
        let e3 = compute_track_embedding(&sample_track("c", "Rage", "A3", false), Some(&f_hype));

        assert!(
            dot64(&e1, &e2) > dot64(&e1, &e3),
            "chill tracks should be closer to each other than to high-energy phonk"
        );
    }

    #[test]
    fn linucb_adapts_online_with_prior_leaking_ridge() {
        let mut bandit = LinUcbRanker::default();
        let x: [f32; BANDIT_DIM] = [0.8, 0.7, 0.9, 0.2, 0.5, 0.2, 0.4, 0.1];
        let (before, ucb_before) = bandit.score(&x, 0.3);
        for _ in 0..8 {
            bandit.update(&x, 1.0);
        }
        let (after, ucb_after) = bandit.score(&x, 0.3);
        assert!(after > before, "positive rewards should increase mean score: before={before}, after={after}");
        assert!(
            ucb_after < ucb_before,
            "repeated observations should reduce uncertainty bonus: before={ucb_before}, after={ucb_after}"
        );
    }

    #[test]
    fn dpp_reranker_prevents_back_to_back_artist_repetition() {
        let profile = WaveProfile::default();
        let candidates = vec![
            sample_track("1", "Track 1", "Artist A", false),
            sample_track("2", "Track 2", "Artist A", false),
            sample_track("3", "Track 3", "Artist A", false),
            sample_track("4", "Track 4", "Artist B", false),
            sample_track("5", "Track 5", "Artist C", false),
            sample_track("6", "Track 6", "Artist D", false),
        ];
        let scored = score_candidates(
            candidates,
            &HashMap::new(),
            &[],
            &profile,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            WaveMode::Balanced,
            WaveContext::default(),
            TimeOfDay::Evening,
            1_700_000_000,
        );
        let diversified = diversify_and_order(scored, 5, &[], WaveMode::Balanced);
        assert_eq!(diversified.len(), 5);
        for w in diversified.windows(2) {
            assert_ne!(
                w[0].primary_artist, w[1].primary_artist,
                "consecutive tracks should not repeat the same artist"
            );
        }
        assert!(!NoveltyBucket::WildcardDiscovery.label_ru().is_empty());
    }

    #[test]
    fn liked_anchors_boost_similar_tracks_and_explain_match() {
        let profile = WaveProfile::default();
        let liked = sample_track("lk1", "Midnight City", "M83", true);
        let f_synth = TrackFeatures {
            tempo: Some(105.0),
            energy: Some(0.75),
            valence: Some(0.55),
            danceability: Some(0.62),
            acousticness: Some(0.08),
            tags: vec!["synthpop".into(), "indie".into(), "electronic".into()],
            ..Default::default()
        };
        let f_metal = TrackFeatures {
            tempo: Some(175.0),
            energy: Some(0.98),
            valence: Some(0.10),
            danceability: Some(0.25),
            acousticness: Some(0.01),
            tags: vec!["death metal".into(), "heavy".into()],
            ..Default::default()
        };

        let liked_anchor = LikedAnchor {
            key: liked.key(),
            title: liked.title.clone(),
            embedding: compute_track_embedding(&liked, Some(&f_synth)),
        };

        let cand_similar = sample_track("c1", "A Real Hero", "College", false);
        let cand_unrelated = sample_track("c2", "Brutal Breakdown", "GoreBand", false);

        let mut feats = HashMap::new();
        feats.insert(cand_similar.key(), f_synth);
        feats.insert(cand_unrelated.key(), f_metal);

        let scored = score_candidates(
            vec![cand_unrelated, cand_similar],
            &feats,
            &[liked_anchor],
            &profile,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            WaveMode::Discovery,
            WaveContext::default(),
            TimeOfDay::Night,
            1_700_000_000,
        );
        assert_eq!(scored[0].track.title, "A Real Hero");
        assert!(
            scored[0].reason_ru.contains("Midnight City"),
            "expected explanation referencing liked track, got: {}",
            scored[0].reason_ru
        );
    }
}
