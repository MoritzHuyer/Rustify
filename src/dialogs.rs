//! Kleine Fenster für Listen: Name und Regeln eingeben, Löschen und Aufräumen bestätigen.

use eframe::egui::{self, Key};

use crate::{
    history,
    model::{Route, plural_titles},
    smart::{self, Order, Rule, Source, When, label},
    ui::{strong, weak},
};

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
    /// Schlaue Liste ändern oder ohne `id` neu anlegen
    Smart {
        id: Option<String>,
        name: String,
        rule: Rule,
    },
    /// Diese Plätze aus Lieblingssongs oder einer eigenen Liste entfernen
    CleanUp {
        of: Route,
        name: String,
        indexes: Vec<usize>,
    },
    ClearHistory,
    /// Erklärt, wie man an den alten Verlauf kommt
    ImportHistory,
}

/// Hier bekommt man seine Daten von Spotify.
const PRIVACY_PAGE: &str = "https://www.spotify.com/account/privacy/";

pub enum Answer {
    Open,
    Cancelled,
    Confirmed,
}

/// Hier landet, was der Aufräumer aus den Lieblingssongs entfernt.
pub const REMOVED: &str = "Removed from Liked Songs";

fn name_field(ui: &mut egui::Ui, name: &mut String) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(name)
            .hint_text("Playlist name")
            .char_limit(80)
            .margin(egui::vec2(10.0, 7.0))
            .desired_width(f32::INFINITY),
    )
}

/// Die Regel einer schlauen Liste, eine Zeile pro Bedingung
fn choose_rule(ui: &mut egui::Ui, rule: &mut Rule) {
    fn line<T: Copy + PartialEq>(
        ui: &mut egui::Ui,
        name: &str,
        enabled: bool,
        value: &mut T,
        all: &[(T, &'static str)],
    ) {
        let middle = egui::Layout::left_to_right(egui::Align::Center);
        let size = egui::vec2(130.0, 28.0);
        ui.allocate_ui_with_layout(size, middle, |ui| ui.label(name));
        ui.add_enabled_ui(enabled, |ui| {
            egui::ComboBox::from_id_salt(name)
                .selected_text(label(all, *value))
                .width(230.0)
                .show_ui(ui, |ui| {
                    for (other, label) in all {
                        ui.selectable_value(value, *other, *label);
                    }
                });
        });
        ui.end_row();
    }
    let grid = egui::Grid::new("regel").num_columns(2).min_col_width(130.0);
    grid.spacing(egui::vec2(12.0, 8.0)).show(ui, |ui| {
        line(ui, "Songs from", true, &mut rule.source, &Source::ALL);
        line(ui, "Last played", true, &mut rule.when, &When::ALL);
        let can_count = rule.when != When::Never;
        line(
            ui,
            "Times played",
            can_count,
            &mut rule.plays,
            &smart::PLAYS,
        );
        line(ui, "Order", true, &mut rule.order, &Order::ALL);
        line(ui, "Length", true, &mut rule.limit, &smart::LIMITS);
    });
}

impl Dialog {
    pub fn show(&mut self, ctx: &egui::Context) -> Answer {
        let mut answer = Answer::Open;
        let modal = egui::Modal::new("liste".into()).show(ctx, |ui| {
            ui.set_width(if matches!(self, Self::Smart { .. }) {
                400.0
            } else {
                330.0
            });
            ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0);
            let (title, button) = match self {
                Self::Create { .. } => ("New local playlist", "Create"),
                Self::Rename { .. } => ("Rename playlist", "Save"),
                Self::Delete { .. } => ("Delete playlist?", "Delete"),
                Self::Smart { id: None, .. } => ("New smart playlist", "Create"),
                Self::Smart { .. } => ("Edit smart playlist", "Save"),
                Self::CleanUp { .. } => ("Remove these songs?", "Remove"),
                Self::ClearHistory => ("Delete listening history?", "Delete"),
                Self::ImportHistory => ("Import your Spotify history", "Choose file"),
            };
            ui.label(strong(title, 19.0));
            ui.add_space(6.0);
            let ready = match self {
                Self::Create { name, .. } | Self::Rename { name, .. } => {
                    let field = name_field(ui, name);
                    let ready = !name.trim().is_empty();
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && ready {
                        answer = Answer::Confirmed;
                    } else if !field.has_focus() {
                        field.request_focus();
                    }
                    ready
                }
                Self::Smart { id, name, rule } => {
                    if id.is_none() {
                        ui.label(weak(
                            "Fills itself, always up to date. Start with an idea:",
                            12.5,
                        ));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().button_padding = egui::vec2(9.0, 4.0);
                            for (idea, its_rule) in smart::IDEAS {
                                let chosen = *rule == its_rule && name == idea;
                                let button = egui::Button::new(idea).selected(chosen);
                                if ui.add(button).clicked() {
                                    (*name, *rule) = (idea.into(), its_rule);
                                }
                            }
                        });
                        ui.add_space(4.0);
                    }
                    let field = name_field(ui, name);
                    ui.add_space(6.0);
                    choose_rule(ui, rule);
                    if !history::has_import() {
                        ui.add_space(4.0);
                        ui.label(weak(
                            "Rustify only knows what you played here. Import your Spotify \
                             history in the recap to include older plays.",
                            12.5,
                        ));
                    }
                    let ready = !name.trim().is_empty();
                    if ready && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        answer = Answer::Confirmed;
                    }
                    ready
                }
                Self::CleanUp { of, name, indexes } => {
                    let count = plural_titles(indexes.len());
                    ui.label(if *of == Route::Liked {
                        format!(
                            "{count} will be removed from Liked Songs, also in your Spotify \
                             account.\n\nRustify keeps them in the local playlist \
                             “{REMOVED}”, so you can get them back."
                        )
                    } else {
                        format!(
                            "{count} will be removed from “{name}”. Only this playlist changes."
                        )
                    });
                    true
                }
                Self::ClearHistory => {
                    ui.label("This clears your recap and can't be undone.");
                    true
                }
                Self::ImportHistory => {
                    ui.label(
                        "Add everything you played before Rustify to your recap.\n\n\
                         1. Ask Spotify for your “Extended streaming history”. \
                         It can take up to 30 days.\n\
                         2. Spotify emails you a ZIP file. Choose it here or drop it \
                         into this window.",
                    );
                    ui.add_space(6.0);
                    if ui.button("Open Spotify's privacy page").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(PRIVACY_PAGE));
                    }
                    ui.add_space(4.0);
                    ui.label(weak("The file is only read on this PC.", 12.5));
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
