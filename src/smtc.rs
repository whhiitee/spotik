use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use crate::models::Track;

#[derive(Debug, Clone)]
pub enum MediaKeyCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    SetPosition(Duration),
}

pub struct SmtcBridge {
    controls: Option<MediaControls>,
    rx: Receiver<MediaKeyCommand>,
}

impl SmtcBridge {
    pub fn new(enabled: bool, hwnd: Option<*mut std::ffi::c_void>) -> Self {
        let (tx, rx) = mpsc::channel();

        if !enabled {
            return Self { controls: None, rx };
        }

        let config = PlatformConfig {
            dbus_name: "spotik",
            display_name: "Spotik",
            hwnd,
        };

        let controls = match MediaControls::new(config) {
            Ok(mut c) => {
                let attach_res = c.attach(move |event: MediaControlEvent| {
                    let cmd = match event {
                        MediaControlEvent::Play => Some(MediaKeyCommand::Play),
                        MediaControlEvent::Pause => Some(MediaKeyCommand::Pause),
                        MediaControlEvent::Toggle => Some(MediaKeyCommand::Toggle),
                        MediaControlEvent::Next => Some(MediaKeyCommand::Next),
                        MediaControlEvent::Previous => Some(MediaKeyCommand::Previous),
                        MediaControlEvent::Stop => Some(MediaKeyCommand::Stop),
                        MediaControlEvent::SetPosition(pos) => {
                            Some(MediaKeyCommand::SetPosition(pos.0))
                        }
                        _ => None,
                    };
                    if let Some(cmd) = cmd {
                        let _ = tx.send(cmd);
                    }
                });
                if let Err(e) = attach_res {
                    tracing::warn!("SMTC attach failed: {e:?}");
                    None
                } else {
                    Some(c)
                }
            }
            Err(e) => {
                tracing::warn!("SMTC initialization skipped: {e:?}");
                None
            }
        };

        Self { controls, rx }
    }

    pub fn poll_commands(&self) -> Vec<MediaKeyCommand> {
        let mut cmds = Vec::new();
        while let Ok(cmd) = self.rx.try_recv() {
            cmds.push(cmd);
        }
        cmds
    }

    pub fn set_metadata(&mut self, track: Option<&Track>) {
        let Some(controls) = &mut self.controls else {
            return;
        };
        if let Some(t) = track {
            let cover_url = t.cover_url.as_deref();
            let _ = controls.set_metadata(MediaMetadata {
                title: Some(&t.title),
                artist: Some(&t.artist),
                album: Some(&t.album),
                duration: if t.duration_ms > 0 {
                    Some(t.duration())
                } else {
                    None
                },
                cover_url,
            });
        } else {
            let _ = controls.set_metadata(MediaMetadata::default());
        }
    }

    pub fn set_playback(&mut self, is_playing: bool, position: Option<Duration>) {
        let Some(controls) = &mut self.controls else {
            return;
        };
        let progress = position.map(souvlaki::MediaPosition);
        let state = if is_playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        };
        let _ = controls.set_playback(state);
    }
}
