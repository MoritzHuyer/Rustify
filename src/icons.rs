//! Die eigenen Icons, gebaut wie das Logo: kräftige Balken mit schmalen Lücken.
//! Sie werden aus einfachen Formen berechnet, passend zur Größe, und sind darum immer scharf.

use eframe::egui::{
    self, Color32, ColorImage, Id, Pos2, Rect, TextureHandle, TextureOptions, Vec2, pos2, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Home,
    Compass,
    Person,
    Heart,
    /// Noch ohne Herz: nur der Umriss
    HeartEmpty,
    Chart,
    Play,
    Pause,
    Previous,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Mute,
    Quiet,
    Loud,
    Microphone,
    Queue,
    Moon,
    More,
    Full,
    Faders,
    Back,
    Forward,
    Close,
    Plus,
    Search,
    Warning,
    Check,
    Levels,
    Folder,
    /// Blitz: füllt sich von selbst
    Magic,
}

/// Alle Formen liegen auf einem Feld von 24 x 24.
const FIELD: f32 = 24.0;
/// Rundung der Balken, im selben Verhältnis wie im Logo
const ROUND: f32 = 0.7;

enum Shape {
    /// Links, oben, Breite, Höhe
    Bar([f32; 4]),
    /// Linienzug mit dieser Dicke
    Line(Vec<Pos2>, f32),
    /// Vieleck, um so viel nach außen abgerundet
    Area(Vec<Pos2>, f32),
    Disc(Pos2, f32),
}

struct Part {
    shape: Shape,
    /// Schneidet ein Loch, statt etwas zu zeichnen
    cut: bool,
}

fn points(list: &[[f32; 2]]) -> Vec<Pos2> {
    list.iter().map(|[x, y]| pos2(*x, *y)).collect()
}

fn bar(x: f32, y: f32, width: f32, height: f32) -> Part {
    add(Shape::Bar([x, y, width, height]))
}

fn line(list: &[[f32; 2]], width: f32) -> Part {
    add(Shape::Line(points(list), width))
}

fn area(list: &[[f32; 2]]) -> Part {
    add(Shape::Area(points(list), 0.9))
}

fn disc(x: f32, y: f32, radius: f32) -> Part {
    add(Shape::Disc(pos2(x, y), radius))
}

fn ring(x: f32, y: f32, radius: f32, width: f32) -> Part {
    let circle = (0..=40).map(|step| {
        let angle = step as f32 / 40.0 * std::f32::consts::TAU;
        pos2(x, y) + Vec2::angled(angle) * radius
    });
    add(Shape::Line(circle.collect(), width))
}

fn add(shape: Shape) -> Part {
    Part { shape, cut: false }
}

fn cut(part: Part) -> Part {
    Part { cut: true, ..part }
}

/// Fünf Balken nebeneinander, die zusammen ein Bild ergeben: jeweils oben und unten
fn columns(ends: [[f32; 2]; 5]) -> Vec<Part> {
    let column = |(index, [top, bottom]): (usize, [f32; 2])| {
        bar(2.3 + index as f32 * 4.1, top, 3.0, bottom - top)
    };
    ends.into_iter().enumerate().map(column).collect()
}

fn speaker() -> Vec<Part> {
    vec![
        bar(1.8, 8.4, 3.6, 7.2),
        area(&[[7.8, 9.2], [11.3, 5.2], [11.3, 18.8], [7.8, 14.8]]),
    ]
}

impl Icon {
    fn parts(self) -> Vec<Part> {
        match self {
            Self::Home => vec![
                area(&[[12.0, 3.4], [21.0, 10.6], [3.0, 10.6]]),
                bar(4.2, 13.2, 5.8, 8.2),
                bar(14.0, 13.2, 5.8, 8.2),
            ],
            // Lasche und Mappe, dazwischen dieselbe schmale Lücke wie überall
            Self::Folder => vec![bar(2.4, 4.0, 8.8, 3.2), bar(2.4, 8.4, 19.2, 11.6)],
            Self::Magic => vec![
                area(&[
                    [14.4, 2.6],
                    [4.8, 13.4],
                    [10.8, 13.4],
                    [9.4, 21.4],
                    [19.2, 10.4],
                    [13.0, 10.4],
                ]),
                cut(bar(0.0, 11.3, 24.0, 1.2)),
            ],
            // Ein Herz aus Balken: die ganze Form mit schmalen Lücken
            Self::Heart => vec![
                disc(7.2, 8.6, 5.4),
                disc(16.8, 8.6, 5.4),
                area(&[[3.9, 11.6], [12.0, 7.0], [20.1, 11.6], [12.0, 20.4]]),
                cut(bar(7.6, 0.0, 1.2, 24.0)),
                cut(bar(15.2, 0.0, 1.2, 24.0)),
            ],
            Self::HeartEmpty => vec![
                disc(7.2, 8.6, 5.4),
                disc(16.8, 8.6, 5.4),
                area(&[[3.9, 11.6], [12.0, 7.0], [20.1, 11.6], [12.0, 20.4]]),
                cut(disc(7.2, 8.6, 3.3)),
                cut(disc(16.8, 8.6, 3.3)),
                // Dieselbe Form, 2,1 schmaler
                cut(add(Shape::Area(
                    points(&[[3.9, 11.6], [12.0, 7.0], [20.1, 11.6], [12.0, 20.4]]),
                    -1.2,
                ))),
            ],
            Self::Levels => columns([
                [9.0, 15.0],
                [5.5, 18.5],
                [8.0, 16.0],
                [2.5, 21.5],
                [7.5, 16.5],
            ]),
            Self::Chart => vec![
                bar(2.6, 14.6, 3.7, 6.6),
                bar(7.7, 9.4, 3.7, 3.7),
                bar(7.7, 14.6, 3.7, 6.6),
                bar(12.8, 11.8, 3.7, 9.4),
                bar(17.9, 2.8, 3.7, 5.4),
                bar(17.9, 9.7, 3.7, 11.5),
            ],
            Self::Compass => vec![
                disc(12.0, 12.0, 9.8),
                cut(area(&[
                    [17.0, 7.0],
                    [13.9, 13.9],
                    [7.0, 17.0],
                    [10.1, 10.1],
                ])),
                disc(12.0, 12.0, 1.4),
            ],
            Self::Person => vec![
                disc(12.0, 7.2, 4.8),
                bar(3.4, 16.2, 4.8, 5.4),
                bar(9.6, 14.2, 4.8, 7.4),
                bar(15.8, 16.2, 4.8, 5.4),
            ],
            Self::Play => vec![area(&[[6.9, 4.2], [19.6, 12.0], [6.9, 19.8]])],
            Self::Pause => vec![bar(5.4, 3.6, 4.8, 16.8), bar(13.8, 3.6, 4.8, 16.8)],
            Self::Previous => vec![
                bar(3.4, 4.2, 3.2, 15.6),
                area(&[[19.6, 5.2], [19.6, 18.8], [9.4, 12.0]]),
            ],
            Self::Next => vec![
                bar(17.4, 4.2, 3.2, 15.6),
                area(&[[4.4, 5.2], [14.6, 12.0], [4.4, 18.8]]),
            ],
            Self::Shuffle => vec![
                line(&[[2.6, 7.0], [6.6, 7.0], [14.2, 17.0], [17.0, 17.0]], 2.3),
                line(&[[2.6, 17.0], [6.6, 17.0], [8.3, 14.8]], 2.3),
                line(&[[12.5, 9.2], [14.2, 7.0], [17.0, 7.0]], 2.3),
                area(&[[18.0, 4.2], [21.4, 7.0], [18.0, 9.8]]),
                area(&[[18.0, 14.2], [21.4, 17.0], [18.0, 19.8]]),
            ],
            Self::Repeat | Self::RepeatOne => {
                let mut parts = vec![
                    line(&[[3.2, 10.8], [3.2, 8.4], [5.2, 6.4], [14.4, 6.4]], 2.3),
                    area(&[[15.4, 3.6], [19.2, 6.4], [15.4, 9.2]]),
                    line(
                        &[[20.8, 13.2], [20.8, 15.6], [18.8, 17.6], [9.6, 17.6]],
                        2.3,
                    ),
                    area(&[[8.6, 14.8], [4.8, 17.6], [8.6, 20.4]]),
                ];
                if self == Self::RepeatOne {
                    parts.push(bar(10.6, 9.2, 2.8, 5.6));
                }
                parts
            }
            Self::Mute => {
                let mut parts = speaker();
                parts.push(line(&[[15.6, 9.2], [21.2, 14.8]], 2.2));
                parts.push(line(&[[21.2, 9.2], [15.6, 14.8]], 2.2));
                parts
            }
            Self::Quiet => {
                let mut parts = speaker();
                parts.push(bar(14.6, 8.8, 2.6, 6.4));
                parts
            }
            Self::Loud => {
                let mut parts = speaker();
                parts.push(bar(14.6, 8.8, 2.6, 6.4));
                parts.push(bar(19.0, 5.2, 2.6, 13.6));
                parts
            }
            Self::Microphone => vec![
                line(&[[12.0, 5.4], [12.0, 10.6]], 6.8),
                line(
                    &[
                        [5.0, 10.6],
                        [5.6, 13.6],
                        [7.6, 16.2],
                        [10.2, 17.4],
                        [13.8, 17.4],
                        [16.4, 16.2],
                        [18.4, 13.6],
                        [19.0, 10.6],
                    ],
                    2.2,
                ),
                bar(10.9, 17.4, 2.2, 4.6),
            ],
            Self::Queue => vec![
                area(&[[3.2, 4.0], [8.2, 7.2], [3.2, 10.4]]),
                bar(11.4, 5.7, 10.4, 3.0),
                bar(2.3, 12.9, 19.5, 3.0),
                bar(2.3, 18.4, 13.0, 3.0),
            ],
            Self::Moon => vec![disc(11.4, 12.6, 9.2), cut(disc(15.8, 8.2, 7.6))],
            Self::More => vec![
                disc(4.4, 12.0, 2.6),
                disc(12.0, 12.0, 2.6),
                disc(19.6, 12.0, 2.6),
            ],
            Self::Full => vec![
                line(&[[3.6, 9.0], [3.6, 3.6], [9.0, 3.6]], 2.5),
                line(&[[15.0, 3.6], [20.4, 3.6], [20.4, 9.0]], 2.5),
                line(&[[20.4, 15.0], [20.4, 20.4], [15.0, 20.4]], 2.5),
                line(&[[9.0, 20.4], [3.6, 20.4], [3.6, 15.0]], 2.5),
            ],
            Self::Faders => [(4.6, 14.0), (12.0, 6.4), (19.4, 11.2)]
                .into_iter()
                .flat_map(|(x, y)| {
                    [
                        bar(x - 1.2, 2.4, 2.4, 19.2),
                        cut(bar(x - 3.4, y - 1.4, 6.8, 6.4)),
                        bar(x - 2.9, y, 5.8, 3.6),
                    ]
                })
                .collect(),
            Self::Back => vec![line(&[[14.8, 5.0], [8.2, 12.0], [14.8, 19.0]], 2.9)],
            Self::Forward => vec![line(&[[9.2, 5.0], [15.8, 12.0], [9.2, 19.0]], 2.9)],
            Self::Close => vec![
                line(&[[5.6, 5.6], [18.4, 18.4]], 2.8),
                line(&[[18.4, 5.6], [5.6, 18.4]], 2.8),
            ],
            Self::Plus => vec![bar(10.4, 3.4, 3.2, 17.2), bar(3.4, 10.4, 17.2, 3.2)],
            Self::Search => vec![
                ring(10.2, 10.2, 6.6, 2.4),
                line(&[[16.6, 16.6], [20.4, 20.4]], 2.8),
            ],
            Self::Warning => vec![
                area(&[[12.0, 3.6], [21.4, 19.8], [2.6, 19.8]]),
                cut(bar(10.8, 8.6, 2.4, 6.0)),
                cut(disc(12.0, 17.2, 1.4)),
            ],
            Self::Check => vec![line(&[[4.2, 12.6], [9.6, 18.0], [19.8, 6.6]], 3.0)],
        }
    }

    /// So stark ist jeder Bildpunkt gedeckt (0 bis 1), Zeile für Zeile.
    fn draw(self, pixels: usize) -> Vec<f32> {
        let scale = pixels as f32 / FIELD;
        let parts = self.parts();
        let mut result = Vec::with_capacity(pixels * pixels);
        for y in 0..pixels {
            for x in 0..pixels {
                let point = pos2(x as f32 + 0.5, y as f32 + 0.5) / scale;
                let point = pos2(point.x, point.y);
                let mut cover = 0.0f32;
                for part in &parts {
                    let here = (0.5 - part.shape.distance(point) * scale).clamp(0.0, 1.0);
                    cover = if part.cut {
                        cover.min(1.0 - here)
                    } else {
                        cover.max(here)
                    };
                }
                result.push(cover);
            }
        }
        result
    }

    fn texture(self, ctx: &egui::Context, pixels: usize) -> TextureHandle {
        let id = Id::new(("icon", self, pixels));
        if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
            return texture;
        }
        let white = |cover: f32| Color32::from_white_alpha((cover * 255.0).round() as u8);
        let image = ColorImage::new(
            [pixels, pixels],
            self.draw(pixels).into_iter().map(white).collect(),
        );
        let texture = ctx.load_texture(format!("{self:?}"), image, TextureOptions::LINEAR);
        ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    }

    /// `size` ist die Kantenlänge des ganzen Feldes.
    pub fn paint(self, painter: &egui::Painter, center: Pos2, size: f32, color: Color32) {
        let ctx = painter.ctx();
        let scale = ctx.pixels_per_point();
        let pixels = (size * scale).round().clamp(1.0, 1024.0);
        let texture = self.texture(ctx, pixels as usize);
        // Genau auf ganze Bildpunkte setzen, sonst wird es unscharf.
        let corner = center * scale - Vec2::splat(pixels / 2.0);
        let corner = pos2(corner.x.round(), corner.y.round()) / scale;
        let rect = Rect::from_min_size(corner, Vec2::splat(pixels / scale));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id(), rect, uv, color);
    }

    /// Als Bild, z. B. für einen normalen Knopf
    pub fn image(self, ctx: &egui::Context, size: f32, color: Color32) -> egui::Image<'static> {
        let pixels = (size * ctx.pixels_per_point()).round().max(1.0);
        let texture = self.texture(ctx, pixels as usize);
        egui::Image::from_texture((texture.id(), Vec2::splat(size))).tint(color)
    }
}

impl Shape {
    /// Abstand zum Rand, innen negativ
    fn distance(&self, point: Pos2) -> f32 {
        match self {
            Self::Bar([x, y, width, height]) => {
                let half = vec2(*width, *height) / 2.0;
                let away = (point - (pos2(*x, *y) + half)).abs() - half + Vec2::splat(ROUND);
                away.max(Vec2::ZERO).length() + away.x.max(away.y).min(0.0) - ROUND
            }
            Self::Line(points, width) => {
                let nearest = points
                    .windows(2)
                    .map(|ends| to_segment(point, ends[0], ends[1]))
                    .fold(f32::MAX, f32::min);
                nearest - width / 2.0
            }
            Self::Area(points, round) => {
                let mut nearest = f32::MAX;
                let mut inside = false;
                for (index, a) in points.iter().enumerate() {
                    let b = points[(index + 1) % points.len()];
                    nearest = nearest.min(to_segment(point, *a, b));
                    if (a.y > point.y) != (b.y > point.y)
                        && point.x < a.x + (point.y - a.y) / (b.y - a.y) * (b.x - a.x)
                    {
                        inside = !inside;
                    }
                }
                (if inside { -nearest } else { nearest }) - round
            }
            Self::Disc(center, radius) => center.distance(point) - radius,
        }
    }
}

fn to_segment(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let (along, way) = (point - a, b - a);
    let part = (along.dot(way) / way.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
    (along - way * part).length()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 32] = [
        Icon::Home,
        Icon::Compass,
        Icon::Person,
        Icon::Heart,
        Icon::HeartEmpty,
        Icon::Chart,
        Icon::Play,
        Icon::Pause,
        Icon::Previous,
        Icon::Next,
        Icon::Shuffle,
        Icon::Repeat,
        Icon::RepeatOne,
        Icon::Mute,
        Icon::Quiet,
        Icon::Loud,
        Icon::Microphone,
        Icon::Queue,
        Icon::Moon,
        Icon::More,
        Icon::Full,
        Icon::Faders,
        Icon::Back,
        Icon::Forward,
        Icon::Close,
        Icon::Plus,
        Icon::Search,
        Icon::Warning,
        Icon::Check,
        Icon::Levels,
        Icon::Folder,
        Icon::Magic,
    ];

    #[test]
    fn icons_fit_their_field() {
        for icon in ALL {
            let size = 48;
            let cover = icon.draw(size);
            let filled = cover.iter().sum::<f32>() / (size * size) as f32;
            assert!((0.08..0.75).contains(&filled), "{icon:?}: {filled}");
            // Am Rand muss alles frei sein, sonst ist etwas abgeschnitten.
            for index in 0..size {
                let edge = [
                    index,
                    index + size * (size - 1),
                    index * size,
                    index * size + size - 1,
                ];
                assert!(edge.iter().all(|at| cover[*at] == 0.0), "{icon:?}");
            }
        }
    }

    /// Übersicht zum Anschauen: `cargo test icon_sheet -- --ignored`, Ziel in RUSTIFY_SHEET
    #[test]
    #[ignore]
    fn icon_sheet() {
        let path = std::env::var("RUSTIFY_SHEET").unwrap();
        let (width, height) = (7 * 150, 5 * 110);
        let mut image = image::GrayImage::from_pixel(width, height, image::Luma([28]));
        for (index, icon) in ALL.into_iter().enumerate() {
            let (left, top) = ((index % 7) * 150 + 10, (index / 7) * 110 + 10);
            for (size, x) in [(80, 0), (24, 88), (18, 118)] {
                for (at, cover) in icon.draw(size).into_iter().enumerate() {
                    let gray = 28.0 + cover * 200.0;
                    let (x, y) = (left + x + at % size, top + at / size);
                    image.put_pixel(x as u32, y as u32, image::Luma([gray as u8]));
                }
            }
        }
        image.save(path).unwrap();
    }
}
