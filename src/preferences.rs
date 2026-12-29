//! Die Einstellungsseite.

use eframe::egui::{self, Align, Color32, Layout, Rect, Sense, Ui, Vec2, pos2, vec2};

use std::time::{Duration, Instant};

use crate::{
    App,
    autopilot::{self, Reaction, Scene},
    brand, desktop,
    dialogs::Dialog,
    discord, equalizer,
    hotkeys::{self, Corner, Note, Popup, Shortcut, Task},
    install, local,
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
                self.local_files(ui, actions);
                self.autopilot(ui);
                self.everywhere(ui);
                self.program(ui);
                self.updates(ui);
                self.data(ui, actions);
                shortcuts(ui);
                account(ui, actions);
                about(ui);
                ui.add_space(24.0);

                if self.prefs != before {
                    self.apply_prefs(ui.ctx());
                    if self.prefs.updates && !before.updates {
                        self.send(Command::CheckUpdate(false));
                    }
                    if self.prefs.discord != before.discord {
                        discord::configure(self.prefs.discord);
                        discord::tell(&self.player);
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
            let hint = if self.equalizer.on {
                format!("On · {}", self.equalizer.preset())
            } else {
                "Off · more bass, clearer voices or your own sound".into()
            };
            row(ui, "Equalizer", &hint, |ui| {
                if ui.button("Open").clicked() {
                    self.equalizer_open = true;
                }
            });
            let hint = "Opens with your last song and queue";
            row(ui, "Pick up where you left off", hint, |ui| {
                toggle(ui, &mut self.prefs.resume)
            });
            let hint = "Plays similar songs when a playlist or album ends";
            row(ui, "Endless music", hint, |ui| {
                toggle(ui, &mut self.prefs.endless)
            });
            let hint = "Friends see your current song in your Discord profile";
            row(ui, "Show on Discord", hint, |ui| {
                toggle(ui, &mut self.prefs.discord)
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

    /// Ordner mit eigener Musik
    fn local_files(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let mut remove = None;
        card(ui, "Local files", |ui| {
            let hint = "Play music from this PC. New songs in a folder show up by themselves.";
            row(ui, "Your own music", hint, |ui| {
                for (label, folders) in [("Add folder", true), ("Add files", false)] {
                    if ui.button(label).clicked() {
                        let list = None;
                        actions.push(Action::PickFiles { folders, list });
                    }
                }
            });
            for (index, (folder, count)) in self.folders.iter().enumerate() {
                let name = folder.file_name().unwrap_or(folder.as_os_str());
                let hint = format!("{} · {}", plural_titles(*count), folder.display());
                row(ui, &name.to_string_lossy(), &hint, |ui| {
                    if ui.button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
            }
        });
        if let Some(index) = remove {
            let result = local::remove_folder(&self.folders[index].0);
            self.files_removed(ui.ctx(), result);
        }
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

    /// Tasten und Einblendung, die auch in Spielen gehen
    fn everywhere(&mut self, ui: &mut Ui) {
        let before = self.hotkeys.clone();
        card(ui, "In games and other apps", |ui| {
            let hint = "Control your music without leaving your game";
            row(ui, "Shortcuts that work everywhere", hint, |ui| {
                toggle(ui, &mut self.hotkeys.on);
            });
            if self.hotkeys.on {
                self.choose_key(ui);
                for (index, (_, name)) in Task::ALL.into_iter().enumerate() {
                    self.key_row(ui, index, name);
                }
            }
            let hint = "A small card in the corner, also on top of most games";
            row(ui, "Show the current song", hint, |ui| {
                choice(
                    ui,
                    "einblendung",
                    &mut self.hotkeys.popup,
                    &Popup::ALL,
                    140.0,
                );
            });
            if self.hotkeys.popup != Popup::Off {
                row(ui, "Corner", "On the screen you're using", |ui| {
                    choice(ui, "ecke", &mut self.hotkeys.corner, &Corner::ALL, 100.0);
                    if ui.button("Try it").clicked() {
                        hotkeys::tell(Note::Preview);
                    }
                });
            }
        });
        if !self.hotkeys.on {
            self.choosing_key = None;
        }
        if self.hotkeys != before {
            if let Err(error) = self.hotkeys.save() {
                self.show_message(format!("Couldn't save your settings: {error}"));
            }
            hotkeys::configure(self.hotkeys.clone(), &self.commands);
            hotkeys::tell(Note::Player(self.player.clone()));
        }
    }

    fn key_row(&mut self, ui: &mut Ui, index: usize, name: &str) {
        let choosing = self.choosing_key == Some(index);
        let hint = if choosing {
            "Press the new keys. Esc cancels, Backspace removes them."
        } else if hotkeys::is_taken(index) {
            "Another app already uses these keys. Pick different ones."
        } else {
            ""
        };
        let label = match &self.hotkeys.keys[index] {
            _ if choosing => "Press keys …".into(),
            Some(shortcut) => shortcut.label(),
            None => "None".into(),
        };
        row(ui, name, hint, |ui| {
            let button = egui::Button::new(label).selected(choosing);
            if ui.add(button.min_size(vec2(160.0, 26.0))).clicked() {
                self.choosing_key = (!choosing).then_some(index);
                hotkeys::tell(Note::Hold(!choosing));
            }
        });
    }

    /// Wartet auf die neue Tastenkombination.
    fn choose_key(&mut self, ui: &Ui) {
        let Some(index) = self.choosing_key else {
            return;
        };
        let pressed = ui.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        match (key, Shortcut::new(key, modifiers)) {
            (egui::Key::Escape, _) => {}
            (egui::Key::Backspace, _) => self.hotkeys.assign(index, None),
            (_, Some(shortcut)) => self.hotkeys.assign(index, Some(shortcut)),
            (_, None) => {
                self.show_message(
                    "Use Ctrl or Alt together with a letter, number or arrow.".into(),
                );
                return;
            }
        }
        self.stop_choosing_key();
    }

    pub(crate) fn stop_choosing_key(&mut self) {
        self.choosing_key = None;
        hotkeys::tell(Note::Hold(false));
    }

    /// Das Fenster mit den Klangreglern
    pub(crate) fn equalizer_window(&mut self, ctx: &egui::Context) {
        let before = self.equalizer.clone();
        let mut open = true;
        let frame = egui::Frame::popup(&ctx.style()).inner_margin(18.0);
        let window = egui::Modal::new("equalizer".into()).frame(frame);
        let modal = window.show(ctx, |ui| {
            ui.set_width(560.0);
            ui.spacing_mut().button_padding = vec2(12.0, 6.0);
            let hint = if equalizer::has_failed() {
                "This PC doesn't let Rustify change the sound right now."
            } else {
                "Only changes the music in Rustify, nothing else on your PC"
            };
            row(ui, "Equalizer", hint, |ui| {
                toggle(ui, &mut self.equalizer.on);
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (index, hertz) in equalizer::BANDS.into_iter().enumerate() {
                    let on = self.equalizer.on;
                    let old = self.equalizer.bands[index];
                    if let Some(value) = band(ui, index, hertz, old, on) {
                        self.equalizer.bands[index] = value;
                        // Wer an einem Regler zieht, will ihn auch hören.
                        self.equalizer.on = true;
                    }
                }
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("klang")
                    .selected_text(self.equalizer.preset())
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for (name, bands) in equalizer::PRESETS {
                            if ui
                                .selectable_label(self.equalizer.bands == bands, name)
                                .clicked()
                            {
                                self.equalizer.bands = bands;
                                self.equalizer.on = true;
                            }
                        }
                    });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        open = false;
                    }
                });
            });
        });
        self.equalizer_open = open && !modal.should_close();
        if self.equalizer != before {
            equalizer::configure(self.equalizer.clone());
            self.equalizer_changed = true;
            if self.equalizer.on != before.on {
                self.save_equalizer();
            }
        }
        // Beim Ziehen nicht ständig speichern, erst beim Loslassen.
        if self.equalizer_changed && (!self.equalizer_open || !ctx.input(|i| i.pointer.any_down()))
        {
            self.save_equalizer();
        }
    }

    fn save_equalizer(&mut self) {
        self.equalizer_changed = false;
        if let Err(error) = self.equalizer.save() {
            self.show_message(format!("Couldn't save your settings: {error}"));
        }
        // Den Lautstärkemixer bedient der Thread vom Autopiloten.
        autopilot::configure(self.autopilot.clone(), &self.commands);
    }

    fn scenes(&mut self, ui: &mut Ui) {
        let mut choices = vec![
            (Route::Liked, "Liked Songs".to_string()),
            (Route::Local, "Local files".to_string()),
            (Route::Mix(Mix::Discover), "Discover".to_string()),
        ];
        let smart = self.library.smart.iter();
        choices.extend(smart.map(|list| (Route::Smart(list.id.clone()), list.name.clone())));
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

    fn data(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        card(ui, "Your data", |ui| {
            let hint = "Used for your recap, mixes and Discover. It never leaves this PC.";
            row(ui, "Keep listening history", hint, |ui| {
                toggle(ui, &mut self.prefs.history)
            });
            row(
                ui,
                "Import from Spotify",
                "Adds what you played before Rustify to your recap",
                |ui| {
                    if ui.button("Import").clicked() {
                        actions.push(Action::ImportHistory);
                    }
                },
            );
            row(
                ui,
                "Delete listening history",
                "Your recap starts over, imported history included",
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

/// Auswahl aus einer festen Liste
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    value: &mut T,
    all: &[(T, &str)],
    width: f32,
) {
    let label = all.iter().find(|(other, _)| other == value);
    egui::ComboBox::from_id_salt(id)
        .selected_text(label.map_or("", |(_, label)| label))
        .width(width)
        .show_ui(ui, |ui| {
            for (other, label) in all {
                ui.selectable_value(value, *other, *label);
            }
        });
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
            if hint.is_empty() {
                // Ohne Erklärung steht der Name auf Höhe des Knopfs.
                ui.add_space(9.0);
                ui.label(strong(title, 14.5));
            } else {
                ui.label(strong(title, 14.5));
                ui.label(weak(hint, 12.5));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
}

/// Ein senkrechter Klangregler. Liefert den neuen Wert, Doppelklick setzt ihn auf 0.
fn band(ui: &mut Ui, index: usize, hertz: f32, value: f32, on: bool) -> Option<f32> {
    const RANGE: f32 = equalizer::RANGE;
    let (rect, _) = ui.allocate_exact_size(vec2(56.0, 214.0), Sense::hover());
    let line = Rect::from_center_size(rect.center(), vec2(4.0, 160.0));
    let area = line.expand2(vec2(22.0, 10.0));
    let response = ui.interact(
        area,
        ui.id().with(("regler", index)),
        Sense::click_and_drag(),
    );
    let place = |value: f32| egui::remap(value, -RANGE..=RANGE, line.bottom()..=line.top());

    let active = response.hovered() || response.dragged();
    let color = if on {
        accent()
    } else {
        Color32::from_gray(110)
    };
    let painter = ui.painter();
    painter.rect_filled(line, 2.0, Color32::from_gray(75));
    let zero = Rect::from_center_size(line.center(), vec2(14.0, 1.0));
    painter.rect_filled(zero, 0.0, Color32::from_gray(110));
    let filled = Rect::from_two_pos(
        pos2(line.left(), place(0.0)),
        pos2(line.right(), place(value)),
    );
    painter.rect_filled(filled, 2.0, color);
    let knob = pos2(line.center().x, place(value));
    painter.circle_filled(knob, if active { 8.0 } else { 7.0 }, Color32::WHITE);
    let write = |y: f32, text: String, color: Color32| {
        let font = egui::FontId::proportional(12.0);
        let at = pos2(line.center().x, y);
        painter.text(at, egui::Align2::CENTER_CENTER, text, font, color);
    };
    let number = if value == 0.0 {
        "0".into()
    } else {
        format!("{value:+.0}")
    };
    write(
        rect.top() + 8.0,
        number,
        if on { TEXT } else { Color32::from_gray(150) },
    );
    let name = if hertz < 1000.0 {
        format!("{hertz:.0}")
    } else {
        format!("{:.0}k", hertz / 1000.0)
    };
    write(rect.bottom() - 8.0, name, Color32::from_gray(150));

    if response.double_clicked() {
        return Some(0.0).filter(|new| *new != value);
    }
    let wheel = ui::scrolled(ui, area).map(|step| value + (step * 20.0).round());
    let dragged = (response.dragged() || response.clicked())
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|at| egui::remap(at.y, line.bottom()..=line.top(), -RANGE..=RANGE).round());
    let new = dragged.or(wheel)?.clamp(-RANGE, RANGE);
    (new != value).then_some(new)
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
