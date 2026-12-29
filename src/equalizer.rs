//! Der Equalizer (freiwillig, anfangs aus). Soloist kann den Klang nicht selbst ändern. Darum
//! wird es im Lautstärkemixer fast stumm gestellt, und Rustify gibt seinen Ton gleich weiter:
//! wieder in voller Lautstärke und mit angepasstem Klang. Gespeichert wird davon nichts.
//!
//! Den Mixer bedient allein der Autopilot-Thread (siehe `autopilot.rs`). Weil hier stark
//! verstärkt wird, passt eine Sicherung auf: Ist Soloist nicht leise gestellt, kommt nichts.

use std::{
    collections::VecDeque,
    f64::consts::TAU,
    fs,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::Thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Media::Audio::{
            AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            Endpoints::IAudioMeterInformation, IAudioCaptureClient, IAudioClient,
            IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume,
            MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
            },
            Threading::{
                CreateEventW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
                WaitForSingleObject,
            },
        },
    },
    core::Result,
};

use crate::{autopilot, meter, settings};

pub const COUNT: usize = 10;
/// Die Mitten der Bereiche in Hertz
pub const BANDS: [f32; COUNT] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
/// So viele Dezibel geht es höchstens rauf oder runter.
pub const RANGE: f32 = 12.0;
pub const PRESETS: [(&str, [f32; COUNT]); 6] = [
    ("Flat", [0.0; COUNT]),
    (
        "Bass boost",
        [6.0, 6.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    ),
    (
        "Deep bass",
        [9.0, 7.0, 3.0, 0.0, -1.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    ),
    (
        "Vocals",
        [-3.0, -2.0, -1.0, 0.0, 2.0, 4.0, 4.0, 2.0, 0.0, -1.0],
    ),
    (
        "Treble boost",
        [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 4.0, 5.0, 6.0],
    ),
    (
        "Party",
        [5.0, 4.0, 2.0, 0.0, -2.0, -2.0, 0.0, 2.0, 4.0, 5.0],
    ),
];

/// So leise steht Soloist im Mixer, solange Rustify seinen Ton weitergibt.
pub const QUIET: f32 = 0.01;
/// Nach so langer Pause wird der Ton geschlossen, sonst schläft der PC nicht ein.
const IDLE: Duration = Duration::from_secs(10);
/// Klappt es nicht, erst nach einer Weile noch einmal versuchen.
const RETRY: Duration = Duration::from_secs(10);
/// So viel Ton liegt bereit, damit nichts abreißt.
const RESERVE: f32 = 0.02;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub on: bool,
    /// Dezibel für jeden Bereich
    pub bands: [f32; COUNT],
}

impl Settings {
    pub fn load() -> Self {
        let text = fs::read_to_string(file()).unwrap_or_default();
        let mut settings: Self = serde_json::from_str(&text).unwrap_or_default();
        for band in &mut settings.bands {
            *band = band.clamp(-RANGE, RANGE);
        }
        settings
    }

    pub fn save(&self) -> std::io::Result<()> {
        settings::replace_file(&file(), &serde_json::to_vec(self)?)
    }

    pub fn preset(&self) -> &'static str {
        let same = PRESETS.iter().find(|(_, bands)| *bands == self.bands);
        same.map_or("Custom", |(name, _)| name)
    }
}

fn file() -> PathBuf {
    settings::data_dir().join("equalizer.json")
}

/// Wurde er schon einmal benutzt? Dann könnte Soloist auf einem Gerät noch leise stehen.
pub fn was_used() -> bool {
    file().exists()
}

// ---------- Verbindung zum Rest von Rustify ----------

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static THREAD: OnceLock<Thread> = OnceLock::new();
static PLAYERS: Mutex<Players> = Mutex::new(Players(Vec::new()));

/// Pegel und Regler von Soloist im Lautstärkemixer
struct Players(Vec<(IAudioMeterInformation, ISimpleAudioVolume)>);

// Beide Threads gehören zum selben COM-Bereich (MTA), dort darf man sie weitergeben.
unsafe impl Send for Players {}

pub fn set_players(players: Vec<(IAudioMeterInformation, ISimpleAudioVolume)>) {
    *PLAYERS.lock().unwrap() = Players(players);
}

/// Ist der Equalizer aus, läuft auch kein Hintergrund-Thread.
pub fn configure(settings: Settings) {
    let on = settings.on;
    *SETTINGS.lock().unwrap() = Some(settings);
    FAILED.store(false, Ordering::Relaxed);
    if on {
        THREAD.get_or_init(|| std::thread::spawn(run).thread().clone());
    }
    wake();
}

pub fn wake() {
    if let Some(thread) = THREAD.get() {
        thread.unpark();
    }
}

/// Gibt Rustify den Ton gerade selbst aus? Dann muss Soloist im Mixer leise sein.
pub fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn has_failed() -> bool {
    FAILED.load(Ordering::Relaxed)
}

fn set_active(active: bool) {
    if ACTIVE.swap(active, Ordering::Relaxed) != active {
        meter::follow_own_sound(active);
        autopilot::wake();
    }
}

// ---------- Klang (ohne Windows, darum gut zu testen) ----------

/// Hebt oder senkt einen Bereich, für links und rechts.
#[derive(Clone, Copy, Default)]
struct Band {
    /// Dezibel, für die die Werte ausgerechnet sind
    gain: f32,
    factors: [f64; 5],
    memory: [[f64; 2]; 2],
}

impl Band {
    fn tune(&mut self, hertz: f32, gain: f32, rate: f32) {
        self.gain = gain;
        // Eine Oktave breit, nach dem "Audio EQ Cookbook"
        let a = 10f64.powf(f64::from(gain) / 40.0);
        let (sin, cos) = (TAU * f64::from(hertz) / f64::from(rate)).sin_cos();
        let alpha = sin / (2.0 * std::f64::consts::SQRT_2);
        let first = 1.0 + alpha / a;
        self.factors = [
            (1.0 + alpha * a) / first,
            -2.0 * cos / first,
            (1.0 - alpha * a) / first,
            -2.0 * cos / first,
            (1.0 - alpha / a) / first,
        ];
    }

    fn run(&mut self, side: usize, value: f64) -> f64 {
        let [b0, b1, b2, a1, a2] = self.factors;
        let memory = &mut self.memory[side];
        let out = b0 * value + memory[0];
        memory[0] = b1 * value - a1 * out + memory[1];
        memory[1] = b2 * value - a2 * out;
        out
    }
}

struct Chain {
    rate: f32,
    bands: [Band; COUNT],
    /// Nimmt zu laute Stellen zurück, damit es nicht kratzt.
    limit: f32,
}

impl Chain {
    const LOUDEST: f32 = 0.98;

    fn new(rate: f32) -> Self {
        Self {
            rate,
            bands: [Band::default(); COUNT],
            limit: 1.0,
        }
    }

    /// `samples`: links und rechts im Wechsel
    fn run(&mut self, samples: &mut [f32], wanted: &[f32; COUNT]) {
        let release = 1.0 / (0.2 * self.rate);
        // In kleinen Stücken, damit beim Ziehen am Regler nichts knackt
        for part in samples.chunks_mut(128) {
            for (index, band) in self.bands.iter_mut().enumerate() {
                let far = wanted[index] - band.gain;
                if far != 0.0 && BANDS[index] < self.rate * 0.45 {
                    let step = far.clamp(-0.25, 0.25);
                    band.tune(BANDS[index], band.gain + step, self.rate);
                }
            }
            for pair in part.as_chunks_mut::<2>().0 {
                for (side, sample) in pair.iter_mut().enumerate() {
                    let mut value = f64::from(*sample);
                    for band in self.bands.iter_mut().filter(|band| band.gain != 0.0) {
                        value = band.run(side, value);
                    }
                    *sample = value as f32;
                }
                let peak = pair[0].abs().max(pair[1].abs());
                self.limit = (self.limit + release).min(1.0);
                if peak * self.limit > Self::LOUDEST {
                    self.limit = Self::LOUDEST / peak;
                }
                pair[0] *= self.limit;
                pair[1] *= self.limit;
            }
        }
    }
}

/// Die Sicherung: Verstärkt wird nur, wenn der Ton sicher vom leise gestellten Soloist kommt.
struct Guard {
    /// Lautester Pegel von Soloist, gerade und im Abschnitt davor
    recent: [f32; 2],
    /// So lange läuft der jetzige Abschnitt schon.
    age: f32,
    /// So lange ist schon alles in Ordnung (Sekunden).
    calm: f32,
    /// 0: stumm, 1: offen. Dazwischen wird weich geblendet.
    open: f32,
}

impl Guard {
    const WAIT: f32 = 0.1;
    const MEMORY: f32 = 0.1;

    fn new() -> Self {
        Self {
            recent: [0.0; 2],
            age: 0.0,
            calm: 0.0,
            open: 0.0,
        }
    }

    /// `raw`: lautester Wert dieses Stücks, noch unverstärkt. `player`: Pegel von Soloist oder
    /// `None`, wenn es nicht leise gestellt ist.
    fn check(&mut self, raw: f32, player: Option<f32>, seconds: f32) -> bool {
        self.age += seconds;
        if self.age > Self::MEMORY {
            self.recent = [0.0, self.recent[0]];
            self.age = 0.0;
        }
        self.recent[0] = self.recent[0].max(player.unwrap_or(0.0));
        let recent = self.recent[0].max(self.recent[1]);
        // Kommt mehr an, als Soloist ausgibt, ist etwas anderes zu hören.
        let expected = raw <= 2.0 * recent + 1e-5 && raw <= 1.5 * QUIET;
        self.calm = if player.is_some() && expected {
            self.calm + seconds
        } else {
            0.0
        };
        self.calm >= Self::WAIT
    }

    /// Verstärkt den Ton wieder auf normal. Zugehen muss es sofort, aufgehen weich.
    fn apply(&mut self, samples: &mut [f32], open: bool, rate: f32) {
        for pair in samples.as_chunks_mut::<2>().0 {
            self.open = if open {
                (self.open + 1.0 / (0.05 * rate)).min(1.0)
            } else {
                0.0
            };
            pair[0] *= self.open / QUIET;
            pair[1] *= self.open / QUIET;
        }
    }
}

// ---------- Der Thread ----------

fn run() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
    loop {
        if !wanted().0 {
            set_active(false);
            std::thread::park();
            continue;
        }
        if autopilot::player() == 0 || !autopilot::is_playing() {
            // Wird geweckt, sobald es losgeht.
            std::thread::park_timeout(Duration::from_secs(1));
            continue;
        }
        match pass_on() {
            Ok(()) => FAILED.store(false, Ordering::Relaxed),
            Err(error) => {
                log::warn!("Der Equalizer geht nicht: {error}");
                FAILED.store(true, Ordering::Relaxed);
                set_active(false);
                std::thread::park_timeout(RETRY);
            }
        }
    }
}

fn wanted() -> (bool, [f32; COUNT]) {
    let settings = SETTINGS.lock().unwrap();
    let on = !autopilot::is_closing() && settings.as_ref().is_some_and(|s| s.on);
    (on, settings.as_ref().map(|s| s.bands).unwrap_or_default())
}

/// Pegel von Soloist. `None`: Es ist nicht (überall) leise gestellt.
fn player_level() -> Option<f32> {
    let players = PLAYERS.lock().unwrap();
    let mut level: Option<f32> = None;
    for (meter, volume) in &players.0 {
        let set = unsafe { volume.GetMasterVolume() }.ok()?;
        if set > QUIET * 1.2 {
            return None;
        }
        let peak = unsafe { meter.GetPeakValue() }.unwrap_or(0.0);
        level = Some(level.unwrap_or(0.0).max(peak));
    }
    level
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Der Klang für eigene Dateien. Die gibt Rustify selbst aus, darum geht es hier ohne Umweg.
pub struct Tone(Chain);

impl Tone {
    pub fn new(rate: u32) -> Self {
        let mut chain = Chain::new(rate as f32);
        // Von Anfang an richtig eingestellt, statt am Anfang jedes Titels zu gleiten
        let (on, bands) = wanted();
        for (index, band) in chain.bands.iter_mut().enumerate() {
            if on && bands[index] != 0.0 && BANDS[index] < chain.rate * 0.45 {
                band.tune(BANDS[index], bands[index], chain.rate);
            }
        }
        Self(chain)
    }

    /// `samples`: links und rechts im Wechsel
    pub fn run(&mut self, samples: &mut [f32]) {
        let (on, bands) = wanted();
        let bands = if on { bands } else { [0.0; COUNT] };
        let is_flat = self.0.bands.iter().all(|band| band.gain == 0.0);
        if !(is_flat && bands == [0.0; COUNT]) {
            self.0.run(samples, &bands);
        }
    }
}

/// Öffnet die Ausgabe zum Lautsprecher: links und rechts als Kommazahlen. Passt `rate` nicht
/// zum Gerät, rechnet Windows um.
pub fn open_output(device: &IMMDevice, rate: u32, space: Duration) -> Result<IAudioClient> {
    let format = WAVEFORMATEX {
        // Kommazahlen: So geht beim Leiserstellen und Verstärken nichts verloren.
        wFormatTag: 3,
        nChannels: 2,
        nSamplesPerSec: rate,
        nAvgBytesPerSec: rate * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    };
    let convert = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    let space = space.as_nanos() as i64 / 100;
    unsafe {
        let output: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        output.Initialize(AUDCLNT_SHAREMODE_SHARED, convert, space, 0, &format, None)?;
        Ok(output)
    }
}

/// Das Gerät, das Windows gerade benutzt, und sein Name
pub fn speakers() -> Result<(IMMDevice, String)> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let id = device.GetId()?;
        let name = id.to_string().unwrap_or_default();
        CoTaskMemFree(Some(id.0.cast()));
        Ok((device, name))
    }
}

/// Gibt den Ton weiter, bis der Equalizer aus ist, länger nichts läuft, Soloist neu gestartet
/// wurde oder Windows ein anderes Gerät benutzt.
fn pass_on() -> Result<()> {
    let process = autopilot::player();
    let (device, name) = speakers()?;
    let ready = Event(unsafe { CreateEventW(None, false, false, None) }?);
    let (input, output, rate): (IAudioClient, IAudioClient, u32) = unsafe {
        let output: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let mix = output.GetMixFormat()?;
        let rate = (*mix).nSamplesPerSec;
        CoTaskMemFree(Some(mix.cast()));
        let format = WAVEFORMATEX {
            // Kommazahlen: So geht beim Leiserstellen und Verstärken nichts verloren.
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let convert = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        output.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            convert,
            1_500_000,
            0,
            &format,
            None,
        )?;
        let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        let input = meter::capture(process, &format, flags, Some(ready.0))?;
        (input, output, rate)
    };
    let source: IAudioCaptureClient = unsafe { input.GetService() }?;
    let target: IAudioRenderClient = unsafe { output.GetService() }?;
    let space = unsafe { output.GetBufferSize() }?;
    let speed = rate as f32;
    let reserve = (speed * RESERVE) as usize;
    let (mut chain, mut guard) = (Chain::new(speed), Guard::new());
    let mut queue: VecDeque<f32> = VecDeque::new();
    let (mut looked, mut played) = (Instant::now(), Instant::now());
    let mut leaving: Option<Instant> = None;
    unsafe {
        input.Start()?;
        output.Start()?;
    }
    set_active(true);

    loop {
        unsafe { WaitForSingleObject(ready.0, 20) };
        let (on, bands) = wanted();
        while unsafe { source.GetNextPacketSize() }? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            unsafe { source.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
            let count = frames as usize * 2;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
            let mut samples = if silent {
                vec![0.0; count]
            } else {
                unsafe { std::slice::from_raw_parts(data.cast::<f32>(), count) }.to_vec()
            };
            unsafe { source.ReleaseBuffer(frames) }?;
            let raw = samples
                .iter()
                .fold(0.0f32, |peak, value| peak.max(value.abs()));
            let open = guard.check(raw, player_level(), frames as f32 / speed);
            guard.apply(&mut samples, open, speed);
            chain.run(&mut samples, &bands);
            queue.extend(samples);
        }
        let waiting = unsafe { output.GetCurrentPadding() }? as usize;
        if waiting == 0 && !queue.is_empty() {
            // Abgerissen oder am Anfang: erst wieder etwas Vorrat, sonst knackt es dauernd.
            (0..reserve * 2).for_each(|_| queue.push_front(0.0));
        }
        // Staut sich etwas an, käme die Musik immer später.
        let most = reserve * 5;
        while queue.len() / 2 + waiting > most && queue.len() >= 2 {
            queue.drain(..2);
        }
        let count = (queue.len() / 2).min(space as usize - waiting);
        if count > 0 {
            unsafe {
                let data = target.GetBuffer(count as u32)?.cast::<f32>();
                let place = std::slice::from_raw_parts_mut(data, count * 2);
                place
                    .iter_mut()
                    .zip(queue.drain(..count * 2))
                    .for_each(|(to, value)| *to = value);
                target.ReleaseBuffer(count as u32, 0)?;
            }
        }

        if autopilot::is_playing() {
            played = Instant::now();
        }
        if !on {
            // Soloist wird wieder laut, und die Sicherung macht hier zu. Erst dann aufhören.
            set_active(false);
            let since = *leaving.get_or_insert_with(Instant::now);
            if player_level().is_none() || since.elapsed() > Duration::from_secs(1) {
                break;
            }
        }
        let moved = looked.elapsed() > Duration::from_millis(500) && {
            looked = Instant::now();
            speakers()?.1 != name
        };
        if moved || autopilot::player() != process || played.elapsed() > IDLE {
            break;
        }
    }
    unsafe {
        output.Stop()?;
        input.Stop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 48_000.0;

    /// Wie viel Dezibel lauter ein Ton durch die Kette wird
    fn change(hertz: f32, amount: f32, bands: &[f32; COUNT]) -> f32 {
        let mut chain = Chain::new(RATE);
        let mut samples: Vec<f32> = (0..48_000)
            .flat_map(|i| [(i as f32 * hertz * std::f32::consts::TAU / RATE).sin() * amount; 2])
            .collect();
        chain.run(&mut samples, bands);
        let end = &samples[48_000..];
        assert!(end.iter().all(|value| value.abs() <= 0.981));
        let peak = end.iter().fold(0.0f32, |peak, value| peak.max(value.abs()));
        20.0 * (peak / amount).log10()
    }

    #[test]
    fn changes_only_the_wanted_part() {
        let mut bands = [0.0; COUNT];
        assert!(change(1000.0, 0.1, &bands).abs() < 0.05);
        bands[1] = 9.0;
        assert!((change(64.0, 0.1, &bands) - 9.0).abs() < 0.3);
        assert!(change(1000.0, 0.1, &bands).abs() < 0.2);
        bands[1] = -12.0;
        assert!((change(64.0, 0.1, &bands) + 12.0).abs() < 0.3);
    }

    #[test]
    fn never_gets_too_loud() {
        // `change` prüft selbst, dass nichts über das Ziel hinausgeht.
        assert!(change(64.0, 0.9, &[RANGE; COUNT]) < 1.0);
    }

    #[test]
    fn stays_silent_until_the_player_is_quiet() {
        let mut guard = Guard::new();
        let step = 0.01;
        for _ in 0..50 {
            assert!(!guard.check(0.5, None, step), "Soloist ist noch laut");
        }
        for _ in 0..9 {
            assert!(!guard.check(0.005, Some(0.5), step), "erst abwarten");
        }
        guard.check(0.005, Some(0.5), step);
        assert!(guard.check(0.005, Some(0.5), step));
        // Neues Gerät: Es kommt Ton, aber nicht vom bekannten, leisen Soloist.
        for _ in 0..40 {
            guard.check(0.0, Some(0.0), step);
        }
        assert!(!guard.check(0.004, Some(0.0), step));
        // Lauter, als es leise gestellt sein kann
        for _ in 0..40 {
            guard.check(0.005, Some(0.5), step);
        }
        assert!(!guard.check(0.3, Some(0.5), step));
        let mut samples = [0.3; 8];
        guard.open = 1.0;
        guard.apply(&mut samples, false, RATE);
        assert_eq!(samples, [0.0; 8]);
    }

    /// Der ganze Weg mit echtem Ton: RUSTIFY_LISTEN spielt einen 220-Hz-Ton, Spitze 0,02.
    #[test]
    #[ignore = "braucht ein Programm, das einen Ton spielt"]
    fn listens_to_the_whole_way() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let (commands, _keep) = tokio::sync::mpsc::unbounded_channel();
        let mut bands = [0.0; COUNT];
        autopilot::set_player(0);
        autopilot::set_playing(true);
        let on = |bands| Settings { on: true, bands };
        on(bands).save().unwrap();
        autopilot::configure(Default::default(), &commands);
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 48_000 * 8,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let input = meter::capture(
            std::process::id(),
            &format,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            None,
        )
        .unwrap();
        let source: IAudioCaptureClient = unsafe { input.GetService() }.unwrap();
        unsafe { input.Start() }.unwrap();
        let listen = |name: &str, seconds: f32| {
            let mut heard: Vec<f32> = Vec::new();
            let start = Instant::now();
            while start.elapsed().as_secs_f32() < seconds {
                std::thread::sleep(Duration::from_millis(10));
                while unsafe { source.GetNextPacketSize() }.unwrap() > 0 {
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    unsafe {
                        source
                            .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                            .unwrap();
                        let all =
                            std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * 2);
                        heard.extend(all.iter().step_by(2));
                        source.ReleaseBuffer(frames).unwrap();
                    }
                }
            }
            let peak = heard
                .iter()
                .fold(0.0f32, |peak, value| peak.max(value.abs()));
            // Ein reiner Ton erfüllt x[n+1] + x[n-1] = 2 cos(w) x[n]. Risse fallen sofort auf.
            let turn = 2.0 * (std::f32::consts::TAU * 220.0 / 48_000.0).cos();
            let torn = heard
                .windows(3)
                .filter(|w| (w[2] + w[0] - turn * w[1]).abs() > peak * 0.02);
            let (level, _) = {
                let players = PLAYERS.lock().unwrap();
                let level = players
                    .0
                    .first()
                    .map(|(_, volume)| unsafe { volume.GetMasterVolume() });
                (level, ())
            };
            let loud = heard
                .chunks(480)
                .filter(|part| part.iter().any(|v| v.abs() > peak / 2.0));
            let share = loud.count() as f32 / (heard.len() / 480) as f32;
            let torn = torn.count();
            println!(
                "{name}: Spitze {peak:.4}, Risse {torn}, zu hören {share:.2}, Regler {level:?}"
            );
            peak
        };
        listen("aus", 0.5);
        configure(on(bands));
        listen("einschalten", 1.0);
        let flat = listen("flach", 2.0);
        bands[3] = 6.0;
        configure(on(bands));
        listen("ziehen", 0.5);
        let boosted = listen("250 Hz +6", 2.0);
        let volume = PLAYERS.lock().unwrap().0[0].1.clone();
        unsafe { volume.SetMasterVolume(1.0, std::ptr::null()) }.unwrap();
        let danger = listen("jemand stellt Soloist laut", 1.8);
        listen("wieder normal", 1.0);
        configure(Settings { on: false, bands });
        listen("ausschalten", 0.7);
        let after = unsafe { volume.GetMasterVolume() }.unwrap();
        println!("Regler am Ende {after}");
        assert!((0.018..0.022).contains(&flat));
        assert!(boosted > 1.6 * flat && danger < 0.06 && after == 1.0);
    }

    #[test]
    fn reads_settings() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(!settings.on);
        assert_eq!(settings.preset(), "Flat");
        let mut custom = settings.clone();
        custom.bands[3] = 1.0;
        assert_eq!(custom.preset(), "Custom");
    }
}
