use anyhow::{Result, bail};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::config::{StoredTokens, save_tokens_secure};
use crate::models::{
    AlbumSummary, ArtistSummary, PlaylistSummary, RepeatMode, SearchResults, SpotifyDevice,
    SpotifyUserProfile, Track, TrackSource,
};
use crate::spotify::auth::refresh_tokens;

const API_BASE: &str = "https://api.spotify.com/v1";

#[derive(Debug, Clone)]
pub struct RemotePlaybackState {
    pub is_playing: bool,
    pub progress_ms: u64,
    pub track: Option<Track>,
    pub device: Option<SpotifyDevice>,
    pub shuffle: bool,
    pub repeat: RepeatMode,
}

#[derive(Clone)]
pub struct SpotifyApiClient {
    http: reqwest::Client,
    client_id: String,
    tokens: Arc<Mutex<StoredTokens>>,
    concurrency: Arc<tokio::sync::Semaphore>,
}

impl SpotifyApiClient {
    pub fn new(http: reqwest::Client, client_id: String, tokens: StoredTokens) -> Self {
        Self {
            http,
            client_id,
            tokens: Arc::new(Mutex::new(tokens)),
            concurrency: Arc::new(tokio::sync::Semaphore::new(6)),
        }
    }

    async fn valid_access_token(&self, force_refresh: bool) -> Result<String> {
        let mut guard = self.tokens.lock().await;
        if force_refresh || guard.is_expired() {
            if let Some(ref rt) = guard.refresh_token {
                let refreshed = refresh_tokens(&self.http, &self.client_id, rt).await?;
                let to_save = refreshed.clone();
                let _ = tokio::task::spawn_blocking(move || save_tokens_secure(&to_save)).await;
                *guard = refreshed;
            } else {
                bail!("Spotify session expired and no refresh token is available.");
            }
        }
        Ok(guard.access_token.clone())
    }

    async fn request(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{API_BASE}{path}")
        };

        let _permit = self
            .concurrency
            .acquire()
            .await
            .map_err(|_| anyhow::anyhow!("Spotify API semaphore closed"))?;

        let mut force_refresh = false;
        let mut refreshed_on_401 = false;

        for attempt in 0..3 {
            let token = self.valid_access_token(force_refresh).await?;
            force_refresh = false;
            let mut req = self.http.request(method.clone(), &url).bearer_auth(&token);
            if let Some(ref b) = body {
                req = req.json(b);
            }
            let resp = req.send().await?;
            let status = resp.status();

            if status == StatusCode::UNAUTHORIZED && !refreshed_on_401 {
                refreshed_on_401 = true;
                force_refresh = true;
                continue;
            }

            if status == StatusCode::TOO_MANY_REQUESTS && attempt < 2 {
                let retry_secs = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(2)
                    .min(10);
                tokio::time::sleep(std::time::Duration::from_secs(retry_secs)).await;
                continue;
            }

            if status == StatusCode::NO_CONTENT {
                return Ok(Value::Null);
            }

            if !status.is_success() {
                let text = resp.text().await.unwrap_or_default();
                bail!("Spotify API {method} {path} failed ({status}): {text}");
            }

            let text = resp.text().await?;
            if text.trim().is_empty() {
                return Ok(Value::Null);
            }
            return Ok(serde_json::from_str(&text)?);
        }

        bail!("Spotify API request failed after retry: {path}")
    }

    pub async fn get_me(&self) -> Result<SpotifyUserProfile> {
        let v = self.request(Method::GET, "/me", None).await?;
        Ok(SpotifyUserProfile {
            id: v["id"].as_str().unwrap_or_default().to_string(),
            display_name: v["display_name"]
                .as_str()
                .or_else(|| v["id"].as_str())
                .unwrap_or("Spotify User")
                .to_string(),
            email: v["email"].as_str().map(String::from),
            product: v["product"].as_str().map(String::from),
            avatar_url: first_image_url(&v["images"]),
        })
    }

    pub async fn get_playlists(&self) -> Result<Vec<PlaylistSummary>> {
        let mut out = Vec::new();
        let mut next_path = Some("/me/playlists?limit=50".to_string());
        while let Some(path) = next_path {
            let v = self.request(Method::GET, &path, None).await?;
            let Some(items) = v["items"].as_array() else {
                break;
            };
            for item in items {
                if let Some(p) = parse_playlist(item) {
                    out.push(p);
                }
            }
            if out.len() >= 500 {
                break;
            }
            next_path = v["next"].as_str().map(String::from);
        }
        Ok(out)
    }

    pub async fn get_saved_tracks(&self, limit: usize) -> Result<Vec<Track>> {
        let mut out = Vec::new();
        let mut offset = 0;
        let page_size = 50.min(limit);
        while out.len() < limit {
            let path = format!("/me/tracks?limit={page_size}&offset={offset}");
            let v = self.request(Method::GET, &path, None).await?;
            let Some(items) = v["items"].as_array() else {
                break;
            };
            if items.is_empty() {
                break;
            }
            for item in items {
                if let Some(mut t) = parse_track(&item["track"]) {
                    t.liked = true;
                    out.push(t);
                }
            }
            if v["next"].is_null() {
                break;
            }
            offset += items.len();
        }
        Ok(out)
    }

    pub async fn get_recently_played(&self) -> Result<Vec<Track>> {
        let v = self
            .request(Method::GET, "/me/player/recently-played?limit=30", None)
            .await?;
        let mut out = Vec::new();
        if let Some(items) = v["items"].as_array() {
            for item in items {
                if let Some(t) = parse_track(&item["track"]) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    pub async fn get_playlist_tracks(&self, playlist_id: &str) -> Result<Vec<Track>> {
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let path = format!("/playlists/{playlist_id}/items?limit=100&offset={offset}");
            let v = match self.request(Method::GET, &path, None).await {
                Ok(val) => val,
                Err(e) => {
                    let msg = e.to_string();
                    if msg.contains("403") {
                        bail!("Spotify ограничил доступ к этому плейлисту (403 Forbidden в Development Mode для чужих или редакционных плейлистов).");
                    }
                    return Err(e);
                }
            };
            let Some(items) = v["items"].as_array() else {
                break;
            };
            if items.is_empty() {
                break;
            }
            for item in items {
                // Spotify Web API 2026 returns `item`; fall back to legacy `track`.
                let media = if item["item"].is_object() {
                    &item["item"]
                } else {
                    &item["track"]
                };
                if let Some(t) = parse_track(media) {
                    out.push(t);
                }
            }
            if v["next"].is_null() || out.len() >= 1000 {
                break;
            }
            offset += items.len();
        }
        Ok(out)
    }

    pub async fn get_track(&self, track_id: &str) -> Result<Option<Track>> {
        let v = self
            .request(Method::GET, &format!("/tracks/{track_id}"), None)
            .await?;
        Ok(parse_track(&v))
    }

    pub async fn get_album_tracks(&self, album_id: &str) -> Result<(Option<String>, Vec<Track>)> {
        let v = self
            .request(Method::GET, &format!("/albums/{album_id}"), None)
            .await?;
        let album_name = v["name"].as_str().unwrap_or("Unknown Album").to_string();
        let cover_url = first_image_url(&v["images"]);
        let year = v["release_date"]
            .as_str()
            .and_then(|d| d.get(0..4))
            .and_then(|y| y.parse().ok());

        let mut out = Vec::new();
        let push_items = |out: &mut Vec<Track>, items: &[Value]| {
            for item in items {
                let id = item["id"].as_str().unwrap_or_default().to_string();
                let uri = item["uri"].as_str().unwrap_or_default().to_string();
                if id.is_empty() || uri.is_empty() {
                    continue;
                }
                let artist = join_artists(&item["artists"]);
                out.push(Track {
                    id: id.clone(),
                    title: item["name"].as_str().unwrap_or("Unknown").to_string(),
                    artist,
                    album: album_name.clone(),
                    album_id: Some(album_id.to_string()),
                    artist_id: item["artists"][0]["id"].as_str().map(String::from),
                    duration_ms: item["duration_ms"].as_u64().unwrap_or(0),
                    track_number: item["track_number"].as_u64().map(|n| n as u32),
                    year,
                    cover_url: cover_url.clone(),
                    cover_path: None,
                    liked: false,
                    source: TrackSource::Spotify { uri, id },
                    codec_info: Some("Spotify".into()),
                });
            }
        };

        if let Some(items) = v["tracks"]["items"].as_array() {
            push_items(&mut out, items);
        }
        let mut next_url = v["tracks"]["next"].as_str().map(String::from);
        while let Some(url) = next_url {
            if out.len() >= 500 {
                break;
            }
            let page = self.request(Method::GET, &url, None).await?;
            if let Some(items) = page["items"].as_array() {
                push_items(&mut out, items);
            }
            next_url = page["next"].as_str().map(String::from);
        }
        Ok((cover_url, out))
    }

    /// Track-only search (`type=track`) avoiding wasted album/artist/playlist payload parsing.
    pub async fn search_tracks(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        let encoded = urlencoding_simple(query);
        let lim = limit.clamp(1, 10);
        let path = format!("/search?q={encoded}&type=track&limit={lim}");
        let v = self.request(Method::GET, &path, None).await?;
        let mut out = Vec::new();
        if let Some(items) = v["tracks"]["items"].as_array() {
            for item in items {
                if let Some(t) = parse_track(item) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    pub async fn search(&self, query: &str) -> Result<SearchResults> {
        let encoded = urlencoding_simple(query);
        // Spotify Web API Feb 2026 caps search limit at 10 in Development Mode.
        let path = format!("/search?q={encoded}&type=track,album,artist,playlist&limit=10");
        let v = self.request(Method::GET, &path, None).await?;

        let mut res = SearchResults {
            query: query.to_string(),
            ..Default::default()
        };

        if let Some(items) = v["tracks"]["items"].as_array() {
            for item in items {
                if let Some(t) = parse_track(item) {
                    res.tracks.push(t);
                }
            }
        }
        if let Some(items) = v["albums"]["items"].as_array() {
            for item in items {
                if let Some(id) = item["id"].as_str() {
                    res.albums.push(AlbumSummary {
                        id: id.to_string(),
                        name: item["name"].as_str().unwrap_or("Unknown").to_string(),
                        artist: join_artists(&item["artists"]),
                        year: item["release_date"]
                            .as_str()
                            .and_then(|d| d.get(0..4))
                            .and_then(|y| y.parse().ok()),
                        cover_url: first_image_url(&item["images"]),
                        track_count: item["total_tracks"].as_u64().unwrap_or(0) as usize,
                    });
                }
            }
        }
        if let Some(items) = v["artists"]["items"].as_array() {
            for item in items {
                if let Some(id) = item["id"].as_str() {
                    res.artists.push(ArtistSummary {
                        id: id.to_string(),
                        name: item["name"].as_str().unwrap_or("Unknown").to_string(),
                        image_url: first_image_url(&item["images"]),
                        genres: item["genres"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|g| g.as_str().map(String::from))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    });
                }
            }
        }
        if let Some(items) = v["playlists"]["items"].as_array() {
            for item in items {
                if let Some(p) = parse_playlist(item) {
                    res.playlists.push(p);
                }
            }
        }
        Ok(res)
    }

    pub async fn set_track_liked(&self, track_id: &str, liked: bool) -> Result<()> {
        // Spotify Web API Feb 2026 replaced PUT/DELETE /me/tracks with /me/library?uris=...
        let uri = urlencoding_simple(&format!("spotify:track:{track_id}"));
        let path = format!("/me/library?uris={uri}");
        let method = if liked { Method::PUT } else { Method::DELETE };
        self.request(method, &path, None).await?;
        Ok(())
    }

    pub async fn get_devices(&self) -> Result<Vec<SpotifyDevice>> {
        let v = self
            .request(Method::GET, "/me/player/devices", None)
            .await?;
        let mut out = Vec::new();
        if let Some(items) = v["devices"].as_array() {
            for d in items {
                out.push(SpotifyDevice {
                    id: d["id"].as_str().map(String::from),
                    name: d["name"].as_str().unwrap_or("Device").to_string(),
                    device_type: d["type"].as_str().unwrap_or("Computer").to_string(),
                    is_active: d["is_active"].as_bool().unwrap_or(false),
                    is_restricted: d["is_restricted"].as_bool().unwrap_or(false),
                    volume_percent: d["volume_percent"].as_u64().map(|n| n as u32),
                });
            }
        }
        Ok(out)
    }

    pub async fn get_playback_state(&self) -> Result<Option<RemotePlaybackState>> {
        let v = self.request(Method::GET, "/me/player", None).await?;
        if v.is_null() {
            return Ok(None);
        }
        let repeat = match v["repeat_state"].as_str() {
            Some("track") => RepeatMode::One,
            Some("context") => RepeatMode::All,
            _ => RepeatMode::Off,
        };
        let device = if v["device"].is_object() {
            Some(SpotifyDevice {
                id: v["device"]["id"].as_str().map(String::from),
                name: v["device"]["name"].as_str().unwrap_or("Device").to_string(),
                device_type: v["device"]["type"]
                    .as_str()
                    .unwrap_or("Computer")
                    .to_string(),
                is_active: v["device"]["is_active"].as_bool().unwrap_or(true),
                is_restricted: v["device"]["is_restricted"].as_bool().unwrap_or(false),
                volume_percent: v["device"]["volume_percent"].as_u64().map(|n| n as u32),
            })
        } else {
            None
        };
        Ok(Some(RemotePlaybackState {
            is_playing: v["is_playing"].as_bool().unwrap_or(false),
            progress_ms: v["progress_ms"].as_u64().unwrap_or(0),
            track: parse_track(&v["item"]),
            device,
            shuffle: v["shuffle_state"].as_bool().unwrap_or(false),
            repeat,
        }))
    }

    pub async fn transfer_playback(&self, device_id: &str, play: bool) -> Result<()> {
        self.request(
            Method::PUT,
            "/me/player",
            Some(json!({ "device_ids": [device_id], "play": play })),
        )
        .await?;
        Ok(())
    }

    pub async fn play_uris(&self, uris: Vec<String>, device_id: Option<&str>) -> Result<()> {
        let path = match device_id {
            Some(id) => format!("/me/player/play?device_id={id}"),
            None => "/me/player/play".to_string(),
        };
        self.request(Method::PUT, &path, Some(json!({ "uris": uris })))
            .await?;
        Ok(())
    }

    pub async fn resume(&self) -> Result<()> {
        self.request(Method::PUT, "/me/player/play", None).await?;
        Ok(())
    }

    pub async fn pause(&self) -> Result<()> {
        self.request(Method::PUT, "/me/player/pause", None).await?;
        Ok(())
    }

    pub async fn next(&self) -> Result<()> {
        self.request(Method::POST, "/me/player/next", None).await?;
        Ok(())
    }

    pub async fn previous(&self) -> Result<()> {
        self.request(Method::POST, "/me/player/previous", None)
            .await?;
        Ok(())
    }

    pub async fn seek(&self, position_ms: u64) -> Result<()> {
        self.request(
            Method::PUT,
            &format!("/me/player/seek?position_ms={position_ms}"),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn set_volume(&self, volume_percent: u32) -> Result<()> {
        let v = volume_percent.min(100);
        self.request(
            Method::PUT,
            &format!("/me/player/volume?volume_percent={v}"),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn set_shuffle(&self, state: bool) -> Result<()> {
        self.request(
            Method::PUT,
            &format!("/me/player/shuffle?state={state}"),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn set_repeat(&self, mode: RepeatMode) -> Result<()> {
        self.request(
            Method::PUT,
            &format!("/me/player/repeat?state={}", mode.spotify_str()),
            None,
        )
        .await?;
        Ok(())
    }
}

fn first_image_url(images: &Value) -> Option<String> {
    images
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|img| img["url"].as_str())
        .map(String::from)
}

fn join_artists(artists: &Value) -> String {
    artists
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a["name"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown Artist".into())
}

fn parse_playlist(item: &Value) -> Option<PlaylistSummary> {
    if item.is_null() {
        return None;
    }
    let id = item["id"].as_str()?;
    Some(PlaylistSummary {
        id: id.to_string(),
        name: item["name"].as_str().unwrap_or("Playlist").to_string(),
        description: item["description"].as_str().unwrap_or_default().to_string(),
        owner: item["owner"]["display_name"]
            .as_str()
            .unwrap_or("Spotify")
            .to_string(),
        track_count: item["items"]["total"]
            .as_u64()
            .or_else(|| item["tracks"]["total"].as_u64())
            .unwrap_or(0) as usize,
        cover_url: first_image_url(&item["images"]),
        is_liked_collection: false,
    })
}

fn parse_track(item: &Value) -> Option<Track> {
    if item.is_null() || !item.is_object() {
        return None;
    }
    let id = item["id"].as_str()?;
    let uri = item["uri"].as_str()?;
    Some(Track {
        id: id.to_string(),
        title: item["name"].as_str().unwrap_or("Unknown Track").to_string(),
        artist: join_artists(&item["artists"]),
        album: item["album"]["name"]
            .as_str()
            .unwrap_or("Unknown Album")
            .to_string(),
        album_id: item["album"]["id"].as_str().map(String::from),
        artist_id: item["artists"][0]["id"].as_str().map(String::from),
        duration_ms: item["duration_ms"].as_u64().unwrap_or(0),
        track_number: item["track_number"].as_u64().map(|n| n as u32),
        year: item["album"]["release_date"]
            .as_str()
            .and_then(|d| d.get(0..4))
            .and_then(|y| y.parse().ok()),
        cover_url: first_image_url(&item["album"]["images"]),
        cover_path: None,
        liked: false,
        source: TrackSource::Spotify {
            uri: uri.to_string(),
            id: id.to_string(),
        },
        codec_info: Some("Spotify".into()),
    })
}

fn urlencoding_simple(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_playlist_total_from_items_or_legacy_tracks() {
        let modern = json!({
            "id": "pl1",
            "name": "My Mix",
            "owner": { "display_name": "Alice" },
            "items": { "total": 42 }
        });
        assert_eq!(parse_playlist(&modern).unwrap().track_count, 42);

        let legacy = json!({
            "id": "pl2",
            "name": "Old Mix",
            "owner": { "display_name": "Bob" },
            "tracks": { "total": 17 }
        });
        assert_eq!(parse_playlist(&legacy).unwrap().track_count, 17);
    }

    #[test]
    fn encodes_library_track_uri_safely() {
        assert_eq!(
            urlencoding_simple("spotify:track:0pSBuHjILhNEo55xK1zrRt"),
            "spotify%3Atrack%3A0pSBuHjILhNEo55xK1zrRt"
        );
    }
}
