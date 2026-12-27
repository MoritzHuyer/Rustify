//! Startet und steuert Spotify Soloist, Spotifys offizielles Abspielprogramm ohne Fenster.
//! Anleitung: https://developer.spotify.com/personal/documentation/soloist
//!
//! Soloist läuft unsichtbar neben Rustify und wird über eine lokale Verbindung gesteuert,
//! die nur auf diesem PC erreichbar ist (127.0.0.1).

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    process::{Child, Command},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    time::sleep,
};
use tokio_tungstenite::{connect_async, tungstenite};

use crate::{autopilot, meter, model::Named, settings};

/// Offizielle Download-Adresse aus der Anleitung von Spotify.
const DOWNLOAD_URL: &str =
    "https://soloist-builds.spotifycdn.com/soloist_release_windows_x86_64.zip";
pub const KEY_PAGE: &str = "https://developer.spotify.com/dashboard/soloist";
pub const DEVICE_NAME: &str = "Rustify";

/// Soloist-Versionen laufen nach 90 Tagen ab und melden sich dann mit diesem Code ab.
const EXIT_EXPIRED: i32 = 10;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const START_TIMEOUT: Duration = Duration::from_secs(20);

/// Wie weit die Einrichtung ist. Wird im Einrichtungsfenster angezeigt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sound {
    pub has_key: bool,
    pub installed: bool,
    pub status: Status,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Stopped,
    Downloading,
    Starting,
    /// Läuft, muss aber noch einmal in der Spotify-App ausgewählt werden
    NeedsPairing,
    Ready,
    Failed(String),
}

pub enum Request {
    SetKey(String),
    Download,
    Restart,
    /// Befehl an Soloist, z. B. Pause
    Send(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Sound(Sound),
    Item(Item),
    /// Läuft gerade Musik? `None`: nichts ausgewählt
    Playing(Option<bool>),
    Position {
        ms: u32,
        at_unix_ms: u64,
    },
    Volume(u8),
    /// Ist Rustify das Gerät, auf dem gerade abgespielt wird?
    Active(bool),
    Error(String),
}

/// Was Soloist gerade spielt.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub uri: String,
    pub name: String,
    pub artists: Vec<Named>,
    pub album: Named,
    pub duration_ms: Option<u32>,
    pub cover: Option<String>,
}

/// Befehl im Format der Soloist-Schnittstelle.
pub fn command(name: &str) -> Value {
    json!({ "type": "command", "command": name })
}

pub fn command_with(name: &str, field: &str, value: impl Into<Value>) -> Value {
    let mut command = command(name);
    command[field] = value.into();
    command
}

pub fn spawn(http: reqwest::Client) -> (UnboundedSender<Request>, UnboundedReceiver<Message>) {
    let (request_tx, requests) = unbounded_channel();
    let (messages, message_rx) = unbounded_channel();
    let dir = settings::soloist_dir();
    let supervisor = Supervisor {
        http,
        requests,
        messages,
        key: settings::load_soloist_key(),
        program: dir.join("programm"),
        data: dir.join("daten"),
        cache: dir.join("zwischenspeicher"),
        job: kill_with_rustify(),
        updated: false,
    };
    tokio::spawn(supervisor.run());
    (request_tx, message_rx)
}

/// Sorgt dafür, dass Windows Soloist mit beendet, selbst wenn Rustify abstürzt.
fn kill_with_rustify() -> Option<win32job::Job> {
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close();
    win32job::Job::create_with_limit_info(&limits).ok()
}

/// Pausen in Sekunden
const RETRIES: [u64; 3] = [2, 6, 15];

struct Supervisor {
    http: reqwest::Client,
    requests: UnboundedReceiver<Request>,
    messages: UnboundedSender<Message>,
    key: Option<String>,
    program: PathBuf,
    data: PathBuf,
    cache: PathBuf,
    job: Option<win32job::Job>,
    /// Abgelaufene Version wurde schon einmal erneuert
    updated: bool,
}

/// Warum Soloist nicht mehr läuft.
enum End {
    Quit,
    /// Schlüssel geändert oder Neustart gewünscht
    Restart,
    Download,
    Expired,
    Failed(String),
}

impl Supervisor {
    async fn run(mut self) {
        let mut failure: Option<String> = None;
        // Nach einem Fehler wird es ein paarmal von selbst wieder versucht.
        let mut retries = RETRIES.iter();
        loop {
            // Ohne Schlüssel oder Programm (oder nach einem Fehler) auf den Nutzer warten.
            if failure.is_some() || self.key.is_none() || !self.executable().exists() {
                self.report(failure.clone().map_or(Status::Stopped, Status::Failed));
                failure = match self.requests.recv().await {
                    None => return,
                    Some(Request::SetKey(key)) => {
                        self.set_key(key);
                        // Ein falscher Schlüssel soll gleich auffallen.
                        retries = [].iter();
                        // Fehlt Soloist noch, kommt der Download gleich hinterher.
                        if self.executable().exists() {
                            None
                        } else {
                            self.download().await.err()
                        }
                    }
                    Some(Request::Restart) => None,
                    Some(Request::Download) => self.download().await.err(),
                    Some(Request::Send(_)) => failure,
                };
                continue;
            }

            let started = Instant::now();
            match self.run_soloist().await {
                End::Quit => return,
                End::Restart => {}
                End::Download => failure = self.download().await.err(),
                End::Expired if !self.updated => {
                    self.updated = true;
                    failure = self.download().await.err();
                }
                End::Expired => {
                    failure =
                        Some("This version of Soloist has expired. Download it again.".into());
                }
                // Lief es schon länger, war es wohl nur ein Aussetzer.
                End::Failed(_) if started.elapsed() > Duration::from_secs(60) => {
                    retries = RETRIES.iter();
                    self.report(Status::Starting);
                    sleep(Duration::from_secs(2)).await;
                }
                End::Failed(message) => match retries.next() {
                    Some(seconds) => {
                        self.report(Status::Starting);
                        sleep(Duration::from_secs(*seconds)).await;
                    }
                    None => {
                        retries = RETRIES.iter();
                        failure = Some(message);
                    }
                },
            }
        }
    }

    fn executable(&self) -> PathBuf {
        self.program.join("soloist.exe")
    }

    fn set_key(&mut self, key: String) {
        settings::save_soloist_key(&key);
        self.key = Some(key);
    }

    fn send(&self, message: Message) {
        let _ = self.messages.send(message);
    }

    fn report(&self, status: Status) {
        self.send(Message::Sound(Sound {
            has_key: self.key.is_some(),
            installed: self.executable().exists(),
            status,
        }));
    }

    async fn download(&self) -> Result<(), String> {
        self.report(Status::Downloading);
        let error = |e: &dyn std::fmt::Display| format!("Download failed: {e}");
        let response = self
            .http
            .get(DOWNLOAD_URL)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| error(&e))?;
        let bytes = response.bytes().await.map_err(|e| error(&e))?;
        let target = self.program.clone();
        tokio::task::spawn_blocking(move || unpack(&bytes, &target))
            .await
            .map_err(|e| error(&e))?
            .map_err(|e| error(&e))
    }

    async fn run_soloist(&mut self) -> End {
        self.report(Status::Starting);
        let port_file = self.data.join("ws.port");
        let _ = std::fs::remove_file(&port_file);

        let mut child = match self.start() {
            Ok(child) => child,
            Err(e) => return End::Failed(format!("Couldn't start Soloist: {e}")),
        };
        let end = match wait_for_port(&port_file, &mut child).await {
            Ok(port) => self.talk(port, &mut child).await,
            Err(end) => end,
        };
        let _ = child.kill().await;
        end
    }

    fn start(&self) -> std::io::Result<Child> {
        std::fs::create_dir_all(&self.data)?;
        std::fs::create_dir_all(&self.cache)?;
        let volume = (settings::load_volume() * 100.0).round() as u8;
        let child = Command::new(self.executable())
            .args(["--device-name", DEVICE_NAME])
            .args(["--api-key", self.key.as_deref().unwrap_or_default()])
            .arg("--data-dir")
            .arg(&self.data)
            .arg("--cache-dir")
            .arg(&self.cache)
            .args(["--cache-size", "500"])
            .args(["--ws", "127.0.0.1:0"])
            .args(["--initial-volume", &volume.to_string()])
            .args(["--volume-normalization", &settings::Prefs::load().loudness])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .spawn()?;
        if let (Some(job), Some(handle)) = (&self.job, child.raw_handle()) {
            let _ = job.assign_process(handle as isize);
        }
        meter::set_process(child.id().unwrap_or_default());
        autopilot::set_player(child.id().unwrap_or_default());
        Ok(child)
    }

    /// Nachrichten austauschen, bis Soloist endet oder neu starten soll.
    async fn talk(&mut self, port: u16, child: &mut Child) -> End {
        let mut socket = match connect_async(format!("ws://127.0.0.1:{port}")).await {
            Ok((socket, _)) => socket,
            Err(e) => return End::Failed(format!("Couldn't connect to Soloist: {e}")),
        };
        loop {
            tokio::select! {
                status = child.wait() => return exit_reason(status.ok().and_then(|s| s.code())),
                request = self.requests.recv() => match request {
                    None => return End::Quit,
                    Some(Request::SetKey(key)) => {
                        self.set_key(key);
                        return End::Restart;
                    }
                    Some(Request::Restart) => return End::Restart,
                    Some(Request::Download) => return End::Download,
                    Some(Request::Send(command)) => {
                        let text = tungstenite::Message::text(command.to_string());
                        if let Err(e) = socket.send(text).await {
                            return End::Failed(format!("Lost the connection to Soloist: {e}"));
                        }
                    }
                },
                message = socket.next() => match message {
                    Some(Ok(tungstenite::Message::Text(text))) => {
                        let Ok(value) = serde_json::from_str::<Value>(&text) else { continue };
                        if value["type"] == "auth_state" {
                            let paired = value["logged_in"] == true;
                            self.report(if paired { Status::Ready } else { Status::NeedsPairing });
                        }
                        for message in parse(&value) {
                            self.send(message);
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => {
                        // Meist beendet sich Soloist gerade, dann zählt sein Code.
                        let exit = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
                        return match exit {
                            Ok(status) => exit_reason(status.ok().and_then(|s| s.code())),
                            Err(_) => End::Failed("Lost the connection to Soloist".into()),
                        };
                    }
                },
            }
        }
    }
}

fn exit_reason(code: Option<i32>) -> End {
    match code {
        Some(EXIT_EXPIRED) => End::Expired,
        Some(code) => End::Failed(format!(
            "Soloist closed (code {code}). Check that your key is correct."
        )),
        None => End::Failed("Soloist was closed.".into()),
    }
}

/// Soloist schreibt seinen Anschluss nach dem Start in eine Datei.
async fn wait_for_port(file: &Path, child: &mut Child) -> Result<u16, End> {
    let started = Instant::now();
    while started.elapsed() < START_TIMEOUT {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(exit_reason(status.code()));
        }
        let port = tokio::fs::read_to_string(file).await.ok();
        if let Some(port) = port.and_then(|text| text.trim().parse().ok()) {
            return Ok(port);
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(End::Failed("Soloist isn't responding.".into()))
}

fn unpack(archive: &[u8], target: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(archive))?;
    // Erst daneben entpacken, damit eine kaputte Datei die alte Version nicht zerstört.
    let fresh = target.with_extension("neu");
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh)?;
    archive.extract(&fresh)?;
    // Manche Archive enthalten einen Unterordner.
    let mut source = fresh.clone();
    if !source.join("soloist.exe").exists() {
        source = std::fs::read_dir(&fresh)?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .find(|path| path.join("soloist.exe").exists())
            .ok_or("soloist.exe is missing from the download")?;
    }
    let _ = std::fs::remove_dir_all(target);
    std::fs::rename(&source, target)?;
    let _ = std::fs::remove_dir_all(&fresh);
    Ok(())
}

/// Übersetzt eine Nachricht von Soloist.
fn parse(value: &Value) -> Vec<Message> {
    let mut messages = Vec::new();
    match value["type"].as_str().unwrap_or_default() {
        "auth_state" | "device_changed" => {
            messages.extend(value["is_active"].as_bool().map(Message::Active));
        }
        "playback_state" => {
            messages.extend(value["is_active"].as_bool().map(Message::Active));
            messages.extend(parse_item(&value["item"]).map(Message::Item));
            messages.extend(parse_position(&value["position"]));
            messages.extend(parse_status(&value["status"]));
            messages.extend(parse_volume(&value["volume"]));
        }
        "track_changed" => messages.extend(parse_item(&value["item"]).map(Message::Item)),
        "playback_changed" => messages.extend(parse_status(&value["status"])),
        "position_sync" => messages.extend(parse_position(&value["position"])),
        "volume_changed" => messages.extend(parse_volume(&value["volume"])),
        "error" => {
            let text = value["message"].as_str().unwrap_or("unknown error");
            messages.push(Message::Error(format!("Soloist: {text}")));
        }
        _ => {}
    }
    messages
}

fn parse_status(status: &Value) -> Option<Message> {
    Some(Message::Playing(match status.as_str()? {
        "playing" | "buffering" => Some(true),
        "paused" => Some(false),
        _ => None,
    }))
}

fn parse_volume(volume: &Value) -> Option<Message> {
    Some(Message::Volume(
        volume.as_f64()?.round().clamp(0.0, 100.0) as u8
    ))
}

fn parse_position(position: &Value) -> Option<Message> {
    Some(Message::Position {
        ms: position["position_ms"].as_f64()?.max(0.0) as u32,
        at_unix_ms: position["timestamp_ms"].as_f64().unwrap_or_default() as u64,
    })
}

fn parse_item(entity: &Value) -> Option<Item> {
    let uri = entity["uri"].as_str().filter(|uri| !uri.is_empty())?;
    let details = &entity["decorations"];
    let named = |entity: &Value| Named {
        id: entity["uri"]
            .as_str()
            .and_then(|uri| uri.rsplit(':').next())
            .unwrap_or("")
            .into(),
        name: entity["decorations"]["identity"]["name"]
            .as_str()
            .unwrap_or_default()
            .into(),
    };
    let covers = details["visual_identity"]["cover"].as_array();
    let cover = covers.and_then(|covers| {
        covers
            .iter()
            .find(|cover| cover["size"] == "default")
            .or(covers.first())
    });
    Some(Item {
        uri: uri.into(),
        name: named(entity).name,
        artists: details["creators"]
            .as_array()
            .map(|creators| {
                creators
                    .iter()
                    .map(|creator| named(&creator["entity"]))
                    .collect()
            })
            .unwrap_or_default(),
        album: named(&details["parent"]["entity"]),
        duration_ms: details["playback"]["duration_ms"]
            .as_f64()
            .map(|ms| ms as u32),
        cover: cover
            .and_then(|cover| cover["url"].as_str())
            .filter(|url| url.starts_with("https://"))
            .map(String::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Beispiel aus der Anleitung von Spotify (gekürzt).
    #[test]
    fn understands_a_playback_snapshot() {
        let value = json!({
            "type": "playback_state", "status": "paused", "volume": 65, "is_active": true,
            "position": { "position_ms": 45000, "timestamp_ms": 1747654321000u64, "speed": 0.0 },
            "item": {
                "uri": "spotify:track:2JRo0gjbX4GrCqBYdRohoo", "entity_type": "track",
                "decorations": {
                    "identity": { "name": "My Song" },
                    "visual_identity": { "cover": [
                        { "url": "https://i.scdn.co/image/gross", "size": "large" },
                        { "url": "https://i.scdn.co/image/normal", "size": "default" }
                    ] },
                    "parent": { "entity": { "uri": "spotify:album:abc",
                        "decorations": { "identity": { "name": "Album Name" } } } },
                    "creators": [ { "entity": { "uri": "spotify:artist:xyz",
                        "decorations": { "identity": { "name": "Artist Name" } } } } ],
                    "playback": { "duration_ms": 210000, "content_ratings": [] }
                }
            }
        });
        let item = Item {
            uri: "spotify:track:2JRo0gjbX4GrCqBYdRohoo".into(),
            name: "My Song".into(),
            artists: vec![Named {
                id: "xyz".into(),
                name: "Artist Name".into(),
            }],
            album: Named {
                id: "abc".into(),
                name: "Album Name".into(),
            },
            duration_ms: Some(210_000),
            cover: Some("https://i.scdn.co/image/normal".into()),
        };
        assert_eq!(
            parse(&value),
            [
                Message::Active(true),
                Message::Item(item),
                Message::Position {
                    ms: 45_000,
                    at_unix_ms: 1_747_654_321_000
                },
                Message::Playing(Some(false)),
                Message::Volume(65),
            ]
        );
    }

    #[test]
    fn ignores_missing_or_unknown_fields() {
        assert_eq!(parse(&json!({ "type": "neu_und_unbekannt" })), []);
        assert_eq!(
            parse(&json!({ "type": "track_changed", "item": { "uri": "" } })),
            []
        );
        assert_eq!(parse(&json!("kaputt")), []);
    }

    #[test]
    fn unpacks_and_replaces_the_old_version() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("rustify-test-{}", std::process::id()));
        let target = root.join("programm");
        for (path, content) in [("soloist.exe", "alt"), ("ordner/soloist.exe", "neu")] {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content.as_bytes()).unwrap();
            unpack(&zip.finish().unwrap().into_inner(), &target).unwrap();
            assert_eq!(
                std::fs::read_to_string(target.join("soloist.exe")).unwrap(),
                content
            );
        }
        // Ein kaputter Download lässt die alte Version unangetastet.
        assert!(unpack(b"kaputt", &target).is_err());
        assert!(target.join("soloist.exe").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn builds_commands_as_documented() {
        assert_eq!(
            command_with("seek", "position_ms", 30_000),
            json!({ "type": "command", "command": "seek", "position_ms": 30000 })
        );
    }
}
