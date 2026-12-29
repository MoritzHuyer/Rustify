//! Spielt eigene Musikdateien ab. Soloist kann nur Titel von Spotify, darum macht Rustify das
//! hier selbst: Datei entpacken, Klang anpassen und an Windows weitergeben.
//!
//! Was gespielt wird, entscheidet `playback.rs`. Hier kommen nur Aufträge an, und zurück geht,
//! was daraus geworden ist.

use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use symphonia::core::{
    codecs::audio::{AudioDecoder, AudioDecoderOptions},
    errors::Error,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
    units::{Time, TimeBase},
};
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::{
    Media::Audio::{IAudioClient, IAudioRenderClient},
    System::{
        Com::{COINIT_MULTITHREADED, CoInitializeEx},
        Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST},
    },
};

use crate::{autopilot, equalizer, local, meter};

/// So viel Ton liegt bereit, damit nichts abreißt.
const RESERVE: Duration = Duration::from_millis(120);
const STEP: Duration = Duration::from_millis(15);
/// So oft wird gemeldet, wie weit der Titel ist.
const REPORT: Duration = Duration::from_secs(5);
/// So oft wird nachgesehen, ob Windows jetzt ein anderes Gerät benutzt.
const LOOK: Duration = Duration::from_millis(500);
/// So oft wird versucht, den Ton wieder zu öffnen, z. B. wenn der Kopfhörer abgezogen wurde.
const TRIES: u32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub enum Order {
    /// `start`: der wievielte gestartete Titel es ist. Steht in jeder Antwort dazu.
    Play {
        id: String,
        start: u32,
        position_ms: u32,
    },
    Pause,
    Resume,
    Seek(u32),
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub start: u32,
    pub news: News,
}

#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Started {
        duration_ms: u32,
    },
    Position(u32),
    Ended,
    /// Mit dieser Datei stimmt etwas nicht.
    Failed(String),
    /// Es gibt gerade nichts, worüber Ton kommen könnte.
    NoSound(String),
}

static VOLUME: AtomicU32 = AtomicU32::new(0);
static LEVEL: AtomicU32 = AtomicU32::new(0);

/// `percent`: Stellung des Reglers
pub fn set_volume(percent: u8) {
    let share = f32::from(percent) / 100.0;
    // Das Ohr hört nicht gleichmäßig: So fühlt sich die halbe Strecke auch halb so laut an.
    VOLUME.store((share * share).to_bits(), Ordering::Relaxed);
}

/// Wie laut gerade eigene Dateien zu hören sind (0 bis 1)
#[cfg(test)]
pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(Ordering::Relaxed))
}

fn set_level(level: f32) {
    LEVEL.store(level.to_bits(), Ordering::Relaxed);
}

pub fn spawn(reports: UnboundedSender<Report>) -> Sender<Order> {
    let (orders, inbox) = channel();
    std::thread::spawn(move || run(&inbox, &reports));
    orders
}

// ---------- Entpacken ----------

/// Eine geöffnete Musikdatei. Liefert immer links und rechts im Wechsel.
pub struct Source {
    path: PathBuf,
    /// Bis zum Ende gelesen
    finished: bool,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    time_base: Option<TimeBase>,
    duration_ms: u32,
    rate: u32,
    /// Entpackt, aber noch nicht abgeholt
    ready: Vec<f32>,
    /// So viele Tonpunkte nach einem Sprung noch weglassen
    skip: usize,
    raw: Vec<f32>,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|_| "The file isn't there anymore.".to_string())?;
        let broken = |_| "Rustify can't read this file.".to_string();
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ending) = path.extension().and_then(|end| end.to_str()) {
            hint.with_extension(ending);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(broken)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| "There's no music in this file.".to_string())?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or_else(|| "Rustify can't read this file.".to_string())?;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(broken)?;
        let (id, time_base) = (track.id, track.time_base);
        let length = track.duration.zip(time_base).map(|(length, base)| {
            let seconds = length.get() as f64 * f64::from(base.numer.get());
            (seconds / f64::from(base.denom.get()) * 1000.0) as u32
        });
        let mut source = Self {
            path: path.into(),
            finished: false,
            format,
            decoder,
            track: id,
            time_base,
            duration_ms: length.unwrap_or(0),
            rate: 0,
            ready: Vec::new(),
            skip: 0,
            raw: Vec::new(),
        };
        // Erst der entpackte Ton zeigt sicher, wie er abgespielt werden muss.
        if !source.fill()? || source.rate == 0 {
            return Err("There's no music in this file.".into());
        }
        Ok(source)
    }

    pub fn duration_ms(&self) -> u32 {
        self.duration_ms
    }

    /// Entpackt das nächste Stück. `false`: Die Datei ist zu Ende.
    fn fill(&mut self) -> Result<bool, String> {
        // Einzelne kaputte Stellen werden übersprungen, aber nicht endlos.
        let mut broken = 0;
        while self.ready.is_empty() {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.finished = true;
                    return Ok(false);
                }
                // Manche Dateien sind am Ende abgeschnitten.
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(false);
                }
                Err(Error::ResetRequired) => return Ok(false),
                Err(e) => return Err(format!("This file is damaged: {e}")),
            };
            if packet.track_id != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(sound) => {
                    let (rate, count) = (sound.spec().rate(), sound.spec().channels().count());
                    if self.rate == 0 {
                        self.rate = rate;
                    }
                    sound.copy_to_vec_interleaved(&mut self.raw);
                    to_stereo(&self.raw, count, &mut self.ready);
                    let left_out = self.skip.min(self.ready.len() / 2);
                    self.skip -= left_out;
                    self.ready.drain(..left_out * 2);
                }
                Err(Error::DecodeError(_) | Error::IoError(_)) if broken < 200 => broken += 1,
                Err(e) => return Err(format!("This file is damaged: {e}")),
            }
        }
        Ok(true)
    }

    /// Höchstens so viele Tonpunkte (je links und rechts). Leer: Die Datei ist zu Ende.
    fn take(&mut self, count: usize) -> Result<Vec<f32>, String> {
        let mut taken = Vec::with_capacity(count * 2);
        while taken.len() < count * 2 && self.fill()? {
            let part = self.ready.len().min(count * 2 - taken.len());
            taken.extend(self.ready.drain(..part));
        }
        Ok(taken)
    }

    /// Springt an eine Stelle. Liefert, wo es wirklich weitergeht.
    fn seek(&mut self, position_ms: u32) -> u32 {
        // Manche Formate lassen sich nach dem Ende nicht noch einmal lesen.
        if self.finished {
            match Self::open(&self.path) {
                Ok(fresh) => *self = fresh,
                Err(_) => return u32::MAX,
            }
        }
        let to = SeekTo::Time {
            time: Time::from_millis(position_ms.into()),
            track_id: Some(self.track),
        };
        match self.format.seek(SeekMode::Accurate, to) {
            Ok(place) => {
                self.decoder.reset();
                self.ready.clear();
                let early = (place.required_ts.get() - place.actual_ts.get()).max(0) as f64;
                let base = self.time_base.map_or(0.0, |base| {
                    f64::from(base.numer.get()) / f64::from(base.denom.get())
                });
                self.skip = (early * base * f64::from(self.rate)) as usize;
                position_ms
            }
            Err(error) => {
                log::warn!("Springen geht nicht: {error}");
                u32::MAX
            }
        }
    }
}

/// Mono kommt auf beide Seiten, bei Mehrkanalton wird alles auf zwei Seiten verteilt.
fn to_stereo(raw: &[f32], channels: usize, out: &mut Vec<f32>) {
    match channels {
        0 => {}
        1 => out.extend(raw.iter().flat_map(|value| [*value; 2])),
        2 => out.extend_from_slice(raw),
        _ => {
            for all in raw.chunks_exact(channels) {
                let (mut left, mut right) = (all[0], all[1]);
                for (place, value) in all.iter().enumerate().skip(2) {
                    match place {
                        // Mitte
                        2 => {
                            left += 0.7 * value;
                            right += 0.7 * value;
                        }
                        // Der Tieftöner bleibt weg, wie sonst auch.
                        3 if channels > 5 => {}
                        _ if place % 2 == 0 => left += 0.5 * value,
                        _ => right += 0.5 * value,
                    }
                }
                out.extend([left * 0.6, right * 0.6]);
            }
        }
    }
}

// ---------- Ausgeben ----------

/// Offene Verbindung zum Lautsprecher
struct Output {
    client: IAudioClient,
    target: IAudioRenderClient,
    /// Platz im Puffer von Windows
    space: usize,
    device: String,
    running: bool,
}

impl Output {
    fn open(rate: u32) -> windows::core::Result<Self> {
        let (device, name) = equalizer::speakers()?;
        // Anders als hier nötig, rechnet Windows selbst um.
        let client = equalizer::open_output(&device, rate, Duration::from_millis(400))?;
        let target = unsafe { client.GetService() }?;
        let space = unsafe { client.GetBufferSize() }? as usize;
        Ok(Self {
            client,
            target,
            space,
            device: name,
            running: false,
        })
    }

    fn set_running(&mut self, running: bool) -> windows::core::Result<()> {
        if self.running != running {
            unsafe {
                if running {
                    self.client.Start()?;
                } else {
                    self.client.Stop()?;
                }
            }
            self.running = running;
        }
        Ok(())
    }

    /// So viele Tonpunkte warten noch darauf, gehört zu werden.
    fn waiting(&self) -> windows::core::Result<usize> {
        Ok(unsafe { self.client.GetCurrentPadding() }? as usize)
    }

    fn write(&self, samples: &[f32]) -> windows::core::Result<()> {
        let count = samples.len() / 2;
        if count == 0 {
            return Ok(());
        }
        unsafe {
            let data = self.target.GetBuffer(count as u32)?.cast::<f32>();
            std::slice::from_raw_parts_mut(data, count * 2).copy_from_slice(&samples[..count * 2]);
            self.target.ReleaseBuffer(count as u32, 0)
        }
    }

    /// Wirft weg, was noch wartet, damit ein Sprung sofort zu hören ist.
    fn clear(&mut self) -> windows::core::Result<()> {
        let running = self.running;
        self.set_running(false)?;
        unsafe { self.client.Reset() }?;
        self.set_running(running)
    }
}

struct Song {
    start: u32,
    source: Source,
    output: Option<Output>,
    tone: equalizer::Tone,
    /// Lautstärke am Ende des letzten Stücks. Änderungen gehen von dort aus weich weiter.
    gain: f32,
    paused: bool,
    /// Die Datei ist fertig entpackt.
    read: bool,
    ended: bool,
    /// Bis hierhin ist der Ton an Windows übergeben, in Tonpunkten.
    position: u64,
    reported: Instant,
    looked: Instant,
    failures: u32,
}

enum Problem {
    File(String),
    Sound(windows::core::Error),
}

impl From<windows::core::Error> for Problem {
    fn from(error: windows::core::Error) -> Self {
        Self::Sound(error)
    }
}

impl Song {
    fn open(id: &str, start: u32, position_ms: u32) -> Result<Self, String> {
        let path = local::path(id).ok_or("This file isn't in your library anymore.")?;
        let mut source = Source::open(&path)?;
        let tone = equalizer::Tone::new(source.rate);
        let begin = match position_ms {
            0 => 0,
            ms => match source.seek(ms) {
                u32::MAX => 0,
                ms => ms,
            },
        };
        let position = u64::from(begin) * u64::from(source.rate) / 1000;
        let now = Instant::now();
        Ok(Self {
            start,
            source,
            output: None,
            tone,
            // Weich einblenden, sonst knackt es mitten im Titel.
            gain: 0.0,
            paused: false,
            read: false,
            ended: false,
            position,
            reported: now,
            looked: now,
            failures: 0,
        })
    }

    fn position_ms(&self) -> u32 {
        let waiting = self.output.as_ref().and_then(|out| out.waiting().ok());
        let heard = self.position.saturating_sub(waiting.unwrap_or(0) as u64);
        (heard * 1000 / u64::from(self.source.rate)) as u32
    }

    fn is_running(&self) -> bool {
        !self.paused && !self.ended
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(output) = &mut self.output
            && output.set_running(!paused).is_err()
        {
            self.output = None;
        }
    }

    fn seek(&mut self, position_ms: u32) {
        let place = self.source.seek(position_ms);
        if place == u32::MAX {
            return;
        }
        if self.output.as_mut().is_some_and(|out| out.clear().is_err()) {
            self.output = None;
        }
        self.position = u64::from(place) * u64::from(self.source.rate) / 1000;
        (self.read, self.ended, self.gain) = (false, false, 0.0);
    }

    /// Gibt so viel Ton weiter, wie gerade gebraucht wird. `true`: Alles war zu hören.
    fn step(&mut self) -> Result<bool, Problem> {
        if self.looked.elapsed() > LOOK {
            self.looked = Instant::now();
            let device = equalizer::speakers()?.1;
            if self.output.as_ref().is_some_and(|out| out.device != device) {
                self.output = None;
            }
        }
        let rate = self.source.rate;
        let output = match &mut self.output {
            Some(output) => output,
            None => self.output.insert(Output::open(rate)?),
        };
        let waiting = output.waiting()?;
        if self.read {
            return Ok(waiting == 0);
        }
        let reserve = (RESERVE.as_secs_f32() * rate as f32) as usize;
        let wanted = reserve.min(output.space).saturating_sub(waiting);
        let mut samples = self.source.take(wanted).map_err(Problem::File)?;
        self.read = samples.len() < wanted * 2;
        self.tone.run(&mut samples);
        let goal = f32::from_bits(VOLUME.load(Ordering::Relaxed)) * autopilot::gain();
        let peak = change_volume(&mut samples, &mut self.gain, goal, rate);
        set_level(peak);
        output.write(&samples)?;
        output.set_running(true)?;
        self.position += samples.len() as u64 / 2;
        self.failures = 0;
        Ok(false)
    }
}

/// Bringt den Ton auf die gewünschte Lautstärke, höchstens in 50 ms von ganz leise bis voll.
/// Liefert den lautesten Wert.
fn change_volume(samples: &mut [f32], gain: &mut f32, goal: f32, rate: u32) -> f32 {
    let step = 1.0 / (0.05 * rate as f32);
    let mut peak = 0.0f32;
    for pair in samples.as_chunks_mut::<2>().0 {
        *gain += (goal - *gain).clamp(-step, step);
        for sample in pair {
            *sample = (*sample * *gain).clamp(-1.0, 1.0);
            peak = peak.max(sample.abs());
        }
    }
    peak
}

// ---------- Der Thread ----------

fn run(orders: &Receiver<Order>, reports: &UnboundedSender<Report>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let mut song: Option<Song> = None;
    loop {
        let running = song.as_ref().is_some_and(Song::is_running);
        let order = if running {
            match orders.recv_timeout(STEP) {
                Ok(order) => Some(order),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            set_level(0.0);
            // Solange nichts läuft, kostet der Thread nichts.
            let Ok(order) = orders.recv() else { return };
            Some(order)
        };
        if let Some(order) = order {
            follow(order, &mut song, reports);
            continue;
        }
        let Some(current) = &mut song else { continue };
        let start = current.start;
        let tell = |news| {
            let _ = reports.send(Report { start, news });
        };
        match current.step() {
            Ok(true) => {
                tell(News::Ended);
                current.ended = true;
            }
            Ok(false) => {
                if current.reported.elapsed() > REPORT {
                    tell(News::Position(current.position_ms()));
                    current.reported = Instant::now();
                }
            }
            Err(Problem::File(message)) => {
                tell(News::Failed(message));
                song = None;
            }
            Err(Problem::Sound(error)) => {
                log::warn!("Eigene Dateien: {error}");
                current.output = None;
                current.failures += 1;
                if current.failures >= TRIES {
                    tell(News::NoSound("No speakers or headphones found.".into()));
                    song = None;
                } else {
                    std::thread::sleep(LOOK);
                }
            }
        }
    }
}

fn follow(order: Order, song: &mut Option<Song>, reports: &UnboundedSender<Report>) {
    let tell = |start, news| {
        let _ = reports.send(Report { start, news });
    };
    match order {
        Order::Play {
            id,
            start,
            position_ms,
        } => {
            // Erst Ruhe, dann das Neue
            *song = None;
            meter::follow_own_files(true);
            match Song::open(&id, start, position_ms) {
                Ok(new) => {
                    let duration_ms = new.source.duration_ms();
                    tell(start, News::Started { duration_ms });
                    *song = Some(new);
                }
                Err(message) => tell(start, News::Failed(message)),
            }
        }
        Order::Pause => {
            if let Some(song) = song {
                song.set_paused(true);
                tell(song.start, News::Position(song.position_ms()));
            }
        }
        Order::Resume => {
            if let Some(song) = song {
                song.set_paused(false);
                // Am Ende angehalten: Jetzt ist der nächste Titel dran.
                if song.ended {
                    tell(song.start, News::Ended);
                }
            }
        }
        Order::Seek(position_ms) => {
            if let Some(song) = song {
                song.seek(position_ms);
                tell(song.start, News::Position(song.position_ms()));
            }
        }
        Order::Stop => {
            *song = None;
            meter::follow_own_files(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_two_sides_out_of_everything() {
        let stereo = |raw: &[f32], channels| {
            let mut out = Vec::new();
            to_stereo(raw, channels, &mut out);
            out
        };
        assert_eq!(stereo(&[0.1, 0.2], 1), [0.1, 0.1, 0.2, 0.2]);
        assert_eq!(stereo(&[0.1, 0.2], 2), [0.1, 0.2]);
        // Bei 5.1 fällt der Tieftöner weg, die Mitte kommt auf beide Seiten.
        assert_eq!(stereo(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0], 6), [0.0, 0.0]);
        let middle = stereo(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0], 6);
        assert!(middle[0] > 0.4 && middle[0] == middle[1]);
    }

    #[test]
    fn changes_the_volume_softly() {
        let mut samples = vec![1.0; 200];
        let mut gain = 0.0;
        // 100 Tonpunkte bei 4000 je Sekunde sind 25 ms, also die halbe Strecke
        let peak = change_volume(&mut samples, &mut gain, 1.0, 4000);
        assert!((peak - 0.5).abs() < 0.01 && (gain - 0.5).abs() < 0.01);
        assert!(samples.windows(2).all(|w| w[1] - w[0] < 0.01));
    }

    /// Schreibt eine kurze WAV-Datei mit einem Ton, dessen Stelle sich ablesen lässt.
    fn tone(seconds: u32) -> std::path::PathBuf {
        let rate = 8000u32;
        let samples: Vec<u8> = (0..rate * seconds)
            .flat_map(|at| (((at / rate) as i16 + 1) * 1000).to_le_bytes())
            .collect();
        let mut file = b"RIFF".to_vec();
        file.extend((36 + samples.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend([1, 0, 1, 0]);
        file.extend(rate.to_le_bytes());
        file.extend((rate * 2).to_le_bytes());
        file.extend([2, 0, 16, 0]);
        file.extend(b"data");
        file.extend((samples.len() as u32).to_le_bytes());
        file.extend(samples);
        let name = format!("rustify-ton-{}-{seconds}.wav", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, file).unwrap();
        path
    }

    #[test]
    fn reads_and_jumps_exactly() {
        let path = tone(5);
        let mut source = Source::open(&path).unwrap();
        assert_eq!((source.rate, source.duration_ms()), (8000, 5000));
        let all = source.take(100_000).unwrap();
        assert_eq!(all.len(), 5 * 8000 * 2);
        assert!(source.take(10).unwrap().is_empty());
        // In jeder Sekunde ist der Ton anders, so fällt ein falscher Sprung auf.
        for (ms, wanted) in [(2990, 3), (3000, 4), (0, 1)] {
            assert_eq!(source.seek(ms), ms);
            let first = source.take(1).unwrap()[0] * 32.768;
            assert_eq!(first.round() as i32, wanted, "bei {ms} ms");
        }
        let _ = std::fs::remove_file(path);
        assert!(Source::open(Path::new("gibt-es-nicht.mp3")).is_err());
    }

    /// Echte Dateien aller Arten: RUSTIFY_MUSIC ist ein Ordner mit 24 Sekunden langen Tönen
    /// (220 Hz). Mit RUSTIFY_DATA_DIR bleibt die eigene Sammlung unberührt.
    #[test]
    #[ignore = "braucht einen Ordner mit Musik"]
    fn reads_every_kind_of_file() {
        let folder = std::env::var("RUSTIFY_MUSIC").unwrap();
        assert!(std::env::var_os("RUSTIFY_DATA_DIR").is_some());
        let added = local::add(vec![folder.into()]).unwrap();
        println!("{added:?}");
        for id in &added.ids {
            let (track, path) = (local::track(id).unwrap(), local::path(id).unwrap());
            println!("{track:?}");
            let mut source = Source::open(&path).unwrap();
            let rate = source.rate;
            println!("  {path:?}: {} Hz, {} ms", rate, source.duration_ms());
            let seconds = source.take(rate as usize * 60).unwrap().len() as f32 / 2.0 / rate as f32;
            assert!((seconds - 24.0).abs() < 0.15, "{seconds} Sekunden");
            assert!((track.duration_ms as f32 / 1000.0 - 24.0).abs() < 0.15);
            for ms in [12_345, 500, 23_000] {
                assert_eq!(source.seek(ms), ms);
                let left = source.take(rate as usize * 60).unwrap().len() as f32 / 2.0;
                let wanted = 24.0 - ms as f32 / 1000.0;
                let left = left / rate as f32;
                assert!((left - wanted).abs() < 0.15, "nach {ms} ms noch {left}");
            }
        }
        assert_eq!(local::add(vec![]).unwrap(), local::Added::default());
        assert!(!local::refresh());
    }

    /// Mit echtem Ton: spielt, springt, hält an und meldet das Ende.
    #[test]
    #[ignore = "spielt einen leisen Ton"]
    fn plays_a_real_file() {
        let folder = std::env::var("RUSTIFY_MUSIC").unwrap();
        let added = local::add(vec![folder.into()]).unwrap();
        for (start, id) in added.ids.into_iter().enumerate() {
            let start = start as u32;
            let (reports, mut news) = tokio::sync::mpsc::unbounded_channel();
            let orders = spawn(reports);
            set_volume(60);
            let send = |order| orders.send(order).unwrap();
            let mut next = || {
                let report = news.blocking_recv().unwrap();
                assert_eq!(report.start, start);
                report.news
            };
            let position_ms = 10_000;
            let play = Order::Play {
                id: id.clone(),
                start,
                position_ms,
            };
            send(play);
            assert!(matches!(next(), News::Started { duration_ms } if duration_ms > 23_800));
            std::thread::sleep(Duration::from_millis(800));
            let loud = level();
            assert!((0.005..0.012).contains(&loud), "Pegel {loud}");
            send(Order::Pause);
            let News::Position(at) = next() else { panic!() };
            assert!((10_550..10_850).contains(&at), "{at}");
            std::thread::sleep(Duration::from_millis(200));
            send(Order::Seek(23_300));
            assert_eq!(next(), News::Position(23_300));
            let resumed = Instant::now();
            send(Order::Resume);
            assert_eq!(next(), News::Ended);
            let took = resumed.elapsed().as_millis();
            println!("{id}: Pegel {loud:.4}, Pause bei {at}, Rest nach {took} ms");
            assert!((600..1100).contains(&took), "{took}");
            send(Order::Stop);
        }
    }
}
