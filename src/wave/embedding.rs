use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::models::Track;

/// Fixed 128-dimensional composite track embedding (512 bytes/track, L2-normalized).
/// Layout:
/// - `[0..12]`:   Acoustic / audio features (ReccoBeats / Deezer / version cues)
/// - `[12..76]`:  64-dim signed feature-hashed tag, genre, mood, era & language space
/// - `[76..128]`: 52-dim signed feature-hashed artist & similar-artist co-occurrence space
pub const EMBED_DIM: usize = 128;
const ACOUSTIC_END: usize = 12;
const TAG_START: usize = 12;
const TAG_DIM: usize = 64;
const ARTIST_START: usize = 76;
const ARTIST_DIM: usize = 52;

pub type Embedding = [f32; EMBED_DIM];

/// Acoustic & semantic metadata enriched from ReccoBeats, Deezer, Last.fm, or local heuristics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackFeatures {
    pub tempo: Option<f32>,            // BPM (50..200)
    pub energy: Option<f32>,           // 0..1
    pub valence: Option<f32>,          // 0..1
    pub danceability: Option<f32>,     // 0..1
    pub acousticness: Option<f32>,     // 0..1
    pub instrumentalness: Option<f32>, // 0..1
    pub speechiness: Option<f32>,      // 0..1
    pub loudness_db: Option<f32>,      // -30..0 dB
    pub tags: Vec<String>,
    pub similar_artists: Vec<String>,
    pub popularity_hint: Option<f32>, // 0..1
    pub updated_at_unix: i64,
    /// Negative cache tombstone: if > now, ReccoBeats had no audio features for this track.
    pub missing_audio_until_unix: i64,
}

impl TrackFeatures {
    pub fn has_audio(&self) -> bool {
        self.energy.is_some() || self.tempo.is_some() || self.valence.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WaveMood {
    #[default]
    Any,
    Energetic,
    Chill,
    Melancholic,
    Happy,
    Focus,
}

impl WaveMood {
    pub fn all() -> [Self; 6] {
        [
            Self::Any,
            Self::Energetic,
            Self::Chill,
            Self::Melancholic,
            Self::Happy,
            Self::Focus,
        ]
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Any => "Любое",
            Self::Energetic => "Бодрое",
            Self::Chill => "Спокойное",
            Self::Melancholic => "Грустное",
            Self::Happy => "Весёлое",
            Self::Focus => "Фокус",
        }
    }

    pub fn search_keywords(self) -> &'static [&'static str] {
        match self {
            Self::Any => &[],
            Self::Energetic => &["energetic", "upbeat", "hype", "drive"],
            Self::Chill => &["chill", "lofi", "ambient", "relax"],
            Self::Melancholic => &["sad", "melancholic", "emotional", "slow"],
            Self::Happy => &["happy", "feel good", "summer", "pop"],
            Self::Focus => &["instrumental", "focus", "deep", "study"],
        }
    }

    /// Secondary RGB color tint (0..1) for the GPU audio-reactive visualization.
    pub fn visual_tint(self) -> [f32; 3] {
        match self {
            Self::Any => [0.18, 0.84, 0.45],
            Self::Energetic => [0.98, 0.36, 0.24],
            Self::Chill => [0.14, 0.78, 0.88],
            Self::Melancholic => [0.46, 0.36, 0.96],
            Self::Happy => [0.98, 0.78, 0.18],
            Self::Focus => [0.22, 0.56, 0.98],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WaveActivity {
    #[default]
    Any,
    Workout,
    Work,
    Commute,
    Party,
    Sleep,
}

impl WaveActivity {
    pub fn all() -> [Self; 6] {
        [
            Self::Any,
            Self::Workout,
            Self::Work,
            Self::Commute,
            Self::Party,
            Self::Sleep,
        ]
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Any => "Любое",
            Self::Workout => "Тренировка",
            Self::Work => "Работа",
            Self::Commute => "В дороге",
            Self::Party => "Вечеринка",
            Self::Sleep => "Сон",
        }
    }

    pub fn search_keywords(self) -> &'static [&'static str] {
        match self {
            Self::Any => &[],
            Self::Workout => &["workout", "gym", "phonk", "high energy"],
            Self::Work => &["deep focus", "instrumental", "ambient", "study"],
            Self::Commute => &["night drive", "synthwave", "road", "vibe"],
            Self::Party => &["dance", "club", "party", "electronic"],
            Self::Sleep => &["sleep", "piano", "ambient", "soft"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WaveGenre {
    #[default]
    Any,
    Pop,
    HipHop,
    Rock,
    Electronic,
    Indie,
    Jazz,
    Classical,
    Metal,
}

impl WaveGenre {
    pub fn all() -> [Self; 9] {
        [
            Self::Any,
            Self::Pop,
            Self::HipHop,
            Self::Rock,
            Self::Electronic,
            Self::Indie,
            Self::Jazz,
            Self::Classical,
            Self::Metal,
        ]
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Any => "Любой",
            Self::Pop => "Поп",
            Self::HipHop => "Хип-хоп",
            Self::Rock => "Рок",
            Self::Electronic => "Электроника",
            Self::Indie => "Инди",
            Self::Jazz => "Джаз",
            Self::Classical => "Классика",
            Self::Metal => "Метал",
        }
    }

    pub fn tag_tokens(self) -> &'static [&'static str] {
        match self {
            Self::Any => &[],
            Self::Pop => &["pop", "synthpop", "dance pop", "electropop"],
            Self::HipHop => &["hip-hop", "hip hop", "rap", "trap", "phonk", "drill"],
            Self::Rock => &["rock", "alternative", "post-punk", "punk", "grunge"],
            Self::Electronic => &["electronic", "house", "techno", "edm", "dnb", "ambient", "synthwave"],
            Self::Indie => &["indie", "indie rock", "indie pop", "shoegaze", "dream pop"],
            Self::Jazz => &["jazz", "soul", "rnb", "funk", "blues"],
            Self::Classical => &["classical", "piano", "orchestral", "soundtrack", "neoclassical"],
            Self::Metal => &["metal", "heavy metal", "metalcore", "hard rock", "nu metal"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum WaveLanguage {
    #[default]
    Any,
    Russian,
    Foreign,
    Instrumental,
}

impl WaveLanguage {
    pub fn all() -> [Self; 4] {
        [Self::Any, Self::Russian, Self::Foreign, Self::Instrumental]
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Any => "Любой",
            Self::Russian => "Русский",
            Self::Foreign => "Иностранный",
            Self::Instrumental => "Без слов",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TimeOfDay {
    Morning = 0,
    #[default]
    Day = 1,
    Evening = 2,
    Night = 3,
}

impl TimeOfDay {
    pub fn current() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let hour = local_hour_now().unwrap_or(((secs / 3600) % 24) as u32);
        match hour {
            6..=11 => Self::Morning,
            12..=17 => Self::Day,
            18..=22 => Self::Evening,
            _ => Self::Night,
        }
    }

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Morning => "Утро",
            Self::Day => "День",
            Self::Evening => "Вечер",
            Self::Night => "Ночь",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[cfg(windows)]
fn local_hour_now() -> Option<u32> {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }
    let mut st = SystemTimeWin {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    Some(st.hour as u32)
}

#[cfg(not(windows))]
fn local_hour_now() -> Option<u32> {
    None
}

/// Complete listening context passed into scoring & retrieval (ARGUS Context token).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveContext {
    pub mood: WaveMood,
    pub activity: WaveActivity,
    pub genre: WaveGenre,
    pub language: WaveLanguage,
}

impl WaveContext {
    pub fn has_filters(&self) -> bool {
        self.mood != WaveMood::Any
            || self.activity != WaveActivity::Any
            || self.genre != WaveGenre::Any
            || self.language != WaveLanguage::Any
    }

    /// Builds a target anchor embedding ONLY when explicit filters are active (prevents
    /// unit-normalizing a tiny TimeOfDay prior into a full-strength anchor when no filters are set).
    /// Applies block-wise normalization matching `compute_track_embedding`.
    pub fn to_anchor_embedding(self, _tod: TimeOfDay) -> Option<Embedding> {
        if !self.has_filters() {
            return None;
        }

        let mut acoustic = [0.0_f32; ACOUSTIC_END];
        let mut tag_block = [0.0_f32; TAG_DIM];
        let mut has_acoustic = false;
        let mut has_tags = false;

        let mut apply_acoustic = |tempo: f32,
                                  energy: f32,
                                  valence: f32,
                                  dance: f32,
                                  acoust: f32,
                                  instr: f32,
                                  weight: f32| {
            acoustic[0] += tempo * weight;
            acoustic[1] += energy * weight;
            acoustic[2] += valence * weight;
            acoustic[3] += dance * weight;
            acoustic[4] += acoust * weight;
            acoustic[5] += instr * weight;
            has_acoustic = true;
        };

        match self.mood {
            WaveMood::Energetic => apply_acoustic(0.65, 0.85, 0.35, 0.65, -0.6, -0.2, 1.0),
            WaveMood::Chill => apply_acoustic(-0.55, -0.65, 0.15, -0.2, 0.55, 0.3, 1.0),
            WaveMood::Melancholic => apply_acoustic(-0.50, -0.55, -0.80, -0.45, 0.45, 0.1, 1.0),
            WaveMood::Happy => apply_acoustic(0.35, 0.55, 0.85, 0.65, -0.1, -0.3, 1.0),
            WaveMood::Focus => apply_acoustic(-0.15, -0.30, 0.0, -0.25, 0.35, 0.85, 1.0),
            WaveMood::Any => {}
        }

        match self.activity {
            WaveActivity::Workout => apply_acoustic(0.80, 0.92, 0.25, 0.70, -0.75, -0.2, 1.0),
            WaveActivity::Work => apply_acoustic(-0.15, -0.35, 0.05, -0.20, 0.30, 0.75, 1.0),
            WaveActivity::Commute => apply_acoustic(0.25, 0.40, 0.10, 0.35, -0.20, 0.0, 0.8),
            WaveActivity::Party => apply_acoustic(0.60, 0.85, 0.65, 0.90, -0.70, -0.4, 1.0),
            WaveActivity::Sleep => apply_acoustic(-0.85, -0.90, -0.10, -0.75, 0.80, 0.75, 1.0),
            WaveActivity::Any => {}
        }

        for kw in self.mood.search_keywords() {
            hash_add(&mut tag_block, kw, 0.7);
            has_tags = true;
        }
        for kw in self.activity.search_keywords() {
            hash_add(&mut tag_block, kw, 0.7);
            has_tags = true;
        }
        for tok in self.genre.tag_tokens() {
            hash_add(&mut tag_block, tok, 1.3);
            has_tags = true;
        }
        match self.language {
            WaveLanguage::Russian => {
                hash_add(&mut tag_block, "lang:ru", 1.5);
                has_tags = true;
            }
            WaveLanguage::Foreign => {
                hash_add(&mut tag_block, "lang:foreign", 1.2);
                has_tags = true;
            }
            WaveLanguage::Instrumental => {
                acoustic[5] += 1.2;
                has_acoustic = true;
                hash_add(&mut tag_block, "instrumental", 1.5);
                has_tags = true;
            }
            WaveLanguage::Any => {}
        }

        if has_acoustic {
            normalize_slice(&mut acoustic);
        }
        if has_tags {
            normalize_slice(&mut tag_block);
        }

        let (w_a, w_t) = match (has_acoustic, has_tags) {
            (true, true) => (0.55_f32.sqrt(), 0.45_f32.sqrt()),
            (true, false) => (1.0, 0.0),
            (false, true) => (0.0, 1.0),
            (false, false) => return None,
        };

        let mut out = [0.0_f32; EMBED_DIM];
        for i in 0..ACOUSTIC_END {
            out[i] = acoustic[i] * w_a;
        }
        for i in 0..TAG_DIM {
            out[TAG_START + i] = tag_block[i] * w_t;
        }
        Some(l2_normalize(out))
    }
}

/// Detects whether a track's title/artist is predominantly Cyrillic (Russian), instrumental, or foreign.
pub fn detect_language_tag(track: &Track, features: Option<&TrackFeatures>) -> &'static str {
    if let Some(f) = features
        && f.instrumentalness.unwrap_or(0.0) >= 0.65
    {
        return "instrumental";
    }
    let lower = format!("{} {}", track.title, track.album).to_lowercase();
    let has_word = |w: &str| {
        lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|tok| tok == w)
    };
    if has_word("instrumental") || has_word("инструментал") || has_word("karaoke") {
        return "instrumental";
    }

    let mut cyrillic = 0usize;
    let mut latin = 0usize;
    for ch in track.title.chars().chain(track.artist.chars()) {
        if ('\u{0400}'..='\u{04FF}').contains(&ch) {
            cyrillic += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if cyrillic >= 2 && cyrillic * 2 >= latin {
        "lang:ru"
    } else {
        "lang:foreign"
    }
}

/// Checks if a track satisfies the user's explicit language constraint.
pub fn language_match_score(
    track: &Track,
    features: Option<&TrackFeatures>,
    lang: WaveLanguage,
) -> f32 {
    if lang == WaveLanguage::Any {
        return 0.0;
    }
    let detected = detect_language_tag(track, features);
    match lang {
        WaveLanguage::Any => 0.0,
        WaveLanguage::Russian => {
            if detected == "lang:ru" {
                1.0
            } else {
                -2.5
            }
        }
        WaveLanguage::Foreign => {
            if detected == "lang:foreign" {
                0.8
            } else if detected == "instrumental" {
                0.0 // Instrumentals are language-neutral
            } else {
                -2.0
            }
        }
        WaveLanguage::Instrumental => {
            if detected == "instrumental" {
                1.2
            } else if features.and_then(|f| f.instrumentalness).unwrap_or(0.0) >= 0.4 {
                0.4
            } else {
                -2.2
            }
        }
    }
}

/// Checks if a track's tags/metadata match the explicit genre filter using word-boundary matching
/// (prevents false matches like "pop" inside "lollipop" or "rock" inside "rocket").
pub fn genre_match_score(
    track: &Track,
    features: Option<&TrackFeatures>,
    genre: WaveGenre,
) -> f32 {
    if genre == WaveGenre::Any {
        return 0.0;
    }
    let tokens = genre.tag_tokens();

    if let Some(f) = features
        && !f.tags.is_empty()
    {
        for tag in &f.tags {
            let tl = tag.trim().to_lowercase();
            if tokens
                .iter()
                .any(|&tok| tl == tok || word_boundary_contains(&tl, tok))
            {
                return 1.1;
            }
        }
        return -1.1;
    }

    // Fallback when no tags exist: strict word-boundary match on title/album/artist.
    let haystack = format!("{} {} {}", track.title, track.artist, track.album).to_lowercase();
    if tokens.iter().any(|&tok| word_boundary_contains(&haystack, tok)) {
        0.75
    } else {
        -0.2
    }
}

fn word_boundary_contains(haystack: &str, needle: &str) -> bool {
    if needle.contains(' ') || needle.contains('-') {
        return haystack.contains(needle);
    }
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == needle)
}

/// Computes the 128-dim composite multimodal embedding for a track.
pub fn compute_track_embedding(track: &Track, features: Option<&TrackFeatures>) -> Embedding {
    let mut acoustic = [0.0_f32; ACOUSTIC_END];
    let mut tag_block = [0.0_f32; TAG_DIM];
    let mut artist_block = [0.0_f32; ARTIST_DIM];

    let has_rich_audio = features.map(|f| f.has_audio()).unwrap_or(false);

    // --- 1. Acoustic block [0..12] ---
    if let Some(f) = features {
        if let Some(bpm) = f.tempo {
            acoustic[0] = ((bpm - 115.0) / 45.0).clamp(-1.0, 1.0);
        }
        if let Some(e) = f.energy {
            acoustic[1] = (e * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        if let Some(v) = f.valence {
            acoustic[2] = (v * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        if let Some(d) = f.danceability {
            acoustic[3] = (d * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        if let Some(a) = f.acousticness {
            acoustic[4] = (a * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        if let Some(i) = f.instrumentalness {
            acoustic[5] = (i * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        if let Some(s) = f.speechiness {
            acoustic[6] = (s * 2.0 - 1.0).clamp(-1.0, 1.0);
        }
        if let Some(db) = f.loudness_db {
            acoustic[7] = ((db + 12.0) / 10.0).clamp(-1.0, 1.0);
        }
    }
    // Mild duration & era cues (kept small when rich audio is absent so they don't dominate)
    let aux_scale = if has_rich_audio { 0.45 } else { 0.25 };
    if track.duration_ms > 0 {
        let secs = track.duration_ms as f32 / 1000.0;
        acoustic[8] = ((secs - 210.0) / 120.0).clamp(-1.0, 1.0) * aux_scale;
    }
    if let Some(year) = track.year {
        acoustic[9] = (((year as f32) - 2005.0) / 20.0).clamp(-1.0, 1.0) * aux_scale;
    }

    let title_l = track.title.to_lowercase();
    let mut has_version_cue = false;
    if word_boundary_contains(&title_l, "acoustic")
        || word_boundary_contains(&title_l, "unplugged")
        || word_boundary_contains(&title_l, "piano")
    {
        acoustic[4] = (acoustic[4] + 0.6).clamp(-1.0, 1.0);
        acoustic[1] = (acoustic[1] - 0.3).clamp(-1.0, 1.0);
        has_version_cue = true;
    }
    if word_boundary_contains(&title_l, "remix") || word_boundary_contains(&title_l, "club") {
        acoustic[1] = (acoustic[1] + 0.45).clamp(-1.0, 1.0);
        acoustic[3] = (acoustic[3] + 0.45).clamp(-1.0, 1.0);
        has_version_cue = true;
    }

    // --- 2. Tag / Genre / Language / Era block [12..76] ---
    let lang_tag = detect_language_tag(track, features);
    hash_add(&mut tag_block, lang_tag, 0.9);
    if let Some(year) = track.year {
        let decade = (year / 10) * 10;
        hash_add(&mut tag_block, &format!("decade:{decade}s"), 0.55);
    }
    if let Some(f) = features {
        for (idx, tag) in f.tags.iter().take(12).enumerate() {
            let norm_tag = tag.trim().to_lowercase();
            if norm_tag.is_empty() {
                continue;
            }
            let w = 1.25 / (1.0 + idx as f32 * 0.16);
            hash_add(&mut tag_block, &norm_tag, w);
        }
    }

    // --- 3. Artist & Co-occurrence block [76..128] ---
    let mut artists_seen = HashSet::new();
    for (idx, art) in split_artists(&track.artist).into_iter().enumerate() {
        if artists_seen.insert(art.clone()) {
            let w = if idx == 0 { 1.4 } else { 0.85 };
            hash_add(&mut artist_block, &format!("art:{art}"), w);
        }
    }
    if !track.album.is_empty() && track.album != "Unknown Album" {
        hash_add(
            &mut artist_block,
            &format!("alb:{}", track.album.to_lowercase()),
            0.40,
        );
    }
    if let Some(f) = features {
        for (idx, sim_art) in f.similar_artists.iter().take(10).enumerate() {
            let norm = sim_art.trim().to_lowercase();
            if !norm.is_empty() && artists_seen.insert(norm.clone()) {
                let w = 0.55 / (1.0 + idx as f32 * 0.18);
                hash_add(&mut artist_block, &format!("art:{norm}"), w);
            }
        }
    }

    // --- Block-wise L2 normalize & weighted fusion ---
    // Only unit-normalize acoustic block when rich audio or explicit version cues exist,
    // preventing bare duration+year from inflating to 20% of the entire embedding.
    if has_rich_audio || has_version_cue {
        normalize_slice(&mut acoustic);
    }
    normalize_slice(&mut tag_block);
    normalize_slice(&mut artist_block);

    let (w_a, w_t, w_c) = if has_rich_audio {
        (0.44_f32.sqrt(), 0.30_f32.sqrt(), 0.26_f32.sqrt())
    } else if has_version_cue {
        (0.18_f32.sqrt(), 0.42_f32.sqrt(), 0.40_f32.sqrt())
    } else {
        (0.08_f32.sqrt(), 0.44_f32.sqrt(), 0.48_f32.sqrt())
    };

    let mut out = [0.0_f32; EMBED_DIM];
    for i in 0..ACOUSTIC_END {
        out[i] = acoustic[i] * w_a;
    }
    for i in 0..TAG_DIM {
        out[TAG_START + i] = tag_block[i] * w_t;
    }
    for i in 0..ARTIST_DIM {
        out[ARTIST_START + i] = artist_block[i] * w_c;
    }
    l2_normalize(out)
}

#[inline]
pub fn dot_embed(a: &Embedding, b: &Embedding) -> f32 {
    let mut sum = 0.0_f32;
    for i in 0..EMBED_DIM {
        sum += a[i] * b[i];
    }
    sum
}

/// Alias kept for unit tests.
#[cfg(test)]
#[inline]
pub fn dot64(a: &Embedding, b: &Embedding) -> f32 {
    dot_embed(a, b)
}

#[inline]
pub fn l2_norm(v: &Embedding) -> f32 {
    dot_embed(v, v).sqrt()
}

pub fn l2_normalize(mut v: Embedding) -> Embedding {
    let norm = l2_norm(&v);
    if norm > 1e-6 {
        let inv = 1.0 / norm;
        for x in &mut v {
            *x *= inv;
        }
    }
    v
}

pub fn blend_normalized(base: &Embedding, target: &Embedding, alpha: f32) -> Embedding {
    let a = alpha.clamp(0.0, 1.0);
    if l2_norm(base) < 1e-6 {
        return l2_normalize(*target);
    }
    let inv = 1.0 - a;
    let mut out = [0.0_f32; EMBED_DIM];
    for i in 0..EMBED_DIM {
        out[i] = base[i] * inv + target[i] * a;
    }
    l2_normalize(out)
}

fn normalize_slice(slice: &mut [f32]) {
    let sq: f32 = slice.iter().map(|x| x * x).sum();
    let norm = sq.sqrt();
    if norm > 1e-6 {
        let inv = 1.0 / norm;
        for x in slice.iter_mut() {
            *x *= inv;
        }
    }
}

/// Signed Weinberger feature hashing with SplitMix64 finalizer (strong avalanche, low collisions).
fn hash_add(slice: &mut [f32], token: &str, weight: f32) {
    let h1 = splitmix64(fnv1a_64(token.as_bytes(), 0xcbf2_9ce4_8422_2325));
    let h2 = splitmix64(h1 ^ 0x9e37_79b9_7f4a_7c15);
    let idx = (h1 as usize) % slice.len();
    let sign = if (h2 >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
    slice[idx] += sign * weight;
}

#[inline]
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
pub fn fnv1a_64(bytes: &[u8], seed: u64) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn split_artists(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = raw.to_lowercase();
    let normalized = lower
        .replace("(feat.", ",")
        .replace("[feat.", ",")
        .replace("(ft.", ",")
        .replace("[ft.", ",")
        .replace(" featuring ", ",")
        .replace(" feat. ", ",")
        .replace(" feat ", ",")
        .replace(" ft. ", ",")
        .replace(" ft ", ",")
        .replace(" & ", ",")
        .replace(" x ", ",");
    for part in normalized.split(',') {
        let trimmed = part.trim().trim_matches(|c| c == '(' || c == ')' || c == '[' || c == ']').trim();
        if !trimmed.is_empty() && !out.iter().any(|s| s == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub fn primary_artist(raw: &str) -> Option<String> {
    split_artists(raw).into_iter().next()
}

/// Canonicalizes a track title for deduplication & matching (strips remaster/deluxe/feat parentheticals).
pub fn canonical_title(title: &str) -> String {
    let lower = title.to_lowercase();
    let base = lower
        .split(['(', '[', '-'])
        .next()
        .unwrap_or(&lower)
        .trim();
    base.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Detects low-quality / unintended variants (karaoke, tribute, slowed+reverb, sped up, 8D, ringtone).
pub fn is_junk_variant(title: &str, artist: &str) -> bool {
    let tl = title.to_lowercase();
    let al = artist.to_lowercase();
    const JUNK_PHRASES: &[&str] = &[
        "karaoke",
        "tribute",
        "sped up",
        "speed up",
        "slowed",
        "8d audio",
        "ringtone",
        "lullaby version",
        "made famous by",
        "originally performed by",
        "backing track",
        "nightcore",
    ];
    JUNK_PHRASES
        .iter()
        .any(|p| tl.contains(p) || al.contains(p))
}
