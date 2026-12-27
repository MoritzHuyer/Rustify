//! Lädt Cover erst, wenn sie sichtbar werden, und räumt alte wieder auf.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, CornerRadius, Rect};
use tokio::sync::mpsc::UnboundedSender;

use crate::{brand, icons::Icon, worker::Command};

/// So viele Bilder bleiben höchstens im Speicher.
const MAX_IMAGES: usize = 200;
/// Danach wird ein Bild, das nicht geladen werden konnte, noch einmal versucht.
const RETRY: Duration = Duration::from_secs(30);

struct Entry {
    texture: Option<egui::TextureHandle>,
    last_used: u64,
    failed: Option<Instant>,
    /// Seit wann das Bild da ist, damit es weich erscheint
    shown: Instant,
    tint: Color32,
    large: bool,
}

pub struct Covers {
    entries: HashMap<String, Entry>,
    commands: UnboundedSender<Command>,
    frame: u64,
}

impl Covers {
    pub fn new(commands: UnboundedSender<Command>) -> Self {
        Self {
            entries: HashMap::new(),
            commands,
            frame: 0,
        }
    }

    /// Einmal pro gezeichnetem Bild aufrufen.
    pub fn next_frame(&mut self) {
        self.frame += 1;
        if self.entries.len() > MAX_IMAGES {
            let mut ages: Vec<u64> = self.entries.values().map(|e| e.last_used).collect();
            ages.sort_unstable();
            let limit = ages[ages.len() - MAX_IMAGES * 3 / 4];
            self.entries.retain(|_, e| e.last_used >= limit);
        }
    }

    pub fn loaded(&mut self, ctx: &egui::Context, url: String, image: Option<egui::ColorImage>) {
        if let Some(entry) = self.entries.get_mut(&url) {
            // Mit Zwischenstufen (Mipmaps) bleiben auch kleine Cover sauber.
            let options =
                egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
            entry.failed = image.is_none().then(Instant::now);
            entry.shown = Instant::now();
            if let Some(image) = &image {
                entry.tint = brand::tint(image);
            }
            entry.texture = image.map(|image| ctx.load_texture(url, image, options));
        }
    }

    /// Die Farbe des Covers. `None`: noch nicht geladen.
    pub fn tint(&self, url: Option<&str>) -> Option<Color32> {
        let entry = self.entries.get(url?)?;
        entry.texture.as_ref().map(|_| entry.tint)
    }

    pub fn paint(&mut self, ui: &egui::Ui, rect: Rect, url: Option<&str>, round: bool) {
        self.paint_sized(ui, rect, url, round, false);
    }

    /// `large`: in doppelter Auflösung laden
    pub fn paint_sized(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        url: Option<&str>,
        round: bool,
        large: bool,
    ) {
        const FADE: f32 = 0.22;
        let radius = if round { (rect.width() / 2.0) as u8 } else { 4 };
        let radius = CornerRadius::same(radius);
        if let Some(url) = url {
            if let Some(entry) = self.entries.get_mut(url) {
                entry.last_used = self.frame;
                if let Some(texture) = &entry.texture {
                    let age = entry.shown.elapsed().as_secs_f32() / FADE;
                    let alpha = if brand::motion() { age.min(1.0) } else { 1.0 };
                    if alpha < 1.0 {
                        ui.painter()
                            .rect_filled(rect, radius, Color32::from_gray(48));
                        ui.ctx().request_repaint();
                    }
                    egui::Image::from_texture((texture.id(), rect.size()))
                        .corner_radius(radius)
                        .tint(Color32::WHITE.gamma_multiply(alpha))
                        .paint_at(ui, rect);
                    return;
                }
                if entry.failed.take_if(|at| at.elapsed() > RETRY).is_some() {
                    let _ = self
                        .commands
                        .send(Command::NeedImage(url.into(), entry.large));
                }
            } else {
                self.entries.insert(
                    url.into(),
                    Entry {
                        texture: None,
                        last_used: self.frame,
                        failed: None,
                        shown: Instant::now(),
                        tint: Color32::from_gray(48),
                        large,
                    },
                );
                let _ = self.commands.send(Command::NeedImage(url.into(), large));
            }
        }
        ui.painter()
            .rect_filled(rect, radius, Color32::from_gray(48));
        let size = rect.height() * 0.46;
        Icon::Levels.paint(ui.painter(), rect.center(), size, Color32::from_gray(88));
    }
}
