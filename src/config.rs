use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::models::{AudioQuality, EqSettings, RepeatMode};
use crate::wave::{WaveContext, WaveMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub spotify_client_id: String,
    pub spotify_redirect_port: u16,
    pub audio_quality: AudioQuality,
    pub volume: f32,
    pub muted: bool,
    pub playback_speed: f32,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub eq: EqSettings,
    pub local_folders: Vec<PathBuf>,
    pub dynamic_accent: bool,
    pub show_visualizer: bool,
    pub compact_sidebar: bool,
    pub max_cache_mb: u64,
    pub enable_smtc: bool,
    pub auto_check_updates: bool,
    /// Legacy plaintext proxy field kept only for one-time migration into Windows Credential Manager.
    #[serde(default, skip_serializing)]
    pub proxy_url: String,
    pub soloist_path: String,
    pub soloist_device_name: String,
    pub onboarding_dismissed: bool,
    pub local_liked_keys: Vec<String>,
    pub recent_track_keys: Vec<String>,
    pub wave_mode: WaveMode,
    pub wave_context: WaveContext,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut local_folders = Vec::new();
        if let Some(user_dirs) = directories::UserDirs::new()
            && let Some(audio_dir) = user_dirs.audio_dir() {
                local_folders.push(audio_dir.to_path_buf());
            }
        Self {
            spotify_client_id: String::new(),
            spotify_redirect_port: 8888,
            audio_quality: AudioQuality::High,
            volume: 0.75,
            muted: false,
            playback_speed: 1.0,
            shuffle: false,
            repeat: RepeatMode::Off,
            eq: EqSettings::default(),
            local_folders,
            dynamic_accent: true,
            show_visualizer: true,
            compact_sidebar: false,
            max_cache_mb: 512,
            enable_smtc: true,
            auto_check_updates: true,
            proxy_url: String::new(),
            soloist_path: String::new(),
            soloist_device_name: "Spotik".to_string(),
            onboarding_dismissed: false,
            local_liked_keys: Vec::new(),
            recent_track_keys: Vec::new(),
            wave_mode: WaveMode::Balanced,
            wave_context: WaveContext::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppPaths {
    #[allow(dead_code)]
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub config_file: PathBuf,
    pub covers_dir: PathBuf,
    pub lyrics_dir: PathBuf,
    #[allow(dead_code)]
    pub librespot_cache_dir: PathBuf,
    pub soloist_data_dir: PathBuf,
    pub soloist_cache_dir: PathBuf,
    pub local_index_file: PathBuf,
    pub wave_profile_file: PathBuf,
    pub wave_features_cache_file: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let proj = ProjectDirs::from("com", "spotik", "spotik")
            .context("Could not determine OS application directories")?;
        let config_dir = proj.config_dir().to_path_buf();
        let cache_dir = proj.cache_dir().to_path_buf();
        let covers_dir = cache_dir.join("covers");
        let lyrics_dir = cache_dir.join("lyrics");
        let librespot_cache_dir = cache_dir.join("librespot");
        let soloist_data_dir = config_dir.join("soloist_data");
        let soloist_cache_dir = cache_dir.join("soloist_cache");
        let config_file = config_dir.join("config.toml");
        let local_index_file = cache_dir.join("local_library.json");
        let wave_profile_file = config_dir.join("wave_profile.json");
        let wave_features_cache_file = cache_dir.join("wave_features_cache.json");

        std::fs::create_dir_all(&config_dir)?;
        std::fs::create_dir_all(&covers_dir)?;
        std::fs::create_dir_all(&lyrics_dir)?;
        std::fs::create_dir_all(&librespot_cache_dir)?;
        std::fs::create_dir_all(&soloist_data_dir)?;
        std::fs::create_dir_all(&soloist_cache_dir)?;

        Ok(Self {
            config_dir,
            cache_dir,
            config_file,
            covers_dir,
            lyrics_dir,
            librespot_cache_dir,
            soloist_data_dir,
            soloist_cache_dir,
            local_index_file,
            wave_profile_file,
            wave_features_cache_file,
        })
    }

    pub fn load_config(&self) -> AppConfig {
        if let Ok(raw) = std::fs::read_to_string(&self.config_file) {
            match toml::from_str::<AppConfig>(&raw) {
                Ok(cfg) => return cfg,
                Err(e) => {
                    tracing::warn!("Failed to parse config.toml ({e}); backing up to config.toml.bak");
                    let backup = self.config_file.with_extension("toml.bak");
                    let _ = std::fs::copy(&self.config_file, &backup);
                }
            }
        }
        AppConfig::default()
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<()> {
        let raw = toml::to_string_pretty(cfg)?;
        write_atomic(&self.config_file, raw.as_bytes())
    }

    pub fn cache_size_bytes(&self) -> u64 {
        walkdir::WalkDir::new(&self.cache_dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter_map(|e| e.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }

    pub fn clear_media_cache(&self) -> Result<()> {
        for dir in [&self.covers_dir, &self.lyrics_dir] {
            if dir.exists() {
                for entry in std::fs::read_dir(dir)? {
                    let entry = entry?;
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        Ok(())
    }

    /// Evicts oldest cached cover/lyric files if total disk usage exceeds `max_mb`.
    pub fn enforce_cache_limit(&self, max_mb: u64) {
        if max_mb == 0 {
            return;
        }
        let max_bytes = max_mb.saturating_mul(1024 * 1024);
        let mut files = Vec::new();
        let mut total: u64 = 0;

        for dir in [&self.covers_dir, &self.lyrics_dir] {
            if !dir.exists() {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.filter_map(|e| e.ok()) {
                    if let Ok(meta) = entry.metadata()
                        && meta.is_file() {
                            let len = meta.len();
                            let modified = meta
                                .modified()
                                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                            total = total.saturating_add(len);
                            files.push((entry.path(), len, modified));
                        }
                }
            }
        }

        if total <= max_bytes {
            return;
        }
        files.sort_by_key(|(_, _, modified)| *modified);
        for (path, len, _) in files {
            if total <= max_bytes {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }
}

/// Atomically writes bytes to `target` via a temporary sibling file + rename.
pub fn write_atomic(target: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let tmp = target.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = std::fs::rename(&tmp, target) {
        // On Windows, rename can fail if target is temporarily locked; fall back to direct write.
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(target, bytes).with_context(|| format!("atomic rename failed: {err}"))?;
    }
    Ok(())
}

/// Stored OAuth token bundle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_unix: i64,
    pub scope: Option<String>,
}

impl StoredTokens {
    pub fn is_expired(&self) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // Refresh 60 seconds early to avoid race conditions mid-request.
        now + 60 >= self.expires_at_unix
    }
}

const KEYRING_SERVICE: &str = "spotik-desktop";
const KEYRING_USER: &str = "spotify-oauth-tokens";
const KEYRING_SOLOIST_KEY: &str = "spotify-soloist-api-key";
const KEYRING_PROXY_URL: &str = "spotify-proxy-url";
const KEYRING_LASTFM_KEY: &str = "lastfm-api-key";

pub fn save_lastfm_key_secure(key: &str) -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_LASTFM_KEY)?;
    if key.trim().is_empty() {
        let _ = entry.delete_credential();
    } else {
        entry.set_password(key.trim())?;
    }
    Ok(())
}

pub fn load_lastfm_key_secure() -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_LASTFM_KEY).ok()?;
    let val = entry.get_password().ok()?;
    if val.trim().is_empty() {
        None
    } else {
        Some(val)
    }
}

pub fn save_proxy_secure(proxy: &str) -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_PROXY_URL)?;
    if proxy.trim().is_empty() {
        let _ = entry.delete_credential();
    } else {
        entry.set_password(proxy.trim())?;
    }
    Ok(())
}

pub fn load_proxy_secure() -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_PROXY_URL).ok()?;
    let val = entry.get_password().ok()?;
    if val.trim().is_empty() {
        None
    } else {
        Some(val)
    }
}

pub fn save_soloist_key_secure(key: &str) -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_SOLOIST_KEY)?;
    if key.trim().is_empty() {
        let _ = entry.delete_credential();
    } else {
        entry.set_password(key.trim())?;
    }
    Ok(())
}

pub fn load_soloist_key_secure() -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_SOLOIST_KEY).ok()?;
    let val = entry.get_password().ok()?;
    if val.trim().is_empty() {
        None
    } else {
        Some(val)
    }
}

/// Saves OAuth tokens in Windows Credential Manager (fallback: never writes plaintext unless keyring unavailable).
pub fn save_tokens_secure(tokens: &StoredTokens) -> Result<()> {
    let json = serde_json::to_string(tokens)?;
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?;
    entry.set_password(&json)?;
    Ok(())
}

pub fn load_tokens_secure() -> Option<StoredTokens> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).ok()?;
    let json = entry.get_password().ok()?;
    serde_json::from_str(&json).ok()
}

pub fn delete_tokens_secure() -> Result<()> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)?;
    let _ = entry.delete_credential();
    Ok(())
}
