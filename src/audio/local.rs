use anyhow::Result;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::prelude::Accessor;
use lofty::read_from_path;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::models::{Track, TrackSource};

const SUPPORTED_EXTS: &[&str] = &["mp3", "flac", "ogg", "opus", "m4a", "mp4", "wav", "aac"];

pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| SUPPORTED_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Loads previously indexed local tracks from disk for instant startup.
pub fn load_local_index(index_file: &Path) -> Vec<Track> {
    if let Ok(raw) = std::fs::read_to_string(index_file) {
        if let Ok(tracks) = serde_json::from_str::<Vec<Track>>(&raw) {
            return tracks;
        }
    }
    Vec::new()
}

pub fn save_local_index(index_file: &Path, tracks: &[Track]) -> Result<()> {
    let raw = serde_json::to_string(tracks)?;
    std::fs::write(index_file, raw)?;
    Ok(())
}

/// Recursively scans configured folders for audio files, extracting real metadata and embedded covers.
pub fn scan_folders(folders: &[PathBuf], covers_dir: &Path) -> Vec<Track> {
    let mut tracks = Vec::new();
    let _ = std::fs::create_dir_all(covers_dir);

    for folder in folders {
        if !folder.exists() {
            continue;
        }
        for entry in WalkDir::new(folder).follow_links(false).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() || !is_audio_file(path) {
                continue;
            }
            if let Some(track) = read_track_metadata(path, covers_dir) {
                tracks.push(track);
            }
        }
    }

    tracks.sort_by(|a, b| {
        a.artist
            .to_lowercase()
            .cmp(&b.artist.to_lowercase())
            .then_with(|| a.album.to_lowercase().cmp(&b.album.to_lowercase()))
            .then_with(|| a.track_number.unwrap_or(999).cmp(&b.track_number.unwrap_or(999)))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    tracks
}

fn hash_str(s: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(s.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(20);
    for b in &digest[..10] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn read_track_metadata(path: &Path, covers_dir: &Path) -> Option<Track> {
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .to_string();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
        .unwrap_or_default();

    let id = format!("local-{}", hash_str(&path.to_string_lossy()));

    let Ok(tagged_file) = read_from_path(path) else {
        return Some(Track {
            id,
            title: fallback_title,
            artist: "Unknown Artist".into(),
            album: "Unknown Album".into(),
            album_id: None,
            artist_id: None,
            duration_ms: 0,
            track_number: None,
            year: None,
            cover_url: None,
            cover_path: None,
            liked: false,
            source: TrackSource::Local {
                path: path.to_path_buf(),
            },
            codec_info: Some(ext),
        });
    };

    let props = tagged_file.properties();
    let duration_ms = props.duration().as_millis() as u64;
    let codec_info = match props.audio_bitrate() {
        Some(kbps) if kbps > 0 => Some(format!("{ext} · {kbps} kbps")),
        _ => Some(ext),
    };

    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag());

    let (title, artist, album, track_number, year, cover_path) = if let Some(tag) = tag {
        let title = tag
            .title()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(fallback_title);
        let artist = tag
            .artist()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Unknown Artist".into());
        let album = tag
            .album()
            .map(|s| s.to_string())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Unknown Album".into());
        let track_number = tag.track();
        let year = tag.date().map(|d| d.year as u32);

        let cover_path = extract_cover(tag, &artist, &album, covers_dir)
            .or_else(|| find_folder_cover(path));

        (title, artist, album, track_number, year, cover_path)
    } else {
        let cover_path = find_folder_cover(path);
        (
            fallback_title,
            "Unknown Artist".into(),
            "Unknown Album".into(),
            None,
            None,
            cover_path,
        )
    };

    Some(Track {
        id,
        title,
        artist,
        album,
        album_id: None,
        artist_id: None,
        duration_ms,
        track_number,
        year,
        cover_url: None,
        cover_path,
        liked: false,
        source: TrackSource::Local {
            path: path.to_path_buf(),
        },
        codec_info,
    })
}

fn extract_cover(
    tag: &lofty::tag::Tag,
    artist: &str,
    album: &str,
    covers_dir: &Path,
) -> Option<PathBuf> {
    let pic = tag
        .pictures()
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| tag.pictures().first())?;
    let key = hash_str(&format!("{artist}::{album}"));
    let out_path = covers_dir.join(format!("local_{key}.img"));
    if !out_path.exists() {
        let _ = std::fs::write(&out_path, pic.data());
    }
    Some(out_path)
}

fn find_folder_cover(audio_path: &Path) -> Option<PathBuf> {
    let dir = audio_path.parent()?;
    for name in [
        "cover.jpg",
        "cover.png",
        "folder.jpg",
        "folder.png",
        "front.jpg",
        "front.png",
        "album.jpg",
    ] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
