#[cfg(feature = "librespot")]
use anyhow::{Context, Result};
#[cfg(feature = "librespot")]
use librespot_connect::{ConnectConfig, Spirc};
#[cfg(feature = "librespot")]
use librespot_core::{
    Session, SpotifyUri,
    authentication::Credentials,
    cache::Cache,
    config::{DeviceType, SessionConfig},
};
#[cfg(feature = "librespot")]
use librespot_playback::{
    audio_backend,
    config::{AudioFormat, Bitrate, PlayerConfig},
    mixer::{self, Mixer, MixerConfig},
    player::{Player, PlayerEvent},
};
#[cfg(feature = "librespot")]
use std::path::PathBuf;
#[cfg(feature = "librespot")]
use std::sync::Arc;
#[cfg(feature = "librespot")]
use tokio::sync::mpsc;

use crate::models::AudioQuality;
#[cfg(feature = "librespot")]
use crate::spotify::proxy_relay::LocalProxyRelay;

#[derive(Debug, Clone)]
pub enum LibrespotEvent {
    Ready,
    Playing { position_ms: u64 },
    Paused { position_ms: u64 },
    Stopped,
    EndOfTrack,
    Error(String),
}

#[cfg(feature = "librespot")]
pub struct EmbeddedSpotifyPlayer {
    _session: Session,
    _proxy_relay: Option<LocalProxyRelay>,
    spirc: Spirc,
    player: Arc<Player>,
    mixer: Arc<dyn Mixer>,
}

#[cfg(feature = "librespot")]
pub fn has_cached_credentials(cache_dir: &std::path::Path) -> bool {
    cache_dir.join("creds").join("credentials.json").is_file()
}

#[cfg(feature = "librespot")]
impl EmbeddedSpotifyPlayer {
    /// Connects to Spotify's streaming servers using cached credentials or a `KEYMASTER_CLIENT_ID`
    /// access token, and registers **"Spotik"** as a Spotify Connect device via `Spirc`.
    pub async fn connect(
        access_token: Option<String>,
        quality: AudioQuality,
        volume: f32,
        muted: bool,
        proxy_url: Option<String>,
        cache_dir: PathBuf,
        event_tx: mpsc::UnboundedSender<LibrespotEvent>,
    ) -> Result<Self> {
        let creds_dir = cache_dir.join("creds");
        let vol_dir = cache_dir.join("vol");
        let audio_dir = cache_dir.join("audio");
        let _ = std::fs::create_dir_all(&creds_dir);
        let _ = std::fs::create_dir_all(&vol_dir);
        let _ = std::fs::create_dir_all(&audio_dir);

        let cache = Cache::new(
            Some(creds_dir),
            Some(vol_dir),
            Some(audio_dir),
            Some(256 * 1024 * 1024),
        )
        .map_err(|e| anyhow::anyhow!("Ошибка кэша librespot: {e}"))?;

        let mut session_config = SessionConfig {
            // Keep default KEYMASTER_CLIENT_ID — Spotify's `client-token` and `login5` servers
            // reject custom Developer Dashboard Client IDs with 400 Bad Request.
            // Port 443 works reliably through HTTP CONNECT proxies (many block port 4070).
            ap_port: Some(443),
            ..Default::default()
        };
        let mut proxy_relay = None;
        if let Some(proxy_str) = proxy_url.filter(|s| !s.trim().is_empty()) {
            let trimmed = proxy_str.trim();
            if trimmed.to_ascii_lowercase().starts_with("socks") {
                tracing::warn!(
                    "librespot supports HTTP/HTTPS CONNECT proxies only; ignoring SOCKS proxy '{trimmed}'"
                );
            } else if let Ok(parsed) = url::Url::parse(trimmed) {
                let (relay, effective_url) = LocalProxyRelay::start_if_needed(parsed).await?;
                proxy_relay = relay;
                session_config.proxy = Some(effective_url);
            }
        }

        let session = Session::new(session_config, Some(cache.clone()));
        let credentials = match (access_token, cache.credentials()) {
            // Explicit fresh OAuth token always overrides any stale cached credentials.
            (Some(token), _) => Credentials::with_access_token(token),
            (None, Some(c)) => c,
            (None, None) => {
                anyhow::bail!("Требуется разовая авторизация аудио-плеера в Настройках.");
            }
        };

        let bitrate = match quality {
            AudioQuality::Low => Bitrate::Bitrate96,
            AudioQuality::Normal => Bitrate::Bitrate160,
            AudioQuality::High | AudioQuality::VeryHigh => Bitrate::Bitrate320,
        };

        let player_config = PlayerConfig {
            bitrate,
            normalisation: true,
            ..Default::default()
        };

        let mixer_fn = mixer::find(None).context("Default SoftMixer unavailable")?;
        let mixer = mixer_fn(MixerConfig::default()).context("Failed to initialize mixer")?;
        let initial_vol = if muted {
            0
        } else {
            (volume.clamp(0.0, 1.0) * 65535.0).round() as u16
        };
        mixer.set_volume(initial_vol);

        let backend = audio_backend::find(None)
            .context("Default Rodio audio backend unavailable")?;

        let player = Player::new(
            player_config,
            session.clone(),
            mixer.get_soft_volume(),
            move || backend(None, AudioFormat::default()),
        );

        let connect_config = ConnectConfig {
            name: "Spotik".to_string(),
            device_type: DeviceType::Computer,
            is_group: false,
            initial_volume: initial_vol,
            disable_volume: false,
            volume_steps: 64,
            ..Default::default()
        };

        // Registers "Spotik" directly in Spotify Connect so it can be selected in the official app!
        let (spirc, spirc_task) = Spirc::new(
            connect_config,
            session.clone(),
            credentials,
            Arc::clone(&player),
            Arc::clone(&mixer),
        )
        .await
        .map_err(|e| anyhow::anyhow!("librespot connect: {e}"))?;

        tokio::spawn(async move {
            let _ = spirc_task.await;
        });

        let mut events = player.get_player_event_channel();
        let tx = event_tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                match ev {
                    PlayerEvent::Playing { position_ms, .. } => {
                        let _ = tx.send(LibrespotEvent::Playing {
                            position_ms: position_ms as u64,
                        });
                    }
                    PlayerEvent::Paused { position_ms, .. } => {
                        let _ = tx.send(LibrespotEvent::Paused {
                            position_ms: position_ms as u64,
                        });
                    }
                    PlayerEvent::Stopped { .. } => {
                        let _ = tx.send(LibrespotEvent::Stopped);
                    }
                    PlayerEvent::EndOfTrack { .. } => {
                        let _ = tx.send(LibrespotEvent::EndOfTrack);
                    }
                    PlayerEvent::Unavailable {
                        track_id, reason, ..
                    } => {
                        let _ = tx.send(LibrespotEvent::Error(format!(
                            "Трек недоступен ({track_id}): {reason:?}"
                        )));
                    }
                    _ => {}
                }
            }
        });

        let _ = spirc.activate();
        let _ = event_tx.send(LibrespotEvent::Ready);

        Ok(Self {
            _session: session,
            _proxy_relay: proxy_relay,
            spirc,
            player,
            mixer,
        })
    }

    pub fn play_uri(&self, uri: &str, position_ms: u32) -> Result<()> {
        let parsed = SpotifyUri::from_uri(uri)
            .map_err(|e| anyhow::anyhow!("Некорректный Spotify URI '{uri}': {e:?}"))?;
        let _ = self.spirc.activate();
        self.player.load(parsed, true, position_ms);
        Ok(())
    }

    pub fn pause(&self) {
        self.player.pause();
    }

    pub fn resume(&self) {
        self.player.play();
    }

    pub fn stop(&self) {
        self.player.stop();
    }

    pub fn seek(&self, position_ms: u32) {
        self.player.seek(position_ms);
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        let raw = if muted {
            0
        } else {
            (volume.clamp(0.0, 1.0) * 65535.0).round() as u16
        };
        self.mixer.set_volume(raw);
    }

    pub fn shutdown(&self) {
        let _ = self.spirc.shutdown();
    }
}

#[cfg(all(test, feature = "librespot"))]
mod tests {
    use super::*;

    #[test]
    fn default_mixer_and_audio_backend_exist() {
        assert!(mixer::find(None).is_some(), "default SoftMixer must exist");
        assert!(
            audio_backend::find(None).is_some(),
            "default Rodio backend must exist"
        );
    }
}
