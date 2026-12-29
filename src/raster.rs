//! Zeichnet mit egui in ein Bild statt in ein Fenster, ganz ohne Grafikkarte. Das brauchen die
//! Einblendung über Spielen und das Bild vom Rückblick.

use std::collections::HashMap;

use eframe::egui::{
    self, Color32, ColorImage, Rect, TextureHandle, TextureId, TextureOptions, Vec2,
    epaint::{ImageDelta, Mesh, Primitive},
    pos2,
};

use crate::fonts::Fonts;

pub struct Canvas {
    ctx: egui::Context,
    fonts: Fonts,
    textures: HashMap<TextureId, ColorImage>,
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            ctx: egui::Context::default(),
            fonts: Fonts::default(),
            textures: HashMap::new(),
        }
    }

    /// Macht ein Bild bereit, das in einem Quadrat mit dieser Kantenlänge gezeigt wird.
    pub fn load(&self, name: &str, image: &ColorImage, side: f32, scale: f32) -> TextureHandle {
        // Vorher genau passend verkleinern, sonst flimmert das Bild.
        let image = shrink(image, (side * scale).round() as usize);
        self.ctx.load_texture(name, image, TextureOptions::LINEAR)
    }

    /// `texts`: alles, was vorkommt, damit auch die Schriften dafür da sind
    pub fn paint(
        &mut self,
        points: Vec2,
        scale: f32,
        texts: &[&str],
        mut draw: impl FnMut(&egui::Context),
    ) -> ColorImage {
        let size = points * scale;
        let size = [size.x.round() as usize, size.y.round() as usize];
        self.ctx.set_pixels_per_point(scale);
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), points)),
            ..Default::default()
        };
        // Der erste Durchgang lädt fehlende Schriften nach, erst der zweite zählt.
        let mut result = None;
        for _ in 0..2 {
            let fonts = &mut self.fonts;
            let output = self.ctx.run(input(), |ctx| {
                fonts.cover(ctx, texts.iter().copied());
                draw(ctx);
            });
            for (id, delta) in &output.textures_delta.set {
                update_texture(&mut self.textures, *id, delta);
            }
            result = Some(output);
        }
        let mut image = ColorImage::filled(size, Color32::TRANSPARENT);
        let Some(output) = result else { return image };
        for part in self.ctx.tessellate(output.shapes, scale) {
            if let Primitive::Mesh(mesh) = part.primitive
                && let Some(texture) = self.textures.get(&mesh.texture_id)
            {
                fill(&mut image, &mesh, texture, part.clip_rect * scale, scale);
            }
        }
        for id in &output.textures_delta.free {
            self.textures.remove(id);
        }
        image
    }
}

fn update_texture(
    textures: &mut HashMap<TextureId, ColorImage>,
    id: TextureId,
    delta: &ImageDelta,
) {
    let egui::ImageData::Color(new) = &delta.image;
    let Some([left, top]) = delta.pos else {
        textures.insert(id, (**new).clone());
        return;
    };
    if let Some(old) = textures.get_mut(&id) {
        let [width, height] = new.size;
        for y in 0..height {
            let from = &new.pixels[y * width..][..width];
            let start = (top + y) * old.size[0] + left;
            old.pixels[start..][..width].copy_from_slice(from);
        }
    }
}

/// Verkleinert ein Bild auf ein Quadrat, jeder Bildpunkt ist der Durchschnitt seiner Fläche.
fn shrink(image: &ColorImage, side: usize) -> ColorImage {
    let [width, height] = image.size;
    if side == 0 || width <= side || height <= side {
        return image.clone();
    }
    let mut small = ColorImage::filled([side, side], Color32::BLACK);
    for y in 0..side {
        for x in 0..side {
            let rows = y * height / side..(y + 1) * height / side;
            let columns = x * width / side..(x + 1) * width / side;
            let count = (rows.len() * columns.len()) as u32;
            let mut sum = [0u32; 3];
            for row in rows {
                for pixel in &image.pixels[row * width..][columns.clone()] {
                    let color = [pixel.r(), pixel.g(), pixel.b()];
                    sum.iter_mut()
                        .zip(color)
                        .for_each(|(sum, c)| *sum += u32::from(c));
                }
            }
            let [r, g, b] = sum.map(|sum| (sum / count) as u8);
            small.pixels[y * side + x] = Color32::from_rgb(r, g, b);
        }
    }
    small
}

/// Malt Dreiecke, wie es sonst die Grafikkarte macht.
fn fill(image: &mut ColorImage, mesh: &Mesh, texture: &ColorImage, clip: Rect, scale: f32) {
    let [width, height] = image.size;
    for corners in mesh.indices.as_chunks::<3>().0 {
        let mut points = corners.map(|index| mesh.vertices[index as usize]);
        points.iter_mut().for_each(|point| point.pos *= scale);
        // Doppelte Fläche zwischen einer Kante und einem Punkt, das Vorzeichen sagt die Seite.
        let side = |a: egui::Pos2, b: egui::Pos2, p: egui::Pos2| {
            (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
        };
        let mut area = side(points[0].pos, points[1].pos, points[2].pos);
        if area < 0.0 {
            points.swap(1, 2);
            area = -area;
        }
        if area < 1e-6 {
            continue;
        }
        let all = points.map(|point| point.pos);
        let bounds = Rect::from_points(&all).intersect(clip);
        if bounds.is_negative() {
            continue;
        }
        let columns = bounds.left().max(0.0) as usize..(bounds.right().ceil() as usize).min(width);
        for y in bounds.top().max(0.0) as usize..(bounds.bottom().ceil() as usize).min(height) {
            for x in columns.clone() {
                let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
                let mut share = [0.0; 3];
                let inside = (0..3).all(|index| {
                    let (a, b) = (all[(index + 1) % 3], all[(index + 2) % 3]);
                    share[index] = side(a, b, at) / area;
                    // Eine gemeinsame Kante gehört nur einem der beiden Dreiecke.
                    let owns = b.y < a.y || (b.y == a.y && b.x > a.x);
                    share[index] > 0.0 || (share[index] == 0.0 && owns)
                });
                if !inside || !clip.contains(at) {
                    continue;
                }
                let mix = |value: fn(&egui::epaint::Vertex) -> f32| -> f32 {
                    points
                        .iter()
                        .zip(share)
                        .map(|(point, share)| value(point) * share)
                        .sum()
                };
                let color = [
                    mix(|p| p.color.r().into()),
                    mix(|p| p.color.g().into()),
                    mix(|p| p.color.b().into()),
                    mix(|p| p.color.a().into()),
                ];
                let sample = sample(texture, mix(|p| p.uv.x), mix(|p| p.uv.y));
                let pixel = &mut image.pixels[y * width + x];
                let below = pixel.to_array();
                let alpha = color[3] * sample[3] / 255.0;
                let new = std::array::from_fn(|channel| {
                    let above = color[channel] * sample[channel] / 255.0;
                    let rest = f32::from(below[channel]) * (1.0 - alpha / 255.0);
                    (above + rest).round().clamp(0.0, 255.0) as u8
                });
                let [r, g, b, a] = new;
                *pixel = Color32::from_rgba_premultiplied(r, g, b, a);
            }
        }
    }
}

/// Farbe an einer Stelle (0 bis 1), weich zwischen den vier nächsten Bildpunkten
fn sample(texture: &ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = texture.size;
    let axis = |place: f32, size: usize| {
        let place = (place * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0);
        let first = place as usize;
        (first, (first + 1).min(size - 1), place.fract())
    };
    let (left, right, x) = axis(u, width);
    let (top, bottom, y) = axis(v, height);
    let at = |x: usize, y: usize| texture.pixels[y * width + x].to_array().map(f32::from);
    let (a, b, c, d) = (
        at(left, top),
        at(right, top),
        at(left, bottom),
        at(right, bottom),
    );
    std::array::from_fn(|i| {
        let upper = a[i] * (1.0 - x) + b[i] * x;
        let lower = c[i] * (1.0 - x) + d[i] * x;
        upper * (1.0 - y) + lower * y
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paints_like_a_graphics_card() {
        // Zwei Dreiecke ergeben ein halb durchsichtiges Viereck, ohne Naht in der Mitte.
        let mut mesh = Mesh::default();
        let area = Rect::from_min_max(pos2(1.0, 1.0), pos2(5.0, 5.0));
        mesh.add_colored_rect(area, Color32::from_rgba_premultiplied(100, 0, 0, 128));
        let white = ColorImage::filled([1, 1], Color32::WHITE);
        let mut image = ColorImage::filled([6, 6], Color32::from_rgb(0, 0, 200));
        let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(6.0, 6.0));
        fill(&mut image, &mesh, &white, all, 1.0);
        for y in 0..6 {
            for x in 0..6 {
                let inside = (1..5).contains(&x) && (1..5).contains(&y);
                let wanted = if inside {
                    [100, 0, 100, 255]
                } else {
                    [0, 0, 200, 255]
                };
                assert_eq!(image.pixels[y * 6 + x].to_array(), wanted, "{x} {y}");
            }
        }
    }
}
