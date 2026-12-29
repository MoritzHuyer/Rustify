//! Hört beim Abspielen mit, damit sich das Logo im Takt bewegt. Windows liefert nur den Ton
//! von Soloist, nicht den vom ganzen PC. Übrig bleiben sieben Lautstärken, von tief bis hoch.
//! Der Ton selbst wird sofort verworfen und nirgends gespeichert.

use std::{
    f32::consts::TAU,
    mem::ManuallyDrop,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread::Thread,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::HANDLE,
    Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
        AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
        ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
        IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
        IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVE_FORMAT_PCM, WAVEFORMATEX,
    },
    System::{
        Com::{BLOB, COINIT_MULTITHREADED, CoInitializeEx, StructuredStorage::PROPVARIANT},
        Variant::VT_BLOB,
    },
};
use windows_core::{HRESULT, IUnknown, Interface, Ref, implement};

/// Die Mitten der sieben Bereiche in Hertz, vom Bass bis zu den Becken
const BANDS: [f32; COUNT] = [70.0, 180.0, 420.0, 950.0, 2100.0, 4400.0, 8200.0];
/// Um so viel Dezibel sind höhere Bereiche in Musik gewöhnlich leiser. Das wird ausgeglichen.
const TILT: [f32; COUNT] = [0.0, 2.0, 6.0, 11.0, 16.0, 21.0, 27.0];
pub const COUNT: usize = 7;
/// Mehr Höhen braucht die Anzeige nicht, und weniger Werte kosten weniger.
const RATE: u32 = 22_050;
/// So oft wird nachgesehen.
const STEP: Duration = Duration::from_millis(33);
/// So lange läuft das Mithören weiter, nachdem zuletzt jemand hingeschaut hat.
const IDLE: Duration = Duration::from_secs(2);
/// Klappt es nicht (altes Windows, kein Ton), erst nach einer Weile noch einmal versuchen.
const RETRY: Duration = Duration::from_secs(20);

static PROCESS: AtomicU32 = AtomicU32::new(0);
static OWN: AtomicBool = AtomicBool::new(false);
static FILES: AtomicBool = AtomicBool::new(false);
static LEVELS: [AtomicU32; COUNT] = [const { AtomicU32::new(0) }; COUNT];
static WANTED: Mutex<Option<Instant>> = Mutex::new(None);
static WORKING: AtomicU32 = AtomicU32::new(0);
static LISTENER: OnceLock<Thread> = OnceLock::new();

/// Von diesem Programm kommt die Musik.
pub fn set_process(id: u32) {
    // Nur zum Testen: ein anderes Programm belauschen
    #[cfg(debug_assertions)]
    let id = std::env::var("RUSTIFY_LISTEN").map_or(id, |other| other.parse().unwrap_or(id));
    PROCESS.store(id, Ordering::Relaxed);
}

/// Mit Equalizer kommt der Ton von Rustify selbst.
pub fn follow_own_sound(own: bool) {
    OWN.store(own, Ordering::Relaxed);
}

/// Eigene Dateien spielt Rustify selbst ab.
pub fn follow_own_files(own: bool) {
    FILES.store(own, Ordering::Relaxed);
}

fn source() -> u32 {
    if OWN.load(Ordering::Relaxed) || FILES.load(Ordering::Relaxed) {
        std::process::id()
    } else {
        PROCESS.load(Ordering::Relaxed)
    }
}

/// Die Lautstärken von tief bis hoch (0 bis 1). `None`: Mithören geht gerade nicht.
/// Das Mithören läuft nur, solange hier regelmäßig gefragt wird.
pub fn levels() -> Option<[f32; COUNT]> {
    let sleeping = WANTED
        .lock()
        .unwrap()
        .replace(Instant::now())
        .is_none_or(|at| at.elapsed() > IDLE / 2);
    let listener = LISTENER.get_or_init(|| std::thread::spawn(listen).thread().clone());
    if sleeping {
        listener.unpark();
    }
    (WORKING.load(Ordering::Relaxed) != 0)
        .then(|| std::array::from_fn(|band| f32::from_bits(LEVELS[band].load(Ordering::Relaxed))))
}

fn is_wanted() -> bool {
    let wanted = *WANTED.lock().unwrap();
    wanted.is_some_and(|at| at.elapsed() < IDLE)
}

fn listen() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    loop {
        while !is_wanted() || source() == 0 {
            // Wird von `levels` geweckt. Ohne Soloist ab und zu nachsehen.
            if is_wanted() {
                std::thread::sleep(Duration::from_millis(500));
            } else {
                std::thread::park();
            }
        }
        let process = source();
        let result = follow(process);
        WORKING.store(0, Ordering::Relaxed);
        if let Err(error) = result {
            log::warn!("Mithören geht nicht: {error}");
            std::thread::sleep(RETRY);
        }
    }
}

/// Hört mit, bis niemand mehr hinschaut oder Soloist neu gestartet wurde.
fn follow(process: u32) -> windows_core::Result<()> {
    let client = open(process)?;
    let mut bands = Bands::new();
    unsafe {
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        while is_wanted() && source() == process {
            std::thread::sleep(STEP);
            while capture.GetNextPacketSize()? > 0 {
                let (mut data, mut count, mut flags) = (std::ptr::null_mut(), 0, 0);
                capture.GetBuffer(&mut data, &mut count, &mut flags, None, None)?;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                if !silent && !data.is_null() {
                    let samples = std::slice::from_raw_parts(data.cast::<i16>(), count as usize);
                    bands.feed(samples);
                }
                capture.ReleaseBuffer(count)?;
            }
            for (level, store) in bands.step().into_iter().zip(&LEVELS) {
                store.store(level.to_bits(), Ordering::Relaxed);
            }
            WORKING.store(1, Ordering::Relaxed);
        }
        client.Stop()
    }
}

/// Öffnet den Ton eines einzelnen Programms (samt dem, was es selbst startet).
fn open(process: u32) -> windows_core::Result<IAudioClient> {
    // Mehr Höhen braucht die Anzeige nicht, und weniger Werte kosten weniger.
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    capture(process, &format, AUDCLNT_STREAMFLAGS_LOOPBACK, None)
}

/// Öffnet den Ton eines einzelnen Programms im gewünschten Format. Mit `ready` meldet sich
/// Windows, sobald neuer Ton da ist.
pub fn capture(
    process: u32,
    format: &WAVEFORMATEX,
    flags: u32,
    ready: Option<HANDLE>,
) -> windows_core::Result<IAudioClient> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: process,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // Windows soll `params` nicht freigeben, die gehören dieser Funktion.
    let mut request = ManuallyDrop::new(PROPVARIANT::default());
    unsafe {
        let value = &mut *request.Anonymous.Anonymous;
        value.vt = VT_BLOB;
        value.Anonymous.blob = BLOB {
            cbSize: size_of_val(&params) as u32,
            pBlobData: (&raw mut params).cast(),
        };
    }
    let (done, wait) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Ready(done).into();
    unsafe {
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*request),
            &handler,
        )?;
        let _ = wait.recv_timeout(Duration::from_secs(3));
        let mut result = HRESULT(0);
        let mut client: Option<IUnknown> = None;
        operation.GetActivateResult(&mut result, &mut client)?;
        result.ok()?;
        let client: IAudioClient = client.ok_or_else(windows_core::Error::empty)?.cast()?;
        // Platz für 200 ms, in Einheiten von 100 Nanosekunden
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, format, None)?;
        if let Some(ready) = ready {
            client.SetEventHandle(ready)?;
        }
        Ok(client)
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Ready(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Ready_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows_core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// Teilt den Ton in Bereiche auf und merkt sich, wie laut jeder gerade ist.
struct Bands {
    /// Zweimal hintereinander gefiltert trennt die Bereiche schärfer.
    filters: [[Filter; 2]; COUNT],
    power: [f32; COUNT],
    count: usize,
    /// Der lauteste Wert der letzten Sekunden (Dezibel): danach richtet sich die Höhe.
    loudest: [f32; COUNT],
    shown: [f32; COUNT],
}

impl Bands {
    /// Was so viel leiser ist als der lauteste Moment, zeigt nichts mehr an.
    const RANGE: f32 = 22.0;
    /// So viel leiser als der lauteste Bereich darf einer sein und noch voll ausschlagen.
    const SPREAD: f32 = 10.0;
    /// Leiser zählt als Stille.
    const FLOOR: f32 = -62.0;

    fn new() -> Self {
        Self {
            filters: BANDS.map(|hertz| [Filter::new(hertz), Filter::new(hertz)]),
            power: [0.0; COUNT],
            count: 0,
            loudest: [Self::FLOOR; COUNT],
            shown: [0.0; COUNT],
        }
    }

    fn feed(&mut self, samples: &[i16]) {
        self.count += samples.len();
        for ([first, second], power) in self.filters.iter_mut().zip(&mut self.power) {
            for sample in samples {
                let output = second.feed(first.feed(f32::from(*sample) / 32768.0));
                *power += output * output;
            }
        }
    }

    /// Einmal pro Schritt: neue Höhen. Hoch geht es sofort, runter weich.
    fn step(&mut self) -> [f32; COUNT] {
        let count = std::mem::take(&mut self.count).max(1) as f32;
        let louds: [f32; COUNT] = std::array::from_fn(|band| {
            let power = std::mem::take(&mut self.power[band]) / count;
            10.0 * power.max(1e-12).log10() + TILT[band]
        });
        let all = louds.into_iter().chain(self.loudest).fold(-120.0, f32::max);
        for (band, loud) in louds.into_iter().enumerate() {
            let top = &mut self.loudest[band];
            // Etwa 3 Dezibel pro Sekunde zurück, so passt es sich leisen Liedern an.
            *top = loud
                .max(*top - 0.1)
                .max(all - Self::SPREAD)
                .max(Self::FLOOR);
            let level = ((loud - *top) / Self::RANGE + 1.0).clamp(0.0, 1.0);
            let level = if loud <= Self::FLOOR { 0.0 } else { level };
            self.shown[band] = level.max(self.shown[band] * 0.78);
        }
        self.shown
    }
}

/// Bandpass: lässt nur Töne rund um eine Höhe durch (nach dem "Audio EQ Cookbook").
struct Filter {
    /// Faktoren für Eingang, letzten und vorletzten Ausgang
    factors: [f32; 3],
    inputs: [f32; 2],
    outputs: [f32; 2],
}

impl Filter {
    fn new(hertz: f32) -> Self {
        let turn = TAU * hertz / RATE as f32;
        // Güte 1,1: rund eine Oktave breit
        let alpha = turn.sin() / 2.2;
        let all = 1.0 + alpha;
        Self {
            factors: [alpha / all, 2.0 * turn.cos() / all, (alpha - 1.0) / all],
            inputs: [0.0; 2],
            outputs: [0.0; 2],
        }
    }

    fn feed(&mut self, input: f32) -> f32 {
        let [now, last, older] = self.factors;
        let output =
            now * (input - self.inputs[1]) + last * self.outputs[0] + older * self.outputs[1];
        self.inputs = [input, self.inputs[0]];
        // Winzige Reste auf null setzen, damit Stille nicht mehr rechnet als Musik
        let output = if output.abs() < 1e-15 { 0.0 } else { output };
        self.outputs = [output, self.outputs[0]];
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hertz: f32, volume: f32, seconds: f32) -> Vec<i16> {
        (0..(seconds * RATE as f32) as usize)
            .map(|at| ((TAU * hertz * at as f32 / RATE as f32).sin() * volume * 32767.0) as i16)
            .collect()
    }

    #[test]
    fn hears_every_band() {
        for (band, hertz) in BANDS.into_iter().enumerate() {
            let mut bands = Bands::new();
            bands.feed(&tone(hertz, 0.3, 0.3));
            let power = bands.power;
            let loudest = (0..COUNT).max_by(|a, b| power[*a].total_cmp(&power[*b]));
            assert_eq!(loudest, Some(band), "{hertz} Hz: {power:?}");
        }
    }

    #[test]
    fn falls_softly_and_ignores_silence() {
        let mut bands = Bands::new();
        assert_eq!(bands.step(), [0.0; COUNT]);
        bands.feed(&tone(950.0, 0.3, 0.1));
        let first = bands.step();
        assert!(
            first[3] > 0.99 && first[0] < 0.4 && first[6] < 0.4,
            "{first:?}"
        );
        bands.feed(&[0; 700]);
        let next = bands.step()[3];
        assert!((0.7..0.9).contains(&next), "{next}");
        for _ in 0..40 {
            bands.feed(&[0; 700]);
            bands.step();
        }
        assert!(bands.shown[3] < 0.01);
    }

    /// Kommt der Ton vor oder nach dem Lautstärkemixer an? RUSTIFY_LISTEN: Nummer
    #[test]
    #[ignore]
    fn listens_to_quiet_programs() {
        use windows::Win32::Media::Audio::*;
        use windows::Win32::System::Com::*;
        let id: u32 = std::env::var("RUSTIFY_LISTEN").unwrap().parse().unwrap();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole).unwrap();
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).unwrap();
            let sessions = manager.GetSessionEnumerator().unwrap();
            let session = (0..sessions.GetCount().unwrap())
                .map(|i| {
                    sessions
                        .GetSession(i)
                        .unwrap()
                        .cast::<IAudioSessionControl2>()
                        .unwrap()
                })
                .find(|s| s.GetProcessId().unwrap_or(0) == id)
                .unwrap();
            let volume: ISimpleAudioVolume = session.cast().unwrap();
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: 48_000,
                nAvgBytesPerSec: 48_000 * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            for (level, mute) in [
                (1.0, false),
                (0.1, false),
                (0.001, false),
                (0.0, false),
                (1.0, true),
                (1.0, false),
            ] {
                volume.SetMasterVolume(level, std::ptr::null()).unwrap();
                volume.SetMute(mute, std::ptr::null()).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                let client = capture(id, &format, AUDCLNT_STREAMFLAGS_LOOPBACK, None).unwrap();
                let source: IAudioCaptureClient = client.GetService().unwrap();
                client.Start().unwrap();
                let (mut peak, mut sum, mut count) = (0.0f32, 0.0f64, 0u32);
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_millis(20));
                    while source.GetNextPacketSize().unwrap() > 0 {
                        let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                        source
                            .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                            .unwrap();
                        let samples =
                            std::slice::from_raw_parts(data.cast::<f32>(), frames as usize * 2);
                        for value in samples {
                            peak = peak.max(value.abs());
                            sum += f64::from(value * value);
                            count += 1;
                        }
                        source.ReleaseBuffer(frames).unwrap();
                    }
                }
                client.Stop().unwrap();
                println!(
                    "Regler {level} stumm {mute}: Spitze {peak:.7} Werte {count} Kraft {:.8}",
                    (sum / f64::from(count)).sqrt()
                );
            }
        }
    }

    /// Echter Versuch: `cargo test listens_to -- --ignored`. Horcht 2 Sekunden auf das
    /// Programm mit der Nummer in RUSTIFY_LISTEN.
    #[test]
    #[ignore]
    fn listens_to_a_program() {
        set_process(std::env::var("RUSTIFY_LISTEN").unwrap().parse().unwrap());
        let mut highest = [0.0f32; COUNT];
        let mut heard = false;
        for _ in 0..60 {
            if let Some(levels) = levels() {
                heard = true;
                highest = std::array::from_fn(|band| highest[band].max(levels[band]));
            }
            std::thread::sleep(STEP);
        }
        eprintln!("GEHT {heard}, HÖCHSTENS {highest:.2?}");
        assert!(heard);
    }
}
