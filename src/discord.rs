//! Der Discord-Status (freiwillig, anfangs aus): Freunde sehen dort, was gerade läuft.
//! Rustify spricht dafür nur mit dem Discord auf diesem PC, das den Rest erledigt.

use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    sync::{
        Mutex, OnceLock,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

use crate::{
    local,
    model::{PlayerState, Track},
};

/// Die Nummer der App ("Application ID") von discord.com/developers. Sie ist öffentlich und gilt
/// für alle, niemand muss selbst etwas einrichten. Ein Schlüssel ("Client Secret", "Bot Token")
/// wird für den Status nicht gebraucht und darf hier nie stehen.
const APP: &str = "1587594463570563154";

/// Öfter nimmt Discord keinen neuen Status an.
const PAUSE: Duration = Duration::from_secs(4);
/// So oft wird nachgesehen, ob Discord inzwischen offen ist.
const RETRY: Duration = Duration::from_secs(20);
/// Mehr schickt Discord nie auf einmal.
const LONGEST: u32 = 1 << 20;

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;

fn app() -> String {
    // Nur zum Testen
    #[cfg(debug_assertions)]
    if let Ok(app) = std::env::var("RUSTIFY_DISCORD") {
        return app;
    }
    APP.into()
}

enum Note {
    On(bool),
    Player(Box<PlayerState>),
}

static NOTES: OnceLock<Mutex<Sender<Note>>> = OnceLock::new();

/// Der Thread startet erst, wenn der Status zum ersten Mal eingeschaltet wird.
pub fn configure(on: bool) {
    if NOTES.get().is_none() && !on {
        return;
    }
    let notes = NOTES.get_or_init(|| {
        let (notes, inbox) = channel();
        std::thread::spawn(|| run(inbox));
        Mutex::new(notes)
    });
    let _ = notes.lock().unwrap().send(Note::On(on));
}

pub fn tell(player: &PlayerState) {
    if let Some(notes) = NOTES.get() {
        let note = Note::Player(Box::new(player.clone()));
        let _ = notes.lock().unwrap().send(note);
    }
}

/// Was Freunde sehen sollen
#[derive(Clone, Debug, PartialEq)]
struct Shown {
    track: std::sync::Arc<TrackKey>,
    /// Wann das Lied angefangen hat, in Millisekunden seit 1970
    start: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct TrackKey {
    id: String,
    name: String,
    artists: String,
    album: String,
    cover: Option<String>,
    duration_ms: u32,
}

impl TrackKey {
    fn new(track: &Track) -> Self {
        let artists: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
        Self {
            id: track.id.clone(),
            name: track.name.clone(),
            artists: artists.join(", "),
            album: track.album.name.clone(),
            cover: track.cover.clone(),
            duration_ms: track.duration_ms,
        }
    }
}

impl Shown {
    /// Bei Pause steht nichts da.
    fn new(player: &PlayerState, now: u64) -> Option<Self> {
        let track = player.track.as_ref().filter(|_| !player.paused)?;
        (track.duration_ms > 0).then(|| Self {
            track: std::sync::Arc::new(TrackKey::new(track)),
            start: now.saturating_sub(player.position_ms.into()),
        })
    }

    /// Kleine Sprünge in der Zeit sind nur Ungenauigkeiten.
    fn is_like(&self, other: &Self) -> bool {
        self.track == other.track && self.start.abs_diff(other.start) < 2_500
    }

    fn activity(&self) -> Value {
        let track = &*self.track;
        let mut activity = json!({
            // 2: "Hört ... zu"
            "type": 2,
            "details": fitting(&track.name),
            "timestamps": {
                "start": self.start,
                "end": self.start + u64::from(track.duration_ms),
            },
        });
        if !track.artists.is_empty() {
            activity["state"] = fitting(&track.artists).into();
        }
        let is_local = local::is_local(&track.id);
        // Bilder von diesem PC kann Discord nicht zeigen.
        let cover = track
            .cover
            .as_ref()
            .filter(|url| url.starts_with("https://"));
        if let Some(url) = cover {
            activity["assets"] = json!({ "large_image": url });
            if !track.album.is_empty() {
                activity["assets"]["large_text"] = fitting(&track.album).into();
            }
        }
        if !is_local {
            let url = format!("https://open.spotify.com/track/{}", track.id);
            activity["buttons"] = json!([{ "label": "Listen on Spotify", "url": url }]);
        }
        activity
    }
}

/// Discord nimmt nur Texte mit 2 bis 128 Zeichen.
fn fitting(text: &str) -> String {
    let mut short: String = text.chars().take(128).collect();
    while short.chars().count() < 2 {
        short.push('\u{200b}');
    }
    short
}

fn run(inbox: Receiver<Note>) {
    let mut on = false;
    let mut player = PlayerState::default();
    let mut wanted: Option<Shown> = None;
    let mut sent: Option<Shown> = None;
    let mut discord: Option<Discord<File>> = None;
    // Vorher lohnt sich kein neuer Versuch.
    let mut not_before = Instant::now();
    loop {
        let is_same = match (&wanted, &sent) {
            (Some(wanted), Some(sent)) => wanted.is_like(sent),
            (None, None) => true,
            _ => false,
        };
        let note = if is_same {
            inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            inbox.recv_timeout(not_before.saturating_duration_since(Instant::now()))
        };
        match note {
            Ok(Note::On(now)) => on = now,
            Ok(Note::Player(now)) => player = *now,
            Err(RecvTimeoutError::Timeout) => {
                let result = match &mut discord {
                    Some(discord) => discord.show(wanted.as_ref()).map(drop),
                    None => connect(&app()).and_then(|mut new| {
                        new.show(wanted.as_ref())?;
                        discord = Some(new);
                        Ok(())
                    }),
                };
                match result {
                    Ok(()) => {
                        sent = wanted.clone();
                        not_before = Instant::now() + PAUSE;
                    }
                    Err(error) => {
                        log::info!("Discord: {error}");
                        // Mit der Verbindung verschwindet dort auch der alte Status.
                        (discord, sent) = (None, None);
                        not_before = Instant::now() + RETRY;
                    }
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.unwrap_or_default().as_millis() as u64;
        wanted = Shown::new(&player, now).filter(|_| on);
        if !on {
            // Ohne Verbindung ist der Status sofort weg.
            (discord, sent) = (None, None);
        }
    }
}

fn connect(app: &str) -> io::Result<Discord<File>> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for number in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{number}");
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(pipe) => return Discord::greet(pipe, app),
            Err(error) => last = error,
        }
    }
    Err(last)
}

struct Discord<P> {
    pipe: P,
    count: u64,
}

impl<P: Read + Write> Discord<P> {
    fn greet(pipe: P, app: &str) -> io::Result<Self> {
        let mut discord = Self { pipe, count: 0 };
        discord.send(HANDSHAKE, &json!({ "v": 1, "client_id": app }))?;
        discord.answer()?;
        Ok(discord)
    }

    fn show(&mut self, shown: Option<&Shown>) -> io::Result<Value> {
        self.count += 1;
        let activity = shown.map(Shown::activity);
        self.send(
            FRAME,
            &json!({
                "cmd": "SET_ACTIVITY",
                "args": { "pid": std::process::id(), "activity": activity },
                "nonce": self.count.to_string(),
            }),
        )?;
        self.answer()
    }

    fn send(&mut self, kind: u32, message: &Value) -> io::Result<()> {
        let text = message.to_string();
        let mut bytes = Vec::with_capacity(8 + text.len());
        bytes.extend(kind.to_le_bytes());
        bytes.extend((text.len() as u32).to_le_bytes());
        bytes.extend(text.as_bytes());
        self.pipe.write_all(&bytes)
    }

    /// Wartet auf die Antwort. Lehnt Discord ab, steht der Grund im Fehler.
    fn answer(&mut self) -> io::Result<Value> {
        loop {
            let mut head = [0; 8];
            self.pipe.read_exact(&mut head)?;
            let [kind, length] = [0, 4].map(|at| {
                let part = [head[at], head[at + 1], head[at + 2], head[at + 3]];
                u32::from_le_bytes(part)
            });
            if length > LONGEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut text = vec![0; length as usize];
            self.pipe.read_exact(&mut text)?;
            let message: Value = serde_json::from_slice(&text).unwrap_or_default();
            match kind {
                PING => self.send(PONG, &message)?,
                CLOSE => return Err(io::Error::other(message.to_string())),
                _ if message["evt"] == "ERROR" => {
                    return Err(io::Error::other(message["data"].to_string()));
                }
                _ => return Ok(message),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Named;
    use std::sync::Arc;

    fn player(name: &str, position_ms: u32) -> PlayerState {
        let named = |name: &str| Named {
            id: "x".into(),
            name: name.into(),
        };
        let track = Track {
            id: "abc".into(),
            name: name.into(),
            artists: vec![named("One"), named("Two")],
            album: named("Album"),
            duration_ms: 200_000,
            cover_small: None,
            cover: Some("https://i.scdn.co/image/1".into()),
            cover_large: None,
        };
        PlayerState {
            track: Some(Arc::new(track)),
            position_ms,
            ..Default::default()
        }
    }

    /// Antwortet wie Discord und merkt sich, was ankam.
    #[derive(Default)]
    struct Fake {
        got: Vec<u8>,
        answers: io::Cursor<Vec<u8>>,
    }

    impl Read for Fake {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.answers.read(buffer)
        }
    }

    impl Write for Fake {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.got.extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn fake(answers: &[(u32, &str)]) -> Fake {
        let mut bytes = Vec::new();
        for (kind, text) in answers {
            bytes.extend(kind.to_le_bytes());
            bytes.extend((text.len() as u32).to_le_bytes());
            bytes.extend(text.as_bytes());
        }
        Fake {
            answers: io::Cursor::new(bytes),
            ..Default::default()
        }
    }

    #[test]
    fn shows_the_song_only_while_it_plays() {
        let shown = Shown::new(&player("Song", 5_000), 1_000_000).unwrap();
        let activity = shown.activity();
        assert_eq!(
            (&activity["details"], &activity["state"]),
            (&"Song".into(), &"One, Two".into())
        );
        assert_eq!(
            activity["timestamps"],
            json!({ "start": 995_000, "end": 1_195_000 })
        );
        assert_eq!(activity["assets"]["large_text"], "Album");
        // Zehn Sekunden später läuft noch dasselbe, nach dem Vorspulen nicht mehr.
        let later = Shown::new(&player("Song", 15_100), 1_010_000).unwrap();
        assert!(shown.is_like(&later));
        let jumped = Shown::new(&player("Song", 90_000), 1_010_000).unwrap();
        assert!(!shown.is_like(&jumped));
        let mut paused = player("Song", 0);
        paused.paused = true;
        assert_eq!(Shown::new(&paused, 0), None);
        assert_eq!(Shown::new(&PlayerState::default(), 0), None);
    }

    /// Geheime Schlüssel enthalten Buchstaben, die öffentliche Nummer nur Ziffern.
    #[test]
    fn contains_no_secret() {
        let is_number = (17..=20).contains(&APP.len()) && APP.chars().all(|c| c.is_ascii_digit());
        assert!(is_number, "Das ist nicht die Application ID!");
    }

    #[test]
    fn keeps_texts_within_the_limits() {
        assert_eq!(fitting("9").chars().count(), 2);
        assert_eq!(fitting(&"ä".repeat(300)).chars().count(), 128);
        assert_eq!(fitting("Song"), "Song");
    }

    #[test]
    fn talks_to_discord() {
        let ready = r#"{"cmd":"DISPATCH","evt":"READY"}"#;
        let pipe = fake(&[(FRAME, ready), (PING, "{}"), (FRAME, r#"{"evt":null}"#)]);
        let mut discord = Discord::greet(pipe, "123").unwrap();
        let hello = br#"{"client_id":"123","v":1}"#;
        assert_eq!(
            discord.pipe.got[..8],
            [0, 0, 0, 0, hello.len() as u8, 0, 0, 0]
        );
        assert_eq!(&discord.pipe.got[8..], hello);
        discord.show(None).unwrap();
        let sent = String::from_utf8_lossy(&discord.pipe.got).into_owned();
        assert!(sent.contains(r#""activity":null"#) && sent.contains("SET_ACTIVITY"));

        let error = r#"{"evt":"ERROR","data":{"message":"no"}}"#;
        assert!(Discord::greet(fake(&[(FRAME, error)]), "1").is_err());
        assert!(Discord::greet(fake(&[(CLOSE, r#"{"code":4000}"#)]), "1").is_err());
        assert!(Discord::greet(fake(&[]), "1").is_err());
    }

    /// Mit einer erfundenen Nummer muss das echte Discord höflich ablehnen.
    #[test]
    #[ignore = "braucht ein laufendes Discord"]
    fn real_discord_answers() {
        let answer = connect("1").map(|_| ());
        println!("{answer:?}");
        assert!(answer.is_err());
    }

    /// Zeigt zehn Sekunden lang ein Testlied im eigenen Profil.
    #[test]
    #[ignore = "ändert kurz den eigenen Discord-Status"]
    fn shows_a_real_status() {
        let mut discord = connect(APP).unwrap();
        let mut player = player("Rustify test", 5_000);
        let mut track = (*player.track.unwrap()).clone();
        track.id = "4cOdK2wGLETKBW3PvgPWqT".into();
        track.cover = std::env::var("RUSTIFY_COVER").ok();
        player.track = Some(Arc::new(track));
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let shown = Shown::new(&player, now.as_millis() as u64);
        let answer = discord.show(shown.as_ref());
        println!("gezeigt: {:#}", answer.unwrap()["data"]);
        std::thread::sleep(Duration::from_secs(10));
        println!("entfernt: {}", discord.show(None).unwrap()["data"]);
    }
}
