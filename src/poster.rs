//! Der Rückblick als Bild zum Teilen, im Hochformat für Storys. Es entsteht auf diesem PC und
//! wird nirgendwohin geschickt.

use std::{collections::HashMap, path::PathBuf};

use eframe::{
    egui::{
        self, Align2, Color32, ColorImage, FontId, Pos2, Rect, TextureHandle, Vec2,
        epaint::{RectShape, text::LayoutJob},
        pos2, vec2,
    },
    epaint::text::TextWrapping,
};

use crate::{
    brand, history,
    icons::Icon,
    model::{Page, Period, Route, Track},
    raster::Canvas,
    settings,
    ui::{TEXT, WEAK, accent},
};

/// 1080 x 1920 Bildpunkte, gerechnet wird in einem Drittel davon.
const SIZE: Vec2 = vec2(360.0, 640.0);
const SCALE: f32 = 3.0;
const EDGE: f32 = 28.0;
const COVER: f32 = 42.0;
const PORTRAIT: f32 = 74.0;
pub const SONGS: usize = 5;
const ARTISTS: usize = 3;

/// Eine Zeile oder ein Künstler mit Bild
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub name: String,
    pub second: String,
    pub image: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Poster {
    /// Zum Beispiel "My last 4 weeks"
    pub title: String,
    pub time: String,
    pub numbers: String,
    pub songs: Vec<Entry>,
    pub artists: Vec<Entry>,
}

impl Poster {
    /// `None`: Die Seite ist kein Rückblick oder noch leer.
    pub fn new(page: &Page, tracks: &HashMap<String, std::sync::Arc<Track>>) -> Option<Self> {
        let (Route::Stats(period), Some(recap)) = (&page.route, &page.recap) else {
            return None;
        };
        let fact = |label: &str| {
            let fact = recap.facts.iter().find(|fact| fact.label == label);
            fact.map_or(String::new(), |fact| fact.value.clone())
        };
        // Im Rückblick steht mehr dabei, z. B. "12 plays · 40 min". Hier reicht der Anfang.
        let short = |text: &str| text.split(" · ").next().unwrap_or_default().to_string();
        let songs = page.tracks.iter().filter_map(|id| {
            let track = tracks.get(id)?;
            let artists: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
            Some(Entry {
                name: track.name.clone(),
                second: artists.join(", "),
                image: track.cover.clone(),
            })
        });
        let artists = page.before.iter().flat_map(|section| &section.cards);
        let artists = artists.map(|card| Entry {
            // Auf der Seite steht der Platz davor: "1. Name"
            name: card
                .title
                .split_once(". ")
                .map_or(&*card.title, |(_, name)| name)
                .into(),
            second: short(&card.subtitle),
            image: card.image.clone(),
        });
        Some(Self {
            title: match period {
                Period::Week => "My last 7 days",
                Period::Month => "My last 4 weeks",
                Period::Year => "My last 12 months",
                Period::All => "My all-time music",
            }
            .into(),
            time: fact("Time"),
            numbers: format!("{} plays  ·  {} songs", fact("Plays"), fact("Songs")),
            songs: songs.take(SONGS).collect(),
            artists: artists.take(ARTISTS).collect(),
        })
    }

    /// Diese Bilder werden gebraucht.
    pub fn images(&self) -> impl Iterator<Item = &String> {
        let entries = self.songs.iter().chain(&self.artists);
        entries.filter_map(|entry| entry.image.as_ref())
    }

    /// `images`: was sich laden ließ. Fehlt eins, bleibt dort eine graue Fläche.
    pub fn paint(&self, images: &HashMap<String, ColorImage>) -> ColorImage {
        let mut canvas = Canvas::new();
        let load = |entries: &[Entry], side: f32| -> Vec<Option<TextureHandle>> {
            let load = |entry: &Entry| {
                let image = images.get(entry.image.as_ref()?)?;
                Some(canvas.load("bild", &middle(image), side, SCALE))
            };
            entries.iter().map(load).collect()
        };
        let songs = load(&self.songs, COVER);
        let artists = load(&self.artists, PORTRAIT);
        let first = self.songs.first().and_then(|song| song.image.as_ref());
        let tint = first.and_then(|url| images.get(url)).map(brand::tint);
        let tint = tint.unwrap_or(Color32::from_gray(60));
        let texts: Vec<&str> = self
            .songs
            .iter()
            .chain(&self.artists)
            .flat_map(|entry| [&*entry.name, &*entry.second])
            .collect();
        canvas.paint(SIZE, SCALE, &texts, |ctx| {
            let frame = egui::Frame::NONE.fill(Color32::from_gray(24));
            egui::CentralPanel::default()
                .frame(frame)
                .show(ctx, |ui| self.draw(ui, tint, &songs, &artists));
        })
    }

    fn draw(
        &self,
        ui: &egui::Ui,
        tint: Color32,
        songs: &[Option<TextureHandle>],
        artists: &[Option<TextureHandle>],
    ) {
        let painter = ui.painter();
        let area = Rect::from_min_size(pos2(0.0, 0.0), SIZE);
        let glow = Rect::from_x_y_ranges(area.x_range(), 0.0..=360.0);
        brand::glow(painter, glow, tint);
        let (left, right) = (EDGE, SIZE.x - EDGE);

        // Ganz oben und unten legen Storys ihre eigenen Knöpfe darüber, dort steht nichts.
        text(
            painter,
            pos2(left, 66.0),
            right - left,
            &self.title,
            17.0,
            TEXT,
        );
        text(
            painter,
            pos2(left, 86.0),
            right - left,
            &self.time,
            46.0,
            TEXT,
        );
        let light = Color32::from_white_alpha(185);
        text(
            painter,
            pos2(left, 142.0),
            right - left,
            &self.numbers,
            14.5,
            light,
        );

        let mut top = 184.0;
        heading(painter, pos2(left, top), "Top songs");
        top += 26.0;
        for (index, (song, cover)) in self.songs.iter().zip(songs).enumerate() {
            let middle = top + COVER / 2.0;
            let number = (index + 1).to_string();
            let font = FontId::proportional(15.0);
            let place = pos2(left + 6.0, middle);
            painter.text(place, Align2::CENTER_CENTER, number, font, light);
            let rect = Rect::from_min_size(pos2(left + 24.0, top), Vec2::splat(COVER));
            picture(painter, rect, cover.as_ref(), 4.0);
            let x = rect.right() + 12.0;
            text(
                painter,
                pos2(x, top + 3.0),
                right - x,
                &song.name,
                15.5,
                TEXT,
            );
            text(
                painter,
                pos2(x, top + 23.0),
                right - x,
                &song.second,
                12.5,
                WEAK,
            );
            top += COVER + 7.0;
        }

        top += 9.0;
        heading(painter, pos2(left, top), "Top artists");
        top += 27.0;
        let step = (right - left) / ARTISTS as f32;
        for (index, (artist, image)) in self.artists.iter().zip(artists).enumerate() {
            let center = left + step * (index as f32 + 0.5);
            let rect = brand::square(pos2(center, top + PORTRAIT / 2.0), PORTRAIT);
            picture(painter, rect, image.as_ref(), PORTRAIT / 2.0);
            let width = step - 6.0;
            centered(
                painter,
                pos2(center, rect.bottom() + 5.0),
                width,
                &artist.name,
                13.5,
                TEXT,
            );
        }

        let y = SIZE.y - 28.0;
        let mark = brand::square(pos2(SIZE.x / 2.0 - 30.0, y), 20.0);
        brand::mark(ui, mark, accent());
        brand::wordmark(ui, pos2(mark.right() + 6.0, y), 21.0);
    }
}

/// Das Fenster mit dem fertigen Bild
pub struct Share {
    image: ColorImage,
    texture: TextureHandle,
}

pub enum Choice {
    Open,
    Closed,
    Save,
    Copy,
}

impl Share {
    pub fn new(ctx: &egui::Context, image: ColorImage) -> Self {
        let options = egui::TextureOptions::LINEAR;
        let options = options.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        let texture = ctx.load_texture("rueckblick-bild", image.clone(), options);
        Self { image, texture }
    }

    pub fn image(&self) -> &ColorImage {
        &self.image
    }

    pub fn show(&self, ctx: &egui::Context) -> Choice {
        let mut choice = Choice::Open;
        let frame = egui::Frame::popup(&ctx.style()).inner_margin(18.0);
        let window = egui::Modal::new("bild-teilen".into()).frame(frame);
        let modal = window.show(ctx, |ui| {
            let height = (ctx.screen_rect().height() - 150.0).clamp(240.0, 560.0);
            let size = vec2(height * SIZE.x / SIZE.y, height);
            ui.set_width(size.x.max(250.0));
            ui.spacing_mut().button_padding = vec2(12.0, 7.0);
            ui.vertical_centered(|ui| {
                ui.add(egui::Image::new((self.texture.id(), size)).corner_radius(6.0));
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save image").clicked() {
                    choice = Choice::Save;
                }
                if ui.button("Copy").clicked() {
                    choice = Choice::Copy;
                }
                if ui.button("Close").clicked() {
                    choice = Choice::Closed;
                }
            });
        });
        if modal.should_close() && matches!(choice, Choice::Open) {
            choice = Choice::Closed;
        }
        choice
    }
}

/// Als PNG im Ordner "Bilder"
pub fn save(image: &ColorImage) -> Result<PathBuf, String> {
    let folder = if settings::is_test() {
        Some(settings::data_dir())
    } else {
        dirs::picture_dir().or_else(dirs::download_dir)
    };
    let folder = folder.ok_or("Windows has no Pictures folder.")?;
    let name = format!("Rustify recap {}", history::format_day(history::now()));
    let mut path = folder.join(format!("{name}.png"));
    let mut number = 2;
    while path.exists() {
        path = folder.join(format!("{name} ({number}).png"));
        number += 1;
    }
    let [width, height] = image.size.map(|side| side as u32);
    let color = image::ExtendedColorType::Rgba8;
    image::save_buffer(&path, image.as_raw(), width, height, color)
        .map_err(|error| format!("Couldn't save the image: {error}"))?;
    Ok(path)
}

/// Schneidet das mittlere Quadrat aus, sonst würden manche Künstlerbilder verzerrt.
fn middle(image: &ColorImage) -> ColorImage {
    let [width, height] = image.size;
    let side = width.min(height);
    let (left, top) = ((width - side) / 2, (height - side) / 2);
    let rows = image.pixels.chunks(width.max(1)).skip(top).take(side);
    let pixels = rows.flat_map(|row| &row[left..left + side]).copied();
    ColorImage::new([side, side], pixels.collect())
}

fn heading(painter: &egui::Painter, at: Pos2, label: &str) {
    text(
        painter,
        at,
        SIZE.x,
        label,
        14.0,
        Color32::from_white_alpha(185),
    );
}

fn picture(painter: &egui::Painter, rect: Rect, image: Option<&TextureHandle>, radius: f32) {
    let Some(texture) = image else {
        painter.rect_filled(rect, radius, Color32::from_gray(48));
        let size = rect.width() * 0.45;
        Icon::Levels.paint(painter, rect.center(), size, Color32::from_gray(110));
        return;
    };
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let shape = RectShape::filled(rect, radius, Color32::WHITE);
    painter.add(shape.with_texture(texture.id(), whole));
}

fn layout(
    painter: &egui::Painter,
    width: f32,
    text: &str,
    size: f32,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text.into(), FontId::proportional(size), color);
    job.wrap = TextWrapping::truncate_at_width(width);
    painter.layout_job(job)
}

fn text(painter: &egui::Painter, at: Pos2, width: f32, text: &str, size: f32, color: Color32) {
    painter.galley(at, layout(painter, width, text, size, color), color);
}

fn centered(painter: &egui::Painter, at: Pos2, width: f32, text: &str, size: f32, color: Color32) {
    let galley = layout(painter, width, text, size, color);
    painter.galley(at - vec2(galley.size().x / 2.0, 0.0), galley, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Card, Fact, Named, Recap, Section};
    use std::sync::Arc;

    fn example() -> Poster {
        let mut page = Page::new(Route::Stats(Period::Month), "", "Your recap");
        let fact = |label: &str, value: &str| Fact {
            label: label.into(),
            value: value.into(),
            note: String::new(),
        };
        page.recap = Some(Recap {
            facts: vec![
                fact("Time", "52 hr 10 min"),
                fact("Plays", "1,204"),
                fact("Songs", "318"),
            ],
            ..Default::default()
        });
        let names = [
            "Mr. Sandman",
            "夜に駆ける",
            "A very long song name that doesn't fit at all",
        ];
        let track = |index: usize| Track {
            id: index.to_string(),
            name: names[index % 3].into(),
            artists: vec![Named {
                id: "a".into(),
                name: "Artist".into(),
            }],
            album: Named::default(),
            duration_ms: 1,
            cover_small: None,
            cover: Some(format!("bild{index}")),
            cover_large: None,
        };
        let tracks: HashMap<String, Arc<Track>> = (0..8)
            .map(|index| (index.to_string(), Arc::new(track(index))))
            .collect();
        page.tracks = Arc::new((0..8).map(|index| index.to_string()).collect());
        let card = |title: &str| Card {
            route: Route::Home,
            title: title.into(),
            subtitle: "12 plays · 40 min".into(),
            image: None,
            round: true,
        };
        page.before = vec![Section {
            title: "Top artists".into(),
            cards: vec![
                card("1. Mr. Big"),
                card("2. YOASOBI"),
                card("3. Three"),
                card("4. Four"),
            ],
            max_rows: 1,
        }];
        Poster::new(&page, &tracks).unwrap()
    }

    #[test]
    fn takes_the_best_from_the_recap() {
        let poster = example();
        assert_eq!((poster.songs.len(), poster.artists.len()), (5, 3));
        // Nur der Platz fällt weg, nicht der Punkt im Namen.
        assert_eq!(poster.artists[0].name, "Mr. Big");
        assert_eq!(poster.time, "52 hr 10 min");
        assert_eq!(poster.images().count(), 5);
        assert!(Poster::new(&Page::new(Route::Home, "", ""), &HashMap::new()).is_none());
    }

    #[test]
    fn cuts_out_the_middle() {
        let mut wide = ColorImage::filled([6, 2], Color32::RED);
        for index in [2, 3, 8, 9] {
            wide.pixels[index] = Color32::GREEN;
        }
        let cut = middle(&wide);
        assert_eq!(cut.size, [2, 2]);
        assert!(cut.pixels.iter().all(|pixel| *pixel == Color32::GREEN));
    }

    /// Speichert ein Beispiel zum Anschauen: `RUSTIFY_SHEET=<Bild.png>`
    #[test]
    #[ignore = "schreibt ein Bild"]
    fn poster_sheet() {
        let path = std::env::var("RUSTIFY_SHEET").unwrap();
        let color = ColorImage::filled([300, 300], Color32::from_rgb(200, 60, 40));
        let images = HashMap::from([
            ("bild0".to_string(), color.clone()),
            ("bild1".into(), color),
        ]);
        let image = example().paint(&images);
        assert_eq!(image.size, [1080, 1920]);
        let kind = image::ExtendedColorType::Rgba8;
        image::save_buffer(path, image.as_raw(), 1080, 1920, kind).unwrap();
    }
}
