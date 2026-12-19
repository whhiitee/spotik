#[cfg(feature = "librespot")]
use anyhow::{Context, Result};
#[cfg(feature = "librespot")]
use librespot_core::{
    Session, SpotifyUri, authentication::Credentials, config::SessionConfig,
};
#[cfg(feature = "librespot")]
use librespot_playback::{
    audio_backend,
    config::{AudioFormat, Bitrate, PlayerConfig},
    mixer::{self, Mixer, MixerConfig},
    player::{Player, PlayerEvent},
};
#[cfg(feature = "librespot")]
use std::sync::Arc;
#[cfg(feature = "librespot")]
use tokio::sync::mpsc;

use crate::models::AudioQuality;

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
    player: Arc<Player>,
    mixer: Arc<dyn Mixer>,
}

#[cfg(feature = "librespot")]
impl EmbeddedSpotifyPlayer {
    /// Connects to Spotify's streaming backend using an OAuth access token with `streaming` scope.
    pub async fn connect(
        access_token: String,
        quality: AudioQuality,
        volume: f32,
        muted: bool,
        proxy_url: Option<String>,
        event_tx: mpsc::UnboundedSender<LibrespotEvent>,
    ) -> Result<Self> {
        let mut session_config = SessionConfig::default();
        if let Some(proxy_str) = proxy_url.filter(|s| !s.trim().is_empty()) {
            if let Ok(parsed) = url::Url::parse(proxy_str.trim()) {
                session_config.proxy = Some(parsed);
            }
        }
        let session = Session::new(session_config, None);
        let credentials = Credentials::with_access_token(access_token);

        session
            .connect(credentials, true)
            .await
            .context("Не удалось подключиться к аудио-серверам Spotify")?;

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

        let mixer_fn = mixer::find(Some("softmixer")).context("SoftMixer unavailable")?;
        let mixer = mixer_fn(MixerConfig::default()).context("Failed to initialize mixer")?;
        let initial_vol = if muted {
            0
        } else {
            (volume.clamp(0.0, 1.0) * 65535.0).round() as u16
        };
        mixer.set_volume(initial_vol);

        let backend = audio_backend::find(Some("rodio".to_string()))
            .context("Rodio audio backend unavailable")?;

        let player = Player::new(
            player_config,
            session.clone(),
            mixer.get_soft_volume(),
            move || backend(None, AudioFormat::default()),
        );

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
                    PlayerEvent::Unavailable { track_id, .. } => {
                        let _ = tx.send(LibrespotEvent::Error(format!(
                            "Трек недоступен для воспроизведения ({track_id})"
                        )));
                    }
                    _ => {}
                }
            }
        });

        let _ = event_tx.send(LibrespotEvent::Ready);

        Ok(Self {
            _session: session,
            player,
            mixer,
        })
    }

    pub fn play_uri(&self, uri: &str, position_ms: u32) -> Result<()> {
        let parsed = SpotifyUri::from_uri(uri)
            .map_err(|e| anyhow::anyhow!("Некорректный Spotify URI '{uri}': {e:?}"))?;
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
}
