//! Windows media keys + system media overlay (SMTC) via `souvlaki`.
//! Key presses become Soloist commands; `sync` pushes now-playing info to Windows.

use crate::soloist::{Cmd, Status};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::{ffi::c_void, sync::mpsc, time::Duration};

pub struct Media {
    controls: MediaControls,
    last_track: Option<String>,
    last_state: String,
}

impl Media {
    pub fn new(hwnd: Option<*mut c_void>, tx: mpsc::Sender<Cmd>, ctx: eframe::egui::Context) -> Option<Self> {
        let mut controls = MediaControls::new(PlatformConfig {
            dbus_name: "tonegem",
            display_name: "Tonegem",
            hwnd,
        })
        .map_err(|e| log::warn!("media controls unavailable: {e:?}"))
        .ok()?;
        controls
            .attach(move |event| {
                let cmd = match event {
                    MediaControlEvent::Play => Cmd::Play(None),
                    MediaControlEvent::Pause | MediaControlEvent::Stop => Cmd::Pause,
                    // Windows normally sends Play/Pause itself; Soloist has no toggle command.
                    MediaControlEvent::Toggle => Cmd::Play(None),
                    MediaControlEvent::Next | MediaControlEvent::Seek(SeekDirection::Forward) => Cmd::Next,
                    MediaControlEvent::Previous | MediaControlEvent::Seek(SeekDirection::Backward) => Cmd::Prev,
                    MediaControlEvent::SetPosition(MediaPosition(p)) => Cmd::SeekMs(p.as_millis() as u64),
                    _ => return,
                };
                let _ = tx.send(cmd);
                ctx.request_repaint();
            })
            .map_err(|e| log::warn!("media controls attach failed: {e:?}"))
            .ok()?;
        Some(Self { controls, last_track: None, last_state: String::new() })
    }

    /// Call every frame; only talks to Windows when something changed.
    pub fn sync(&mut self, status: &Status) {
        let uri = status.track.as_ref().map(|t| t.uri.clone());
        if uri != self.last_track {
            self.last_track = uri;
            if let Some(t) = &status.track {
                let _ = self.controls.set_metadata(MediaMetadata {
                    title: Some(&t.name),
                    artist: Some(&t.artists),
                    album: None,
                    cover_url: t.cover.as_deref(),
                    duration: Some(Duration::from_millis(t.duration_ms)),
                });
            }
        }
        if status.state != self.last_state {
            self.last_state = status.state.clone();
            let _ = self.controls.set_playback(match status.state.as_str() {
                "playing" | "buffering" => MediaPlayback::Playing { progress: None },
                "paused" => MediaPlayback::Paused { progress: None },
                _ => MediaPlayback::Stopped,
            });
        }
    }
}
