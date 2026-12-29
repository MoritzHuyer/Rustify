//! Die Kurve im Equalizer: ein Punkt für jeden Bereich, den man hoch und runter zieht.

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2,
    vec2,
};

use crate::{
    equalizer::{BANDS, COUNT, RANGE},
    ui::{self, TEXT, accent},
};

const HEIGHT: f32 = 250.0;
const LABEL: Color32 = Color32::from_gray(160);
const GRID: Color32 = Color32::from_gray(48);

/// Zeigt die Kurve. Liefert den Bereich, der gerade geändert wird, und seinen neuen Wert.
/// Ein Doppelklick setzt einen Punkt auf 0.
pub fn show(ui: &mut Ui, bands: &[f32; COUNT], on: bool) -> Option<(usize, f32)> {
    let size = vec2(ui.available_width(), HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let plot = Rect::from_min_max(rect.min + vec2(62.0, 24.0), rect.max - vec2(22.0, 38.0));
    let held = response.is_pointer_button_down_on();
    let pointer = response.interact_pointer_pos().or(response.hover_pos());
    // Beim Ziehen bleibt es der Punkt, an dem man angefangen hat.
    let start = ui.input(|input| input.pointer.press_origin());
    let index = start
        .filter(|_| held)
        .or(pointer)
        .map(|at| nearest(plot, at.x));

    let color = if on {
        accent()
    } else {
        Color32::from_gray(110)
    };
    // Eine neue Voreinstellung gleitet an ihren Platz, der gezogene Punkt folgt sofort.
    let time = if held { 0.0 } else { ui.style().animation_time };
    let points: Vec<Pos2> = (0..COUNT)
        .map(|index| {
            let id = response.id.with(index);
            let value = ui.ctx().animate_value_with_time(id, bands[index], time);
            pos2(column(plot, index), height(plot, value))
        })
        .collect();

    let painter = ui.painter();
    let write = |at: Pos2, align: Align2, text: String, color: Color32| {
        painter.text(at, align, text, FontId::proportional(12.5), color)
    };
    for value in [RANGE, 0.0, -RANGE] {
        let y = height(plot, value);
        let text = if value == 0.0 {
            "0 dB".into()
        } else {
            format!("{value:+.0} dB")
        };
        write(
            pos2(rect.left() + 44.0, y),
            Align2::RIGHT_CENTER,
            text,
            LABEL,
        );
    }
    painter.hline(
        plot.x_range(),
        height(plot, 0.0),
        Stroke::new(1.0_f32, GRID),
    );
    for (index, hertz) in BANDS.into_iter().enumerate() {
        let x = column(plot, index);
        painter.vline(x, plot.y_range(), Stroke::new(1.0_f32, GRID));
        let at = pos2(x, rect.bottom() - 10.0);
        write(at, Align2::CENTER_CENTER, name(hertz), LABEL);
    }
    painter.add(area(&points, plot, color));
    painter.add(Shape::line(points.clone(), Stroke::new(2.0_f32, color)));
    for (at, point) in points.iter().enumerate() {
        let is_active = index == Some(at);
        let fill = if on { Color32::WHITE } else { LABEL };
        painter.circle_filled(*point, if is_active { 7.0 } else { 5.0 }, fill);
        if is_active {
            let text = format!("{} dB", number(bands[at]));
            let above = pos2(point.x, point.y - 18.0);
            write(above, Align2::CENTER_CENTER, text, TEXT);
        }
    }

    let index = index?;
    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    let value = if response.double_clicked() {
        0.0
    } else if held || response.clicked() {
        egui::remap(pointer?.y, plot.bottom()..=plot.top(), -RANGE..=RANGE).round()
    } else {
        bands[index] + (ui::scrolled(ui, rect)? * 20.0).round()
    };
    let value = value.clamp(-RANGE, RANGE);
    (value != bands[index]).then_some((index, value))
}

fn column(plot: Rect, index: usize) -> f32 {
    plot.left() + plot.width() * index as f32 / (COUNT - 1) as f32
}

fn nearest(plot: Rect, x: f32) -> usize {
    let place = (x - plot.left()) / plot.width() * (COUNT - 1) as f32;
    place.round().clamp(0.0, (COUNT - 1) as f32) as usize
}

fn height(plot: Rect, value: f32) -> f32 {
    egui::remap(value, -RANGE..=RANGE, plot.bottom()..=plot.top())
}

/// Die Fläche unter der Kurve, nach unten durchsichtiger. Die Farbe hängt nur von der Höhe ab,
/// sonst gibt es an steilen Stellen Streifen.
fn area(points: &[Pos2], plot: Rect, color: Color32) -> Mesh {
    let shade =
        |y: f32| color.gamma_multiply(egui::remap(y, plot.bottom()..=plot.top(), 0.04..=0.7));
    let mut mesh = Mesh::default();
    for point in points {
        mesh.colored_vertex(*point, shade(point.y));
        mesh.colored_vertex(pos2(point.x, plot.bottom()), shade(plot.bottom()));
    }
    for left in (0..2 * (points.len() as u32 - 1)).step_by(2) {
        mesh.add_triangle(left, left + 1, left + 2);
        mesh.add_triangle(left + 1, left + 2, left + 3);
    }
    mesh
}

fn name(hertz: f32) -> String {
    if hertz < 1000.0 {
        format!("{hertz:.0} Hz")
    } else {
        format!("{:.0} kHz", hertz / 1000.0)
    }
}

fn number(value: f32) -> String {
    if value == 0.0 {
        "0".into()
    } else {
        format!("{value:+.0}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_point_under_the_pointer() {
        let plot = Rect::from_min_size(pos2(60.0, 20.0), vec2(450.0, 200.0));
        for index in 0..COUNT {
            let x = column(plot, index);
            assert_eq!(nearest(plot, x), index);
            assert_eq!(nearest(plot, x + 20.0), index);
        }
        assert_eq!(nearest(plot, 0.0), 0);
        assert_eq!(nearest(plot, 9_000.0), COUNT - 1);
        assert_eq!(height(plot, RANGE), plot.top());
        assert_eq!(height(plot, -RANGE), plot.bottom());
    }

    #[test]
    fn writes_short_labels() {
        assert_eq!(
            (name(125.0), name(16_000.0)),
            ("125 Hz".into(), "16 kHz".into())
        );
        assert_eq!([0.0, 6.0, -3.0].map(number), ["0", "+6", "-3"]);
    }
}
