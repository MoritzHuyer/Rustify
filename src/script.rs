//! Nur in der Testversion: bedient Rustify über eine Textdatei (Umgebungsvariable RUSTIFY_SCRIPT).
//! So lassen sich alle Seiten prüfen, ohne die echte Maus zu benutzen. Eine Zeile pro Schritt:
//! `wait ms`, `move x y`, `click x y`, `rclick x y`, `wheel n`, `type text`, `key Name`,
//! `hover datei`, `drop datei` (wie aus dem Explorer), `shot datei.png`, `quit`

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use eframe::egui::{self, Event, PointerButton, pos2};

#[derive(Default)]
pub struct Script {
    steps: VecDeque<String>,
    wait_until: Option<Instant>,
    pointer: egui::Pos2,
    release: Option<PointerButton>,
    /// Schwebt über dem Fenster
    hovering: Vec<egui::HoveredFile>,
}

impl Script {
    pub fn from_env() -> Self {
        let text = std::env::var("RUSTIFY_SCRIPT")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok());
        Self {
            steps: text.unwrap_or_default().lines().map(String::from).collect(),
            ..Self::default()
        }
    }

    pub fn run(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        for event in &input.events {
            if let Event::Screenshot {
                image, user_data, ..
            } = event
                && let Some(path) = user_data
                    .data
                    .as_ref()
                    .and_then(|d| d.downcast_ref::<String>())
            {
                let [width, height] = image.size.map(|size| size as u32);
                let _ = image::save_buffer(
                    path,
                    image.as_raw(),
                    width,
                    height,
                    image::ExtendedColorType::Rgba8,
                );
            }
        }
        if self.steps.is_empty() && self.release.is_none() {
            return;
        }
        input.hovered_files.extend(self.hovering.iter().cloned());
        // Die echte Maus soll den Ablauf nicht stören.
        input.events.retain(|event| {
            !matches!(
                event,
                Event::PointerMoved(_) | Event::PointerGone | Event::PointerButton { .. }
            )
        });
        input.focused = true;
        if let Some(window) = input.viewports.get_mut(&input.viewport_id) {
            window.focused = Some(true);
        }
        if let Some(button) = self.release.take() {
            input.events.push(self.button(button, false));
            self.wait(150);
            return;
        }
        if self.wait_until.is_some_and(|until| until > Instant::now()) {
            return;
        }
        let Some(step) = self.steps.pop_front() else {
            return;
        };
        let (name, rest) = step.split_once(' ').unwrap_or((&step, ""));
        let numbers: Vec<f32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
        match (name, numbers.as_slice()) {
            ("wait", [ms]) => self.wait(*ms as u64),
            ("hover", _) => self.hovering.push(egui::HoveredFile {
                path: Some(rest.into()),
                ..Default::default()
            }),
            ("drop", _) => {
                self.hovering.clear();
                input.dropped_files.push(egui::DroppedFile {
                    path: Some(rest.into()),
                    ..Default::default()
                });
            }
            ("move", [x, y]) => self.point(input, *x, *y),
            ("click" | "rclick", [x, y]) => {
                self.point(input, *x, *y);
                let press = if name == "click" { "press" } else { "rpress" };
                self.steps.push_front(press.into());
                self.wait(60);
            }
            ("press" | "rpress", _) => {
                let button = if name == "press" {
                    PointerButton::Primary
                } else {
                    PointerButton::Secondary
                };
                input.events.push(self.button(button, true));
                self.release = Some(button);
            }
            // Ziehen: `down x y`, dann `move x y`, dann `up`
            ("down", [x, y]) => {
                self.point(input, *x, *y);
                self.steps.push_front("hold".into());
                self.wait(60);
            }
            // Zwei Klicks, so schnell wie von Hand
            ("double", [x, y]) => {
                self.point(input, *x, *y);
                for step in ["up", "hold", "up", "hold"] {
                    self.steps.push_front(step.into());
                }
                self.wait(60);
            }
            ("hold" | "up", _) => {
                let button = self.button(PointerButton::Primary, name == "hold");
                input.events.push(button);
                self.wait(60);
            }
            ("wheel", [lines]) => input.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, *lines),
                modifiers: Default::default(),
            }),
            ("type", _) => input.events.push(Event::Text(rest.into())),
            ("key", _) => {
                // Auch mit gehaltenen Tasten: `key Ctrl+Alt+Right`
                let (held, name) = rest.rsplit_once('+').unwrap_or(("", rest));
                let modifiers = egui::Modifiers {
                    alt: held.contains("Alt"),
                    ctrl: held.contains("Ctrl"),
                    shift: held.contains("Shift"),
                    mac_cmd: false,
                    command: held.contains("Ctrl"),
                };
                if let Some(key) = egui::Key::from_name(name) {
                    for pressed in [true, false] {
                        input.events.push(Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers,
                        });
                    }
                }
            }
            ("shot", _) => {
                let data = egui::UserData::new(rest.to_string());
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(data));
                self.wait(150);
            }
            ("quit", _) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => eprintln!("Unbekannter Schritt: {step}"),
        }
    }

    /// Solange Schritte offen sind, weiter zeichnen.
    pub fn keep_running(&self, ctx: &egui::Context) {
        if !self.steps.is_empty() || self.release.is_some() {
            // Beim Warten nicht dauernd neu zeichnen, sonst stimmen Messungen nicht.
            let left = self
                .wait_until
                .map(|until| until.saturating_duration_since(Instant::now()));
            let soon = Duration::from_millis(16);
            ctx.request_repaint_after(left.unwrap_or_default().max(soon));
        }
    }

    fn wait(&mut self, ms: u64) {
        self.wait_until = Some(Instant::now() + Duration::from_millis(ms));
    }

    fn point(&mut self, input: &mut egui::RawInput, x: f32, y: f32) {
        self.pointer = pos2(x, y);
        input.events.push(Event::PointerMoved(self.pointer));
    }

    fn button(&self, button: PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos: self.pointer,
            button,
            pressed,
            modifiers: Default::default(),
        }
    }
}
