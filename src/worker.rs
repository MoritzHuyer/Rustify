//! Der "Motor" im Hintergrund: Anmeldung, Seiten laden und Wiedergabe.
//! Läuft in einem eigenen Thread, damit das Fenster nie einfriert.
//! Das Fenster schickt `Command`s hierher und bekommt `Event`s zurück.

use std::{
    collections::HashSet,
    io::Write,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

use eframe::egui;
use librespot_core::{
    authentication::Credentials, config::SessionConfig, error::ErrorKind, session::Session,
};
use librespot_oauth::{OAuthClient, OAuthClientBuilder, OAuthToken};
use tokio::sync::{
    Semaphore,
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};

use crate::{
    autopilot, cache,
    catalog::Catalog,
    discord, history, hotkeys, import,
    library::{self, Blocked},
    local,
    local_player::{self, Order, Report},
    model::{
        ArtistInfo, Card, Lyrics, Mix, Named, Page, PlayerState, Route, Sleep, SongDetails, Track,
    },
    playback::{NO_TRACKS, Playback},
    poster::{self, Poster},
    settings,
    soloist::{self, Item, Message, Request, Sound, Status, command_with},
    taste::{self, Reaction},
    update,
};

const CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";
const NO_ANSWER: &str = "Can't reach Spotify. Rustify will keep trying.";
/// Hier wartet die Anmeldung auf den Browser (siehe `REDIRECT_URI`).
const LOGIN_PORT: u16 = 8898;
const REDIRECT_URI: &str = "http://127.0.0.1:8898/login";
const SCOPES: [&str; 2] = ["streaming", "user-read-private"];
const LOGIN_DONE_PAGE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Rustify</title></head>
<body style="font-family:sans-serif;background:#1b1b1b;color:#eee;text-align:center;padding-top:20vh">
<h1>All set!</h1><p>You can close this window and go back to Rustify.</p>
</body></html>"#;

pub enum Command {
    Login,
    Logout,
    Open(Route),
    /// Infos zu diesen Titeln nachladen
    NeedTracks(Vec<String>),
    /// Mit `true` in groß
    NeedImage(String, bool),
    NeedArtist(Named),
    /// Liste abspielen, auf Wunsch ab einem bestimmten Titel
    Play {
        tracks: Vec<String>,
        start: Option<usize>,
    },
    PlayRoute(Route),
    /// Titel einreihen, `next`: gleich als Nächstes
    Enqueue {
        tracks: Vec<String>,
        next: bool,
    },
    EnqueueRoute(Route),
    /// Einen der nächsten Titel sofort spielen (Platz und Titelnummer)
    Jump(usize, String),
    RemoveUpcoming(usize, String),
    /// Playlist mit ähnlichen Titeln öffnen
    Radio(String),
    NeedLyrics(String),
    NeedDetails(String),
    /// Herz bei Spotify setzen oder entfernen
    Like(String, bool),
    /// Einem Künstler folgen oder nicht mehr
    Follow(String, bool),
    /// Dieser Vorschlag gefällt nicht
    Dismiss(String),
    /// Andere Vorschläge für die Seite "Discover"
    NewPicks,
    Sleep(Sleep),
    /// Was ab jetzt übersprungen wird
    Block(Blocked),
    /// Titel-Infos sind da: Gesperrtes in der Warteschlange suchen
    CheckQueue,
    /// Ähnliche Titel für das Ende der Liste (deren letzter Titel und die neuen)
    Extend(String, Vec<String>),
    /// Rustify wird geschlossen
    Quit(mpsc::Sender<()>),
    TogglePause,
    SetPaused(bool),
    Next,
    Previous,
    Seek(u32),
    Volume(f32),
    /// So viele Prozent lauter oder leiser (Tasten, die überall gehen)
    ChangeVolume(i8),
    /// Dem laufenden Lied ein Herz geben
    LikeCurrent,
    /// Dieses Cover braucht die Einblendung.
    PopupCover(String),
    ToggleShuffle,
    CycleRepeat,
    /// Der Autopilot hält die Musik an oder lässt sie weiterlaufen.
    AutoPause(bool),
    /// Ein Spiel oder Programm mit eigener Musik wurde geöffnet (Name und Musik).
    SceneStart(String, Option<Route>),
    SceneMusic(Vec<String>),
    /// Es wurde wieder geschlossen.
    SceneEnd,
    /// Einrichtung von Soloist (Schlüssel, Download, Neustart)
    Sound(Request),
    /// Eigene Dateien oder Ordner aufnehmen, auf Wunsch gleich in eine eigene Liste
    AddFiles {
        paths: Vec<PathBuf>,
        list: Option<String>,
    },
    /// In den Ordnern nach neuen Dateien sehen
    RefreshFiles,
    /// Den alten Verlauf aus Dateien von Spotify übernehmen
    ImportHistory(Vec<PathBuf>),
    /// Den Rückblick als Bild malen
    Poster(Box<Page>),
    /// Der Verlauf hat sich geändert, das Mischen soll es wissen.
    HistoryChanged,
    /// Nach einer neuen Version suchen. `true`: auf Knopfdruck, dann werden auch Fehler gezeigt
    CheckUpdate(bool),
}

pub enum Event {
    NeedsLogin,
    /// Gerade keine Verbindung, der nächste Versuch kommt von selbst
    Offline(String),
    LoggedIn,
    Playlists(Vec<Card>),
    Page(Box<Page>),
    PageFailed(Route, String),
    Tracks(Vec<Arc<Track>>),
    /// Konnten nicht geladen werden, dürfen aber erneut angefragt werden
    TracksFailed(Vec<String>),
    Image(String, Option<egui::ColorImage>),
    Player(PlayerState),
    Lyrics(String, Result<Option<Lyrics>, String>),
    Artist(Box<ArtistInfo>),
    /// Titelnummer und was darüber bekannt ist
    Details(String, Result<Box<SongDetails>, String>),
    /// Alle Titel mit Herz
    Liked(Vec<String>),
    /// Dieses Lied hat gerade per Taste ein Herz bekommen.
    LikedByKey(String),
    /// Das Herz ließ sich nicht ändern
    LikeFailed(String, bool, String),
    /// Alle Künstler, denen man folgt
    Followed(Vec<String>),
    FollowFailed(String, bool, String),
    Go(Route),
    /// Eigene Dateien werden gerade gelesen.
    AddingFiles,
    /// Eigene Dateien sind dazugekommen, auf Wunsch für diese eigene Liste
    FilesAdded(local::Added, Option<String>),
    /// In den Ordnern hat sich etwas getan
    FilesChanged,
    FilesFailed(String),
    HistoryImported(Result<import::Imported, String>),
    Poster(Result<egui::ColorImage, String>),
    /// Der Autopilot spielt jetzt die Musik für dieses Programm.
    Scene(String),
    Update(update::State),
    Sound(Sound),
    /// Lautstärke wurde in einer anderen Spotify-App geändert
    Volume(f32),
    Error(String),
}

/// `media` bekommt jeden neuen Stand der Wiedergabe.
pub fn spawn(
    ctx: egui::Context,
    media: mpsc::Sender<PlayerState>,
) -> (UnboundedSender<Command>, mpsc::Receiver<Event>) {
    let (command_tx, command_rx) = unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel();
    let own_commands = command_tx.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("Hintergrund-Thread konnte nicht starten");
        runtime.block_on(run(
            command_rx,
            own_commands,
            Ui {
                tx: event_tx,
                media,
                ctx,
            },
        ));
    });
    (command_tx, event_rx)
}

#[derive(Clone)]
struct Ui {
    tx: mpsc::Sender<Event>,
    media: mpsc::Sender<PlayerState>,
    ctx: egui::Context,
}

impl Ui {
    fn send(&self, event: Event) {
        if let Event::Player(player) = &event {
            let _ = self.media.send(player.clone());
            hotkeys::tell(hotkeys::Note::Player(player.clone()));
            discord::tell(player);
        }
        let _ = self.tx.send(event);
        self.ctx.request_repaint();
    }
}

/// Wie lange der laufende Titel schon gehört wurde (für den Rückblick).
struct Listening {
    id: String,
    /// Der wievielte gestartete Titel es ist, damit Wiederholungen zählen
    start: u32,
    duration_ms: u32,
    heard: Duration,
    playing: bool,
    since: Instant,
}

/// Was lief, bevor der Autopilot die Musik für ein Spiel gestartet hat
struct Before {
    session: Option<serde_json::Value>,
    track: Option<Arc<Track>>,
    playing: bool,
}

/// Erst startet Rustify in Ruhe, dann wird nach einer neuen Version gesucht.
const FIRST_UPDATE_CHECK: Duration = Duration::from_secs(15);
const UPDATE_CHECK: Duration = Duration::from_secs(60 * 60);
/// Auch die Ordner mit eigenen Dateien haben beim Start noch kurz Zeit.
const FIRST_FILE_CHECK: Duration = Duration::from_secs(3);
/// So viele der nächsten Titel zeigt die Warteschlange.
const UPCOMING: usize = 100;
/// So weit voraus wird nach gesperrten Künstlern gesucht.
const CHECK_AHEAD: usize = 30;
/// Länger darf das Nachschlagen eines Titels die Bedienung nicht aufhalten.
const LOOKUP_TIME: Duration = Duration::from_secs(3);
/// So lange wartet das Bild vom Rückblick auf seine Cover.
const POSTER_IMAGES: Duration = Duration::from_secs(8);
/// So viele ähnliche Titel kommen auf einmal ans Ende der Liste.
const EXTEND_BY: usize = 20;

struct Worker {
    ui: Ui,
    commands: UnboundedSender<Command>,
    http: reqwest::Client,
    image_slots: Arc<Semaphore>,
    liking: Arc<tokio::sync::Mutex<()>>,
    /// Welche Lieder ein Herz haben, sobald es bekannt ist
    hearts: Arc<std::sync::Mutex<Option<HashSet<String>>>>,
    /// Immer nur eine Suche nach Updates auf einmal
    updating: Arc<tokio::sync::Mutex<()>>,
    session: Option<Session>,
    catalog: Option<Catalog>,
    soloist: UnboundedSender<Request>,
    sound: Sound,
    /// Spielt eigene Dateien ab
    files: mpsc::Sender<Order>,
    playback: Playback,
    /// Infos zum laufenden Titel fürs Fenster
    track: Option<Arc<Track>>,
    listening: Option<Listening>,
    blocked: Blocked,
    /// Titel, deren Künstler schon nachgeschlagen werden
    checking: HashSet<String>,
    sleep_at: Option<Instant>,
    /// Ein Programm mit eigener Musik ist offen. Innen `None`: Danach soll nichts zurückkommen.
    scene: Option<Option<Before>>,
    volume: u8,
    /// Hierher melden sich die Anmeldungen, die nebenher laufen
    logins: UnboundedSender<(u32, Result<Session, LoginError>)>,
    /// Nummer der neuesten Anmeldung. Ältere Antworten zählen nicht mehr.
    login: u32,
    logging_in: bool,
    /// Spotify will eine neue Anmeldung im Browser, Wiederholen hilft nicht
    rejected: bool,
    has_playlists: Arc<AtomicBool>,
    /// Kommt dran, sobald die Verbindung steht
    waiting: Vec<Command>,
    /// `track` ist nur ein Notbehelf, die richtigen Infos fehlen noch
    guessed: bool,
    /// Diese Titel-Infos sind schon angefordert
    looked_up: Option<String>,
    /// Für diesen letzten Titel wurde schon nach ähnlichen gesucht
    extended: Option<String>,
}

enum LoginError {
    /// Netz oder Server: später noch einmal versuchen
    Offline(String),
    Rejected(String),
}

async fn run(
    mut commands: UnboundedReceiver<Command>,
    own_commands: UnboundedSender<Command>,
    ui: Ui,
) {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default();
    tokio::task::spawn_blocking(cache::tidy_covers);
    let (logins, mut finished_logins) = unbounded_channel();
    let (soloist, mut messages) = soloist::spawn(http.clone());
    let (reports, mut from_files) = unbounded_channel();
    let volume = (settings::load_volume() * 100.0).round() as u8;
    local_player::set_volume(volume);
    let mut worker = Worker {
        ui,
        commands: own_commands,
        http,
        image_slots: Arc::new(Semaphore::new(8)),
        liking: Arc::default(),
        hearts: Arc::default(),
        updating: Arc::default(),
        session: None,
        catalog: None,
        soloist,
        sound: Sound::default(),
        files: local_player::spawn(reports),
        playback: Playback::new(Instant::now()),
        track: None,
        listening: None,
        blocked: Blocked::default(),
        checking: HashSet::new(),
        sleep_at: None,
        scene: None,
        volume,
        logins,
        login: 0,
        logging_in: false,
        rejected: false,
        has_playlists: Arc::default(),
        waiting: Vec::new(),
        guessed: false,
        looked_up: None,
        extended: None,
    };
    let mut connection_check = tokio::time::interval(Duration::from_secs(5));
    connection_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let first = tokio::time::Instant::now() + FIRST_UPDATE_CHECK;
    let mut update_check = tokio::time::interval_at(first, UPDATE_CHECK);
    update_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let refresh = worker.commands.clone();
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_FILE_CHECK).await;
        let _ = refresh.send(Command::RefreshFiles);
    });
    if settings::load_login().is_some() {
        worker.restore();
        worker.sync().await;
        worker.log_in(false);
    } else {
        worker.ui.send(Event::NeedsLogin);
    }

    loop {
        let deadline = worker.playback.deadline();
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => worker.handle(command).await,
                None => break,
            },
            Some(message) = messages.recv() => worker.on_message(message).await,
            Some(report) = from_files.recv() => worker.on_report(report).await,
            _ = sleep_until(deadline) => {
                worker.playback.on_deadline(Instant::now());
                worker.sync().await;
            }
            _ = sleep_until(worker.sleep_at) => {
                worker.sleep_at = None;
                autopilot::stay_paused();
                if !worker.playback.paused {
                    worker.playback.toggle_pause(Instant::now());
                }
                worker.sync().await;
            }
            _ = connection_check.tick() => {
                worker.reconnect_if_lost();
                worker.tell_autopilot();
            }
            _ = update_check.tick() => {
                if settings::Prefs::load().updates {
                    worker.check_update(false);
                }
            }
            Some((login, result)) = finished_logins.recv() => {
                if login == worker.login {
                    worker.on_login(result).await;
                }
            }
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending().await,
    }
}

/// Manchmal antwortet ein Server von Spotify nicht. Dann hilft ein neuer Versuch.
async fn connect_session(access_token: &str) -> Result<Session, LoginError> {
    for _ in 0..3 {
        let session = Session::new(SessionConfig::default(), None);
        let connecting = session.connect(Credentials::with_access_token(access_token), false);
        match tokio::time::timeout(Duration::from_secs(12), connecting).await {
            Ok(Ok(())) => return Ok(session),
            Ok(Err(e))
                if matches!(
                    e.kind,
                    ErrorKind::PermissionDenied | ErrorKind::Unauthenticated
                ) =>
            {
                return Err(LoginError::Rejected(format!(
                    "Couldn't log in (Spotify Premium is required): {e}"
                )));
            }
            Ok(Err(_)) => break,
            Err(_) => session.shutdown(),
        }
    }
    Err(LoginError::Offline(NO_ANSWER.into()))
}

/// Verbindet mit der gespeicherten Anmeldung.
async fn login_with_refresh(refresh: String) -> Result<Session, LoginError> {
    // Nur zum Testen: So tun, als käme das Internet erst nach einer Weile.
    #[cfg(debug_assertions)]
    if let Some(seconds) = std::env::var("RUSTIFY_OFFLINE")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        if START.get_or_init(Instant::now).elapsed() < Duration::from_secs(seconds) {
            return Err(LoginError::Offline(NO_ANSWER.into()));
        }
    }
    let client = oauth_client(false).map_err(LoginError::Rejected)?;
    // Läuft für sich weiter, falls Spotify trödelt: Der alte Token gilt nach dem Erneuern
    // nicht mehr, darum darf der neue auf keinen Fall verloren gehen.
    let renewal = tokio::spawn(async move {
        let token = client.refresh_token_async(&refresh).await;
        if let Ok(token) = &token {
            settings::save_login(&token.refresh_token);
        }
        token
    });
    let token = match tokio::time::timeout(Duration::from_secs(30), renewal).await {
        Ok(Ok(Ok(token))) => token,
        Ok(Ok(Err(e))) if e.to_string().contains("Server returned error") => {
            return Err(LoginError::Rejected(
                "Your login has expired. Please log in again.".into(),
            ));
        }
        _ => return Err(LoginError::Offline(NO_ANSWER.into())),
    };
    connect_session(&token.access_token).await
}

/// Wartet, bis der Nutzer sich im Browser angemeldet hat.
fn token_from_browser() -> Result<OAuthToken, String> {
    let token = tokio::runtime::Handle::current()
        .block_on(oauth_client(true)?.get_access_token_async())
        .map_err(|e| format!("Login didn't work: {e}"))?;
    settings::save_login(&token.refresh_token);
    Ok(token)
}

async fn login_in_browser() -> Result<Session, LoginError> {
    // Das Warten auf den Browser blockiert, darum ein eigener Thread.
    let token = tokio::task::spawn_blocking(token_from_browser)
        .await
        .map_err(|e| LoginError::Rejected(e.to_string()))?
        .map_err(LoginError::Rejected)?;
    connect_session(&token.access_token).await
}

/// Der Nutzer hat den Browser geschlossen: So tun, als käme die Antwort ohne Anmeldung zurück.
pub fn cancel_login() {
    std::thread::spawn(|| {
        if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", LOGIN_PORT)) {
            let _ = stream.write_all(b"GET /login?error=cancelled HTTP/1.1\r\n\r\n");
        }
    });
}

fn oauth_client(open_browser: bool) -> Result<OAuthClient, String> {
    let mut builder = OAuthClientBuilder::new(CLIENT_ID, REDIRECT_URI, SCOPES.to_vec())
        .with_custom_message(LOGIN_DONE_PAGE);
    if open_browser {
        builder = builder.open_in_browser();
    }
    builder
        .build()
        .map_err(|e| format!("Couldn't start the login: {e}"))
}

impl Worker {
    async fn handle(&mut self, command: Command) {
        let now = Instant::now();
        // Eigene Dateien gehen auch ohne Soloist.
        let is_local = self.playback.current_id().is_some_and(local::is_local);
        let needs_sound = match &command {
            Command::Play { tracks, start } => needs_soloist(tracks, *start),
            Command::Enqueue { tracks, .. } => needs_soloist(tracks, None),
            Command::Jump(_, id) => !local::is_local(id),
            Command::TogglePause
            | Command::SetPaused(false)
            | Command::Next
            | Command::Previous => !is_local,
            _ => false,
        };
        if needs_sound && self.sound.status != Status::Ready {
            let message = if self.sound.status == Status::Starting {
                "Sound is still starting. Try again in a moment."
            } else {
                "Sound isn't set up yet."
            };
            self.ui.send(Event::Error(message.into()));
            return;
        }
        // Songtexte eigener Dateien liegen auf diesem PC.
        let only_here = matches!(&command, Command::NeedLyrics(id) if local::is_local(id));
        let needs_catalog = !only_here
            && matches!(
                command,
                Command::NeedTracks(_)
                    | Command::PlayRoute(_)
                    | Command::EnqueueRoute(_)
                    | Command::Radio(_)
                    | Command::NeedLyrics(_)
                    | Command::NeedArtist(_)
                    | Command::NeedDetails(_)
                    | Command::NewPicks
                    | Command::Poster(_)
            );
        if needs_catalog && self.catalog.is_none() {
            self.waiting.push(command);
            return;
        }
        match command {
            Command::Login => {
                self.log_in(true);
                return;
            }
            Command::Logout => {
                self.scene = None;
                self.logout();
            }
            Command::Open(route) => return self.open(route),
            Command::NewPicks => return self.new_picks(),
            Command::AddFiles { paths, list } => return self.add_files(paths, list),
            Command::RefreshFiles => return self.refresh_files(),
            Command::ImportHistory(paths) => return self.import_history(paths),
            Command::Poster(page) => return self.paint_poster(*page),
            Command::HistoryChanged => return self.remember_heard(),
            Command::CheckUpdate(by_hand) => return self.check_update(by_hand),
            Command::Dismiss(id) => self.dismiss(&id),
            Command::NeedTracks(ids) => return self.load_tracks(ids),
            Command::NeedImage(url, large) => return self.load_image(url, large),
            Command::NeedArtist(artist) => return self.load_artist(artist),
            Command::PlayRoute(route) => {
                return self.with_route(route, |tracks| Command::Play {
                    tracks,
                    start: None,
                });
            }
            Command::EnqueueRoute(route) => {
                return self.with_route(route, |tracks| Command::Enqueue {
                    tracks,
                    next: false,
                });
            }
            Command::Radio(id) => return self.radio(id),
            Command::NeedLyrics(id) => return self.load_lyrics(id),
            Command::NeedDetails(id) => return self.load_details(id),
            Command::Like(id, on) => return self.like(id, on),
            Command::Follow(id, on) => return self.follow(id, on),
            Command::Quit(done) => {
                self.note_listening(None);
                self.save_session();
                let _ = done.send(());
                return;
            }
            Command::Sound(request) => {
                let _ = self.soloist.send(request);
                return;
            }
            Command::Play {
                tracks,
                start: None,
            } => {
                self.keep_music();
                self.play_from_start(tracks).await;
            }
            Command::Play { tracks, start } => {
                self.keep_music();
                self.remember_heard();
                self.playback.start(tracks, start, now);
            }
            Command::Block(blocked) => self.block(blocked).await,
            Command::CheckQueue => {}
            Command::Extend(last, tracks) => self.playback.queue.extend(&last, tracks),
            Command::Enqueue { tracks, next } => self.playback.enqueue(tracks, next, now),
            Command::Jump(index, id) => self.playback.jump(index, &id, now),
            Command::RemoveUpcoming(index, id) => self.playback.queue.remove(index, &id),
            Command::Sleep(sleep) => {
                self.playback.stop_after = sleep == Sleep::AfterTrack;
                self.sleep_at = if let Sleep::At(at) = sleep {
                    Some(at)
                } else {
                    None
                };
            }
            Command::TogglePause => self.playback.toggle_pause(now),
            Command::SetPaused(paused) => {
                if paused != self.playback.paused {
                    self.playback.toggle_pause(now);
                }
            }
            Command::AutoPause(paused) => {
                let ready = paused || is_local || self.sound.status == Status::Ready;
                if ready && paused != self.playback.paused {
                    self.playback.toggle_pause(now);
                }
            }
            Command::SceneStart(name, music) => return self.start_scene(name, music),
            Command::SceneMusic(tracks) => self.play_scene(tracks).await,
            Command::SceneEnd => self.end_scene(),
            Command::Next => self.playback.next(now),
            Command::Previous => self.playback.previous(now),
            Command::Seek(position_ms) => self.playback.seek(position_ms, now),
            Command::Volume(volume) => {
                let volume = (volume.clamp(0.0, 1.0) * 100.0).round() as u8;
                if volume != self.volume {
                    self.set_volume(volume);
                }
                return;
            }
            Command::ChangeVolume(step) => {
                let volume = self.volume.saturating_add_signed(step).min(100);
                if volume != self.volume {
                    self.set_volume(volume);
                    // Bei verstecktem Fenster speichert es sonst niemand.
                    settings::save_volume(f32::from(volume) / 100.0);
                    self.ui.send(Event::Volume(f32::from(volume) / 100.0));
                }
                hotkeys::tell(hotkeys::Note::Volume(volume));
                return;
            }
            Command::LikeCurrent => return self.like_current(),
            Command::PopupCover(url) => {
                let http = self.http.clone();
                tokio::spawn(async move {
                    if let Some(image) = download_image(&http, &url, 320).await {
                        hotkeys::tell(hotkeys::Note::Cover(url, image));
                    }
                });
                return;
            }
            Command::ToggleShuffle => {
                self.remember_heard();
                self.playback.queue.toggle_shuffle();
            }
            Command::CycleRepeat => self.playback.queue.cycle_repeat(),
        }
        self.sync().await;
    }

    /// Beide Player sollen gleich laut sein.
    fn set_volume(&mut self, volume: u8) {
        self.volume = volume;
        local_player::set_volume(volume);
        self.send_to_soloist(command_with("set_volume", "volume", volume));
    }

    // ---------- Eigene Dateien ----------

    fn add_files(&self, paths: Vec<PathBuf>, list: Option<String>) {
        let ui = self.ui.clone();
        ui.send(Event::AddingFiles);
        tokio::task::spawn_blocking(move || {
            ui.send(match local::add(paths) {
                Ok(added) => Event::FilesAdded(added, list),
                Err(message) => Event::FilesFailed(message),
            });
        });
    }

    fn refresh_files(&self) {
        let ui = self.ui.clone();
        tokio::task::spawn_blocking(move || {
            if local::refresh() {
                ui.send(Event::FilesChanged);
            }
        });
    }

    fn import_history(&self, paths: Vec<PathBuf>) {
        let (ui, commands) = (self.ui.clone(), self.commands.clone());
        tokio::task::spawn_blocking(move || {
            let result = import::import(&paths);
            let _ = commands.send(Command::HistoryChanged);
            ui.send(Event::HistoryImported(result));
        });
    }

    fn paint_poster(&self, page: Page) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let (ui, http) = (self.ui.clone(), self.http.clone());
        tokio::spawn(async move {
            let top = &page.tracks[..page.tracks.len().min(poster::SONGS)];
            let tracks = match catalog.tracks(top).await {
                Ok(tracks) => tracks,
                Err(message) => return ui.send(Event::Poster(Err(message))),
            };
            let tracks = tracks.into_iter().map(|t| (t.id.clone(), t)).collect();
            let Some(poster) = Poster::new(&page, &tracks) else {
                return;
            };
            let load = |url: &String| {
                let (http, url) = (http.clone(), url.clone());
                async move {
                    let loading = download_image(&http, &url, 320);
                    // Ein Bild, das trödelt, fehlt dann eben.
                    let image = tokio::time::timeout(POSTER_IMAGES, loading).await;
                    Some((url, image.ok()??))
                }
            };
            let images = futures_util::future::join_all(poster.images().map(load)).await;
            let images = images.into_iter().flatten().collect();
            let image = tokio::task::spawn_blocking(move || poster.paint(&images)).await;
            ui.send(Event::Poster(image.map_err(|error| error.to_string())));
        });
    }

    async fn on_report(&mut self, report: Report) {
        self.playback.on_report(report, Instant::now());
        self.sync().await;
    }

    // ---------- Autopilot ----------

    fn tell_autopilot(&self) {
        autopilot::set_playing(self.track.is_some() && !self.playback.paused);
        autopilot::set_ready(self.catalog.is_some() && self.sound.status == Status::Ready);
    }

    /// Der Nutzer hat selbst etwas ausgesucht. Das bleibt auch nach dem Spiel an.
    fn keep_music(&mut self) {
        if let Some(before) = &mut self.scene {
            *before = None;
        }
    }

    fn start_scene(&mut self, name: String, music: Option<Route>) {
        self.scene = Some(None);
        let (Some(route), Some(catalog)) = (music, self.catalog.clone()) else {
            return;
        };
        let (ui, commands) = (self.ui.clone(), self.commands.clone());
        tokio::spawn(async move {
            let tracks = match route {
                // Eigene Listen gibt es nur auf diesem PC.
                Route::Own(id) => {
                    let library = library::Library::load();
                    let list = library.list(&id).map(|list| list.tracks.clone());
                    list.ok_or_else(|| "This playlist doesn't exist anymore.".to_string())
                }
                Route::Local => Ok(local::all().iter().map(|t| t.id.clone()).collect()),
                route => catalog.page(route).await.map(|page| page.queue()),
            };
            match tracks {
                Ok(tracks) if tracks.is_empty() => ui.send(Event::Error(NO_TRACKS.into())),
                Ok(tracks) => {
                    let _ = commands.send(Command::SceneMusic(tracks));
                    ui.send(Event::Scene(name));
                }
                Err(message) => ui.send(Event::Error(message)),
            }
        });
    }

    async fn play_scene(&mut self, tracks: Vec<String>) {
        // Inzwischen wieder geschlossen
        if self.scene.is_none() || self.sound.status != Status::Ready {
            return;
        }
        let before = Before {
            session: self.playback.save(Instant::now()),
            track: self.track.clone().filter(|_| !self.guessed),
            playing: self.track.is_some() && !self.playback.paused,
        };
        // Der Wechsel kommt nicht vom Nutzer, darum zählt er nicht als übersprungen.
        self.note_listening(None);
        self.play_from_start(tracks).await;
        self.scene = Some(Some(before));
    }

    fn end_scene(&mut self) {
        let Some(Some(before)) = self.scene.take() else {
            return;
        };
        // Inzwischen kommt die Musik aus einer anderen Spotify-App.
        if self.playback.external_item().is_some() {
            return;
        }
        let now = Instant::now();
        let playing = !self.playback.paused;
        let Some(session) = before.session else {
            if playing {
                self.playback.toggle_pause(now);
            }
            return;
        };
        self.note_listening(None);
        let stop_after = self.playback.stop_after;
        let resume = playing && before.playing;
        if resume {
            self.playback.stop();
        } else {
            self.stop_music();
        }
        self.playback.restore(&session, now);
        self.playback.stop_after = stop_after;
        self.track = before.track;
        self.guessed = false;
        if resume {
            self.playback.toggle_pause(now);
        }
    }

    // ---------- Anmeldung ----------

    /// Der Stand vom letzten Mal, schon bevor die Verbindung steht.
    fn restore(&mut self) {
        if !settings::Prefs::load().resume {
            return;
        }
        let Some(saved) = settings::load_session() else {
            return;
        };
        self.playback.restore(&saved, Instant::now());
        let track: Option<Track> = serde_json::from_value(saved["info"].clone()).ok();
        self.track = track
            .filter(|track| self.playback.current_id() == Some(&track.id))
            .map(Arc::new);
    }

    /// Meldet sich nebenher an, damit Pause und Weiter immer sofort gehen.
    fn log_in(&mut self, browser: bool) {
        let saved = if browser {
            None
        } else {
            settings::load_login()
        };
        if !browser && saved.is_none() {
            return;
        }
        self.login += 1;
        self.logging_in = true;
        let (login, logins) = (self.login, self.logins.clone());
        tokio::spawn(async move {
            let result = match saved {
                Some(refresh) => login_with_refresh(refresh).await,
                None => login_in_browser().await,
            };
            let _ = logins.send((login, result));
        });
    }

    async fn on_login(&mut self, result: Result<Session, LoginError>) {
        self.logging_in = false;
        let first = self.session.is_none();
        let session = match result {
            Ok(session) => session,
            Err(LoginError::Offline(message)) => {
                if first {
                    self.ui.send(Event::Offline(message));
                }
                return;
            }
            Err(LoginError::Rejected(message)) => {
                self.rejected = true;
                if first {
                    self.ui.send(Event::NeedsLogin);
                }
                self.ui.send(Event::Error(message));
                return;
            }
        };
        self.rejected = false;
        match &mut self.catalog {
            Some(catalog) => catalog.set_session(session.clone()),
            None => {
                let catalog = Catalog::new(session.clone());
                catalog.set_blocked(self.blocked.clone());
                self.catalog = Some(catalog);
            }
        }
        self.session = Some(session);
        if !self.has_playlists.load(Ordering::Relaxed) {
            self.load_playlists();
        }
        self.load_liked();
        if first {
            self.ui.send(Event::LoggedIn);
            for command in std::mem::take(&mut self.waiting) {
                let _ = self.commands.send(command);
            }
        }
        self.sync().await;
    }

    /// Nach Standby oder ohne Internet beim Start von selbst (wieder) verbinden.
    fn reconnect_if_lost(&mut self) {
        let lost = self.session.as_ref().is_none_or(Session::is_invalid);
        if lost && !self.logging_in && !self.rejected {
            self.log_in(false);
        }
    }

    fn logout(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown();
        }
        // Eine Anmeldung, die noch läuft, gilt nicht mehr.
        self.login += 1;
        self.logging_in = false;
        self.catalog = None;
        self.waiting.clear();
        self.has_playlists = Arc::default();
        self.stop_music();
        settings::forget_login();
        settings::save_session(None);
        cache::forget();
        self.ui.send(Event::NeedsLogin);
    }

    // ---------- Laden (läuft nebenher, damit Pause usw. sofort reagieren) ----------

    fn open(&self, route: Route) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let (ui, blocked) = (self.ui.clone(), self.blocked.clone());
        tokio::spawn(async move {
            let page = match &route {
                Route::Blocked => catalog.blocked(&blocked).await,
                _ => catalog.page(route.clone()).await,
            };
            match page {
                Ok(page) => ui.send(Event::Page(Box::new(page))),
                Err(message) => ui.send(Event::PageFailed(route, message)),
            }
        });
    }

    fn check_update(&self, by_hand: bool) {
        let (http, ui, updating) = (self.http.clone(), self.ui.clone(), self.updating.clone());
        if by_hand {
            ui.send(Event::Update(update::State::Checking));
        }
        tokio::spawn(async move {
            // Läuft schon eine Suche, wartet diese hier kurz und findet dann alles fertig vor.
            let _turn = updating.lock().await;
            let state = update::check(&http, |state| ui.send(Event::Update(state))).await;
            ui.send(Event::Update(match state {
                update::State::Failed(message) if !by_hand => {
                    log::warn!("Update: {message}");
                    update::State::Idle
                }
                state => state,
            }));
        });
    }

    fn new_picks(&self) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            match catalog.discover(true).await {
                Ok(page) => ui.send(Event::Page(Box::new(page))),
                Err(message) => ui.send(Event::PageFailed(Route::Mix(Mix::Discover), message)),
            }
        });
    }

    /// Merkt sich, dass ein Vorschlag nicht passt, und spielt ihn nicht mehr.
    fn dismiss(&mut self, id: &str) {
        taste::add(id, Reaction::Rejected);
        let queue = &mut self.playback.queue;
        let place = queue
            .upcoming(usize::MAX)
            .iter()
            .position(|next| next == id);
        if let Some(place) = place {
            queue.remove(place, id);
        }
        if self.playback.current_id() == Some(id) && !self.playback.paused {
            self.playback.next(Instant::now());
        }
    }

    /// Lädt eine Seite und macht dann etwas mit ihren Titeln.
    fn with_route(&self, route: Route, command: fn(Vec<String>) -> Command) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let (ui, commands) = (self.ui.clone(), self.commands.clone());
        tokio::spawn(async move {
            match catalog.page(route).await {
                Ok(page) => {
                    let _ = commands.send(command(page.queue()));
                }
                Err(message) => ui.send(Event::Error(message)),
            }
        });
    }

    fn radio(&self, id: String) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            ui.send(match catalog.radio(&id).await {
                Ok(route) => Event::Go(route),
                Err(message) => Event::Error(message),
            });
        });
    }

    fn load_lyrics(&self, id: String) {
        if local::is_local(&id) {
            let ui = self.ui.clone();
            tokio::task::spawn_blocking(move || {
                let lyrics = local::lyrics(&id);
                ui.send(Event::Lyrics(id, Ok(lyrics)));
            });
            return;
        }
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            let lyrics = catalog.lyrics(&id).await;
            ui.send(Event::Lyrics(id, lyrics));
        });
    }

    fn load_playlists(&self) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let (ui, done) = (self.ui.clone(), self.has_playlists.clone());
        tokio::spawn(async move {
            for pause in [5, 20, 60] {
                match catalog.playlists().await {
                    Ok(playlists) => {
                        done.store(true, Ordering::Relaxed);
                        ui.send(Event::Playlists(playlists));
                        return;
                    }
                    Err(_) => tokio::time::sleep(Duration::from_secs(pause)).await,
                }
            }
            ui.send(Event::Error("Couldn't load your playlists.".into()));
        });
    }

    fn load_tracks(&self, ids: Vec<String>) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            // In Portionen, damit lange Listen nach und nach erscheinen.
            for (index, part) in ids.chunks(500).enumerate() {
                match catalog.tracks(part).await {
                    Ok(mut tracks) => {
                        // Was Spotify nicht mehr kennt, soll nicht ewig als "lädt noch" dastehen.
                        let found: HashSet<&str> = tracks.iter().map(|t| t.id.as_str()).collect();
                        let lost: Vec<_> = part
                            .iter()
                            .filter(|id| !found.contains(id.as_str()))
                            .map(|id| Arc::new(unknown_track(id, "No longer available")))
                            .collect();
                        tracks.extend(lost);
                        ui.send(Event::Tracks(tracks));
                    }
                    Err(message) => {
                        ui.send(Event::Error(message));
                        // Kurz warten, damit bei einem Netzausfall nicht dauernd gefragt wird.
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        ui.send(Event::TracksFailed(ids[index * 500..].to_vec()));
                        return;
                    }
                }
            }
        });
    }

    fn load_liked(&self) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let (own, ui, hearts) = (catalog.clone(), self.ui.clone(), self.hearts.clone());
        tokio::spawn(async move {
            // Ohne die Liste gibt es bis zur nächsten Verbindung keine Herzen.
            if let Ok(ids) = own.liked_ids().await {
                *hearts.lock().unwrap() = Some(ids.iter().cloned().collect());
                ui.send(Event::Liked(ids));
            }
        });
        let ui = self.ui.clone();
        tokio::spawn(async move {
            if let Ok(ids) = catalog.followed_ids().await {
                ui.send(Event::Followed(ids));
            }
        });
    }

    fn follow(&self, id: String, on: bool) {
        // Beim Testen bleibt das echte Konto unberührt.
        if settings::is_test() {
            log::warn!("Folgen {id}: {on}");
            return;
        }
        let ui = self.ui.clone();
        let Some(catalog) = self.catalog.clone() else {
            ui.send(Event::FollowFailed(id, on, NO_ANSWER.into()));
            return;
        };
        let turn = self.liking.clone();
        tokio::spawn(async move {
            let _turn = turn.lock().await;
            if let Err(message) = catalog.follow(&id, on).await {
                ui.send(Event::FollowFailed(id, on, message));
            }
        });
    }

    /// Die Taste gibt nur Herzen und nimmt keine weg, denn im Spiel sieht man ja nicht hin.
    fn like_current(&self) {
        let Some(id) = self.track.as_ref().map(|track| track.id.clone()) else {
            return;
        };
        // Lieblingssongs sind bei Spotify, dort gibt es eigene Dateien nicht.
        if local::is_local(&id) {
            return;
        }
        let known = match &*self.hearts.lock().unwrap() {
            Some(hearts) => hearts.contains(&id),
            // Noch keine Verbindung
            None => return,
        };
        if !known {
            self.ui.send(Event::LikedByKey(id.clone()));
            self.like(id, true);
        }
        hotkeys::tell(hotkeys::Note::Liked(!known));
    }

    fn like(&self, id: String, on: bool) {
        if let Some(hearts) = &mut *self.hearts.lock().unwrap() {
            if on {
                hearts.insert(id.clone());
            } else {
                hearts.remove(&id);
            }
        }
        // Beim Testen bleibt das echte Konto unberührt.
        if settings::is_test() {
            log::warn!("Herz {id}: {on}");
            return;
        }
        let ui = self.ui.clone();
        let Some(catalog) = self.catalog.clone() else {
            ui.send(Event::LikeFailed(id, on, NO_ANSWER.into()));
            return;
        };
        let turn = self.liking.clone();
        tokio::spawn(async move {
            // Eins nach dem anderen, damit bei schnellen Klicks der letzte gilt
            let _turn = turn.lock().await;
            if let Err(message) = catalog.like(&id, on).await {
                ui.send(Event::LikeFailed(id, on, message));
            }
        });
    }

    fn load_details(&self, id: String) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            let details = catalog.details(&id).await.map(Box::new);
            ui.send(Event::Details(id, details));
        });
    }

    fn load_artist(&self, artist: Named) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let ui = self.ui.clone();
        tokio::spawn(async move {
            // Klappt es nicht, fehlt nur dieser Abschnitt.
            if let Ok(info) = catalog.artist_info(artist).await {
                ui.send(Event::Artist(Box::new(info)));
            }
        });
    }

    fn load_image(&self, url: String, large: bool) {
        let (ui, http, slots) = (self.ui.clone(), self.http.clone(), self.image_slots.clone());
        tokio::spawn(async move {
            let _slot = slots.acquire().await;
            let image = download_image(&http, &url, if large { 640 } else { 320 }).await;
            ui.send(Event::Image(url, image));
        });
    }

    // ---------- Gesperrtes ----------

    async fn is_blocked(&self, id: &str) -> bool {
        if self.playback.queue.is_blocked(id) {
            return true;
        }
        let Some(catalog) = self
            .catalog
            .as_ref()
            .filter(|_| !self.blocked.artists.is_empty())
        else {
            return false;
        };
        let ids = [id.to_string()];
        let lookup = tokio::time::timeout(LOOKUP_TIME, catalog.tracks(&ids));
        let tracks = lookup.await.ok().and_then(Result::ok).unwrap_or_default();
        tracks
            .first()
            .is_some_and(|track| self.blocked.covers(track))
    }

    /// Liste von vorn (oder zufällig) spielen, dabei nicht mit etwas Gesperrtem anfangen.
    async fn play_from_start(&mut self, tracks: Vec<String>) {
        if tracks.is_empty() {
            self.ui.send(Event::Error(NO_TRACKS.into()));
            return;
        }
        self.remember_heard();
        self.playback.queue.start(tracks, None);
        while let Some(id) = self.playback.queue.current().map(String::from) {
            if !self.is_blocked(&id).await {
                break;
            }
            self.playback.queue.blocked.insert(id);
            if !self.playback.queue.advance(false) {
                self.stop_music();
                self.ui
                    .send(Event::Error("Everything here is blocked.".into()));
                return;
            }
        }
        self.playback.play_queue(Instant::now());
    }

    async fn block(&mut self, blocked: Blocked) {
        let current = self.playback.current_id().map(String::from);
        let was_blocked = match &current {
            Some(id) => self.is_blocked(id).await,
            None => false,
        };
        self.playback.queue.blocked = blocked.tracks.iter().cloned().collect();
        if let Some(catalog) = &self.catalog {
            catalog.set_blocked(blocked.clone());
        }
        self.blocked = blocked;
        self.checking.clear();
        // Läuft gerade etwas, das eben gesperrt wurde, geht es gleich weiter.
        if let Some(id) = current
            && !was_blocked
            && !self.playback.paused
            && self.is_blocked(&id).await
        {
            self.playback.queue.blocked.insert(id);
            // Die nächsten Titel müssen bekannt sein, sonst käme vielleicht wieder etwas Gesperrtes.
            if let Some(catalog) = &self.catalog {
                let next = self.playback.queue.upcoming(CHECK_AHEAD);
                let _ = tokio::time::timeout(LOOKUP_TIME, catalog.tracks(&next)).await;
            }
            self.check_queue();
            self.playback.next(Instant::now());
        }
    }

    /// Lädt die Infos der nächsten Titel vorab und sucht darunter nach gesperrten Künstlern.
    fn check_queue(&mut self) {
        let Some(catalog) = &self.catalog else { return };
        let ahead = if self.blocked.artists.is_empty() {
            3
        } else {
            CHECK_AHEAD
        };
        loop {
            let next = self.playback.queue.upcoming(ahead);
            let (known, unknown) = catalog.known_tracks(&next);
            let blocked: Vec<String> = known
                .iter()
                .filter(|track| self.blocked.covers(track))
                .map(|track| track.id.clone())
                .collect();
            if !blocked.is_empty() {
                self.playback.queue.blocked.extend(blocked);
                continue;
            }
            let ids: Vec<String> = unknown
                .into_iter()
                .filter(|id| self.checking.insert(id.clone()))
                .collect();
            if !ids.is_empty() {
                let (catalog, commands) = (catalog.clone(), self.commands.clone());
                tokio::spawn(async move {
                    if catalog.tracks(&ids).await.is_ok() {
                        let _ = commands.send(Command::CheckQueue);
                    }
                });
            }
            return;
        }
    }

    // ---------- Wiedergabe ----------

    /// Beim Mischen soll zuerst kommen, was länger nicht lief.
    fn remember_heard(&mut self) {
        let plays = history::load();
        self.playback.queue.heard = history::by_track(&plays)
            .into_iter()
            .map(|(id, (_, last))| (id.to_string(), last))
            .collect();
    }

    /// Endlos-Musik: Kurz vor dem Ende der Liste ähnliche Titel besorgen.
    fn extend_queue(&mut self) {
        let (Some(catalog), Some(last)) = (&self.catalog, self.playback.queue.last()) else {
            return;
        };
        if self.playback.current_id().is_none()
            || self.playback.paused
            || !self.playback.queue.runs_out()
            || self.extended.as_deref() == Some(last)
            || local::is_local(last)
            || !settings::Prefs::load().endless
        {
            return;
        }
        let last = last.to_string();
        self.extended = Some(last.clone());
        let (catalog, commands) = (catalog.clone(), self.commands.clone());
        tokio::spawn(async move {
            if let Ok(mut tracks) = catalog.go_on(&last).await {
                tracks.retain(|id| *id != last);
                tracks.truncate(EXTEND_BY);
                let _ = commands.send(Command::Extend(last, tracks));
            }
        });
    }

    fn save_session(&self) {
        // Ohne geladene Warteschlange bliebe sonst nichts vom letzten Stand übrig.
        let mut saved = self.playback.save(Instant::now());
        if let Some(saved) = &mut saved
            && !self.guessed
        {
            saved["info"] = serde_json::to_value(&self.track).unwrap_or_default();
        }
        settings::save_session(saved);
    }

    fn stop_music(&mut self) {
        if self.track.is_some() && !self.playback.paused && !self.playback.is_local() {
            self.send_to_soloist(soloist::command("pause"));
        }
        self.playback.stop();
    }

    fn send_to_soloist(&self, command: serde_json::Value) {
        let _ = self.soloist.send(Request::Send(command));
    }

    async fn on_message(&mut self, message: Message) {
        let now = Instant::now();
        match message {
            Message::Sound(sound) => {
                if sound.status != Status::Ready && self.sound.status == Status::Ready {
                    self.playback.on_disconnected(now);
                }
                self.sound = sound.clone();
                self.ui.send(Event::Sound(sound));
            }
            Message::Item(item) => self.playback.on_item(item, now),
            Message::Playing(playing) => self.playback.on_playing(playing, now),
            Message::Position { ms, at_unix_ms } => {
                // Die Meldung war kurz unterwegs, die Musik lief weiter.
                let age = if self.playback.paused {
                    0
                } else {
                    age_of(at_unix_ms)
                };
                self.playback.on_position(ms.saturating_add(age), now);
            }
            Message::Active(active) => self.playback.on_active(active),
            Message::Volume(volume) => {
                if volume != self.volume {
                    self.volume = volume;
                    local_player::set_volume(volume);
                    self.ui.send(Event::Volume(f32::from(volume) / 100.0));
                }
                return;
            }
            Message::Error(message) => {
                self.ui.send(Event::Error(message));
                return;
            }
        }
        self.sync().await;
    }

    /// Schickt neue Befehle an Soloist und den aktuellen Stand ans Fenster.
    async fn sync(&mut self) {
        self.check_queue();
        self.extend_queue();
        for command in self.playback.take_commands() {
            self.send_to_soloist(command);
        }
        for order in self.playback.take_orders() {
            let _ = self.files.send(order);
        }
        if let Some(message) = self.playback.take_error() {
            self.ui.send(Event::Error(message));
        }
        self.update_track().await;
        self.tell_autopilot();
        self.note_listening(self.track.clone());
        self.ui.send(Event::Player(PlayerState {
            track: self.track.clone(),
            paused: self.playback.paused,
            position_ms: self.playback.position(Instant::now()),
            shuffle: self.playback.queue.shuffle,
            repeat: self.playback.queue.repeat,
            upcoming: self.playback.queue.upcoming(UPCOMING),
            queued: self.playback.queue.extra_len(),
            sleep: match self.sleep_at {
                Some(at) => Sleep::At(at),
                None if self.playback.stop_after => Sleep::AfterTrack,
                None => Sleep::Off,
            },
        }));
    }

    /// Zählt die Hörzeit und trägt den Titel beim Wechsel in den Verlauf ein.
    fn note_listening(&mut self, track: Option<Arc<Track>>) {
        let now = Instant::now();
        if let Some(listening) = &mut self.listening {
            if listening.playing {
                listening.heard += now - listening.since;
            }
            listening.since = now;
        }
        let start = self.playback.starts;
        let same = match (&self.listening, &track) {
            (Some(listening), Some(track)) => listening.id == track.id && listening.start == start,
            (None, None) => true,
            _ => false,
        };
        if !same {
            // Auch bei einem Absturz soll der letzte Titel noch bekannt sein.
            if self.playback.current_id().is_some() {
                self.save_session();
            }
            if let Some(old) = self.listening.take() {
                // Mehr als die Länge des Titels kann es nicht sein, z. B. nach Standby.
                let ms = old.heard.as_millis().min(old.duration_ms.into()) as u32;
                if settings::Prefs::load().history {
                    let reaction = Reaction::from_listening(ms, old.duration_ms, track.is_some());
                    // Discover sucht bei Spotify, dafür helfen nur Titel von dort.
                    if let Some(reaction) = reaction.filter(|_| !local::is_local(&old.id)) {
                        taste::add(&old.id, reaction);
                    }
                    if ms >= history::MIN_MS {
                        history::add(&old.id, ms);
                        self.playback.queue.heard.insert(old.id, history::now());
                    }
                }
            }
            self.listening = track.map(|track| Listening {
                id: track.id.clone(),
                start,
                duration_ms: track.duration_ms,
                heard: Duration::ZERO,
                playing: false,
                since: now,
            });
        }
        if let Some(listening) = &mut self.listening {
            listening.playing = !self.playback.paused;
            if let Some(track) = &self.track {
                listening.duration_ms = listening.duration_ms.max(track.duration_ms);
            }
        }
    }

    async fn update_track(&mut self) {
        if let Some(item) = self.playback.external_item() {
            self.track = Some(Arc::new(track_from_item(item)));
            return;
        }
        let Some(id) = self.playback.current_id().map(String::from) else {
            self.track = None;
            return;
        };
        let same = self.track.as_ref().is_some_and(|track| track.id == id);
        if same && !self.guessed {
            return;
        }
        if local::is_local(&id) {
            let gone = || Arc::new(unknown_track(&id, "File not found"));
            self.track = Some(local::track(&id).unwrap_or_else(gone));
            self.guessed = false;
            return;
        }
        if let Some(catalog) = self.catalog.clone() {
            if self.looked_up.as_ref() != Some(&id) && catalog.known_track(&id).is_none() {
                self.looked_up = Some(id.clone());
                let (catalog, commands, ids) =
                    (catalog.clone(), self.commands.clone(), [id.clone()]);
                // Dauert es zu lange, geht es ohne die Infos weiter. Sie kommen dann später.
                let lookup = tokio::spawn(async move {
                    if catalog.tracks(&ids).await.is_ok() {
                        let _ = commands.send(Command::CheckQueue);
                    }
                });
                let _ = tokio::time::timeout(LOOKUP_TIME, lookup).await;
            }
            if let Some(track) = catalog.known_track(&id) {
                self.track = Some(track);
                self.guessed = false;
                return;
            }
        }
        // Notfalls das zeigen, was Soloist über den Titel weiß.
        let mut track = match self.playback.running_item() {
            Some(item) => track_from_item(item),
            None => unknown_track(&id, "Loading …"),
        };
        track.id = id;
        self.track = Some(Arc::new(track));
        self.guessed = true;
    }
}

/// Fängt die Musik mit einem Titel von Spotify an? Ohne `start` zählt die ganze Liste.
pub fn needs_soloist(tracks: &[String], start: Option<usize>) -> bool {
    match start.and_then(|start| tracks.get(start)) {
        Some(first) => !local::is_local(first),
        None => !tracks.iter().all(|id| local::is_local(id)),
    }
}

/// Platzhalter für einen Titel ohne Infos
fn unknown_track(id: &str, name: &str) -> Track {
    Track {
        id: id.into(),
        name: name.into(),
        artists: Vec::new(),
        album: Default::default(),
        duration_ms: 0,
        cover_small: None,
        cover: None,
        cover_large: None,
    }
}

/// Wie viele Millisekunden ist die Meldung alt? (Unsinnige Werte zählen als 0.)
fn age_of(unix_ms: u64) -> u32 {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let age = (now.as_millis() as u64).saturating_sub(unix_ms);
    if age < 60_000 { age as u32 } else { 0 }
}

/// Für Musik, die in einer anderen Spotify-App gestartet wurde.
fn track_from_item(item: &Item) -> Track {
    Track {
        id: item.uri.rsplit(':').next().unwrap_or_default().into(),
        name: item.name.clone(),
        artists: item.artists.clone(),
        album: item.album.clone(),
        duration_ms: item.duration_ms.unwrap_or_default(),
        cover_small: item.cover.clone(),
        cover: item.cover.clone(),
        cover_large: item.cover.clone(),
    }
}

async fn download_image(http: &reqwest::Client, url: &str, limit: u32) -> Option<egui::ColorImage> {
    let name = url.to_string();
    let saved = tokio::task::spawn_blocking(move || match local::cover_path(&name) {
        Some(path) => std::fs::read(path).ok(),
        None => cache::load_cover(&name),
    });
    let (bytes, is_new) = match saved.await.ok()? {
        Some(bytes) => (bytes, false),
        None if url.starts_with("file:") => return None,
        None => {
            let response = http.get(url).send().await.ok()?;
            let bytes = response.error_for_status().ok()?.bytes().await.ok()?;
            (bytes.to_vec(), true)
        }
    };
    let url = url.to_string();
    tokio::task::spawn_blocking(move || {
        if is_new {
            cache::save_cover(&url, &bytes);
        }
        let mut image = image::load_from_memory(&bytes).ok()?;
        if image.width().max(image.height()) > limit {
            image = image.thumbnail(limit, limit);
        }
        let image = image.to_rgba8();
        let size = [image.width() as usize, image.height() as usize];
        Some(egui::ColorImage::from_rgba_unmultiplied(size, &image))
    })
    .await
    .ok()?
}

/// Was geht mit einer Anmeldung über eine andere Kennung? Liest nur.
/// Mit `RUSTIFY_PROBE_TOKEN` gilt dieser Zugang, mit `RUSTIFY_DATA_DIR` die Test-Anmeldung.
#[cfg(test)]
mod probe {
    use super::*;

    fn show<T>(name: &str, result: Result<T, String>, count: impl Fn(&T) -> usize) {
        match result {
            Ok(value) => println!("JA   {name}: {}", count(&value)),
            Err(error) => println!("NEIN {name}: {error}"),
        }
    }

    #[tokio::test]
    #[ignore = "braucht eine Anmeldung"]
    async fn own_client() {
        let session = match std::env::var("RUSTIFY_PROBE_TOKEN") {
            Ok(token) => connect_session(&token).await,
            Err(_) if settings::is_test() => match settings::load_login() {
                Some(refresh) => login_with_refresh(refresh).await,
                None => return,
            },
            Err(_) => return,
        };
        let session = match session {
            Ok(session) => session,
            Err(LoginError::Rejected(error) | LoginError::Offline(error)) => {
                println!("NEIN Verbindung: {error}");
                return;
            }
        };
        println!("JA   Verbindung");
        let catalog = Catalog::new(session);
        show("Lieblingslieder", catalog.liked_ids().await, Vec::len);
        show("Playlists", catalog.playlists().await, Vec::len);
        show("Gefolgte Künstler", catalog.followed_ids().await, Vec::len);
        let track = "4uLU6hMCjMI75M1A2tKUQC".to_string();
        let tracks = catalog.tracks(std::slice::from_ref(&track)).await;
        show("Titel-Infos", tracks, Vec::len);
        let search = catalog.page(Route::Search("juice wrld".into())).await;
        show("Suche", search, |page| page.tracks.len());
        let artist = catalog
            .page(Route::Artist("4MCBfE4596Uoi2O4DtmEMz".into()))
            .await;
        show("Künstler", artist, |page| page.tracks.len());
        show("Songtext", catalog.lyrics(&track).await, |text| {
            text.is_some().into()
        });
        show("Radio", catalog.radio(&track).await, |_| 1);
        // Die Streams fehlen sonst still, darum werden sie hier gezählt.
        let details = catalog.details(&track).await;
        show("Song-Details", details, |song| {
            song.streams.unwrap_or_default() as usize
        });
        let album = catalog
            .page(Route::Album("6tkjU4Umpo79wwkgPMV3nZ".into()))
            .await;
        show("Streams im Album", album, |page| page.notes.len());
        let artist = catalog
            .page(Route::Artist("4MCBfE4596Uoi2O4DtmEMz".into()))
            .await;
        show("Streams beim Künstler", artist, |page| page.notes.len());
    }
}
