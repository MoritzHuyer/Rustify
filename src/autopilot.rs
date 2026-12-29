//! Der Autopilot (freiwillig, anfangs aus): Die Musik macht Platz, wenn ein ausgewähltes
//! Programm Ton macht, und zu Spielen und Programmen kann eigene Musik gehören.
//!
//! Dafür schaut Rustify nur auf die Lautstärke-Anzeigen von Windows und auf die Namen der
//! laufenden Programme. Es hört nichts mit, öffnet keine fremden Programme und speichert nichts
//! davon. Leiser wird allein Soloist im Lautstärkemixer, Spotifys eigener Regler bleibt stehen.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::Thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        Media::Audio::{
            DEVICE_STATE_ACTIVE, Endpoints::IAudioMeterInformation, IAudioSessionControl2,
            IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
            eRender,
        },
        System::{
            Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongW, GetWindowTextW,
            GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
        },
    },
    core::{BOOL, Interface},
};

use crate::{equalizer, model::Route, settings, worker::Command};

/// So oft werden die Lautstärken angeschaut, solange Musik läuft.
const STEP: Duration = Duration::from_millis(50);
/// Sonst reicht es, ab und zu nach den Programmen zu sehen.
const REST: Duration = Duration::from_millis(500);
const LOOK_AROUND: Duration = Duration::from_millis(1500);
/// Leiser zählt nicht als Ton (etwa -36 Dezibel).
const LOUD: f32 = 0.015;
/// Manche Programme geben die Musik selbst ganz leise wieder mit aus, Discord zum Beispiel
/// 0,7 % davon. Erst was deutlich lauter ist, kommt wirklich von dort.
const ECHO: f32 = 0.03;
/// Discord nimmt im Gespräch oft den ganzen Ton des PCs auf (für seine Echo-Unterdrückung).
/// Windows zeigt das bei Discord mit an: Der Pegel ist dann genau so hoch wie der vom Rest,
/// auch wenn niemand redet. So viel darf er abweichen und gilt trotzdem als Spiegelung.
const MIRROR: f32 = 0.03;
/// Ab hier begrenzt Windows die Lautstärke, dann stimmen die Pegel nicht mehr genau überein.
const LIMIT: f32 = 0.9;

/// Sprechen: Die Musik wird leiser.
const VOICE: [&str; 8] = [
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "ms-teams.exe",
    "zoom.exe",
    "teamspeak.exe",
    "ts3client_win64.exe",
    "skype.exe",
];
/// Nehmen ebenfalls den ganzen Ton auf und sind nie selbst zu hören
const RECORDERS: [&str; 2] = ["obs64.exe", "obs32.exe"];
/// Videos: Die Musik macht Pause.
const VIDEO: [&str; 9] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "brave.exe",
    "vivaldi.exe",
    "zen.exe",
    "vlc.exe",
    "mpc-hc64.exe",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reaction {
    Ignore,
    Lower,
    Pause,
}

impl Reaction {
    pub const ALL: [(Self, &str); 3] = [
        (Self::Lower, "Lower music"),
        (Self::Pause, "Pause music"),
        (Self::Ignore, "Do nothing"),
    ];
}

/// Eigene Musik für ein Spiel oder Programm
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    pub program: String,
    pub name: String,
    /// Seite, die gespielt wird, und ihr Name. `None`: was gerade läuft
    pub music: Option<(Route, String)>,
    /// 1.0: so laut wie immer
    pub volume: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub on: bool,
    /// So laut bleibt die Musik, wenn sie Platz macht.
    pub quiet: f32,
    pub programs: BTreeMap<String, Reaction>,
    pub scenes: Vec<Scene>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            on: false,
            quiet: 0.3,
            programs: BTreeMap::new(),
            scenes: Vec::new(),
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let text = fs::read_to_string(config_file()).unwrap_or_default();
        let mut config: Self = serde_json::from_str(&text).unwrap_or_default();
        config.quiet = config.quiet.clamp(0.05, 1.0);
        for scene in &mut config.scenes {
            scene.volume = scene.volume.clamp(0.05, 1.0);
        }
        config
    }

    pub fn save(&self) -> std::io::Result<()> {
        settings::replace_file(&config_file(), &serde_json::to_vec(self)?)
    }

    /// Was nicht eingestellt ist, richtet sich nach der Art des Programms.
    pub fn reaction(&self, program: &str) -> Reaction {
        self.programs.get(program).copied().unwrap_or({
            if VOICE.contains(&program) {
                Reaction::Lower
            } else if VIDEO.contains(&program) {
                Reaction::Pause
            } else {
                Reaction::Ignore
            }
        })
    }
}

/// Was der Autopilot gerade macht, für die Einstellungsseite
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Programme, die Ton machen oder machen könnten
    pub programs: BTreeSet<String>,
    pub lowered_by: Option<String>,
    pub paused_by: Option<String>,
    pub scene: Option<String>,
}

fn config_file() -> PathBuf {
    settings::data_dir().join("autopilot.json")
}

/// Steht hier etwas, ist Soloist im Mixer gerade leiser als normal (Inhalt: normal).
fn level_file() -> PathBuf {
    settings::data_dir().join("autopilot-lautstaerke.txt")
}

/// "discord.exe" wird zu "Discord".
pub fn pretty(program: &str) -> String {
    let stem = program.strip_suffix(".exe").unwrap_or(program);
    match stem {
        "msedge" => "Edge".into(),
        "ms-teams" => "Teams".into(),
        "vlc" => "VLC".into(),
        "ts3client_win64" => "TeamSpeak 3".into(),
        "mpc-hc64" => "MPC-HC".into(),
        "discordptb" => "Discord PTB".into(),
        "discordcanary" => "Discord Canary".into(),
        _ => {
            let mut letters = stem.chars();
            let first = letters.next().map(|first| first.to_uppercase().to_string());
            first.unwrap_or_default() + letters.as_str()
        }
    }
}

// ---------- Verbindung zum Rest von Rustify ----------

static CONFIG: Mutex<Option<Config>> = Mutex::new(None);
static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static PLAYER: AtomicU32 = AtomicU32::new(0);
static PLAYING: AtomicBool = AtomicBool::new(false);
/// So laut sollen eigene Dateien gerade sein (1.0: normal). Soloist regelt der Mixer.
static GAIN: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static READY: AtomicBool = AtomicBool::new(false);
static FORGET: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);
static THREAD: OnceLock<Thread> = OnceLock::new();

/// Nimmt die Einstellungen an. Ist der Autopilot aus, läuft auch kein Hintergrund-Thread.
pub fn configure(config: Config, commands: &UnboundedSender<Command>) {
    // Nach einem Absturz kann die Musik noch leise gestellt sein. Dann einmal aufräumen.
    let needed = config.on || level_file().exists() || equalizer::was_used();
    *CONFIG.lock().unwrap() = Some(config);
    if needed {
        let commands = commands.clone();
        THREAD.get_or_init(|| std::thread::spawn(|| run(commands)).thread().clone());
    }
    wake();
}

pub fn wake() {
    if let Some(thread) = THREAD.get() {
        thread.unpark();
    }
}

pub fn player() -> u32 {
    PLAYER.load(Ordering::Relaxed)
}

pub fn is_playing() -> bool {
    PLAYING.load(Ordering::Relaxed)
}

/// Wie viel leiser die Musik gerade sein soll, für alles, was Rustify selbst ausgibt
pub fn gain() -> f32 {
    f32::from_bits(GAIN.load(Ordering::Relaxed))
}

pub fn is_closing() -> bool {
    CLOSING.load(Ordering::Relaxed)
}

/// Von diesem Programm kommt die Musik.
pub fn set_player(id: u32) {
    // Nur zum Testen: ein anderes Programm leiser machen
    #[cfg(debug_assertions)]
    let id = std::env::var("RUSTIFY_LISTEN").map_or(id, |other| other.parse().unwrap_or(id));
    PLAYER.store(id, Ordering::Relaxed);
}

pub fn set_playing(playing: bool) {
    if PLAYING.swap(playing, Ordering::Relaxed) != playing {
        wake();
        equalizer::wake();
    }
}

/// Ob gerade überhaupt Musik gestartet werden kann (angemeldet und Ton eingerichtet)
pub fn set_ready(ready: bool) {
    READY.store(ready, Ordering::Relaxed);
}

/// Der Einschlaf-Timer war dran: Die Musik darf nach einem Video nicht wieder angehen.
pub fn stay_paused() {
    FORGET.store(true, Ordering::Relaxed);
}

pub fn status() -> Status {
    STATUS.lock().unwrap().clone().unwrap_or_default()
}

/// Vor dem Beenden: Die Musik soll beim nächsten Mal wieder normal laut sein.
pub fn shut_down() {
    CLOSING.store(true, Ordering::Relaxed);
    if let Some(thread) = THREAD.get() {
        thread.unpark();
        for _ in 0..20 {
            if !level_file().exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

// ---------- Entscheiden (ohne Windows, darum gut zu testen) ----------

/// Ob ein Programm wirklich selbst zu hören ist. `others`: was sonst gerade auf demselben
/// Gerät läuft, so laut wie es dort ankommt
fn is_audible(peak: f32, others: &[f32]) -> bool {
    let loudest = others.iter().copied().fold(0.0, f32::max);
    if peak <= LOUD.max(loudest * ECHO) {
        return false;
    }
    // Mehrere Töne zusammen sind höchstens so laut wie ihre Summe.
    let sum: f32 = others.iter().sum();
    let mirrored = (loudest * (1.0 - MIRROR)..=sum * (1.0 + MIRROR)).contains(&peak);
    let limited = sum >= LIMIT && peak >= LIMIT * 0.9;
    !(mirrored || limited)
}

/// Macht aus einem flackernden Pegel ein ruhiges "da redet jemand".
#[derive(Default)]
struct Gate {
    since: Option<Instant>,
    last: Option<Instant>,
    open: bool,
}

impl Gate {
    /// Kürzeres zählt nicht, z. B. der Ton einer Nachricht.
    const ATTACK: Duration = Duration::from_millis(250);
    const GAP: Duration = Duration::from_millis(200);

    /// `hold`: So lange muss es still sein, bis es vorbei ist.
    fn step(&mut self, loud: bool, hold: Duration, now: Instant) -> bool {
        let quiet_for = self.last.map_or(Duration::MAX, |last| now - last);
        if loud {
            if quiet_for > Self::GAP {
                self.since = Some(now);
            }
            self.last = Some(now);
            self.open |= self.since.is_some_and(|since| now - since >= Self::ATTACK);
        } else if quiet_for >= hold {
            self.open = false;
        }
        self.open
    }
}

#[derive(Default)]
struct Pilot {
    lower: Gate,
    pause: Gate,
    /// Wann der Autopilot die Musik angehalten hat
    paused_at: Option<Instant>,
    /// Trotz Video weitergehört: dann bis zum nächsten Mal in Ruhe lassen
    overruled: bool,
}

/// Was gerade los ist
struct Now {
    at: Instant,
    playing: bool,
    /// Ein Programm macht Ton, bei dem die Musik leiser werden soll.
    lower: bool,
    pause: bool,
}

impl Pilot {
    /// Lang genug, damit die Musik im Gespräch nicht dauernd auf und ab geht
    const VOICE_HOLD: Duration = Duration::from_millis(2500);
    /// In Videos gibt es längere stille Stellen.
    const VIDEO_HOLD: Duration = Duration::from_millis(3000);
    /// So lange braucht Soloist höchstens, bis die Pause ankommt.
    const PAUSE_LAG: Duration = Duration::from_millis(1500);

    /// Ob die Musik leiser sein soll und ob sie anhalten oder weiterlaufen soll.
    fn step(&mut self, now: Now) -> (bool, Option<bool>) {
        let lowered = self.lower.step(now.lower, Self::VOICE_HOLD, now.at);
        let blocked = self.pause.step(now.pause, Self::VIDEO_HOLD, now.at);
        if !blocked {
            self.overruled = false;
            let resume = self.paused_at.take().is_some() && !now.playing;
            return (lowered, resume.then_some(false));
        }
        match self.paused_at {
            Some(at) if now.playing && now.at - at > Self::PAUSE_LAG => {
                self.paused_at = None;
                self.overruled = true;
                (lowered, None)
            }
            None if now.playing && !self.overruled => {
                self.paused_at = Some(now.at);
                (lowered, Some(true))
            }
            _ => (lowered, None),
        }
    }
}

/// Nähert die Lautstärke weich dem Ziel an: schnell leiser, langsamer wieder lauter.
fn fade(gain: f32, target: f32, step: Duration) -> f32 {
    let step = step.as_secs_f32();
    if gain > target {
        (gain - step / 0.3).max(target)
    } else {
        (gain + step / 1.5).min(target)
    }
}

/// Welche Musik gerade zu einem Programm gehört
#[derive(Default)]
struct Stage {
    current: Option<Scene>,
    /// Wie oft das Programm schon fehlte. Beim Starten wechseln Spiele manchmal kurz.
    missing: u8,
}

#[derive(Debug, PartialEq)]
enum Change {
    Start(Scene),
    End,
}

impl Stage {
    fn step(
        &mut self,
        scenes: &[Scene],
        running: &HashMap<u32, String>,
        front: Option<&str>,
    ) -> Option<Change> {
        if let Some(scene) = &self.current {
            let wanted = scenes.iter().any(|other| other.program == scene.program);
            if wanted && running.values().any(|name| *name == scene.program) {
                self.missing = 0;
                return None;
            }
            self.missing += 1;
            if wanted && self.missing < 2 {
                return None;
            }
            self.current = None;
            return Some(Change::End);
        }
        let scene = scenes.iter().find(|scene| Some(&*scene.program) == front)?;
        if !running.values().any(|name| *name == scene.program) {
            return None;
        }
        self.missing = 0;
        self.current = Some(scene.clone());
        Some(Change::Start(scene.clone()))
    }

    /// Eine geänderte Lautstärke soll sofort gelten.
    fn volume(&self, scenes: &[Scene]) -> f32 {
        let Some(current) = &self.current else {
            return 1.0;
        };
        let scene = scenes.iter().find(|s| s.program == current.program);
        scene.map_or(1.0, |scene| scene.volume)
    }
}

// ---------- Der Thread ----------

fn run(commands: UnboundedSender<Command>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let (mut pilot, mut stage, mut mixer) = (Pilot::default(), Stage::default(), Mixer::default());
    let mut looked: Option<Instant> = None;
    let mut before = Instant::now();
    loop {
        let config = CONFIG.lock().unwrap().clone().unwrap_or_default();
        let closing = CLOSING.load(Ordering::Relaxed);
        if closing || !config.on {
            GAIN.store(1.0f32.to_bits(), Ordering::Relaxed);
            if !closing {
                mixer.look_around();
            }
            let equalizer = equalizer::is_active() && !closing;
            mixer.set(1.0, if equalizer { equalizer::QUIET } else { 1.0 });
            if pilot.paused_at.is_some() && !closing {
                let _ = commands.send(Command::AutoPause(false));
            }
            (pilot, stage) = (Pilot::default(), Stage::default());
            *STATUS.lock().unwrap() = None;
            // Ohne Soloist lässt sich noch nichts zurückstellen, dann später noch einmal.
            if equalizer {
                std::thread::park_timeout(LOOK_AROUND);
            } else if mixer.touched && !closing {
                std::thread::park_timeout(Duration::from_secs(3));
            } else if equalizer::was_used() && !closing {
                // Ein Gerät, das erst jetzt wieder da ist, kann noch leise gestellt sein.
                (mixer, looked) = (Mixer::default(), None);
                std::thread::park_timeout(Duration::from_secs(10));
            } else {
                (mixer, looked) = (Mixer::default(), None);
                std::thread::park();
            }
            before = Instant::now();
            continue;
        }

        let now = Instant::now();
        let playing = PLAYING.load(Ordering::Relaxed);
        if FORGET.swap(false, Ordering::Relaxed) {
            pilot.paused_at = None;
        }
        let pause = if playing || !config.scenes.is_empty() {
            LOOK_AROUND
        } else {
            LOOK_AROUND * 4
        };
        if looked.is_none_or(|at| at.elapsed() >= pause) {
            looked = Some(now);
            mixer.look_around();
            let ready = READY.load(Ordering::Relaxed);
            let scenes = if ready { &*config.scenes } else { &[] };
            // Solange nichts gestartet werden kann, wartet auch ein schon offenes Spiel.
            let running = ready || stage.current.is_some();
            let change =
                running.then(|| stage.step(scenes, &mixer.running, mixer.front().as_deref()));
            match change.flatten() {
                Some(Change::Start(scene)) => {
                    let music = scene.music.map(|(route, _)| route);
                    let _ = commands.send(Command::SceneStart(scene.name, music));
                }
                Some(Change::End) => {
                    let _ = commands.send(Command::SceneEnd);
                }
                None => {}
            }
        }
        let busy = playing || pilot.paused_at.is_some();
        let mut loud = if busy { mixer.loud() } else { Vec::new() };
        // Ein Ton, der gerade erst dazukam, ist noch nicht bekannt und sähe in der Spiegelung
        // wie eine Stimme aus. Darum erst noch einmal umsehen.
        let is_new = !loud.is_empty() && !pilot.lower.open && !pilot.pause.open;
        if is_new && looked.is_some_and(|at| at.elapsed() >= STEP * 4) {
            looked = Some(now);
            mixer.look_around();
            loud = mixer.loud();
        }
        let find = |wanted: Reaction| {
            let by = loud.iter().find(|name| config.reaction(name) == wanted);
            by.cloned()
        };
        let (lower, pause) = (find(Reaction::Lower), find(Reaction::Pause));
        let (lowered, change) = pilot.step(Now {
            at: now,
            playing,
            lower: lower.is_some(),
            pause: pause.is_some(),
        });
        if let Some(paused) = change {
            let _ = commands.send(Command::AutoPause(paused));
        }
        let normal = stage.volume(&config.scenes);
        let target = normal * if lowered { config.quiet } else { 1.0 };
        let gain = fade(mixer.gain, target, now - before);
        before = now;
        GAIN.store(gain.to_bits(), Ordering::Relaxed);
        let equalizer = equalizer::is_active();
        mixer.set(gain, if equalizer { equalizer::QUIET } else { 1.0 });
        report(&mixer, &pilot, &stage, lowered, lower, pause);
        let resting = !busy && gain == target;
        std::thread::park_timeout(if resting { REST } else { STEP });
    }
}

fn report(
    mixer: &Mixer,
    pilot: &Pilot,
    stage: &Stage,
    lowered: bool,
    lower: Option<String>,
    pause: Option<String>,
) {
    let mut status = STATUS.lock().unwrap();
    let old = status.take().unwrap_or_default();
    // In Sprechpausen steht noch da, wer zuletzt geredet hat.
    *status = Some(Status {
        programs: mixer.programs(),
        lowered_by: lower.or(old.lowered_by).filter(|_| lowered),
        paused_by: pause
            .or(old.paused_by)
            .filter(|_| pilot.paused_at.is_some()),
        scene: stage.current.as_ref().map(|scene| scene.name.clone()),
    });
}

/// Der Ton eines Programms im Lautstärkemixer
struct Sound {
    program: String,
    is_player: bool,
    /// Rustify selbst und die Töne von Windows zählen nur zum Rest.
    is_known: bool,
    /// Das wievielte Gerät
    device: u32,
    meter: IAudioMeterInformation,
    volume: ISimpleAudioVolume,
}

struct Mixer {
    sounds: Vec<Sound>,
    running: HashMap<u32, String>,
    /// Soloist ist im Mixer anders eingestellt als normal (dann gibt es auch die Datei).
    touched: bool,
    /// Um so viel ist die Musik gerade leiser als normal (1.0: gar nicht).
    gain: f32,
    /// Dazu kommt der Equalizer: Er gibt den Ton selbst aus, Soloist ist dann fast stumm.
    factor: f32,
    /// Wie laut Soloist im Mixer eigentlich eingestellt ist
    normal: Option<f32>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            sounds: Vec::new(),
            running: HashMap::new(),
            touched: false,
            gain: 1.0,
            factor: 1.0,
            normal: None,
        }
    }
}

impl Mixer {
    /// Welche Programme laufen und welche davon Ton ausgeben
    fn look_around(&mut self) {
        let (running, parents) = programs();
        self.running = running;
        // Klappt es nicht (z. B. kein Lautsprecher), gibt es eben nichts zu hören.
        self.sounds = unsafe { sounds(&self.running, &parents) }.unwrap_or_default();
        let left_over = fs::read_to_string(level_file());
        if let Some(level) = left_over.ok().and_then(|text| text.trim().parse().ok()) {
            self.normal = Some(level);
            self.touched = true;
        } else if !self.touched {
            let player = self.sounds.iter().find(|sound| sound.is_player);
            self.normal = player.and_then(|sound| unsafe { sound.volume.GetMasterVolume() }.ok());
            // So leise stellt es niemand mit Absicht, das ist vom Equalizer übrig geblieben.
            if self
                .normal
                .is_some_and(|level| level <= equalizer::QUIET * 1.2)
            {
                self.normal = Some(1.0);
                self.touched = true;
            }
        }
        let players = self.sounds.iter().filter(|sound| sound.is_player);
        equalizer::set_players(
            players
                .map(|sound| (sound.meter.clone(), sound.volume.clone()))
                .collect(),
        );
        // Nach einem Neustart von Soloist gilt die Lautstärke für den neuen Ton noch nicht.
        self.settle();
    }

    fn front(&self) -> Option<String> {
        // Nur zum Testen: so tun, als wäre dieses Programm vorn
        #[cfg(debug_assertions)]
        if let Ok(front) = std::env::var("RUSTIFY_FRONT") {
            return Some(front);
        }
        let mut id = 0;
        unsafe {
            GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut id));
        }
        self.running.get(&id).cloned()
    }

    /// Programme, die gerade zu hören sind
    fn loud(&self) -> Vec<String> {
        // Windows misst, bevor der Mixer etwas leiser macht.
        let peaks: Vec<(f32, f32)> = self
            .sounds
            .iter()
            .map(|sound| unsafe {
                let peak = sound.meter.GetPeakValue().unwrap_or(0.0);
                let muted = sound.volume.GetMute().is_ok_and(|muted| muted.as_bool());
                let level = sound.volume.GetMasterVolume().unwrap_or(1.0);
                (peak, if muted { 0.0 } else { peak * level })
            })
            .collect();
        let candidates = self.sounds.iter().zip(&peaks);
        candidates
            .filter(|(sound, _)| sound.is_known && !sound.is_player)
            .filter(|(sound, (peak, _))| {
                let others: Vec<f32> = self
                    .sounds
                    .iter()
                    .zip(&peaks)
                    .filter(|(other, _)| {
                        // Wer selbst alles spiegelt, darf die anderen nicht verdecken.
                        let name = &other.program.as_str();
                        let mirrors = VOICE.contains(name) || RECORDERS.contains(name);
                        other.device == sound.device && other.program != sound.program && !mirrors
                    })
                    .map(|(_, (_, heard))| *heard)
                    .collect();
                is_audible(*peak, &others)
            })
            .map(|(sound, _)| sound.program.clone())
            .collect()
    }

    fn programs(&self) -> BTreeSet<String> {
        let sounds = self.sounds.iter();
        let sounds = sounds.filter(|sound| sound.is_known && !sound.is_player);
        let known =
            |name: &&String| VOICE.contains(&name.as_str()) || VIDEO.contains(&name.as_str());
        sounds
            .map(|sound| sound.program.clone())
            .chain(self.running.values().filter(known).cloned())
            // Ein zweites Rustify ist nie gemeint.
            .filter(|name| name != "rustify.exe" && name != "soloist.exe")
            .collect()
    }

    fn set(&mut self, gain: f32, factor: f32) {
        if (gain, factor) != (self.gain, self.factor) {
            (self.gain, self.factor) = (gain, factor);
            self.settle();
        }
    }

    /// Stellt den Mixer so ein, wie es gerade sein soll.
    fn settle(&mut self) {
        let Some(normal) = self.normal else { return };
        let changed = self.gain * self.factor < 1.0;
        if changed && !self.touched {
            // Erst merken, dann ändern: Nach einem Absturz lässt es sich so zurückstellen.
            let saved = settings::replace_file(&level_file(), normal.to_string().as_bytes());
            self.touched = saved.is_ok();
        }
        self.apply();
        if !changed && self.touched && self.sounds.iter().any(|sound| sound.is_player) {
            let _ = fs::remove_file(level_file());
            self.touched = false;
        }
    }

    fn apply(&self) {
        let Some(normal) = self.normal else { return };
        // Unangetastet lassen, was der Autopilot nicht verändert hat.
        if !self.touched {
            return;
        }
        for sound in self.sounds.iter().filter(|sound| sound.is_player) {
            let level = (normal * self.gain * self.factor).clamp(0.0, 1.0);
            let _ = unsafe { sound.volume.SetMasterVolume(level, std::ptr::null()) };
        }
    }
}

/// Alle laufenden Programme: Nummer und Dateiname in Kleinbuchstaben, und von wem sie
/// gestartet wurden
fn programs() -> (HashMap<u32, String>, HashMap<u32, u32>) {
    let (mut found, mut parents) = (HashMap::new(), HashMap::new());
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return (found, parents);
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(list, &mut entry);
        while more.is_ok() {
            found.insert(entry.th32ProcessID, text(&entry.szExeFile).to_lowercase());
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(list, &mut entry);
        }
        let _ = CloseHandle(list);
    }
    (found, parents)
}

/// Gehört ein Programm zu einem anderen? Soloist spielt den Ton in einem eigenen Unterprogramm.
fn belongs_to(id: u32, owner: u32, parents: &HashMap<u32, u32>) -> bool {
    let chain = std::iter::successors(Some(id), |id| parents.get(id).copied());
    owner != 0 && chain.take(5).any(|id| id == owner)
}

fn text(letters: &[u16]) -> String {
    let end = letters.iter().position(|letter| *letter == 0);
    String::from_utf16_lossy(&letters[..end.unwrap_or(letters.len())])
}

unsafe fn sounds(
    running: &HashMap<u32, String>,
    parents: &HashMap<u32, u32>,
) -> windows::core::Result<Vec<Sound>> {
    let player = PLAYER.load(Ordering::Relaxed);
    let own = std::process::id();
    let mut found = Vec::new();
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        // Discord läuft oft über ein anderes Gerät als die Musik, z. B. ein Headset.
        let devices = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for device in 0..devices.GetCount()? {
            let manager: IAudioSessionManager2 =
                devices.Item(device)?.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for index in 0..sessions.GetCount()? {
                let session: IAudioSessionControl2 = sessions.GetSession(index)?.cast()?;
                let id = session.GetProcessId().unwrap_or(0);
                let Some(program) = running.get(&id) else {
                    continue;
                };
                found.push(Sound {
                    program: program.clone(),
                    is_player: belongs_to(id, player, parents),
                    is_known: id != 0 && id != own,
                    device,
                    meter: session.cast()?,
                    volume: session.cast()?,
                });
            }
        }
    }
    Ok(found)
}

/// Programme mit einem Fenster, zum Auswählen: Dateiname und Name
pub fn open_programs() -> Vec<(String, String)> {
    unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<(u32, String)>) };
        let mut title = [0u16; 200];
        let mut id = 0;
        unsafe {
            let is_tool = GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
            if IsWindowVisible(window).as_bool()
                && !is_tool
                && GetWindowTextW(window, &mut title) > 0
            {
                GetWindowThreadProcessId(window, Some(&mut id));
                list.push((id, text(&title)));
            }
        }
        true.into()
    }
    let mut windows: Vec<(u32, String)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM((&raw mut windows) as isize));
    }
    let (running, _) = programs();
    let own = std::process::id();
    let mut found = BTreeMap::new();
    for (id, title) in windows {
        if let Some(program) = running.get(&id).filter(|_| id != own) {
            found
                .entry(program.clone())
                .or_insert_with(|| program_name(program, &title));
        }
    }
    // Teile von Windows selbst
    for hidden in [
        "explorer.exe",
        "textinputhost.exe",
        "applicationframehost.exe",
    ] {
        found.remove(hidden);
    }
    let mut found: Vec<(String, String)> = found.into_iter().collect();
    found.sort_by_key(|(_, name)| name.to_lowercase());
    found
}

/// Spiele heißen als Datei oft seltsam ("FortniteClient-Win64-Shipping.exe"), ihr Fenster aber
/// nicht. Bei anderen Programmen steht dort das geöffnete Dokument.
fn program_name(program: &str, title: &str) -> String {
    let title = title.trim();
    let file = program.strip_suffix(".exe").unwrap_or(program);
    let odd = file.contains("shipping") || file.contains("win64") || file.contains("client");
    let start: String = title.to_lowercase().chars().take(4).collect();
    let alike = file.starts_with(&start) && !title.contains(" - ");
    if (odd || alike) && (2..=32).contains(&title.chars().count()) {
        title.into()
    } else {
        pretty(program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(50);

    struct Room {
        pilot: Pilot,
        at: Instant,
        playing: bool,
    }

    impl Room {
        fn new() -> Self {
            Self {
                pilot: Pilot::default(),
                at: Instant::now(),
                playing: true,
            }
        }

        /// Lässt Zeit vergehen. Die Musik folgt dem Autopiloten.
        fn wait(&mut self, ms: u64, lower: bool, pause: bool) -> bool {
            let mut lowered = false;
            for _ in 0..ms / 50 {
                self.at += TICK;
                let (now, change) = self.pilot.step(Now {
                    at: self.at,
                    playing: self.playing,
                    lower,
                    pause,
                });
                lowered = now;
                if let Some(paused) = change {
                    self.playing = !paused;
                }
            }
            lowered
        }
    }

    #[test]
    fn ignores_the_echo_of_the_music() {
        // In einem echten Gespräch gemessen: Pegel von Discord und der Musik
        for (discord, music) in [(0.0062, 0.88), (0.0063, 0.891), (0.0058, 0.823)] {
            assert!(!is_audible(discord, &[music]));
        }
        // Kurz nach dem Leiserwerden hinkt das Echo der Musik hinterher.
        assert!(!is_audible(0.0062, &[0.875 * 0.3]));
        for (discord, music) in [(0.1705, 0.178), (0.5740, 0.202), (0.0708, 0.232)] {
            assert!(is_audible(discord, &[music]));
        }
    }

    #[test]
    fn ignores_the_mirrored_sound_of_the_pc() {
        // Auch gemessen: Discord zeigt den Pegel eines anderen Programms an.
        for (discord, other) in [(0.0275, 0.0275), (0.1097, 0.1097), (0.62, 0.62)] {
            assert!(!is_audible(discord, &[0.0, other]));
        }
        // Zwei Programme zusammen liegen zwischen dem lauteren und der Summe.
        assert!(!is_audible(0.38, &[0.3, 0.2]));
        // Redet jemand dazu, passt es nicht mehr, egal ob lauter oder leiser als die Musik.
        for discord in [0.27, 0.34, 0.8651] {
            assert!(is_audible(discord, &[0.3]), "{discord}");
        }
        // Ohne anderen Ton zählt jede Stimme, fast Stille aber nicht.
        assert!(is_audible(0.05, &[]) && !is_audible(0.01, &[]));
        // Ganz laute Musik wird von Windows begrenzt.
        assert!(!is_audible(0.93, &[0.99]));
    }

    #[test]
    fn makes_room_for_voices() {
        let mut room = Room::new();
        assert!(!room.wait(200, true, false), "kurzer Ton zählt nicht");
        assert!(!room.wait(500, false, false));
        assert!(room.wait(500, true, false));
        assert!(room.wait(2000, false, false), "Sprechpause");
        assert!(!room.wait(1000, false, false));
        assert!(room.playing);
    }

    #[test]
    fn pauses_for_videos_and_continues() {
        let mut room = Room::new();
        room.wait(500, false, true);
        assert!(!room.playing);
        room.wait(2000, false, false);
        assert!(!room.playing, "stille Stelle im Video");
        room.wait(1500, false, false);
        assert!(room.playing);
    }

    #[test]
    fn respects_the_user() {
        // Trotz Video weiterhören
        let mut room = Room::new();
        room.wait(2500, false, true);
        room.playing = true;
        room.wait(5000, false, true);
        assert!(room.playing);
        // Nach dem Video gilt wieder das Übliche.
        room.wait(4000, false, false);
        room.wait(500, false, true);
        assert!(!room.playing);
        // Vorher schon angehalten: Nach dem Video geht die Musik nicht von selbst an.
        let mut room = Room::new();
        room.playing = false;
        room.wait(1000, false, true);
        room.wait(5000, false, false);
        assert!(!room.playing);
    }

    #[test]
    fn starts_and_ends_scenes() {
        let scene = Scene {
            program: "game.exe".into(),
            name: "Game".into(),
            music: None,
            volume: 0.5,
        };
        let scenes = [scene.clone()];
        let on: HashMap<u32, String> = [(1, "game.exe".to_string())].into();
        let off = HashMap::new();
        let mut stage = Stage::default();
        assert_eq!(stage.step(&scenes, &on, Some("other.exe")), None);
        let started = stage.step(&scenes, &on, Some("game.exe"));
        assert_eq!(started, Some(Change::Start(scene)));
        assert_eq!(stage.volume(&scenes), 0.5);
        // Im Hintergrund läuft es weiter.
        assert_eq!(stage.step(&scenes, &on, Some("other.exe")), None);
        assert_eq!(stage.step(&scenes, &off, None), None);
        assert_eq!(stage.step(&scenes, &off, None), Some(Change::End));
        assert_eq!(stage.volume(&scenes), 1.0);
    }

    #[test]
    fn is_off_until_wanted_and_knows_programs() {
        let config: Config = serde_json::from_str("{}").unwrap();
        assert!(!config.on);
        assert_eq!(config.reaction("discord.exe"), Reaction::Lower);
        assert_eq!(config.reaction("chrome.exe"), Reaction::Pause);
        assert_eq!(config.reaction("game.exe"), Reaction::Ignore);
        assert_eq!(pretty("discord.exe"), "Discord");
        let name = |file, title| program_name(file, title);
        assert_eq!(
            name("fortniteclient-win64-shipping.exe", "Fortnite  "),
            "Fortnite"
        );
        assert_eq!(name("chrome.exe", "Chrome tips - Google Chrome"), "Chrome");
        assert_eq!(name("notepad.exe", "Einkauf"), "Notepad");
    }

    #[test]
    fn finds_the_player_behind_helpers() {
        let parents = HashMap::from([(3, 2), (2, 1), (9, 9)]);
        assert!(belongs_to(3, 1, &parents));
        assert!(belongs_to(1, 1, &parents));
        assert!(!belongs_to(1, 3, &parents));
        assert!(!belongs_to(9, 1, &parents));
        assert!(!belongs_to(3, 0, &parents));
    }

    /// Zeigt nur an, was der Mixer gerade meldet: `RUSTIFY_LISTEN=<Nummer von Soloist>`
    #[test]
    #[ignore = "schaut in den echten Lautstärkemixer"]
    fn listens_to_the_mixer() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        set_player(0);
        let (running, parents) = programs();
        for sound in unsafe { sounds(&running, &parents) }.unwrap() {
            let level = unsafe { sound.volume.GetMasterVolume() }.unwrap();
            let peak = unsafe { sound.meter.GetPeakValue() }.unwrap();
            let Sound {
                program, is_player, ..
            } = &sound;
            println!("{program}: Soloist {is_player}, Regler {level:.3}, Pegel {peak:.3}");
        }
    }

    /// Wie sehr zwei Pegel zusammenhängen, und wie laut der erste gemessen am zweiten ist
    fn compare(a: &[f32], b: &[f32]) -> (f32, f32) {
        let mean = |x: &[f32]| x.iter().sum::<f32>() / x.len() as f32;
        let (mean_a, mean_b) = (mean(a), mean(b));
        let sum = |f: &dyn Fn(f32, f32) -> f32| -> f32 {
            let pairs = a.iter().zip(b);
            pairs.map(|(a, b)| f(a - mean_a, b - mean_b)).sum()
        };
        let both = sum(&|a, b| a * b);
        let spread = (sum(&|a, _| a * a) * sum(&|_, b| b * b)).sqrt();
        (both / spread, mean_a / mean_b)
    }

    /// Schreibt die Pegel aller Programme eine Weile mit, nur als Zahlen:
    /// `RUSTIFY_LISTEN=<Nummer von Soloist>`
    #[test]
    #[ignore = "schaut in den echten Lautstärkemixer"]
    fn records_the_levels() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        set_player(0);
        let (running, parents) = programs();
        let sounds = unsafe { sounds(&running, &parents) }.unwrap();
        let mut levels = vec![Vec::new(); sounds.len()];
        for _ in 0..1500 {
            for (sound, levels) in sounds.iter().zip(&mut levels) {
                levels.push(unsafe { sound.meter.GetPeakValue() }.unwrap_or(0.0));
            }
            std::thread::sleep(TICK / 5);
        }
        if let Ok(path) = std::env::var("RUSTIFY_SHEET") {
            let names: Vec<_> = sounds.iter().map(|sound| sound.program.clone()).collect();
            let rows = (0..levels[0].len()).map(|row| {
                let row: Vec<_> = levels.iter().map(|l| format!("{:.5}", l[row])).collect();
                row.join(";")
            });
            let rows: Vec<String> = std::iter::once(names.join(";")).chain(rows).collect();
            fs::write(path, rows.join("\n")).unwrap();
        }
        // Hängt ein Programm am Ton eines anderen? 1.0 heißt: Beide gehen immer gleich mit.
        for (first, a) in sounds.iter().zip(&levels) {
            for (second, b) in sounds.iter().zip(&levels) {
                if first.program < second.program && a.iter().chain(b).any(|level| *level > 0.0) {
                    let (alike, ratio) = compare(a, b);
                    let (first, second) = (&first.program, &second.program);
                    println!("{first} / {second}: gleich {alike:.3}, Verhältnis {ratio:.3}");
                }
            }
        }
        for (sound, levels) in sounds.iter().zip(&mut levels) {
            levels.sort_by(f32::total_cmp);
            let at = |share: f32| levels[((levels.len() - 1) as f32 * share) as usize];
            let level = unsafe { sound.volume.GetMasterVolume() }.unwrap();
            println!(
                "{:<24} Soloist {:<5} Regler {level:.2}  Pegel 10%: {:.4}  50%: {:.4}  90%: {:.4}  max: {:.4}",
                sound.program,
                sound.is_player,
                at(0.1),
                at(0.5),
                at(0.9),
                at(1.0)
            );
        }
    }

    /// Der ganze Autopilot mit echtem Ton. `RUSTIFY_LISTEN` spielt die Musik, `powershell.exe`
    /// die Stimme. Eine Zeile je Sekunde: wer die Musik leiser macht (D: Discord, P: Stimme).
    #[test]
    #[ignore = "regelt die Lautstärke eines Testprogramms"]
    fn makes_room_for_real_sound() {
        assert!(std::env::var_os("RUSTIFY_DATA_DIR").is_some());
        let (commands, _inbox) = tokio::sync::mpsc::unbounded_channel();
        let config = Config {
            on: true,
            programs: [("powershell.exe".to_string(), Reaction::Lower)].into(),
            ..Config::default()
        };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        set_player(0);
        set_playing(true);
        configure(config, &commands);
        for _ in 0..18 {
            let mut line = String::new();
            let mut lowest = 1.0f32;
            let (mut discord, mut music) = (0.0f32, 0.0f32);
            let mut watcher = Mixer::default();
            let (running, parents) = programs();
            watcher.sounds = unsafe { sounds(&running, &parents) }.unwrap();
            for _ in 0..20 {
                std::thread::sleep(TICK);
                line.push(match status().lowered_by.as_deref() {
                    Some("discord.exe") => 'D',
                    Some("powershell.exe") => 'P',
                    Some(_) => '?',
                    None => '.',
                });
                lowest = lowest.min(gain());
                for sound in &watcher.sounds {
                    let peak = unsafe { sound.meter.GetPeakValue() }.unwrap_or(0.0);
                    if sound.program == "discord.exe" {
                        discord = discord.max(peak);
                    } else if sound.is_player {
                        let level = unsafe { sound.volume.GetMasterVolume() }.unwrap_or(1.0);
                        music = music.max(peak * level);
                    }
                }
            }
            println!("{line}  {lowest:.2}  Discord {discord:.4}  Musik {music:.4}");
        }
        shut_down();
        assert!(!level_file().exists());
    }

    /// Wie viel Rechenzeit der Autopilot kostet, solange Musik läuft
    #[test]
    #[ignore = "schaut in den echten Lautstärkemixer"]
    fn listens_to_the_mixer_cheaply() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut mixer = Mixer::default();
        let time = |count: u32, work: &mut dyn FnMut()| {
            let start = Instant::now();
            (0..count).for_each(|_| work());
            start.elapsed().as_secs_f64() / f64::from(count)
        };
        let around = time(20, &mut || mixer.look_around());
        let loud = time(400, &mut || drop(mixer.loud()));
        let share = around / LOOK_AROUND.as_secs_f64() + loud / STEP.as_secs_f64();
        let core = share * 100.0;
        println!("umsehen {around:.5} s, Pegel {loud:.6} s, {core:.2} % eines Kerns");
    }

    #[test]
    fn fades_softly() {
        assert!(fade(1.0, 0.3, TICK) > 0.8);
        assert_eq!(fade(0.35, 0.3, Duration::from_secs(1)), 0.3);
        assert_eq!(fade(0.99, 1.0, Duration::from_secs(1)), 1.0);
    }
}
