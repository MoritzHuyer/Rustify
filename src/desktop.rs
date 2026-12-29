//! Verbindung zu Windows: Symbol neben der Uhr, Fenster verstecken, Autostart, Verknüpfungen.

use std::{
    cell::RefCell,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tokio::sync::mpsc::UnboundedSender;
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND, LPARAM, LRESULT, PROPERTYKEY, WPARAM},
        Storage::EnhancedStorage::PKEY_AppUserModel_ID,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, IPersistFile, StructuredStorage::PROPVARIANT,
        },
        UI::{
            Shell::{
                Common::COMDLG_FILTERSPEC, DefSubclassProc, FOS_ALLOWMULTISELECT,
                FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellLinkW,
                PropertiesSystem::IPropertyStore, SIGDN_FILESYSPATH,
                SetCurrentProcessExplicitAppUserModelID, SetWindowSubclass, ShellLink,
            },
            WindowsAndMessaging::{
                IsIconic, IsWindowVisible, SW_HIDE, SW_RESTORE, SW_SHOW, SetForegroundWindow,
                ShowWindow, WM_ENDSESSION,
            },
        },
    },
    core::{HSTRING, Interface, PCWSTR},
};
use windows_registry::CURRENT_USER;

use crate::{autopilot, install, local, settings::Prefs, titlebar, worker::Command};

/// Daran erkennt Windows das Programm, z. B. in der Medienanzeige.
const APP_ID: &str = "Rustify.Player";
const APP_ID_KEY: PROPERTYKEY = PKEY_AppUserModel_ID;
const AUTOSTART: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Hier merkt sich Windows, was im Task-Manager unter "Autostart" ausgeschaltet wurde.
const AUTOSTART_ALLOWED: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// Mit diesem Zusatz startet Rustify ohne Fenster.
pub const IN_BACKGROUND: &str = "--hintergrund";

pub fn set_app_id() {
    // Klappt es nicht, fehlt nur der schöne Name.
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)) };
}

// ---------- Fenster ----------

static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// Merkt sich das Hauptfenster. Liefert seine Nummer.
pub fn remember_window(window: &impl HasWindowHandle) -> Option<isize> {
    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    WINDOW.store(handle.hwnd.get(), Ordering::Relaxed);
    Some(handle.hwnd.get())
}

pub fn window() -> Option<HWND> {
    let window = WINDOW.load(Ordering::Relaxed);
    (window != 0).then_some(HWND(window as *mut _))
}

pub fn is_visible() -> bool {
    window().is_some_and(|window| unsafe { IsWindowVisible(window).as_bool() })
}

pub fn hide_window() {
    if let Some(window) = window() {
        let _ = unsafe { ShowWindow(window, SW_HIDE) };
    }
}

pub fn show_window(ctx: &egui::Context) {
    if let Some(window) = window() {
        unsafe {
            let how = if IsIconic(window).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(window, how);
            let _ = SetForegroundWindow(window);
        }
    }
    ctx.request_repaint();
}

// ---------- Dateien ----------

/// Was im Auswahlfenster zu finden ist
#[derive(Clone, Copy, PartialEq)]
pub enum Pick {
    Music,
    MusicFolders,
    /// Der Verlauf von Spotify
    History,
}

/// Öffnet das Auswahlfenster von Windows. Es läuft für sich, damit Rustify nicht stehen
/// bleibt. Beim Abbrechen passiert nichts.
pub fn pick(what: Pick, done: impl FnOnce(Vec<PathBuf>) + Send + 'static) {
    let owner = WINDOW.load(Ordering::Relaxed);
    std::thread::spawn(move || {
        match unsafe { ask_for_paths(what, HWND(owner as *mut _)) } {
            Ok(paths) if !paths.is_empty() => done(paths),
            Ok(_) => {}
            // Auch Abbrechen kommt als Fehler an.
            Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => {}
            Err(error) => log::warn!("Auswahlfenster: {error}"),
        }
    });
}

unsafe fn ask_for_paths(what: Pick, owner: HWND) -> windows::core::Result<Vec<PathBuf>> {
    let endings: Vec<String> = local::ENDINGS
        .iter()
        .map(|end| format!("*.{end}"))
        .collect();
    let (name, endings) = match what {
        Pick::History => ("Spotify history", "*.zip;*.json".to_string()),
        _ => ("Music", endings.join(";")),
    };
    let (name, endings) = (HSTRING::from(name), HSTRING::from(endings));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options = dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM;
        if what == Pick::MusicFolders {
            options |= FOS_PICKFOLDERS;
        } else {
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: PCWSTR(name.as_ptr()),
                pszSpec: PCWSTR(endings.as_ptr()),
            }])?;
        }
        dialog.SetOptions(options)?;
        dialog.SetTitle(&HSTRING::from(match what {
            Pick::Music => "Add music files",
            Pick::MusicFolders => "Add a music folder",
            Pick::History => "Choose the file from Spotify",
        }))?;
        dialog.Show(Some(owner))?;
        let results = dialog.GetResults()?;
        let mut paths = Vec::new();
        for index in 0..results.GetCount()? {
            let path = results
                .GetItemAt(index)?
                .GetDisplayName(SIGDN_FILESYSPATH)?;
            paths.push(PathBuf::from(
                HSTRING::from_wide(path.as_wide()).to_os_string(),
            ));
            CoTaskMemFree(Some(path.0.cast()));
        }
        Ok(paths)
    }
}

/// Zeigt eine Datei im Explorer.
pub fn show_in_folder(path: &Path) {
    // In Dateinamen kann kein Anführungszeichen vorkommen.
    let select = format!("/select,\"{}\"", path.display());
    let _ = std::process::Command::new("explorer")
        .raw_arg(select)
        .spawn();
}

// ---------- Herunterfahren ----------

static COMMANDS: OnceLock<UnboundedSender<Command>> = OnceLock::new();
/// Neuester Stand der Einstellungen (samt Fenstergröße), falls Rustify plötzlich enden muss
static PREFS: Mutex<Option<Prefs>> = Mutex::new(None);

/// Sichert alles, wenn Windows heruntergefahren wird. Dann wird das Fenster nicht normal
/// geschlossen, sondern bekommt nur diese eine Nachricht.
pub fn watch_shutdown(commands: UnboundedSender<Command>) {
    let _ = COMMANDS.set(commands);
    if let Some(window) = window() {
        let _ = unsafe { SetWindowSubclass(window, Some(on_window_message), 1, 0) };
    }
}

unsafe extern "system" fn on_window_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if let Some(result) = titlebar::on_message(window, message, wparam, lparam) {
        return result;
    }
    if message == WM_ENDSESSION
        && wparam.0 != 0
        && let Some(commands) = COMMANDS.get()
    {
        save_before_exit(commands);
    }
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

pub fn keep_prefs(prefs: &Prefs) {
    let mut kept = PREFS.lock().unwrap();
    if kept.as_ref() != Some(prefs) {
        *kept = Some(prefs.clone());
    }
}

// ---------- Symbol neben der Uhr ----------

thread_local! {
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
}

pub fn show_tray(on: bool, ctx: &egui::Context, commands: &UnboundedSender<Command>) {
    TRAY.with_borrow_mut(|tray| {
        if on && tray.is_none() {
            *tray = build_tray(ctx.clone(), commands.clone());
        } else if !on {
            *tray = None;
        }
    });
}

/// Gibt es das Symbol? Nur dann darf das Fenster verschwinden, sonst käme man nicht mehr heran.
pub fn has_tray() -> bool {
    TRAY.with_borrow(Option::is_some)
}

fn build_tray(ctx: egui::Context, commands: UnboundedSender<Command>) -> Option<TrayIcon> {
    let menu = Menu::new();
    let items = [
        ("oeffnen", "Open Rustify"),
        ("", ""),
        ("pause", "Play / Pause"),
        ("weiter", "Next song"),
        ("zurueck", "Previous song"),
        ("", ""),
        ("beenden", "Quit"),
    ];
    for (id, label) in items {
        if id.is_empty() {
            menu.append(&PredefinedMenuItem::separator()).ok()?;
        } else {
            menu.append(&MenuItem::with_id(id, label, true, None))
                .ok()?;
        }
    }

    let image = image::load_from_memory(include_bytes!("../symbol/rustify-32.png"))
        .ok()?
        .to_rgba8();
    let (width, height) = image.dimensions();
    let tray = TrayIconBuilder::new()
        .with_tooltip("Rustify")
        .with_icon(Icon::from_rgba(image.into_raw(), width, height).ok()?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()?;

    let for_clicks = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            show_window(&for_clicks);
        }
    }));
    let commands = Mutex::new(commands);
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        let Ok(commands) = commands.lock() else {
            return;
        };
        let command = match event.id.as_ref() {
            "oeffnen" => return show_window(&ctx),
            "beenden" => {
                TRAY.with_borrow(|tray| {
                    if let Some(tray) = tray {
                        let _ = tray.set_visible(false);
                    }
                });
                quit(&commands)
            }
            "pause" => Command::TogglePause,
            "weiter" => Command::Next,
            "zurueck" => Command::Previous,
            _ => return,
        };
        let _ = commands.send(command);
    })));
    Some(tray)
}

/// Speichern lassen und beenden. Ein verstecktes Fenster lässt sich nicht normal schließen.
pub fn quit(commands: &UnboundedSender<Command>) -> ! {
    save_before_exit(commands);
    std::process::exit(0)
}

/// Fenstergröße, laufenden Titel und den Stand fürs Weiterhören sichern.
pub fn save_before_exit(commands: &UnboundedSender<Command>) {
    if let Some(prefs) = PREFS.lock().ok().and_then(|prefs| prefs.clone()) {
        let _ = prefs.save();
    }
    let (done, finished) = mpsc::channel();
    let _ = commands.send(Command::Quit(done));
    let _ = finished.recv_timeout(Duration::from_millis(700));
    autopilot::shut_down();
}

// ---------- Autostart ----------

pub fn autostart() -> bool {
    let entry = CURRENT_USER
        .open(AUTOSTART)
        .and_then(|key| key.get_string(install::name()));
    // Eine ungerade Zahl am Anfang heißt: im Task-Manager ausgeschaltet.
    let forbidden = CURRENT_USER
        .open(AUTOSTART_ALLOWED)
        .and_then(|key| key.get_value(install::name()))
        .is_ok_and(|value| value.first().is_some_and(|state| state % 2 == 1));
    entry.is_ok() && !forbidden
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    let key = CURRENT_USER.create(AUTOSTART).map_err(|e| e.to_string())?;
    if let Ok(allowed) = CURRENT_USER.create(AUTOSTART_ALLOWED) {
        let _ = allowed.remove_value(install::name());
    }
    if on {
        // Am liebsten die installierte Fassung, die bleibt an ihrem Platz.
        let installed = install::program();
        let program = if installed.exists() {
            installed
        } else {
            std::env::current_exe().map_err(|e| e.to_string())?
        };
        let line = format!("\"{}\" {IN_BACKGROUND}", program.display());
        key.set_string(install::name(), line)
            .map_err(|e| e.to_string())
    } else if key.get_string(install::name()).is_ok() {
        key.remove_value(install::name()).map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

// ---------- Verknüpfungen ----------

pub fn create_shortcut(link: &Path, program: &Path) -> Result<(), String> {
    let create = || -> windows::core::Result<()> {
        unsafe {
            // Ein Fehler heißt nur, dass es schon eingeschaltet ist.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            shell.SetPath(&HSTRING::from(program))?;
            if let Some(dir) = program.parent() {
                shell.SetWorkingDirectory(&HSTRING::from(dir))?;
            }
            shell.SetDescription(&HSTRING::from("Play music with Rustify"))?;
            let properties: IPropertyStore = shell.cast()?;
            properties.SetValue(&APP_ID_KEY, &PROPVARIANT::from(APP_ID))?;
            properties.Commit()?;
            shell
                .cast::<IPersistFile>()?
                .Save(&HSTRING::from(link), true)
        }
    };
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    create().map_err(|e| format!("Couldn't create the shortcut: {e}"))
}
