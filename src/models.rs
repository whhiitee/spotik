use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// Where a track originates from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TrackSource {
    Spotify { uri: String, id: String },
    Local { path: PathBuf },
}

impl TrackSource {
    pub fn key(&self) -> String {
        match self {
            TrackSource::Spotify { uri, .. } => uri.clone(),
            TrackSource::Local { path } => format!("local:{}", path.to_string_lossy()),
        }
    }

    #[allow(dead_code)]
    pub fn is_spotify(&self) -> bool {
        matches!(self, TrackSource::Spotify { .. })
    }

    #[allow(dead_code)]
    pub fn is_local(&self) -> bool {
        matches!(self, TrackSource::Local { .. })
    }
}

/// Unified track model used across Spotify and local music libraries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: Option<String>,
    pub artist_id: Option<String>,
    pub duration_ms: u64,
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    pub cover_url: Option<String>,
    pub cover_path: Option<PathBuf>,
    pub liked: bool,
    pub source: TrackSource,
    pub codec_info: Option<String>,
}

impl Track {
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.duration_ms)
    }

    pub fn key(&self) -> String {
        self.source.key()
    }

    pub fn matches_key(&self, key: Option<&str>) -> bool {
        let Some(k) = key else {
            return false;
        };
        match &self.source {
            TrackSource::Spotify { uri, .. } => uri == k,
            TrackSource::Local { path } => k
                .strip_prefix("local:")
                .map(|rest| rest == path.to_string_lossy().as_ref())
                .unwrap_or(false),
        }
    }

    pub fn cover_cache_key(&self) -> Option<String> {
        if let Some(url) = &self.cover_url {
            Some(url.clone())
        } else {
            self.cover_path
                .as_ref()
                .map(|p| format!("file:{}", p.to_string_lossy()))
        }
    }

    pub fn cover_cache_key_cow(&self) -> Option<std::borrow::Cow<'_, str>> {
        if let Some(url) = &self.cover_url {
            Some(std::borrow::Cow::Borrowed(url.as_str()))
        } else {
            self.cover_path
                .as_ref()
                .map(|p| std::borrow::Cow::Owned(format!("file:{}", p.to_string_lossy())))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub owner: String,
    pub track_count: usize,
    pub cover_url: Option<String>,
    pub is_liked_collection: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub id: String,
    pub name: String,
    pub artist: String,
    pub year: Option<u32>,
    pub cover_url: Option<String>,
    pub track_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub id: String,
    pub name: String,
    pub image_url: Option<String>,
    pub genres: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyDevice {
    pub id: Option<String>,
    pub name: String,
    pub device_type: String,
    pub is_active: bool,
    pub is_restricted: bool,
    pub volume_percent: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpotifyUserProfile {
    pub id: String,
    pub display_name: String,
    pub email: Option<String>,
    pub product: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub query: String,
    pub tracks: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn cycle(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }

    pub fn spotify_str(self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::All => "context",
            RepeatMode::One => "track",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioQuality {
    Low,
    Normal,
    #[default]
    High,
    VeryHigh,
}

impl AudioQuality {
    pub fn label(self) -> &'static str {
        match self {
            AudioQuality::Low => "96 кбит/с (Низкое)",
            AudioQuality::Normal => "160 кбит/с (Обычное)",
            AudioQuality::High => "320 кбит/с (Высокое)",
            AudioQuality::VeryHigh => "320 кбит/с (Макс.)",
        }
    }

    pub fn all() -> [AudioQuality; 4] {
        [
            AudioQuality::Low,
            AudioQuality::Normal,
            AudioQuality::High,
            AudioQuality::VeryHigh,
        ]
    }
}

/// 10-band equalizer center frequencies (Hz).
pub const EQ_BANDS_HZ: [f32; 10] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

pub const EQ_BAND_LABELS: [&str; 10] = [
    "32", "64", "125", "250", "500", "1K", "2K", "4K", "8K", "16K",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqSettings {
    pub enabled: bool,
    pub preset_name: String,
    /// Gains in dB, clamped to [-12.0, +12.0].
    pub bands_db: [f32; 10],
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preset_name: "Flat".to_string(),
            bands_db: [0.0; 10],
        }
    }
}

impl EqSettings {
    pub fn presets() -> Vec<(&'static str, [f32; 10])> {
        vec![
            ("Flat", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            ("Bass Boost", [6.0, 5.0, 3.5, 1.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            ("Vocal", [-1.5, -1.0, 0.0, 2.0, 3.5, 3.5, 2.0, 0.5, 0.0, -1.0]),
            ("Electronic", [4.5, 3.5, 1.0, 0.0, -1.0, 1.0, 2.0, 3.5, 4.0, 3.5]),
            ("Rock", [4.0, 3.0, 1.5, 0.0, -1.0, 0.5, 2.5, 3.5, 3.5, 3.0]),
            ("Acoustic", [2.5, 2.0, 1.0, 0.5, 1.5, 1.0, 2.0, 2.5, 2.0, 1.0]),
            ("Late Night", [-2.0, -1.0, 0.0, 1.0, 1.5, 1.5, 1.0, 0.0, -1.5, -2.5]),
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    pub time_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsData {
    pub track_key: String,
    pub synced: Vec<LyricLine>,
    pub plain: String,
    pub source: String,
}

impl LyricsData {
    pub fn is_synced(&self) -> bool {
        !self.synced.is_empty()
    }

    pub fn active_line_index(&self, position_ms: u64) -> Option<usize> {
        if self.synced.is_empty() {
            return None;
        }
        let mut idx = None;
        for (i, line) in self.synced.iter().enumerate() {
            if line.time_ms <= position_ms {
                idx = Some(i);
            } else {
                break;
            }
        }
        idx
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AppView {
    #[default]
    Home,
    Wave,
    LikedSongs,
    LocalMusic,
    Search,
    Playlist { id: String, name: String },
    Album { id: String, name: String },
    Lyrics,
    Queue,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortColumn {
    #[default]
    Default,
    Title,
    Artist,
    Album,
    Duration,
}

pub fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins >= 60 {
        let hrs = mins / 60;
        let rem_mins = mins % 60;
        format!("{hrs}:{rem_mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_matches_key_without_false_positives() {
        let sp = Track {
            id: "123".into(),
            title: "T".into(),
            artist: "A".into(),
            album: "Al".into(),
            album_id: None,
            artist_id: None,
            duration_ms: 1000,
            track_number: None,
            year: None,
            cover_url: None,
            cover_path: None,
            liked: false,
            source: TrackSource::Spotify {
                uri: "spotify:track:123".into(),
                id: "123".into(),
            },
            codec_info: None,
        };
        assert!(sp.matches_key(Some("spotify:track:123")));
        assert!(!sp.matches_key(Some("spotify:track:456")));
        assert!(!sp.matches_key(None));

        let loc = Track {
            source: TrackSource::Local {
                path: PathBuf::from("C:\\Music\\song.flac"),
            },
            ..sp
        };
        assert!(loc.matches_key(Some("local:C:\\Music\\song.flac")));
        assert!(!loc.matches_key(Some("local:C:\\Music\\other.flac")));
    }

    #[test]
    fn format_duration_handles_seconds_minutes_hours() {
        assert_eq!(format_duration_ms(0), "0:00");
        assert_eq!(format_duration_ms(5_000), "0:05");
        assert_eq!(format_duration_ms(185_000), "3:05");
        assert_eq!(format_duration_ms(3_725_000), "1:02:05");
    }

    #[test]
    fn repeat_mode_cycles_cleanly() {
        assert_eq!(RepeatMode::Off.cycle(), RepeatMode::All);
        assert_eq!(RepeatMode::All.cycle(), RepeatMode::One);
        assert_eq!(RepeatMode::One.cycle(), RepeatMode::Off);
    }

    #[test]
    fn lyrics_active_line_finds_latest_passed_timestamp() {
        let data = LyricsData {
            track_key: "k".into(),
            synced: vec![
                LyricLine { time_ms: 1000, text: "a".into() },
                LyricLine { time_ms: 5000, text: "b".into() },
                LyricLine { time_ms: 9000, text: "c".into() },
            ],
            plain: String::new(),
            source: "test".into(),
        };
        assert_eq!(data.active_line_index(500), None);
        assert_eq!(data.active_line_index(1000), Some(0));
        assert_eq!(data.active_line_index(4999), Some(0));
        assert_eq!(data.active_line_index(5000), Some(1));
        assert_eq!(data.active_line_index(12000), Some(2));
    }
}
