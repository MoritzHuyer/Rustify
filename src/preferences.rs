//! Die Einstellungsseite.

use eframe::egui::{self, Align, Color32, Layout, Sense, Ui, Vec2, pos2, vec2};

use std::time::{Duration, Instant};

use crate::{
    App,
    autopilot::{self, Reaction, Scene},
    brand, desktop,
    dialogs::Dialog,
    install,
    model::{Mix, Route, plural, plural_titles},
    settings::{self, LOUDNESS},
    soloist::{Request, Status},
    ui::{self, Action, TEXT, accent, strong, weak},
    update::State,
    worker::Command,
};

const WIDTH: f32 = 720.0;
const ZOOM_STEPS: [f32; 7] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.4, 1.6];

impl App {
    pub(crate) fn settings_page(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        egui::ScrollArea::vertical()
            .id_salt("einstellungen")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.set_max_width(WIDTH.min(ui.available_width()));
                ui.spacing_mut().button_padding = vec2(12.0, 6.0);
                ui.add_space(14.0);
                ui.label(strong("Settings", 26.0));
                let before = self.prefs.clone();
                self.look(ui);
                self.playing(ui, actions);
                self.autopilot(ui);
                self.program(ui);
                self.updates(ui);
                self.data(ui);
                shortcuts(ui);
                account(ui, actions);
                about(ui);
                ui.add_space(24.0);

                if self.prefs != before {
                    self.apply_prefs(ui.ctx());
                    if self.prefs.updates && !before.updates {
                        self.send(Command::CheckUpdate(false));
                    }
                    if self.prefs.loudness != before.loudness {
                        self.send(Command::Sound(Request::Restart));
                    }
                }
            });
    }

    /// Speichert die Einstellungen und wendet sie an.
    pub(crate) fn apply_prefs(&mut self, ctx: &egui::Context) {
        ui::choose_color(ctx, &self.prefs.color);
        brand::set_motion(self.prefs.motion);
        ctx.set_zoom_factor(self.prefs.zoom);
        desktop::show_tray(self.prefs.background, ctx, &self.commands);
        if let Err(error) = self.prefs.save() {
            self.show_message(format!("Couldn't save your settings: {error}"));
        }
    }

    fn look(&mut self, ui: &mut Ui) {
        card(ui, "Appearance", |ui| {
            row(
                ui,
                "Color",
                "For whatever is playing or switched on",
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // Die Zeile füllt sich von rechts, darum rückwärts.
                    for (name, color) in ui::COLORS.into_iter().rev() {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(26.0, 28.0), Sense::click());
                        ui.painter().circle_filled(rect.center(), 9.0, color);
                        if color == accent() || response.hovered() {
                            ui.painter().circle_stroke(rect.center(), 12.0, (1.5, TEXT));
                        }
                        if response.on_hover_text(name).clicked() {
                            self.prefs.color = name.into();
                        }
                    }
                },
            );
            let hint = "The logo moves to the music, pages fade in softly";
            row(ui, "Animations", hint, |ui| {
                toggle(ui, &mut self.prefs.motion);
            });
            row(ui, "Size", "Text, images and buttons", |ui| {
                let zoom = self.prefs.zoom;
                let larger = ZOOM_STEPS.into_iter().find(|step| *step > zoom + 0.01);
                let smaller = ZOOM_STEPS
                    .into_iter()
                    .rev()
                    .find(|step| *step < zoom - 0.01);
                if ui
                    .add_enabled(larger.is_some(), egui::Button::new("+"))
                    .clicked()
                {
                    self.prefs.zoom = larger.unwrap_or(zoom);
                }
                ui.add_sized(
                    [48.0, 20.0],
                    egui::Label::new(strong(format!("{:.0} %", zoom * 100.0), 14.0)),
                );
                if ui
                    .add_enabled(smaller.is_some(), egui::Button::new("–"))
                    .clicked()
                {
                    self.prefs.zoom = smaller.unwrap_or(zoom);
                }
            });
        });
    }

    fn playing(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        card(ui, "Music", |ui| {
            let status = match &self.setup.sound.status {
                Status::Ready => "Connected and ready",
                Status::Starting => "Starting …",
                Status::Downloading => "Downloading …",
                Status::NeedsPairing => "Pick Rustify as the device in Spotify",
                Status::Stopped => "Not set up yet",
                Status::Failed(_) => "Something went wrong",
            };
            row(ui, "Sound", status, |ui| {
                if ui.button("Set up").clicked() {
                    self.setup.open = true;
                }
            });
            let hint = "Keeps songs at a similar volume. Changing this restarts the sound.";
            row(ui, "Normalize volume", hint, |ui| {
                let label = |value: &str| {
                    LOUDNESS
                        .iter()
                        .find(|(v, _)| *v == value)
                        .map_or("", |(_, l)| l)
                };
                egui::ComboBox::from_id_salt("angleichen")
                    .selected_text(label(&self.prefs.loudness))
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for (value, label) in LOUDNESS {
                            ui.selectable_value(&mut self.prefs.loudness, value.to_string(), label);
                        }
                    });
            });
            let hint = "Opens with your last song and queue";
            row(ui, "Pick up where you left off", hint, |ui| {
                toggle(ui, &mut self.prefs.resume)
            });
            let hint = "Plays similar songs when a playlist or album ends";
            row(ui, "Endless music", hint, |ui| {
                toggle(ui, &mut self.prefs.endless)
            });
            let blocked = &self.library.blocked;
            let count = format!(
                "Always skipped: {}, {}",
                plural_titles(blocked.tracks.len()),
                plural(blocked.artists.len(), "artist")
            );
            row(ui, "Blocked", &count, |ui| {
                if ui.button("View").clicked() {
                    actions.push(Action::Go(Route::Blocked));
                }
            });
        });
    }

    /// Alles zum Autopiloten. Solange er aus ist, steht hier nur der Schalter.
    fn autopilot(&mut self, ui: &mut Ui) {
        let before = self.autopilot.clone();
        card(ui, "Autopilot", |ui| {
            let hint = "Makes room when someone talks and plays your own music for a game";
            row(ui, "Use Autopilot", hint, |ui| {
                toggle(ui, &mut self.autopilot.on);
            });
            if !self.autopilot.on {
                return;
            }
            // Der Stand ändert sich auch, ohne dass jemand die Maus bewegt.
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            let status = autopilot::status();
            let name = autopilot::pretty;
            let now = match (&status.paused_by, &status.lowered_by, &status.scene) {
                (Some(by), _, _) => format!("Paused for {}", name(by)),
                (_, Some(by), _) => format!("Quieter for {}", name(by)),
                (_, _, Some(scene)) => format!("{scene} is open"),
                _ => "Nothing to do".into(),
            };
            row(ui, "Right now", &now, |_| {});
            row(ui, "Quieter means", "How loud the music stays", |ui| {
                percent(ui, "leiser", &mut self.autopilot.quiet, 90.0);
            });

            section(
                ui,
                "When these apps make a sound",
                "Rustify only checks how loud an app is. It never listens in or records.",
            );
            let mut programs = status.programs;
            programs.extend(self.autopilot.programs.keys().cloned());
            if programs.is_empty() {
                ui.label(weak("Apps show up here once they play sound.", 13.0));
            }
            for program in programs {
                let old = self.autopilot.reaction(&program);
                let mut reaction = old;
                row(ui, &name(&program), &program, |ui| {
                    let label = Reaction::ALL.iter().find(|(value, _)| *value == old);
                    egui::ComboBox::from_id_salt(("reaktion", &program))
                        .selected_text(label.map_or("", |(_, label)| label))
                        .width(130.0)
                        .show_ui(ui, |ui| {
                            for (value, label) in Reaction::ALL {
                                ui.selectable_value(&mut reaction, value, label);
                            }
                        });
                });
                if reaction != old {
                    self.autopilot.programs.insert(program, reaction);
                }
            }

            section(
                ui,
                "Music for a game or app",
                "Starts when you open it. Close it and your old music comes back.",
            );
            self.scenes(ui);
        });
        if self.autopilot != before {
            if let Err(error) = self.autopilot.save() {
                self.show_message(format!("Couldn't save your settings: {error}"));
            }
            autopilot::configure(self.autopilot.clone(), &self.commands);
        }
    }

    fn scenes(&mut self, ui: &mut Ui) {
        let mut choices = vec![
            (Route::Liked, "Liked Songs".to_string()),
            (Route::Mix(Mix::Discover), "Discover".to_string()),
        ];
        let own = self.library.lists.iter();
        choices.extend(own.map(|list| (Route::Own(list.id.clone()), list.name.clone())));
        let playlists = self.playlists.iter().flatten();
        choices.extend(playlists.map(|card| (card.route.clone(), card.title.clone())));

        let mut remove = None;
        for (index, scene) in self.autopilot.scenes.iter_mut().enumerate() {
            wide_row(ui, 312.0, &scene.name, &scene.program, |ui| {
                // Auswahlfelder sitzen etwas tiefer als Knöpfe, so stehen alle auf einer Linie.
                let (place, _) = ui.allocate_exact_size(vec2(72.0, 26.0), Sense::hover());
                let button = egui::Button::new("Remove");
                if ui.put(place.translate(vec2(0.0, 4.0)), button).clicked() {
                    remove = Some(index);
                }
                percent(ui, ("spiel", index), &mut scene.volume, 78.0);
                const KEEP: &str = "Same music";
                let chosen = scene.music.as_ref().map_or(KEEP, |(_, name)| name);
                egui::ComboBox::from_id_salt(("musik", index))
                    .selected_text(chosen)
                    .width(130.0)
                    .truncate()
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut scene.music, None, KEEP);
                        for choice in &choices {
                            ui.selectable_value(&mut scene.music, Some(choice.clone()), &choice.1);
                        }
                    });
            });
        }
        if let Some(index) = remove {
            self.autopilot.scenes.remove(index);
        }

        row(
            ui,
            "Add a game or app",
            "Open it first, then pick it here",
            |ui| {
                ui.menu_button("Add", |ui| {
                    let fresh = |at: &Instant| at.elapsed() < Duration::from_secs(2);
                    if !self.open_programs.as_ref().is_some_and(|(at, _)| fresh(at)) {
                        self.open_programs = Some((Instant::now(), autopilot::open_programs()));
                    }
                    let scenes = &mut self.autopilot.scenes;
                    let open = self.open_programs.iter().flat_map(|(_, list)| list);
                    let new: Vec<_> = open
                        .filter(|(program, _)| scenes.iter().all(|scene| scene.program != *program))
                        .collect();
                    if new.is_empty() {
                        ui.label(weak("No other apps are open.", 13.0));
                    }
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for (program, name) in new {
                                if ui.button(name).on_hover_text(program).clicked() {
                                    scenes.push(Scene {
                                        program: program.clone(),
                                        name: name.clone(),
                                        music: None,
                                        volume: 1.0,
                                    });
                                    ui.close();
                                }
                            }
                        });
                });
            },
        );
    }

    fn program(&mut self, ui: &mut Ui) {
        card(ui, "App", |ui| {
            let hint =
                "Music keeps playing when you close the window. Rustify stays next to the clock.";
            row(ui, "Keep running in the background", hint, |ui| {
                toggle(ui, &mut self.prefs.background);
            });
            let hint = "Rustify waits next to the clock until you open it";
            row(ui, "Start with Windows", hint, |ui| {
                let before = self.autostart;
                toggle(ui, &mut self.autostart);
                if self.autostart != before
                    && let Err(error) = desktop::set_autostart(self.autostart)
                {
                    self.autostart = before;
                    self.show_message(format!("Couldn't change this: {error}"));
                }
            });
            if !install::is_installed_copy() {
                let hint = "Adds Rustify to the Start menu like any other app";
                row(ui, "Install on this PC", hint, |ui| {
                    if ui.button("Install").clicked()
                        && let Err(error) = install::open_setup()
                    {
                        self.show_message(format!("Couldn't open the setup: {error}"));
                    }
                });
            }
        });
    }

    fn updates(&mut self, ui: &mut Ui) {
        const VERSION: &str = env!("CARGO_PKG_VERSION");
        card(ui, "Updates", |ui| {
            let status = match &self.update {
                State::Idle => format!("You have version {VERSION}"),
                State::Checking => "Looking for a new version …".into(),
                State::UpToDate => format!("You have the latest version ({VERSION})"),
                State::Downloading(version) => format!("Downloading version {version} …"),
                State::Ready(version) => format!("Version {version} is ready"),
                State::Failed(message) => message.clone(),
            };
            row(ui, "Rustify", &status, |ui| match &self.update {
                State::Ready(_) => {
                    if ui.button("Restart and update").clicked() {
                        self.install_update();
                    }
                }
                State::Checking | State::Downloading(_) => {
                    ui.spinner();
                }
                _ => {
                    if ui.button("Check for updates").clicked() {
                        self.send(Command::CheckUpdate(true));
                    }
                }
            });
            let hint = "Checks every hour and installs new versions the next time Rustify starts";
            row(ui, "Update automatically", hint, |ui| {
                toggle(ui, &mut self.prefs.updates);
            });
        });
    }

    fn data(&mut self, ui: &mut Ui) {
        card(ui, "Your data", |ui| {
            let hint = "Used for your recap, mixes and Discover. It never leaves this PC.";
            row(ui, "Keep listening history", hint, |ui| {
                toggle(ui, &mut self.prefs.history)
            });
            row(
                ui,
                "Delete listening history",
                "Your recap starts over",
                |ui| {
                    if ui.button("Delete").clicked() {
                        self.dialog = Some(Dialog::ClearHistory);
                    }
                },
            );
            row(
                ui,
                "Data folder",
                "Local playlists, history and settings",
                |ui| {
                    if ui.button("Open").clicked() {
                        let folder = settings::data_dir();
                        let _ = std::process::Command::new("explorer").arg(folder).spawn();
                    }
                },
            );
        });
    }
}

fn shortcuts(ui: &mut Ui) {
    card(ui, "Keyboard shortcuts", |ui| {
        let keys = [
            ("Space", "Play or pause"),
            ("Ctrl + Right", "Next song"),
            ("Ctrl + Left", "Previous song"),
            ("Ctrl + F", "Search"),
            ("Ctrl + L", "Like the current song"),
            ("Ctrl + M", "Mini player"),
            ("F11", "Full screen with lyrics"),
            ("Ctrl + ,", "Settings"),
        ];
        egui::Grid::new("kuerzel")
            .num_columns(4)
            .spacing(vec2(22.0, 9.0))
            .show(ui, |ui| {
                for pair in keys.chunks(2) {
                    for (key, meaning) in pair {
                        ui.label(strong(*key, 13.5));
                        ui.label(weak(*meaning, 13.5));
                    }
                    ui.end_row();
                }
            });
    });
}

fn account(ui: &mut Ui, actions: &mut Vec<Action>) {
    card(ui, "Account", |ui| {
        let hint = "Your local playlists stay on this PC when you log out";
        row(ui, "Connected to Spotify", hint, |ui| {
            if ui.button("Log out").clicked() {
                actions.push(Action::Do(Command::Logout));
            }
        });
    });
}

fn about(ui: &mut Ui) {
    card(ui, "About Rustify", |ui| {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(ui::logo(ui.ctx())).fit_to_exact_size(Vec2::splat(64.0)));
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.add_space(4.0);
                ui.label(strong(
                    format!("Rustify {}", env!("CARGO_PKG_VERSION")),
                    17.0,
                ));
                ui.label(weak(
                    "A fast music player, written in Rust. Rustify is an independent project and isn't affiliated with Spotify.",
                    13.0,
                ));
            });
        });
    });
}

// ---------- Bausteine ----------

fn card(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) {
    ui.add_space(18.0);
    ui.label(strong(title, 17.0));
    ui.add_space(4.0);
    egui::Frame::new()
        .fill(Color32::from_gray(33))
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 10.0;
            content(ui);
        });
}

/// Überschrift innerhalb einer Karte
fn section(ui: &mut Ui, title: &str, hint: &str) {
    ui.add_space(4.0);
    ui.separator();
    ui.label(strong(title, 14.5));
    ui.label(weak(hint, 12.5));
}

/// Auswahl in Zehnerschritten
fn percent(ui: &mut Ui, id: impl std::hash::Hash, value: &mut f32, width: f32) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(format!("{:.0} %", *value * 100.0))
        .width(width)
        .show_ui(ui, |ui| {
            for step in (1..=10).rev() {
                let step = step as f32 / 10.0;
                ui.selectable_value(value, step, format!("{:.0} %", step * 100.0));
            }
        });
}

/// Links Name und Erklärung, rechts der Schalter.
fn row(ui: &mut Ui, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    wide_row(ui, 230.0, title, hint, control);
}

/// `space`: Platz für alles, was rechts steht
fn wide_row(ui: &mut Ui, space: f32, title: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let width = (ui.available_width() - space).max(120.0);
        ui.allocate_ui_with_layout(vec2(width, 40.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(strong(title, 14.5));
            ui.label(weak(hint, 12.5));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

fn toggle(ui: &mut Ui, on: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let position = ui.ctx().animate_bool(response.id, *on);
    let color = if *on {
        accent()
    } else {
        Color32::from_gray(80)
    };
    ui.painter().rect_filled(rect, 11.0, color);
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, position);
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 8.0, Color32::WHITE);
    response.on_hover_cursor(egui::CursorIcon::PointingHand);
}
