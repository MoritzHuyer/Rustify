//! Kleine Fenster für eigene Listen: Name eingeben und Löschen bestätigen.

use eframe::egui::{self, Key};

use crate::ui::{strong, weak};

pub enum Dialog {
    /// Neue Liste, gleich mit diesen Titeln
    Create {
        name: String,
        tracks: Vec<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
        name: String,
    },
    ClearHistory,
}

pub enum Answer {
    Open,
    Cancelled,
    Confirmed,
}

impl Dialog {
    pub fn show(&mut self, ctx: &egui::Context) -> Answer {
        let mut answer = Answer::Open;
        let modal = egui::Modal::new("liste".into()).show(ctx, |ui| {
            ui.set_width(330.0);
            ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0);
            let (title, button) = match self {
                Self::Create { .. } => ("New local playlist", "Create"),
                Self::Rename { .. } => ("Rename playlist", "Save"),
                Self::Delete { .. } => ("Delete playlist?", "Delete"),
                Self::ClearHistory => ("Delete listening history?", "Delete"),
            };
            ui.label(strong(title, 19.0));
            ui.add_space(6.0);
            let ready = match self {
                Self::Create { name, .. } | Self::Rename { name, .. } => {
                    let field = ui.add(
                        egui::TextEdit::singleline(name)
                            .hint_text("Playlist name")
                            .char_limit(80)
                            .margin(egui::vec2(10.0, 7.0))
                            .desired_width(f32::INFINITY),
                    );
                    let ready = !name.trim().is_empty();
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
                        answer = Answer::Confirmed;
                    } else if !field.has_focus() {
                        field.request_focus();
                    }
                    ready
                }
                Self::ClearHistory => {
                    ui.label("This clears your recap and can't be undone.");
                    true
                }
                Self::Delete { name, .. } => {
                    ui.label(format!(
                        "“{name}” will be removed from Rustify. This can't be undone."
                    ));
                    true
                }
            };
            if matches!(self, Self::Create { .. }) {
                ui.add_space(4.0);
                ui.label(weak(
                    "Local playlists only exist in Rustify, not in Spotify.",
                    12.5,
                ));
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(ready, egui::Button::new(button)).clicked() {
                    answer = Answer::Confirmed;
                }
                if ui.button("Cancel").clicked() {
                    answer = Answer::Cancelled;
                }
            });
        });
        if modal.should_close() && matches!(answer, Answer::Open) {
            answer = Answer::Cancelled;
        }
        answer
    }
}
