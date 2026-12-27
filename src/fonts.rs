//! Lädt Windows-Schriften für z. B. koreanische oder japanische Namen nach.
//! Das passiert erst, wenn sie gebraucht werden, denn sie kosten viel Speicher.

use std::{path::Path, sync::Arc};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

type Fallback = (&'static str, &'static str, fn(u32) -> bool);

/// Name, Datei und welche Zeichen sie abdeckt
const FALLBACKS: [Fallback; 5] = [
    (
        "koreanisch",
        "malgun.ttf",
        |c| matches!(c, 0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF),
    ),
    ("japanisch", "YuGothM.ttc", |c| matches!(c, 0x3040..=0x30FF)),
    (
        "chinesisch",
        "msyh.ttc",
        |c| matches!(c, 0x3400..=0x9FFF | 0xFF00..=0xFFEF),
    ),
    // Alles andere außerhalb der lateinischen Schrift, z. B. Arabisch oder Hebräisch
    (
        "sonstige",
        "segoeui.ttf",
        |c| matches!(c, 0x0300..=0x10FF | 0x1E00..=0x1FFF),
    ),
    // Zierzeichen, aber nur solche, die der eingebauten Schrift fehlen (siehe unten)
    ("symbole", "seguisym.ttf", |_| false),
];

#[derive(Default)]
pub struct Fonts {
    loaded: [bool; FALLBACKS.len()],
    /// Bleiben bis zum Ende geladen, damit jede Datei nur einmal im Speicher liegt
    files: [Option<&'static [u8]>; FALLBACKS.len()],
}

impl Fonts {
    /// Stellt sicher, dass alle Zeichen dieser Texte angezeigt werden können.
    pub fn cover<'a>(&mut self, ctx: &egui::Context, texts: impl Iterator<Item = &'a str>) {
        let mut changed = false;
        let mut strange = Vec::new();
        for c in texts
            .flat_map(str::chars)
            .filter(|c| u32::from(*c) >= 0x300)
        {
            if FALLBACKS.iter().all(|(_, _, covers)| !covers(c.into())) && !is_invisible(c) {
                strange.push(c);
            }
            for (index, (_, _, covers)) in FALLBACKS.iter().enumerate() {
                if !self.loaded[index] && covers(c.into()) {
                    self.loaded[index] = true;
                    changed = true;
                }
            }
        }
        let symbols = FALLBACKS.len() - 1;
        if !self.loaded[symbols] && !strange.is_empty() {
            let font = egui::FontId::proportional(14.0);
            if ctx.fonts(|fonts| strange.iter().any(|c| !fonts.has_glyph(&font, *c))) {
                self.loaded[symbols] = true;
                changed = true;
            }
        }
        if changed {
            ctx.set_fonts(self.definitions());
        }
    }

    fn definitions(&mut self) -> FontDefinitions {
        let mut fonts = FontDefinitions::default();
        let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        for (index, (name, file, _)) in FALLBACKS.iter().enumerate() {
            if !self.loaded[index] {
                continue;
            }
            // Fehlt die Schrift, erscheinen eben Kästchen statt der Zeichen.
            if self.files[index].is_none() {
                let bytes = std::fs::read(Path::new(&windows).join("Fonts").join(file));
                self.files[index] = bytes.ok().map(|bytes| &*bytes.leak());
            }
            if let Some(bytes) = self.files[index] {
                fonts
                    .font_data
                    .insert(name.to_string(), Arc::new(FontData::from_static(bytes)));
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .push(name.to_string());
            }
        }
        fonts
    }
}

/// Unsichtbare Steuerzeichen (z. B. für Emoji-Farben), die sonst als Kästchen erscheinen.
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{200B}'..='\u{200F}' | '\u{1F3FB}'..='\u{1F3FF}')
}
