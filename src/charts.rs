//! Die Balkendiagramme im Rückblick.

use eframe::egui::{Align2, Color32, CornerRadius, FontId, Rect, Sense, Ui, pos2, vec2};

use crate::{
    history::format_duration,
    model::{Habits, Recap},
    ui::{HOVER, WEAK, accent, draw_text, headline, strong, weak},
};

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const HEIGHT: f32 = 176.0;

struct Bar {
    /// Beschriftung darunter, leer = keine
    label: String,
    /// Voller Name fürs Darüberfahren
    name: String,
    ms: u64,
}

const GAP: f32 = 14.0;

/// Zahlen und Diagramme oben im Rückblick
pub fn recap(ui: &mut Ui, recap: &Recap) {
    facts(ui, recap);
    // Bei vielen Balken steht nur unter jedem siebten etwas.
    let every = if recap.activity.len() > 14 { 7 } else { 1 };
    let last = recap.activity.len().saturating_sub(1);
    let activity: Vec<Bar> = recap
        .activity
        .iter()
        .enumerate()
        .map(|(index, span)| Bar {
            label: if (last - index).is_multiple_of(every) {
                span.short.clone()
            } else {
                String::new()
            },
            name: span.name.clone(),
            ms: span.ms,
        })
        .collect();
    if activity.len() > 1 {
        ui.add_space(GAP);
        let size = vec2(ui.available_width(), HEIGHT);
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        bars(ui, area, "Listening over time", &activity);
    }
    habits(ui, &recap.habits);
}

/// Die wichtigsten Zahlen als Kacheln
fn facts(ui: &mut Ui, recap: &Recap) {
    ui.add_space(16.0);
    let columns = if ui.available_width() > 980.0 { 6 } else { 3 };
    let gap = 10.0;
    let width = (ui.available_width() + gap) / columns as f32 - gap;
    for (row, facts) in recap.facts.chunks(columns).enumerate() {
        if row > 0 {
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }
        let size = vec2(ui.available_width(), 84.0);
        let (line, _) = ui.allocate_exact_size(size, Sense::hover());
        for (column, fact) in facts.iter().enumerate() {
            let left = line.left() + column as f32 * (width + gap);
            let rect = Rect::from_min_size(pos2(left, line.top()), vec2(width, line.height()));
            ui.painter().rect_filled(rect, 6.0, Color32::from_gray(32));
            let (x, room) = (rect.left() + 14.0, width - 24.0);
            let top = rect.top();
            draw_text(ui, pos2(x, top + 10.0), room, weak(&fact.label, 12.5));
            headline(ui, pos2(x, top + 27.0), room, &fact.value, 21.0);
            draw_text(ui, pos2(x, top + 57.0), room, weak(&fact.note, 12.0));
        }
    }
}

/// Wann gehört wird: links nach Uhrzeit, rechts nach Wochentag.
fn habits(ui: &mut Ui, habits: &Habits) {
    let hours: Vec<Bar> = habits
        .hours
        .iter()
        .enumerate()
        .map(|(hour, ms)| Bar {
            label: if hour % 6 == 0 {
                format!("{hour}:00")
            } else {
                String::new()
            },
            name: format!("{hour}:00 to {}:00", hour + 1),
            ms: *ms,
        })
        .collect();
    let days: Vec<Bar> = habits
        .weekdays
        .iter()
        .zip(WEEKDAYS)
        .map(|(ms, name)| Bar {
            label: name[..3].into(),
            name: name.into(),
            ms: *ms,
        })
        .collect();

    ui.add_space(GAP);
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    let split = area.left() + (area.width() - GAP) * 0.62;
    let left = Rect::from_min_max(area.min, pos2(split, area.bottom()));
    let right = Rect::from_min_max(pos2(split + GAP, area.top()), area.max);
    bars(ui, left, "When you listen", &hours);
    bars(ui, right, "Days you listen", &days);
}

/// Ein Diagramm mit einer Farbe. Nur der höchste Balken ist hervorgehoben.
fn bars(ui: &Ui, rect: Rect, title: &str, bars: &[Bar]) {
    ui.painter().rect_filled(rect, 6.0, Color32::from_gray(32));
    let inner = rect.shrink2(vec2(14.0, 11.0));
    draw_text(ui, inner.min, inner.width(), strong(title, 14.0));
    let Some((top, highest)) = bars.iter().enumerate().max_by_key(|(_, bar)| bar.ms) else {
        return;
    };
    let summary = format!("Most: {}", highest.name);
    draw_text(
        ui,
        pos2(inner.left(), inner.top() + 19.0),
        inner.width(),
        weak(summary, 12.5),
    );

    let plot = Rect::from_min_max(
        pos2(inner.left(), inner.top() + 46.0),
        inner.max - vec2(0.0, 18.0),
    );
    let step = plot.width() / bars.len() as f32;
    let width = (step - 2.0).min(24.0);
    for (index, bar) in bars.iter().enumerate() {
        let center = plot.left() + (index as f32 + 0.5) * step;
        // Zum Darüberfahren zählt die ganze Spalte, nicht nur der Balken.
        let column =
            Rect::from_center_size(pos2(center, plot.center().y), vec2(step, plot.height()));
        let response = ui.interact(column, ui.id().with((title, index)), Sense::hover());
        if response.hovered() {
            ui.painter().rect_filled(column, 3.0, HOVER);
        }
        response.on_hover_text(format!("{}: {}", bar.name, format_duration(bar.ms)));
        if bar.ms > 0 {
            let height = (bar.ms as f32 / highest.ms as f32 * plot.height()).max(2.0);
            let shape = Rect::from_min_max(
                pos2(center - width / 2.0, plot.bottom() - height),
                pos2(center + width / 2.0, plot.bottom()),
            );
            let color = if index == top {
                accent()
            } else {
                Color32::from_gray(120)
            };
            let radius = height.min(4.0) as u8;
            let round = CornerRadius {
                nw: radius,
                ne: radius,
                sw: 0,
                se: 0,
            };
            ui.painter().rect_filled(shape, round, color);
        }
        if !bar.label.is_empty() {
            // Die erste und letzte Beschriftung bleibt im Kasten.
            let (x, align) = if index == 0 && step < 20.0 {
                (plot.left(), Align2::LEFT_BOTTOM)
            } else {
                (center, Align2::CENTER_BOTTOM)
            };
            let font = FontId::proportional(11.5);
            ui.painter()
                .text(pos2(x, inner.bottom() + 3.0), align, &bar.label, font, WEAK);
        }
    }
    ui.painter()
        .hline(plot.x_range(), plot.bottom(), (1.0, Color32::from_gray(70)));
}
