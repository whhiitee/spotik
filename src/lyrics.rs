use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::models::{LyricLine, LyricsData};

#[derive(Debug, Deserialize)]
struct LrcLibResponse {
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    #[serde(rename = "plainLyrics")]
    plain_lyrics: Option<String>,
}

/// Parses standard LRC format (`[mm:ss.xx] text` or `[mm:ss.xxx] text`).
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            if let Some(end) = rest.find(']') {
                let tag = &rest[1..end];
                if let Some(ms) = parse_timestamp(tag) {
                    timestamps.push(ms);
                    rest = &rest[end + 1..];
                } else {
                    // Metadata tag like [ar:Artist] or [ti:Title]
                    rest = "";
                    break;
                }
            } else {
                break;
            }
        }
        let text = rest.trim().to_string();
        if !timestamps.is_empty() && !text.is_empty() {
            for time_ms in timestamps {
                lines.push(LyricLine {
                    time_ms,
                    text: text.clone(),
                });
            }
        }
    }
    lines.sort_by_key(|l| l.time_ms);
    lines
}

fn parse_timestamp(tag: &str) -> Option<u64> {
    let (min_str, sec_part) = tag.split_once(':')?;
    let mins: u64 = min_str.trim().parse().ok()?;
    let (sec_str, frac_str) = if let Some((s, f)) = sec_part.split_once('.') {
        (s, f)
    } else if let Some((s, f)) = sec_part.split_once(':') {
        (s, f)
    } else {
        (sec_part, "0")
    };
    let secs: u64 = sec_str.trim().parse().ok()?;
    let frac_digits = frac_str.trim();
    let frac_ms: u64 = match frac_digits.len() {
        0 => 0,
        1 => frac_digits.parse::<u64>().ok()? * 100,
        2 => frac_digits.parse::<u64>().ok()? * 10,
        _ => frac_digits[..3].parse::<u64>().ok()?,
    };
    Some(mins * 60_000 + secs * 1_000 + frac_ms)
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedLyrics {
    data: Option<LyricsData>,
    #[serde(default)]
    cached_at_unix: i64,
}

const NEGATIVE_CACHE_TTL_SECS: i64 = 24 * 60 * 60;

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn cache_filename(track_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(track_key.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(24);
    for b in &digest[..12] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!("{hex}.json")
}

/// Fetches synced/plain lyrics from lrclib.net with local disk caching.
pub async fn fetch_lyrics(
    client: &reqwest::Client,
    lyrics_dir: &Path,
    track_key: &str,
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> Result<Option<LyricsData>> {
    let cache_path = lyrics_dir.join(cache_filename(track_key));
    if let Ok(raw) = tokio::fs::read_to_string(&cache_path).await
        && let Ok(cached) = serde_json::from_str::<CachedLyrics>(&raw)
    {
        if cached.data.is_some() {
            return Ok(cached.data);
        }
        // Negative cache entries expire after 24 hours so newly uploaded lyrics are picked up.
        if cached.cached_at_unix > 0 && now_unix().saturating_sub(cached.cached_at_unix) < NEGATIVE_CACHE_TTL_SECS {
            return Ok(None);
        }
    }

    let user_agent = format!(
        "Spotik/{} (https://github.com/whhiitee/spotik)",
        crate::updater::APP_VERSION
    );
    let duration_secs = (duration_ms / 1000).max(1);
    let mut req = client
        .get("https://lrclib.net/api/get")
        .header("User-Agent", &user_agent)
        .query(&[
            ("track_name", title),
            ("artist_name", artist),
            ("duration", &duration_secs.to_string()),
        ]);
    if !album.is_empty() && album != "Unknown Album" {
        req = req.query(&[("album_name", album)]);
    }

    let mut result_data: Option<LyricsData> = None;
    let mut network_ok = false;

    if let Ok(resp) = req.send().await {
        let status = resp.status();
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            network_ok = true;
        }
        if status.is_success()
            && let Ok(body) = resp.json::<LrcLibResponse>().await
        {
            let synced = body
                .synced_lyrics
                .as_deref()
                .map(parse_lrc)
                .unwrap_or_default();
            let plain = body.plain_lyrics.unwrap_or_default();
            if !synced.is_empty() || !plain.is_empty() {
                result_data = Some(LyricsData {
                    track_key: track_key.to_string(),
                    synced,
                    plain,
                    source: "LRCLIB".to_string(),
                });
            }
        }
    }

    // Fallback: fuzzy search endpoint when exact duration/album match fails.
    if result_data.is_none() {
        let search_q = format!("{artist} {title}");
        if let Ok(resp) = client
            .get("https://lrclib.net/api/search")
            .header("User-Agent", &user_agent)
            .query(&[("q", search_q.as_str())])
            .send()
            .await
        {
            let status = resp.status();
            if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
                network_ok = true;
            }
            if status.is_success()
                && let Ok(items) = resp.json::<Vec<LrcLibResponse>>().await
                && let Some(best) = items
                    .into_iter()
                    .find(|i| i.synced_lyrics.is_some() || i.plain_lyrics.is_some())
            {
                let synced = best
                    .synced_lyrics
                    .as_deref()
                    .map(parse_lrc)
                    .unwrap_or_default();
                let plain = best.plain_lyrics.unwrap_or_default();
                if !synced.is_empty() || !plain.is_empty() {
                    result_data = Some(LyricsData {
                        track_key: track_key.to_string(),
                        synced,
                        plain,
                        source: "LRCLIB (search)".to_string(),
                    });
                }
            }
        }
    }

    // Only write to disk if we got lyrics OR the server definitively responded (never cache transient network failures).
    if result_data.is_some() || network_ok {
        let cached = CachedLyrics {
            data: result_data.clone(),
            cached_at_unix: now_unix(),
        };
        if let Ok(serialized) = serde_json::to_string(&cached) {
            let _ = tokio::fs::write(&cache_path, serialized).await;
        }
    }

    Ok(result_data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_multi_tag_lrc() {
        let sample = "\
[ar:Test Artist]
[ti:Song]
[00:12.34] First line
[00:15.5] Second line
[01:02.123][02:00.00] Chorus line
";
        let lines = parse_lrc(sample);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].time_ms, 12_340);
        assert_eq!(lines[0].text, "First line");
        assert_eq!(lines[1].time_ms, 15_500);
        assert_eq!(lines[2].time_ms, 62_123);
        assert_eq!(lines[2].text, "Chorus line");
        assert_eq!(lines[3].time_ms, 120_000);
        assert_eq!(lines[3].text, "Chorus line");
    }
}
