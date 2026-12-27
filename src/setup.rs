//! Das Fenster "Ton einrichten": führt in zwei Schritten durch die Einrichtung von Soloist.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};

use crate::{
    icons::Icon,
    soloist::{DEVICE_NAME, KEY_PAGE, Request, Sound, Status},
};

/// Beim Start braucht Soloist kurz, um die gespeicherte Verbindung wiederherzustellen.
const PAIRING_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Setup {
    pub open: bool,
    pub sound: Sound,
    /// Ab wann das Fenster von selbst aufgeht
    open_at: Option<Instant>,
    change_key: bool,
    /// Das Eingefügte sah nicht wie ein Schlüssel aus
    wrong_key: bool,
}

impl Setup {
    pub fn update(&mut self, sound: Sound) {
        // Fertig gekoppelt: Fenster von selbst schließen.
        if sound.status == Status::Ready && self.sound.status == Status::NeedsPairing {
            self.open = false;
        }
        // Es fehlt etwas, das nur der Nutzer erledigen kann: Fenster von selbst öffnen.
        if sound.status != self.sound.status || !sound.has_key {
            self.open_at = match sound.status {
                Status::Stopped | Status::Failed(_) => Some(Instant::now()),
                Status::NeedsPairing => Some(Instant::now() + PAIRING_GRACE),
                _ => None,
            };
        }
        self.sound = sound;
    }

    /// Zeichnet das Fenster und liefert, was der Nutzer angeklickt hat.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Request> {
        if let Some(open_at) = self.open_at {
            match open_at.checked_duration_since(Instant::now()) {
                Some(wait) if !wait.is_zero() => ctx.request_repaint_after(wait),
                _ => {
                    self.open = true;
                    self.open_at = None;
                }
            }
        }
        if !self.open {
            return None;
        }
        let mut request = None;
        let modal = egui::Modal::new("ton".into()).show(ctx, |ui| {
            ui.set_width(500.0);
            ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0);
            ui.add_space(4.0);
            ui.label(RichText::new("Set up sound").size(24.0).strong());
            ui.add_space(4.0);
            ui.label(
                "Rustify plays music through Spotify Soloist, Spotify's own official player. You only do this once.",
            );

            step(
                ui,
                1,
                "Paste your key",
                self.sound.has_key && self.sound.installed,
            );
            request = self.key_step(ui).or_else(|| self.download_step(ui));
            step(
                ui,
                2,
                "Pick Rustify in Spotify",
                self.sound.status == Status::Ready,
            );
            request = request.take().or(self.pairing_step(ui));

            ui.add_space(14.0);
            ui.separator();
            ui.add_space(4.0);
            let ready = self.sound.status == Status::Ready;
            if ui.button(if ready { "Done" } else { "Later" }).clicked() {
                ui.close();
            }
        });
        if modal.should_close() {
            self.open = false;
        }
        request
    }

    fn key_step(&mut self, ui: &mut egui::Ui) -> Option<Request> {
        if self.sound.has_key && !self.change_key {
            if ui.button("Change key").clicked() {
                self.change_key = true;
            }
            return None;
        }
        ui.label(
            "Create a Soloist API key on the Spotify page and copy it. Then come back here and click “Paste”.",
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Open Spotify page").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(KEY_PAGE));
            }
            if ui.button("Paste").clicked() {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
        });
        if !self.sound.installed {
            ui.weak("Rustify then downloads Soloist from Spotify (about 10 MB).");
        }
        if self.wrong_key {
            let color = ui.visuals().error_fg_color;
            ui.colored_label(color, "That doesn't look like a key. Copy it again.");
        }

        // Kommt vom Knopf oder von Strg+V.
        let pasted = ui.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Paste(text) => Some(text.trim().to_string()),
                _ => None,
            })
        })?;
        self.wrong_key = !looks_like_key(&pasted);
        if self.wrong_key {
            return None;
        }
        self.change_key = false;
        Some(Request::SetKey(pasted))
    }

    fn download_step(&self, ui: &mut egui::Ui) -> Option<Request> {
        if self.sound.status == Status::Downloading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Downloading Soloist …");
            });
            return None;
        }
        if self.sound.installed || !self.sound.has_key {
            return None;
        }
        ui.button("Download Soloist")
            .clicked()
            .then_some(Request::Download)
    }

    fn pairing_step(&self, ui: &mut egui::Ui) -> Option<Request> {
        match &self.sound.status {
            Status::Starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Starting Soloist …");
                });
            }
            Status::NeedsPairing => {
                ui.label(format!(
                    "In the Spotify app, click the device icon at the bottom and pick “{DEVICE_NAME}”. This works on your PC, or on a phone on the same Wi-Fi."
                ));
                ui.weak("If Windows asks about the firewall, click “Allow”.");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Open Spotify app").clicked() {
                        // Windows kennt "spotify:" und startet damit die installierte App.
                        let _ = std::process::Command::new("explorer")
                            .arg("spotify:")
                            .spawn();
                    }
                    ui.spinner();
                    ui.label("Waiting for the connection …");
                });
            }
            Status::Failed(message) => {
                ui.colored_label(ui.visuals().error_fg_color, message);
                return ui
                    .horizontal(|ui| {
                        let retry = ui.button("Try again").clicked();
                        let reload = ui.button("Download Soloist again").clicked();
                        if retry {
                            Some(Request::Restart)
                        } else {
                            reload.then_some(Request::Download)
                        }
                    })
                    .inner;
            }
            Status::Ready => {
                ui.label("Connected. You're ready to play music.");
            }
            Status::Stopped | Status::Downloading => {
                ui.weak("Comes after step 1.");
            }
        }
        None
    }
}

/// Grobe Prüfung, damit nicht versehentlich etwas anderes aus der Zwischenablage landet.
fn looks_like_key(text: &str) -> bool {
    (8..=4096).contains(&text.len())
        && !text.starts_with('-')
        && !text.starts_with("http")
        && !text.contains(char::is_whitespace)
}

fn step(ui: &mut egui::Ui, number: u32, title: &str, done: bool) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        let color = if done {
            crate::ui::accent()
        } else {
            Color32::from_gray(225)
        };
        if done {
            ui.add(Icon::Check.image(ui.ctx(), 17.0, color));
        } else {
            ui.label(RichText::new(format!("{number}.")).size(17.0).color(color));
        }
        ui.label(RichText::new(title).size(17.0).color(color));
    });
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_things_that_are_no_key() {
        assert!(looks_like_key("abcDEF123456_-."));
        for wrong in [
            "",
            "kurz",
            "https://developer.spotify.com",
            "zwei wörter hier",
            "--version",
        ] {
            assert!(!looks_like_key(wrong), "{wrong}");
        }
    }
}
