//! Tasten, die überall gehen, auch mitten im Spiel (freiwillig, anfangs aus). Sie werden bei
//! Windows angemeldet. Rustify liest also keine Eingaben mit und greift in kein Spiel ein.
//! Derselbe Thread zeigt auch die Einblendung (siehe `overlay.rs`).

use std::{
    fs,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::Instant,
};

use eframe::egui::{self, Key};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
            UnregisterHotKey,
        },
        WindowsAndMessaging::{
            DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW,
            PostThreadMessageW, QS_ALLINPUT, WM_APP, WM_HOTKEY,
        },
    },
};

use crate::{model::PlayerState, overlay::Overlay, settings, worker::Command};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Toggle,
    Next,
    Previous,
    Louder,
    Quieter,
    Like,
}

impl Task {
    pub const ALL: [(Self, &str); 6] = [
        (Self::Toggle, "Play or pause"),
        (Self::Next, "Next song"),
        (Self::Previous, "Previous song"),
        (Self::Louder, "Louder"),
        (Self::Quieter, "Quieter"),
        (Self::Like, "Add to Liked Songs"),
    ];

    fn command(self) -> Command {
        match self {
            Self::Toggle => Command::TogglePause,
            Self::Next => Command::Next,
            Self::Previous => Command::Previous,
            Self::Louder => Command::ChangeVolume(5),
            Self::Quieter => Command::ChangeVolume(-5),
            Self::Like => Command::LikeCurrent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Name der Taste, wie egui sie nennt
    pub key: String,
}

impl Shortcut {
    /// `None`, wenn diese Tasten beim Schreiben oder Spielen im Weg wären.
    pub fn new(key: Key, modifiers: egui::Modifiers) -> Option<Self> {
        let number = key_number(key)?;
        // Nur F-Tasten stören auch allein niemanden.
        let is_function_key = (0x70..=0x87).contains(&number);
        (modifiers.ctrl || modifiers.alt || is_function_key).then(|| Self {
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            key: key.name().into(),
        })
    }

    pub fn label(&self) -> String {
        let held = [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ];
        let held = held.into_iter().filter(|(on, _)| *on).map(|(_, name)| name);
        held.chain([self.key.as_str()])
            .collect::<Vec<_>>()
            .join(" + ")
    }

    fn register(&self, id: usize, repeat: bool) -> bool {
        let Some(number) = Key::from_name(&self.key).and_then(key_number) else {
            return false;
        };
        let mut held = HOT_KEY_MODIFIERS(0);
        for (on, modifier) in [
            (self.ctrl, MOD_CONTROL),
            (self.alt, MOD_ALT),
            (self.shift, MOD_SHIFT),
            (!repeat, MOD_NOREPEAT),
        ] {
            if on {
                held |= modifier;
            }
        }
        unsafe { RegisterHotKey(None, id as i32, held, number) }.is_ok()
    }
}

/// Die Nummer, unter der Windows eine Taste kennt. Zeichen, die je nach Tastatur woanders
/// liegen, gehen nicht.
fn key_number(key: Key) -> Option<u32> {
    let name = key.name();
    let bytes = name.as_bytes();
    Some(match key {
        Key::ArrowLeft => 0x25,
        Key::ArrowUp => 0x26,
        Key::ArrowRight => 0x27,
        Key::ArrowDown => 0x28,
        Key::Space => 0x20,
        Key::Enter => 0x0D,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::End => 0x23,
        Key::Home => 0x24,
        Key::Insert => 0x2D,
        Key::Delete => 0x2E,
        _ if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() => {
            bytes[0].to_ascii_uppercase().into()
        }
        _ => {
            let number: u32 = name.strip_prefix('F')?.parse().ok()?;
            (1..=24).contains(&number).then_some(0x6F + number)?
        }
    })
}

/// Wann die Einblendung kommt
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Popup {
    Off,
    Keys,
    Songs,
}

impl Popup {
    pub const ALL: [(Self, &str); 3] = [
        (Self::Off, "Off"),
        (Self::Keys, "After a shortcut"),
        (Self::Songs, "For every song"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [(Self, &str); 4] = [
        (Self::TopLeft, "Top left"),
        (Self::TopRight, "Top right"),
        (Self::BottomLeft, "Bottom left"),
        (Self::BottomRight, "Bottom right"),
    ];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub on: bool,
    /// In der Reihenfolge von `Task::ALL`
    pub keys: [Option<Shortcut>; Task::ALL.len()],
    pub popup: Popup,
    pub corner: Corner,
}

impl Default for Config {
    fn default() -> Self {
        let keys = ["Right", "Left", "Up", "Down", "L"];
        let key = |name: &str| {
            Some(Shortcut {
                ctrl: true,
                alt: true,
                shift: false,
                key: name.into(),
            })
        };
        let [next, previous, louder, quieter, like] = keys.map(key);
        Self {
            on: false,
            keys: [key("P"), next, previous, louder, quieter, like],
            popup: Popup::Off,
            corner: Corner::TopRight,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let text = fs::read_to_string(file()).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        settings::replace_file(&file(), &serde_json::to_vec(self)?)
    }

    /// Jede Tastenkombination kann nur eine Sache tun, die neue gewinnt.
    pub fn assign(&mut self, index: usize, shortcut: Option<Shortcut>) {
        for key in &mut self.keys {
            if key.is_some() && *key == shortcut {
                *key = None;
            }
        }
        self.keys[index] = shortcut;
    }
}

fn file() -> PathBuf {
    settings::data_dir().join("tasten.json")
}

// ---------- Verbindung zum Rest von Rustify ----------

pub enum Note {
    Config(Config),
    /// Beim Aussuchen neuer Tasten sollen die alten nichts auslösen.
    Hold(bool),
    Player(PlayerState),
    /// Neue Lautstärke in Prozent
    Volume(u8),
    /// Herz gesetzt (`false`: hatte schon eins)
    Liked(bool),
    Cover(String, egui::ColorImage),
    Preview,
}

static THREAD: AtomicU32 = AtomicU32::new(0);
static NOTES: OnceLock<Mutex<Sender<Note>>> = OnceLock::new();
/// Welche Tasten schon ein anderes Programm benutzt (ein Bit je Aufgabe)
static TAKEN: AtomicU32 = AtomicU32::new(0);

/// Nimmt die Einstellungen an. Der Thread startet erst, wenn etwas davon eingeschaltet ist.
pub fn configure(config: Config, commands: &UnboundedSender<Command>) {
    if NOTES.get().is_none() && (config.on || config.popup != Popup::Off) {
        let (notes, inbox) = channel();
        let commands = commands.clone();
        if NOTES.set(Mutex::new(notes)).is_ok() {
            std::thread::spawn(|| run(inbox, commands));
        }
    }
    tell(Note::Config(config));
}

/// Tut nichts, solange Tasten und Einblendung aus sind.
pub fn tell(note: Note) {
    if let Some(notes) = NOTES.get() {
        let _ = notes.lock().unwrap().send(note);
        let thread = THREAD.load(Ordering::Acquire);
        if thread != 0 {
            let _ = unsafe { PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0)) };
        }
    }
}

pub fn is_taken(index: usize) -> bool {
    TAKEN.load(Ordering::Relaxed) & (1 << index) != 0
}

// ---------- Der Thread ----------

fn run(inbox: Receiver<Note>, commands: UnboundedSender<Command>) {
    let mut message = MSG::default();
    unsafe {
        // Erst mit dieser Abfrage kann der Thread Nachrichten bekommen.
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_REMOVE);
        THREAD.store(GetCurrentThreadId(), Ordering::Release);
    }
    let mut config = Config::default();
    let mut overlay = Overlay::new(commands.clone());
    loop {
        while let Ok(note) = inbox.try_recv() {
            match note {
                Note::Config(new) => {
                    config = new;
                    register(&config, config.on);
                }
                Note::Hold(hold) => register(&config, config.on && !hold),
                note => overlay.note(note, &config),
            }
        }
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            if message.message == WM_HOTKEY
                && let Some((task, _)) = Task::ALL.get(message.wParam.0)
            {
                overlay.key(*task);
                let _ = commands.send(task.command());
            }
            unsafe { DispatchMessageW(&message) };
        }
        let wait = overlay.step(Instant::now());
        let wait = wait.map_or(u32::MAX, |wait| wait.as_millis() as u32);
        unsafe { MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT) };
    }
}

fn register(config: &Config, on: bool) {
    let mut taken = 0;
    for (index, shortcut) in config.keys.iter().enumerate() {
        let _ = unsafe { UnregisterHotKey(None, index as i32) };
        let repeat = matches!(Task::ALL[index].0, Task::Louder | Task::Quieter);
        if let Some(shortcut) = shortcut.as_ref().filter(|_| on)
            && !shortcut.register(index, repeat)
        {
            taken |= 1 << index;
        }
    }
    TAKEN.store(taken, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    #[test]
    fn knows_keys() {
        assert_eq!(key_number(Key::A), Some(0x41));
        assert_eq!(key_number(Key::Num7), Some(0x37));
        assert_eq!(key_number(Key::F1), Some(0x70));
        assert_eq!(key_number(Key::F12), Some(0x7B));
        assert_eq!(key_number(Key::Escape), None);
        assert_eq!(key_number(Key::Minus), None);
        // Alles, was von Anfang an eingestellt ist, muss es auch geben.
        for shortcut in Config::default().keys.iter().flatten() {
            assert!(Key::from_name(&shortcut.key).and_then(key_number).is_some());
        }
    }

    #[test]
    fn refuses_keys_that_would_get_in_the_way() {
        assert!(Shortcut::new(Key::W, Modifiers::NONE).is_none());
        assert!(Shortcut::new(Key::W, Modifiers::SHIFT).is_none());
        assert!(Shortcut::new(Key::F9, Modifiers::NONE).is_some());
        let shortcut = Shortcut::new(Key::ArrowRight, Modifiers::CTRL | Modifiers::ALT).unwrap();
        assert_eq!(shortcut.label(), "Ctrl + Alt + Right");
        assert_eq!(Some(shortcut), Config::default().keys[1]);
    }

    #[test]
    fn gives_every_key_one_task() {
        let mut config = Config::default();
        let first = config.keys[0].clone();
        config.assign(3, first.clone());
        assert_eq!((&config.keys[0], &config.keys[3]), (&None, &first));
        config.assign(3, None);
        assert_eq!(config.keys[3], None);
        assert!(config.keys[1].is_some());
        let text = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&text).unwrap(), config);
        assert!(!serde_json::from_str::<Config>("{}").unwrap().on);
    }
}
