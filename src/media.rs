//! Medientasten der Tastatur und die Medienanzeige von Windows (z. B. auf dem Sperrbildschirm).

use std::{sync::mpsc::Receiver, time::Duration};

use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::{model::PlayerState, worker::Command};

/// Läuft für sich, damit die Anzeige auch bei verstecktem Fenster stimmt.
pub fn spawn(window: isize, commands: UnboundedSender<Command>, players: Receiver<PlayerState>) {
    std::thread::spawn(move || {
        if let Some(mut media) = MediaKeys::new(window, commands) {
            for player in players {
                media.update(&player);
            }
        }
    });
}

struct MediaKeys {
    controls: MediaControls,
    /// Zuletzt angezeigter Titel
    track: Option<String>,
}

impl MediaKeys {
    /// Klappt es nicht, läuft Rustify einfach ohne Medientasten.
    fn new(window: isize, commands: UnboundedSender<Command>) -> Option<Self> {
        let mut controls = MediaControls::new(PlatformConfig {
            display_name: "Rustify",
            dbus_name: "rustify",
            hwnd: Some(window as *mut _),
        })
        .ok()?;
        controls
            .attach(move |event| {
                let command = match event {
                    MediaControlEvent::Play => Command::SetPaused(false),
                    MediaControlEvent::Pause | MediaControlEvent::Stop => Command::SetPaused(true),
                    MediaControlEvent::Toggle => Command::TogglePause,
                    MediaControlEvent::Next => Command::Next,
                    MediaControlEvent::Previous => Command::Previous,
                    MediaControlEvent::SetPosition(position) => {
                        Command::Seek(position.0.as_millis() as u32)
                    }
                    _ => return,
                };
                let _ = commands.send(command);
            })
            .ok()?;
        Some(Self {
            controls,
            track: None,
        })
    }

    fn update(&mut self, player: &PlayerState) {
        let id = player.track.as_ref().map(|track| track.id.clone());
        if self.track != id {
            if let Some(track) = &player.track {
                let artists: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
                let artists = artists.join(", ");
                let info = |cover_url| MediaMetadata {
                    title: Some(&track.name),
                    artist: Some(&artists),
                    album: Some(&track.album.name),
                    cover_url,
                    duration: Some(Duration::from_millis(track.duration_ms.into())),
                };
                // Lieber ohne Bild als gar nicht
                if self
                    .controls
                    .set_metadata(info(track.cover.as_deref()))
                    .is_err()
                {
                    let _ = self.controls.set_metadata(info(None));
                }
            }
            self.track = id;
        }
        let progress = Some(MediaPosition(Duration::from_millis(
            player.position_ms.into(),
        )));
        let _ = self
            .controls
            .set_playback(match (&player.track, player.paused) {
                (None, _) => MediaPlayback::Stopped,
                (Some(_), true) => MediaPlayback::Paused { progress },
                (Some(_), false) => MediaPlayback::Playing { progress },
            });
    }
}
