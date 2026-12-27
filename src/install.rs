//! Installieren und Entfernen. Die Setup-Datei ist dasselbe Programm unter anderem Namen:
//! Heißt es "…Setup.exe", zeigt es statt des Players dieses Fenster.
//! Alles passiert nur für den angemeldeten Nutzer, darum sind keine Admin-Rechte nötig.

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{Receiver, channel},
};

use eframe::egui::{self, RichText, vec2};
use windows_registry::CURRENT_USER;

use crate::{desktop, settings, single, ui, update};

const UNINSTALL_LIST: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL: &str = "--entfernen";
const SETUP: &str = "--einrichten";
const UPDATE: &str = "--aktualisieren";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Name in Startmenü und App-Liste. Beim Testen ein anderer, damit nichts durcheinanderkommt.
pub fn name() -> &'static str {
    if settings::is_test() {
        "Rustify Test"
    } else {
        "Rustify"
    }
}

fn folder() -> PathBuf {
    if settings::is_test() {
        return settings::data_dir().join("installiert");
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Programs")
        .join("Rustify")
}

/// Hier liegt das installierte Programm.
pub fn program() -> PathBuf {
    folder().join("Rustify.exe")
}

/// Läuft gerade die installierte Fassung?
pub fn is_installed_copy() -> bool {
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    std::env::current_exe().is_ok_and(|exe| same(&exe, &program()))
}

fn start_menu_link() -> Option<PathBuf> {
    let programs = dirs::config_dir()?.join(r"Microsoft\Windows\Start Menu\Programs");
    Some(programs.join(format!("{}.lnk", name())))
}

fn desktop_link() -> Option<PathBuf> {
    Some(dirs::desktop_dir()?.join(format!("{}.lnk", name())))
}

/// Öffnet das Setup-Fenster als eigenes Programm.
pub fn open_setup() -> std::io::Result<()> {
    Command::new(std::env::current_exe()?)
        .arg(SETUP)
        .spawn()
        .map(|_| ())
}

/// Startet ein bereitliegendes Update. Es beendet Rustify, ersetzt es und öffnet es wieder.
/// `Ok(false)`: Es liegt keins bereit.
pub fn start_update(hidden: bool) -> std::io::Result<bool> {
    let Some(program) = update::take_ready() else {
        return Ok(false);
    };
    let background = hidden.then_some(desktop::IN_BACKGROUND);
    let mut command = Command::new(program);
    command.arg(UPDATE).args(background).spawn().map(|_| true)
}

/// Läuft in der neuen Fassung, ganz ohne Fenster.
fn run_update() {
    let result = install(false);
    update::save_result(&result);
    // Auch wenn es nicht geklappt hat, soll Rustify wieder da sein.
    let background = std::env::args().skip(2);
    let _ = Command::new(program()).args(background).spawn();
}

// ---------- Die eigentliche Arbeit ----------

fn install(with_desktop_link: bool) -> Result<(), String> {
    ask_to_close()?;
    let source = std::env::current_exe().map_err(|e| e.to_string())?;
    let program = program();
    if !is_installed_copy() {
        fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
        // Erst daneben kopieren: Bricht es ab, bleibt die alte Fassung heil.
        let new = program.with_extension("neu");
        fs::copy(&source, &new)
            .and_then(|_| replace(&new, &program))
            .map_err(|e| format!("Couldn't copy Rustify: {e}"))?;
    }
    if let Some(link) = start_menu_link() {
        desktop::create_shortcut(&link, &program)?;
    }
    if with_desktop_link && let Some(link) = desktop_link() {
        desktop::create_shortcut(&link, &program)?;
    }
    // Ein Autostart von früher soll auf die installierte Fassung zeigen.
    if desktop::autostart() {
        desktop::set_autostart(true)?;
    }
    register(&program).map_err(|e| format!("Couldn't add Rustify to your apps: {e}"))
}

/// Windows gibt die alte Datei manchmal erst kurz nach dem Beenden frei.
fn replace(new: &Path, program: &Path) -> std::io::Result<()> {
    for _ in 0..10 {
        if fs::rename(new, program).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    fs::rename(new, program)
}

/// Eintrag unter "Installierte Apps" in den Windows-Einstellungen
fn register(program: &Path) -> windows_registry::Result<()> {
    let key = CURRENT_USER.create(format!(r"{UNINSTALL_LIST}\{}", name()))?;
    let path = program.display().to_string();
    key.set_string("DisplayName", name())?;
    key.set_string("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    key.set_string("DisplayIcon", &path)?;
    key.set_string("Publisher", "Rustify")?;
    key.set_string("InstallLocation", folder().display().to_string())?;
    key.set_string("UninstallString", format!("\"{path}\" {UNINSTALL}"))?;
    let size = fs::metadata(program).map_or(0, |file| file.len() / 1024);
    key.set_u32("EstimatedSize", size as u32)?;
    key.set_u32("NoModify", 1)?;
    key.set_u32("NoRepair", 1)
}

fn uninstall(with_data: bool) -> Result<(), String> {
    ask_to_close()?;
    desktop::set_autostart(false)?;
    for link in [start_menu_link(), desktop_link()].into_iter().flatten() {
        remove_if_there(fs::remove_file(link))?;
    }
    if with_data {
        for dir in settings::all_folders() {
            // Beim Testen liegt das Programm selbst mit in diesem Ordner.
            if !folder().starts_with(&dir) {
                remove_if_there(fs::remove_dir_all(dir))?;
            }
        }
    }
    let _ = CURRENT_USER.remove_tree(format!(r"{UNINSTALL_LIST}\{}", name()));
    Ok(())
}

fn remove_if_there(result: std::io::Result<()>) -> Result<(), String> {
    match result {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Ein laufendes Programm kann sich nicht selbst löschen, das macht kurz danach Windows.
fn delete_program_after_exit() {
    let line = format!(
        "/D /C ping -n 3 127.0.0.1 >nul & del /F /Q \"{}\" & rmdir \"{}\"",
        program().display(),
        folder().display()
    );
    let _ = Command::new("cmd")
        .raw_arg(line)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

fn ask_to_close() -> Result<(), String> {
    if single::close_running() {
        Ok(())
    } else {
        Err("Rustify is still running. Close it and try again.".into())
    }
}

// ---------- Das Fenster ----------

#[derive(Clone, Copy, PartialEq)]
enum Task {
    Install,
    Uninstall,
}

enum Step {
    Ask,
    Working(Receiver<Result<(), String>>),
    Done,
    Failed(String),
}

struct Window {
    task: Task,
    step: Step,
    /// Beim Installieren: Symbol auf den Desktop. Beim Entfernen: auch die Daten löschen.
    option: bool,
    update: bool,
    #[cfg(debug_assertions)]
    script: crate::script::Script,
}

/// Soll statt des Players das Setup gezeigt werden? Dann läuft es hier komplett durch.
pub fn run_if_asked() -> Option<eframe::Result> {
    let argument = std::env::args().nth(1).unwrap_or_default();
    if argument == UPDATE {
        run_update();
        return Some(Ok(()));
    }
    let exe = std::env::current_exe().ok()?;
    let is_setup_file = exe
        .file_stem()
        .is_some_and(|stem| stem.to_string_lossy().to_lowercase().contains("setup"));
    let task = match argument.as_str() {
        UNINSTALL => Task::Uninstall,
        SETUP => Task::Install,
        _ if is_setup_file => Task::Install,
        _ => return None,
    };
    let title = if task == Task::Install {
        "Rustify Setup"
    } else {
        "Uninstall Rustify"
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_icon(crate::icon())
            .with_inner_size([440.0, 400.0])
            .with_resizable(false)
            .with_maximize_button(false),
        centered: true,
        ..Default::default()
    };
    let window = Window {
        task,
        step: Step::Ask,
        // Beim Aktualisieren bleibt es so, wie es war.
        option: task == Task::Install
            && (!program().exists() || desktop_link().is_some_and(|link| link.exists())),
        update: program().exists(),
        #[cfg(debug_assertions)]
        script: crate::script::Script::from_env(),
    };
    Some(eframe::run_native(
        title,
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            ui::choose_color(&cc.egui_ctx, &settings::Prefs::load().color);
            Ok(Box::new(window))
        }),
    ))
}

impl Window {
    fn start(&mut self, ctx: &egui::Context) {
        let (sender, receiver) = channel();
        let (task, option, ctx) = (self.task, self.option, ctx.clone());
        std::thread::spawn(move || {
            let _ = sender.send(match task {
                Task::Install => install(option),
                Task::Uninstall => uninstall(option),
            });
            ctx.request_repaint();
        });
        self.step = Step::Working(receiver);
    }

    fn content(&mut self, ui: &mut egui::Ui) {
        let installing = self.task == Task::Install;
        ui.add_space(26.0);
        ui.add(egui::Image::new(ui::logo(ui.ctx())).fit_to_exact_size(vec2(96.0, 96.0)));
        ui.add_space(14.0);
        let title = match (&self.step, installing) {
            (Step::Done, true) => "All set!",
            (Step::Done, false) => "Rustify is uninstalled",
            (_, true) if self.update => "Update Rustify",
            (_, true) => "Install Rustify",
            (_, false) => "Uninstall Rustify?",
        };
        ui.label(ui::strong(title, 24.0));
        ui.add_space(6.0);
        let text = match (&self.step, installing) {
            (Step::Done, true) => "You'll find Rustify in the Start menu.",
            (Step::Done, false) => "Thanks for trying it out.",
            (_, true) => {
                "Rustify is added to the Start menu and your list of apps. Your login, playlists and settings stay as they are."
            }
            (_, false) => "The app and its shortcuts will be removed from this PC.",
        };
        ui.label(ui::weak(text, 14.0));
        ui.add_space(16.0);

        match &self.step {
            Step::Ask | Step::Failed(_) => {
                let label = if installing {
                    "Add a desktop shortcut"
                } else {
                    "Also delete login, local playlists and history"
                };
                let width = if installing { 210.0 } else { 330.0 };
                ui.allocate_ui(vec2(width, 22.0), |ui| ui.checkbox(&mut self.option, label));
                ui.add_space(12.0);
                if let Step::Failed(message) = &self.step {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                    ui.add_space(8.0);
                }
                let label = match (installing, self.update) {
                    (true, false) => "Install",
                    (true, true) => "Update",
                    _ => "Uninstall",
                };
                if big_button(ui, label) {
                    self.start(ui.ctx());
                }
            }
            Step::Working(result) => {
                ui.spinner();
                if let Ok(result) = result.try_recv() {
                    self.step = match result {
                        Ok(()) => Step::Done,
                        Err(message) => Step::Failed(message),
                    };
                }
            }
            Step::Done => {
                let label = if installing { "Open Rustify" } else { "Close" };
                if big_button(ui, label) {
                    if installing {
                        let _ = Command::new(program()).spawn();
                    }
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }
}

fn big_button(ui: &mut egui::Ui, label: &str) -> bool {
    let button = egui::Button::new(RichText::new(label).size(16.0)).min_size(vec2(190.0, 42.0));
    ui.add(button).clicked()
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(debug_assertions)]
        self.script.keep_running(ctx);
        let frame = egui::Frame::central_panel(&ctx.style()).inner_margin(24.0);
        egui::CentralPanel::default()
            .frame(frame)
            .show(ctx, |ui| ui.vertical_centered(|ui| self.content(ui)));
    }

    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.script.run(ctx, input);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.task == Task::Uninstall && matches!(self.step, Step::Done) {
            delete_program_after_exit();
        }
    }
}
