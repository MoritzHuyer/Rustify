//! Das Fenster "Song details": alles Wissenswerte zu einem Titel.

use std::sync::Arc;

use eframe::egui::{self, Color32, Sense, Ui, Vec2, vec2};

use crate::{
    catalog::with_commas,
    covers::Covers,
    model::{Route, SongDetails, Track},
    ui::{Action, accent, format_time, strong, weak},
};

pub struct Details {
    pub track: Arc<Track>,
    /// `None`: wird noch geladen
    pub result: Option<Result<Box<SongDetails>, String>>,
}

impl Details {
    pub fn new(track: Arc<Track>) -> Self {
        Self {
            track,
            result: None,
        }
    }

    /// Liefert `false`, wenn das Fenster zu soll.
    pub fn show(
        &self,
        ctx: &egui::Context,
        covers: &mut Covers,
        actions: &mut Vec<Action>,
    ) -> bool {
        let track = &self.track;
        let mut open = true;
        let modal = egui::Modal::new("songinfo".into()).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().button_padding = vec2(12.0, 6.0);
            ui.horizontal(|ui| {
                let (cover, _) = ui.allocate_exact_size(Vec2::splat(112.0), Sense::hover());
                covers.paint(ui, cover, track.cover.as_deref(), false);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.add_space(14.0);
                    ui.label(strong(&track.name, 21.0));
                    let names: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
                    ui.label(weak(names.join(", "), 14.0));
                });
            });
            ui.add_space(14.0);
            egui::Grid::new("songinfo-liste")
                .num_columns(2)
                .min_col_width(104.0)
                .spacing(vec2(14.0, 9.0))
                .show(ui, |ui| self.facts(ui));
            match &self.result {
                None => {
                    ui.add_space(8.0);
                    ui.spinner();
                }
                Some(Err(message)) => {
                    ui.add_space(8.0);
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
                Some(Ok(details)) if !details.copyright.is_empty() => {
                    ui.add_space(10.0);
                    ui.label(weak(&details.copyright, 11.5));
                }
                _ => {}
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Close").clicked() {
                    open = false;
                }
                if ui.button("Go to album").clicked() {
                    actions.push(Action::Go(Route::Album(track.album.id.clone())));
                    open = false;
                }
            });
        });
        open && !modal.should_close()
    }

    fn facts(&self, ui: &mut Ui) {
        let track = &self.track;
        fact(ui, "Album", &track.album.name);
        fact(ui, "Length", &format_time(track.duration_ms));
        let Some(Ok(details)) = &self.result else {
            return;
        };
        let place = format!("{} · {}", details.kind, place(details));
        fact(ui, "Part of", &place);
        fact(ui, "Released", &details.released);
        if !details.label.is_empty() {
            fact(ui, "Label", &details.label);
        }
        if let Some(streams) = details.streams {
            fact(ui, "Streams", &with_commas(streams));
        }
        ui.label(weak("Popularity", 13.5));
        ui.horizontal(|ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(120.0, 16.0), Sense::hover());
            let line = bar.shrink2(vec2(0.0, 6.0));
            ui.painter().rect_filled(line, 2.0, Color32::from_gray(75));
            let mut full = line;
            full.set_width(line.width() * details.popularity as f32 / 100.0);
            ui.painter().rect_filled(full, 2.0, accent());
            ui.label(strong(format!("{} of 100", details.popularity), 13.5));
        });
        ui.end_row();
        if details.explicit {
            fact(ui, "Lyrics", "Explicit");
        }
        fact(ui, "In Rustify", &played(details));
    }
}

fn fact(ui: &mut Ui, name: &str, value: &str) {
    ui.label(weak(name, 13.5));
    ui.add(egui::Label::new(strong(value, 13.5)).wrap());
    ui.end_row();
}

fn place(details: &SongDetails) -> String {
    if details.total > 1 {
        format!("song {} of {}", details.number, details.total)
    } else {
        "1 song".into()
    }
}

fn played(details: &SongDetails) -> String {
    match details.plays {
        0 => "Not played yet".into(),
        1 => format!("Played once, on {}", details.last_played),
        count => format!("Played {count} times, last on {}", details.last_played),
    }
}
