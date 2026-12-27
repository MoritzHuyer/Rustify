//! Die eigene Fensterleiste. Gezeichnet wird sie hier, aber Windows erfährt, wo die Knöpfe und
//! die freie Fläche sind. So klappt alles wie gewohnt: Verschieben, Andocken am Rand,
//! Doppelklick zum Maximieren, die Auswahl über dem Maximieren-Knopf und das Ziehen am Rand.

use std::{
    cell::RefCell,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use eframe::egui::{self, Color32, Rect, Stroke, Ui, pos2, vec2};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::{
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
            DwmSetWindowAttribute,
        },
        Gdi::ScreenToClient,
    },
    UI::{
        Controls::MARGINS,
        Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
        WindowsAndMessaging::{
            GetClientRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTCLOSE,
            HTLEFT, HTMAXBUTTON, HTMINBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed,
            PostMessageW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, ShowWindow, WM_CLOSE, WM_NCHITTEST,
            WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
        },
    },
};

use crate::{brand, icons::Icon, ui::HOVER};

/// So breit ist jeder der drei Knöpfe.
const BUTTON: f32 = 44.0;
/// Platz, den die Knöpfe rechts brauchen
pub const BUTTONS: f32 = 3.0 * BUTTON + 4.0;
/// So nah am Rand lässt sich die Fenstergröße ändern.
const EDGE: f32 = 6.0;

/// Wo was ist, in echten Bildpunkten des Fensters
#[derive(Default)]
struct Areas {
    title: Option<Rect>,
    controls: Vec<Rect>,
    /// Verkleinern, Maximieren, Schließen
    buttons: Vec<(u32, Rect)>,
    edge: f32,
    fullscreen: bool,
}

static AREAS: Mutex<Areas> = Mutex::new(Areas {
    title: None,
    controls: Vec::new(),
    buttons: Vec::new(),
    edge: EDGE,
    fullscreen: false,
});
static HOVERED: AtomicU32 = AtomicU32::new(0);
static PRESSED: AtomicU32 = AtomicU32::new(0);
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();

thread_local! {
    /// Alles Anklickbare, das in diesem Bild gezeichnet wurde
    static CONTROLS: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}

/// Einmal nach dem Öffnen: runde Ecken und Schatten wie bei anderen Fenstern
pub fn prepare(window: HWND, ctx: &egui::Context) {
    let _ = CONTEXT.set(ctx.clone());
    let shadow = MARGINS {
        cyBottomHeight: 1,
        ..Default::default()
    };
    let round = DWMWCP_ROUND;
    // Ältere Windows-Versionen kennen das nicht, dann bleibt es eben eckig.
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(window, &shadow);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const round).cast(),
            size_of_val(&round) as u32,
        );
    }
}

/// Diese Fläche ist anklickbar und verschiebt darum nicht das Fenster.
pub fn control(rect: Rect) {
    CONTROLS.with_borrow_mut(|controls| controls.push(rect));
}

pub fn new_frame() {
    CONTROLS.with_borrow_mut(Vec::clear);
}

/// Zeichnet die drei Knöpfe rechts in `bar`.
pub fn buttons(ui: &Ui, bar: Rect) -> Vec<(u32, Rect)> {
    let maximized = ui.input(|i| i.viewport().maximized == Some(true));
    let hovered = HOVERED.load(Ordering::Relaxed);
    let pressed = PRESSED.load(Ordering::Relaxed);
    let mut result = Vec::new();
    for (index, code) in [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].into_iter().enumerate() {
        let right = bar.right() - 2.0 - (2 - index) as f32 * BUTTON;
        let center = pos2(right - BUTTON / 2.0, bar.center().y);
        let id = egui::Id::new(("fensterknopf", code));
        let on = brand::fade(ui.ctx(), id, hovered == code);
        let close = code == HTCLOSE;
        let color = if close {
            Color32::from_rgb(200, 62, 44)
        } else {
            Color32::from_gray(58)
        };
        let shape = Rect::from_center_size(center, vec2(36.0, 30.0));
        let shape = if pressed == code && hovered == code {
            shape.shrink(1.5)
        } else {
            shape
        };
        ui.painter()
            .rect_filled(shape, 6.0, color.gamma_multiply(on));
        let gray = egui::lerp(165.0..=255.0, on) as u8;
        let line = Stroke::new(1.3_f32, Color32::from_gray(gray));
        let half = 5.0;
        match code {
            HTMINBUTTON => {
                let x = center.x - half..=center.x + half;
                ui.painter().hline(x, center.y, line);
            }
            HTMAXBUTTON if maximized => {
                let kind = egui::StrokeKind::Middle;
                let front = brand::square(center + vec2(-1.2, 1.2), 8.0);
                let back = brand::square(center + vec2(1.4, -1.4), 8.0);
                ui.painter().rect_stroke(back, 2.0, line, kind);
                let fill = egui::lerp(
                    egui::Rgba::from(ui.visuals().panel_fill)..=egui::Rgba::from(color),
                    on,
                );
                ui.painter().rect_filled(front.expand(1.0), 2.0, fill);
                ui.painter().rect_stroke(front, 2.0, line, kind);
            }
            HTMAXBUTTON => {
                let kind = egui::StrokeKind::Middle;
                let shape = brand::square(center, 9.5);
                ui.painter().rect_stroke(shape, 2.0, line, kind);
            }
            _ => {
                let half = 4.6;
                for y in [-half, half] {
                    let from = center + vec2(-half, y);
                    ui.painter()
                        .line_segment([from, center + vec2(half, -y)], line);
                }
            }
        }
        // Anklickbar ist auch die Ecke dahinter, damit man beim Schließen nicht zielen muss.
        let end = if close { bar.right() } else { right };
        let area = Rect::from_min_max(pos2(right - BUTTON, bar.top()), pos2(end, bar.bottom()));
        result.push((code, area));
    }
    result
}

/// Leiste nur mit Knöpfen, z. B. solange man noch nicht angemeldet ist
pub fn plain(ctx: &egui::Context) {
    let frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(0.0);
    egui::TopBottomPanel::top("leiste")
        .exact_height(40.0)
        .frame(frame)
        .show_separator_line(false)
        .show(ctx, |ui| {
            let bar = ui.max_rect();
            let buttons = buttons(ui, bar);
            publish(ctx, Some(bar), buttons);
        });
}

/// Sagt Windows, wo die Leiste ist. Am Ende jedes Bildes aufrufen.
pub fn publish(ctx: &egui::Context, title: Option<Rect>, buttons: Vec<(u32, Rect)>) {
    let scale = ctx.pixels_per_point();
    let mut areas = AREAS.lock().unwrap();
    areas.fullscreen = ctx.input(|i| i.viewport().fullscreen == Some(true));
    // Ein offenes Menü könnte über der Leiste liegen.
    areas.title = title
        .filter(|_| !egui::Popup::is_any_open(ctx))
        .map(|title| title * scale);
    areas.controls = CONTROLS.with_borrow(|controls| {
        controls
            .iter()
            .filter(|rect| title.is_some_and(|title| title.intersects(**rect)))
            .map(|rect| *rect * scale)
            .collect()
    });
    areas.buttons = buttons
        .into_iter()
        .map(|(code, rect)| (code, rect * scale))
        .collect();
    areas.edge = EDGE * ctx.native_pixels_per_point().unwrap_or(1.0);
}

impl Areas {
    /// Was ist an dieser Stelle? `None`: ganz normaler Fensterinhalt.
    fn at(&self, point: egui::Pos2, size: egui::Vec2, maximized: bool) -> Option<u32> {
        if self.fullscreen {
            return None;
        }
        if !maximized {
            let (left, right) = (point.x < self.edge, point.x >= size.x - self.edge);
            let (top, bottom) = (point.y < self.edge, point.y >= size.y - self.edge);
            let code = match (left, right, top, bottom) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, true, ..) => HTRIGHT,
                (_, _, true, _) => HTTOP,
                (.., true) => HTBOTTOM,
                _ => HTCLIENT,
            };
            if code != HTCLIENT {
                return Some(code);
            }
        }
        if let Some((code, _)) = self.buttons.iter().find(|(_, rect)| rect.contains(point)) {
            return Some(*code);
        }
        let free = self.title.is_some_and(|title| title.contains(point))
            && !self.controls.iter().any(|rect| rect.contains(point));
        free.then_some(HTCAPTION)
    }
}

fn set_hovered(code: u32) {
    if HOVERED.swap(code, Ordering::Relaxed) != code
        && let Some(ctx) = CONTEXT.get()
    {
        ctx.request_repaint();
    }
}

/// Nachrichten von Windows zur Fensterleiste. `None`: nicht zuständig.
pub fn on_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    let code = wparam.0 as u32;
    let is_button = matches!(code, HTMINBUTTON | HTMAXBUTTON | HTCLOSE);
    match message {
        WM_NCHITTEST => {
            let mut point = POINT {
                x: i32::from(lparam.0 as i16),
                y: i32::from((lparam.0 >> 16) as i16),
            };
            let mut size = RECT::default();
            let maximized = unsafe {
                let _ = ScreenToClient(window, &mut point);
                let _ = GetClientRect(window, &mut size);
                IsZoomed(window).as_bool()
            };
            let point = pos2(point.x as f32, point.y as f32);
            let size = vec2(size.right as f32, size.bottom as f32);
            let areas = AREAS.lock().ok()?;
            areas
                .at(point, size, maximized)
                .map(|code| LRESULT(code as isize))
        }
        WM_NCMOUSEMOVE => {
            set_hovered(if is_button { code } else { 0 });
            // Damit Windows Bescheid sagt, wenn die Maus die Leiste verlässt
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            None
        }
        WM_NCMOUSELEAVE => {
            set_hovered(0);
            PRESSED.store(0, Ordering::Relaxed);
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if is_button => {
            PRESSED.store(code, Ordering::Relaxed);
            if let Some(ctx) = CONTEXT.get() {
                ctx.request_repaint();
            }
            Some(LRESULT(0))
        }
        WM_NCLBUTTONUP if is_button => {
            if PRESSED.swap(0, Ordering::Relaxed) == code {
                unsafe {
                    match code {
                        HTMINBUTTON => {
                            let _ = ShowWindow(window, SW_MINIMIZE);
                        }
                        HTMAXBUTTON => {
                            let how = if IsZoomed(window).as_bool() {
                                SW_RESTORE
                            } else {
                                SW_MAXIMIZE
                            };
                            let _ = ShowWindow(window, how);
                        }
                        _ => {
                            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                set_hovered(0);
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

/// Quadratischer Knopf mit Icon für die Leiste
pub fn tool(ui: &mut Ui, icon: Icon, hint: &str, enabled: bool) -> egui::Response {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), sense);
    control(rect);
    let on = brand::fade(ui.ctx(), response.id, enabled && response.hovered());
    ui.painter()
        .rect_filled(rect, 6.0, HOVER.gamma_multiply(on));
    let gray = if enabled {
        egui::lerp(180.0..=255.0, on) as u8
    } else {
        85
    };
    icon.paint(ui.painter(), rect.center(), 18.0, Color32::from_gray(gray));
    response.on_hover_text(hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_is_where() {
        let rect = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(x, y), vec2(w, h));
        let mut areas = Areas {
            title: Some(rect(0.0, 0.0, 1000.0, 50.0)),
            controls: vec![rect(200.0, 10.0, 300.0, 30.0)],
            buttons: vec![(HTCLOSE, rect(950.0, 0.0, 50.0, 50.0))],
            edge: 6.0,
            fullscreen: false,
        };
        let size = vec2(1000.0, 700.0);
        let at = |areas: &Areas, x: f32, y: f32, max: bool| areas.at(pos2(x, y), size, max);
        assert_eq!(at(&areas, 600.0, 20.0, false), Some(HTCAPTION));
        assert_eq!(at(&areas, 300.0, 20.0, false), None);
        assert_eq!(at(&areas, 500.0, 300.0, false), None);
        assert_eq!(at(&areas, 970.0, 20.0, false), Some(HTCLOSE));
        assert_eq!(at(&areas, 999.0, 1.0, false), Some(HTTOPRIGHT));
        assert_eq!(at(&areas, 2.0, 300.0, false), Some(HTLEFT));
        // Maximiert gibt es keinen Rand, die Ecke schließt das Fenster.
        assert_eq!(at(&areas, 999.0, 1.0, true), Some(HTCLOSE));
        areas.fullscreen = true;
        assert_eq!(at(&areas, 970.0, 20.0, false), None);
    }
}
