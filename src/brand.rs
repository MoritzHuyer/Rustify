//! Das Rustify-Zeichen "Pegel" (ein R aus den Balken einer Musikanzeige) und alles, was
//! daraus entsteht: Schriftzug, tanzende Balken und die Bilder der Mixe.
//! Dieselben Balken zeichnet `symbol/zeichnen.py` für Taskleiste und Startmenü.

use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{self, Color32, Id, Painter, Pos2, Rect, Ui, Vec2, pos2, vec2};

use crate::{meter, model::Mix};

/// Die Balken auf einem Feld von 52 x 52: links, oben, Breite, Höhe
const MARK: [[f32; 4]; 7] = [
    [0.0, 0.0, 10.0, 52.0],
    [14.0, 0.0, 10.0, 10.0],
    [14.0, 23.0, 10.0, 13.0],
    [28.0, 0.0, 10.0, 10.0],
    [28.0, 23.0, 10.0, 20.0],
    [42.0, 4.0, 10.0, 22.0],
    [42.0, 36.0, 10.0, 16.0],
];
/// Kleinste und größte Höhe jedes Balkens als Equalizer und welcher Tonbereich ihn bewegt.
/// Die Bereiche gehen von links (Bass) nach rechts (Höhen).
const SWING: [(f32, f32, usize); 7] = [
    (26.0, 52.0, 0),
    (4.0, 19.0, 2),
    (6.0, 29.0, 1),
    (4.0, 19.0, 4),
    (6.0, 29.0, 3),
    (6.0, 28.0, 6),
    (5.0, 17.0, 5),
];
/// Diese Balken stehen auf dem Boden, die anderen hängen von oben herab.
const STANDING: [usize; 2] = [0, 6];

static MOTION: AtomicBool = AtomicBool::new(true);
static LIVE: AtomicBool = AtomicBool::new(false);

/// Einstellung "Animations"
pub fn set_motion(on: bool) {
    MOTION.store(on, Ordering::Relaxed);
}

pub fn motion() -> bool {
    MOTION.load(Ordering::Relaxed)
}

/// Läuft gerade Musik, während das Fenster benutzt wird? Nur dann bewegen sich die Balken.
pub fn set_live(on: bool) {
    LIVE.store(on && motion(), Ordering::Relaxed);
}

pub fn is_live() -> bool {
    LIVE.load(Ordering::Relaxed)
}

/// Weicher Übergang zwischen 0 und 1, z. B. beim Darüberfahren
pub fn fade(ctx: &egui::Context, id: Id, on: bool) -> f32 {
    let time = if motion() { 0.13 } else { 0.0 };
    ctx.animate_bool_with_time(id.with("blende"), on, time)
}

/// Auf und ab zwischen 0 und 1, für jeden Balken anders
fn wave(time: f64, index: usize) -> f32 {
    let index = index as f64;
    let a = (time * (3.1 + index * 0.37) + index * 1.7).sin();
    let b = (time * (5.3 - index * 0.21) + index * 0.9).sin();
    ((a * 0.6 + b * 0.4) * 0.5 + 0.5) as f32
}

/// Die Lautstärken der laufenden Musik. Geht das Mithören nicht, bewegt es sich trotzdem.
fn music(ui: &Ui) -> [f32; meter::COUNT] {
    let time = ui.input(|i| i.time);
    meter::levels().unwrap_or_else(|| std::array::from_fn(|index| wave(time, index)))
}

/// Das Logo. Solange Musik läuft, ist es ein Equalizer.
pub fn mark(ui: &Ui, rect: Rect, color: Color32) {
    let scale = rect.width() / 52.0;
    let live = ui
        .ctx()
        .animate_bool_with_time(Id::new("zeichen-lebt"), is_live(), 0.4);
    let music = if is_live() { music(ui) } else { [0.5; 7] };
    let radius = (2.0 * scale).max(0.7);
    for (index, [x, y, width, height]) in MARK.into_iter().enumerate() {
        let (low, high, band) = SWING[index];
        let moved = egui::lerp(low..=high, music[band]);
        let tall = egui::lerp(height..=moved, live);
        let top = if STANDING.contains(&index) {
            y + height - tall
        } else {
            y
        };
        let bar = Rect::from_min_size(
            rect.min + vec2(x, top) * scale,
            vec2(width * scale, tall * scale),
        );
        ui.painter().rect_filled(bar, radius, color);
    }
}

/// Der Name in der eigenen Schrift. Liefert die Breite.
pub fn wordmark(ui: &Ui, left_middle: Pos2, height: f32) -> f32 {
    let id = Id::new("schriftzug");
    let texture = ui
        .data(|data| data.get_temp::<egui::TextureHandle>(id))
        .unwrap_or_else(|| {
            let bytes = include_bytes!("../symbol/schriftzug.png");
            let image = eframe::icon_data::from_png_bytes(bytes).unwrap_or_default();
            let size = [image.width as usize, image.height as usize];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba);
            let options =
                egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
            let texture = ui.ctx().load_texture("schriftzug", image, options);
            ui.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
    let size = texture.size_vec2() * (height / texture.size_vec2().y);
    let rect = Rect::from_min_size(left_middle - vec2(0.0, size.y / 2.0), size);
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
    size.x
}

/// Vier kleine Balken neben dem laufenden Titel
pub fn levels(ui: &Ui, center: Pos2, size: f32, color: Color32) {
    let music = is_live().then(|| music(ui));
    let width = size / 5.6;
    let step = size / 3.7;
    for index in 0..4 {
        let level = match music {
            Some(music) => 0.15 + 0.85 * music[[0, 2, 4, 6][index]],
            None => [0.45, 0.8, 0.6, 0.3][index],
        };
        let height = size * level;
        let left = center.x - size / 2.0 + index as f32 * step;
        let bar = Rect::from_min_size(
            pos2(left, center.y + size / 2.0 - height),
            vec2(width, height),
        );
        ui.painter().rect_filled(bar, 1.0, color);
    }
}

/// Dunkle und helle Farbe eines Mixes
pub fn mix_colors(mix: Mix) -> (Color32, Color32) {
    let rgb = Color32::from_rgb;
    match mix {
        Mix::Discover => (rgb(38, 66, 92), rgb(122, 176, 220)),
        Mix::Gems => (rgb(94, 78, 34), rgb(228, 194, 96)),
        Mix::Forgotten => (rgb(76, 54, 96), rgb(188, 154, 224)),
        Mix::Repeat => (rgb(108, 42, 32), rgb(240, 132, 98)),
        Mix::Past => (rgb(34, 78, 76), rgb(112, 204, 190)),
        Mix::Daytime(_) => (rgb(98, 46, 66), rgb(240, 146, 172)),
    }
}

/// Bild eines Mixes: jeder hat seine eigenen Balken
pub fn mix_art(painter: &Painter, rect: Rect, mix: Mix) {
    let (dark, light) = mix_colors(mix);
    painter.rect_filled(rect, 4.0, dark);
    const COLUMNS: usize = 7;
    let mut random = fastrand::Rng::with_seed(40 + mix.number());
    let inner = rect.shrink(rect.width() * 0.13);
    let step = inner.width() / COLUMNS as f32;
    let width = step * 0.72;
    let block = |x: usize, top: f32, bottom: f32, color: Color32| {
        let left = inner.left() + x as f32 * step + (step - width) / 2.0;
        let bar = Rect::from_min_max(
            pos2(left, inner.top() + inner.height() * top),
            pos2(left + width, inner.top() + inner.height() * bottom),
        );
        painter.rect_filled(bar, (width * 0.16).max(0.5), color);
    };
    for column in 0..COLUMNS {
        let top = 0.05 + random.f32() * 0.6;
        let gap = top + (1.0 - top) * (0.3 + random.f32() * 0.4);
        block(column, top, gap - 0.025, light);
        block(column, gap + 0.025, 1.0, light.gamma_multiply(0.62));
    }
}

/// Farbverlauf von `top` nach unten bis durchsichtig
pub fn glow(painter: &Painter, rect: Rect, top: Color32) {
    gradient(painter, rect, top, Color32::TRANSPARENT);
}

/// Umgekehrt: oben durchsichtig, unten `bottom`
pub fn rise(painter: &Painter, rect: Rect, bottom: Color32) {
    gradient(painter, rect, Color32::TRANSPARENT, bottom);
}

fn gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    for (pos, color) in [
        (rect.left_top(), top),
        (rect.right_top(), top),
        (rect.right_bottom(), bottom),
        (rect.left_bottom(), bottom),
    ] {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

/// Wechselt weich von einer Farbe zur nächsten.
pub fn blend(ctx: &egui::Context, id: Id, target: Color32) -> Color32 {
    let time = if motion() { 0.35 } else { 0.0 };
    let part = |index: usize| {
        let value = f32::from(target[index]);
        ctx.animate_value_with_time(id.with(index), value, time) as u8
    };
    Color32::from_rgb(part(0), part(1), part(2))
}

/// Die prägende Farbe eines Bildes, abgedunkelt für Flächen hinter hellem Text
pub fn tint(image: &egui::ColorImage) -> Color32 {
    let step = (image.pixels.len() / 1500).max(1);
    let mut sum = [0.0f32; 3];
    let mut total = 0.0;
    for pixel in image.pixels.iter().step_by(step) {
        let rgb = [pixel.r(), pixel.g(), pixel.b()].map(f32::from);
        let high = rgb.into_iter().fold(0.0, f32::max);
        let low = rgb.into_iter().fold(255.0, f32::min);
        // Kräftige Farben zählen viel mehr als Grau, Schwarz und Weiß.
        let weight = 1.0 + (high - low).powi(2) / 60.0;
        for (sum, value) in sum.iter_mut().zip(rgb) {
            *sum += value * weight;
        }
        total += weight;
    }
    let rgb = sum.map(|sum| sum / f32::max(total, 1.0));
    let brightness = rgb[0] * 0.3 + rgb[1] * 0.59 + rgb[2] * 0.11;
    // Etwas kräftiger und immer ungefähr gleich hell
    let [r, g, b] = rgb.map(|value| {
        let strong = brightness + (value - brightness) * 1.35;
        (strong * 74.0 / brightness.max(30.0)).clamp(18.0, 122.0) as u8
    });
    Color32::from_rgb(r, g, b)
}

pub fn square(center: Pos2, size: f32) -> Rect {
    Rect::from_center_size(center, Vec2::splat(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_colour_of_a_cover() {
        // Wenig Rot auf viel Schwarz soll trotzdem Rot ergeben.
        let mut image = egui::ColorImage::filled([20, 20], Color32::BLACK);
        image.pixels[..60].fill(Color32::from_rgb(220, 30, 30));
        let red = tint(&image);
        assert!(red.r() > red.g() * 2 && red.r() > red.b() * 2);
        // Weiß bleibt dunkel genug für hellen Text.
        let white = tint(&egui::ColorImage::filled([4, 4], Color32::WHITE));
        assert!(white.r() < 90 && white.r() == white.g());
    }
}
