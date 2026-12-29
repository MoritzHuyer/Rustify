//! Rustify: ein schlanker Musik-Player. Diese Datei verwaltet das Fenster,
//! gezeichnet wird in `ui.rs`, die eigentliche Arbeit passiert in `worker.rs`.

// Im fertigen Programm kein schwarzes Konsolenfenster anzeigen.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autopilot;
mod brand;
mod cache;
mod catalog;
mod charts;
mod cleanup;
mod covers;
mod curve;
mod desktop;
mod details;
mod dialogs;
mod discord;
mod discover;
mod equalizer;
mod filter;
mod fonts;
mod history;
mod hotkeys;
mod icons;
mod import;
mod install;
mod library;
mod liked;
mod local;
mod local_player;
mod media;
mod meter;
mod model;
mod overlay;
mod panel;
mod playback;
mod poster;
mod preferences;
mod queue;
mod raster;
mod recent;
#[cfg(debug_assertions)]
mod script;
mod settings;
mod setup;
mod single;
mod smart;
mod soloist;
mod song;
mod taste;
mod titlebar;
mod ui;
mod update;
mod worker;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{Arc, mpsc::Receiver},
    time::{Duration, Instant},
};

use covers::Covers;
use details::Details;
use dialogs::{Answer, Dialog};
use eframe::egui;
use filter::Filter;
use fonts::Fonts;
use icons::Icon;
use library::Library;
use model::{
    ArtistInfo, Card, Mix, Page, Period, PlayerState, Route, Track, plural, plural_titles,
};
use panel::{LyricsView, Panel};
use recent::Recent;
use settings::Prefs;
use setup::Setup;
use soloist::Status;
use tokio::sync::mpsc::UnboundedSender;
use ui::{Action, View};
use worker::{Command, Event};

/// Titel-Infos werden in Blöcken dieser Größe geladen.
const TRACK_BLOCK: usize = 100;
/// So viele besuchte Seiten bleiben für "Zurück" im Speicher.
const MAX_PAGES: usize = 30;
/// Danach wird die Startseite beim Öffnen aufgefrischt.
const HOME_AGE: Duration = Duration::from_secs(30 * 60);
/// Schmaler passt neben das Fach rechts nur die kleine Seitenleiste.
const WIDE: f32 = 1060.0;
const DEFAULT_SIZE: [f32; 2] = [1180.0, 760.0];
const MIN_SIZE: egui::Vec2 = egui::vec2(820.0, 520.0);
const MINI_SIZE: egui::Vec2 = egui::vec2(370.0, 104.0);

/// Wie das große Fenster aussah, bevor der Mini-Player kam
struct BigWindow {
    size: egui::Vec2,
    position: Option<egui::Pos2>,
    maximized: bool,
}

fn main() -> Result<(), eframe::Error> {
    env_logger::init();
    if let Some(result) = install::run_if_asked() {
        return result;
    }
    let Some(single) = single::claim() else {
        return Ok(());
    };
    desktop::set_app_id();
    // `rustify.exe daft punk` startet direkt mit einer Suche.
    let mut words: Vec<String> = std::env::args().skip(1).collect();
    let hidden = words.iter().any(|word| word == desktop::IN_BACKGROUND);
    words.retain(|word| word != desktop::IN_BACKGROUND);
    let search = words.join(" ");
    let prefs = Prefs::load();
    // Ein fertig geladenes Update kommt vor dem Öffnen dran, dann stört es niemanden.
    if prefs.updates
        && install::is_installed_copy()
        && install::start_update(hidden).unwrap_or(false)
    {
        return Ok(());
    }
    std::thread::spawn(update::tidy);
    // Beim Testen bleibt das Fenster außerhalb aller Bildschirme und stört niemanden.
    let viewport = if settings::is_test() {
        egui::ViewportBuilder::default()
            .with_position([-20_000.0, 0.0])
            .with_active(false)
            .with_taskbar(false)
    } else {
        egui::ViewportBuilder::default()
    };
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title("Rustify")
            .with_icon(icon())
            .with_inner_size(
                prefs
                    .size
                    .map_or(DEFAULT_SIZE.into(), egui::Vec2::from)
                    .max(MIN_SIZE),
            )
            .with_maximized(prefs.maximized)
            .with_min_inner_size(MIN_SIZE)
            // Die Leiste oben zeichnet Rustify selbst (siehe `titlebar.rs`).
            .with_decorations(false),
        ..Default::default()
    };
    let create = |cc: &eframe::CreationContext| -> Box<dyn eframe::App> {
        Box::new(App::new(cc, search, prefs, hidden, single))
    };
    eframe::run_native("Rustify", options, Box::new(|cc| Ok(create(cc))))
}

pub fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../symbol/rustify.png")).unwrap_or_default()
}

enum Login {
    Connecting,
    Needed,
    Waiting,
    Done,
}

struct App {
    commands: UnboundedSender<Command>,
    events: Receiver<Event>,
    login: Login,
    error: Option<(String, Instant)>,
    /// Kurze Bestätigung, z. B. nach dem Hinzufügen zu einer Liste
    notice: Option<(String, Instant)>,
    query: String,
    /// Wann zuletzt im Suchfeld getippt wurde
    typed: Option<Instant>,
    /// Bleibt stehen, solange die nächste Suche lädt
    last_search: Option<Rc<Page>>,
    focus_search: bool,

    route: Route,
    back: Vec<Route>,
    forward: Vec<Route>,
    pages: HashMap<Route, Result<Rc<Page>, String>>,

    playlists: Option<Vec<Card>>,
    /// Startseite und Playlists vom letzten Mal, bis die Verbindung steht
    start: cache::Start,
    offline: bool,
    library: Library,
    recent: Recent,
    home_since: Option<Instant>,
    dialog: Option<Dialog>,
    details: Option<Details>,
    /// Der Rückblick als Bild
    share: Option<poster::Share>,
    equalizer: equalizer::Settings,
    hotkeys: hotkeys::Config,
    /// Für diese Aufgabe wird gerade eine neue Tastenkombination gedrückt.
    choosing_key: Option<usize>,
    equalizer_open: bool,
    /// Verstellt, aber noch nicht gespeichert
    equalizer_changed: bool,
    tracks: HashMap<String, Arc<Track>>,
    requested: HashSet<String>,
    covers: Covers,
    fonts: Fonts,
    filter: Filter,
    panel: Panel,
    lyrics: LyricsView,
    /// Infos über diesen Künstler sind angefordert oder schon da
    artist: Option<(String, Option<ArtistInfo>)>,
    /// Vollbild mit Cover und Songtext
    full: bool,
    was_maximized: bool,
    /// Welche Seite seit wann zu sehen ist, damit sie weich erscheint
    shown: Option<(Route, bool, Instant)>,
    prefs: Prefs,
    autopilot: autopilot::Config,
    /// Gerade offene Programme zum Auswählen, und seit wann diese Liste gilt
    open_programs: Option<(Instant, Vec<(String, String)>)>,
    /// Ordner mit eigenen Dateien und wie viele Titel daraus kommen
    folders: Vec<(PathBuf, usize)>,
    /// So oft werden gerade eigene Dateien gelesen.
    adding: usize,
    autostart: bool,
    /// Ohne Fenster gestartet und seitdem noch nicht geöffnet
    start_hidden: bool,
    #[cfg(debug_assertions)]
    script: script::Script,
    /// Größe des großen Fensters, solange der Mini-Player gezeigt wird
    mini: Option<BigWindow>,
    /// Für diese Schriftgröße gilt die eingestellte Mindestgröße des Fensters
    min_size_zoom: f32,

    setup: Setup,
    update: update::State,
    player: PlayerState,
    player_since: Instant,
    seek_drag: Option<f32>,
    volume: f32,
    volume_changed: Option<Instant>,
    /// Solange es das gibt, startet kein zweites Rustify
    _single: single::Single,
}

impl App {
    fn new(
        cc: &eframe::CreationContext,
        search: String,
        prefs: Prefs,
        start_hidden: bool,
        mut single: single::Single,
    ) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        // Die Größe wird auf der Einstellungsseite gewählt.
        cc.egui_ctx
            .options_mut(|options| options.zoom_with_keyboard = false);
        let (players, for_media) = std::sync::mpsc::channel();
        let (commands, events) = worker::spawn(cc.egui_ctx.clone(), players);
        if let Some(window) = desktop::remember_window(cc) {
            media::spawn(window, commands.clone(), for_media);
            desktop::watch_shutdown(commands.clone());
            if let Some(window) = desktop::window() {
                titlebar::prepare(window, &cc.egui_ctx);
            }
        }
        single.watch(cc.egui_ctx.clone(), commands.clone());
        ui::prepare_style(&cc.egui_ctx);
        ui::choose_color(&cc.egui_ctx, &prefs.color);
        brand::set_motion(prefs.motion);
        cc.egui_ctx.set_zoom_factor(prefs.zoom);
        desktop::show_tray(prefs.background || start_hidden, &cc.egui_ctx, &commands);
        let start_hidden = start_hidden && desktop::has_tray();
        eframe::START_HIDDEN.store(start_hidden, std::sync::atomic::Ordering::Relaxed);
        let autopilot = autopilot::Config::load();
        let equalizer = equalizer::Settings::load();
        autopilot::configure(autopilot.clone(), &commands);
        equalizer::configure(equalizer.clone());
        let hotkeys = hotkeys::Config::load();
        hotkeys::configure(hotkeys.clone(), &commands);
        discord::configure(prefs.discord);
        let library = Library::load();
        let _ = commands.send(Command::Block(library.blocked.clone()));
        let route = if search.is_empty() {
            Route::Home
        } else {
            Route::Search(search.clone())
        };
        let start = match settings::load_login() {
            Some(_) => cache::Start::load(),
            None => cache::Start::default(),
        };
        let mut pages = HashMap::new();
        if let Some(home) = &start.home {
            pages.insert(Route::Home, Ok(Rc::new(home.clone())));
        }
        let (notice, error) = match update::take_result() {
            Some(Ok(())) => {
                let text = format!("Rustify is now version {}.", env!("CARGO_PKG_VERSION"));
                (Some(text), None)
            }
            Some(Err(message)) => (None, Some(format!("The update didn't work. {message}"))),
            None => (None, None),
        };
        let now = |text| (text, Instant::now());
        Self {
            covers: Covers::new(commands.clone()),
            commands,
            events,
            login: Login::Connecting,
            error: error.map(now),
            notice: notice.map(now),
            query: search,
            typed: None,
            last_search: None,
            focus_search: false,
            route,
            back: Vec::new(),
            forward: Vec::new(),
            pages,
            autopilot,
            equalizer,
            hotkeys,
            choosing_key: None,
            equalizer_open: false,
            equalizer_changed: false,
            open_programs: None,
            folders: local::folders(),
            adding: 0,
            playlists: start.playlists.clone(),
            start,
            offline: false,
            library,
            recent: if prefs.history {
                Recent::load()
            } else {
                Recent::default()
            },
            home_since: None,
            dialog: None,
            details: None,
            share: None,
            tracks: own_tracks().collect(),
            requested: HashSet::new(),
            fonts: Fonts::default(),
            filter: Filter::default(),
            panel: Panel::from_name(&prefs.panel),
            lyrics: LyricsView::default(),
            artist: None,
            full: false,
            was_maximized: false,
            shown: None,
            start_hidden,
            prefs,
            autostart: desktop::autostart(),
            #[cfg(debug_assertions)]
            script: script::Script::from_env(),
            mini: None,
            min_size_zoom: 1.0,
            setup: Setup::default(),
            update: update::State::default(),
            player: PlayerState::default(),
            player_since: Instant::now(),
            seek_drag: None,
            volume: settings::load_volume(),
            volume_changed: None,
            _single: single,
        }
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::NeedsLogin => {
                    self.login = Login::Needed;
                    self.start = cache::Start::default();
                    self.offline = false;
                    self.playlists = None;
                    self.pages.clear();
                    self.back.clear();
                    self.forward.clear();
                    self.route = Route::Home;
                }
                Event::Offline(message) => {
                    self.offline = true;
                    self.error = Some((message, Instant::now()));
                }
                Event::LoggedIn => {
                    self.login = Login::Done;
                    self.offline = false;
                    self.error = None;
                    // Was jetzt noch vom letzten Mal zu sehen ist, wird aufgefrischt.
                    self.send(Command::Open(Route::Home));
                    if self.route != Route::Home {
                        self.load_route();
                    }
                    self.prepare_lists(ctx);
                }
                Event::Scene(name) => self.notify(format!("Autopilot: your music for {name}")),
                Event::Playlists(playlists) => {
                    self.fonts
                        .cover(ctx, playlists.iter().map(|card| card.title.as_str()));
                    self.start.playlists = Some(playlists.clone());
                    self.save_start();
                    self.playlists = Some(playlists);
                }
                Event::Page(mut page) => {
                    self.fonts.cover(ctx, page.texts());
                    if page.route == Route::Home {
                        self.home_since = Some(Instant::now());
                        self.start.home = Some((*page).clone());
                        self.save_start();
                    }
                    if page.route == Route::Artists {
                        self.library.followed.update_cards(&mut page);
                    }
                    if page.route == Route::Liked {
                        self.library.liked.loaded(page.tracks.iter());
                        self.library.liked.update(&mut page, true);
                    }
                    // Spotify nennt eben Entferntes noch eine Weile.
                    if page.route == Route::Cleanup(Box::new(Route::Liked))
                        && self.library.liked.is_known()
                        && let Some(found) = &mut page.cleanup
                    {
                        found.retain(|finding| self.library.liked.has(&finding.id));
                    }
                    self.pages.insert(page.route.clone(), Ok(Rc::from(page)));
                }
                // Eine ältere Fassung der Seite ist besser als eine Fehlermeldung.
                Event::PageFailed(route, message) => {
                    self.pages.entry(route).or_insert(Err(message));
                }
                Event::Tracks(tracks) => {
                    self.fonts
                        .cover(ctx, tracks.iter().flat_map(|track| track.texts()));
                    self.tracks
                        .extend(tracks.into_iter().map(|track| (track.id.clone(), track)));
                }
                Event::TracksFailed(ids) => {
                    for id in ids {
                        self.requested.remove(&id);
                    }
                }
                Event::Image(url, image) => self.covers.loaded(ctx, url, image),
                Event::Player(player) => {
                    self.player = player;
                    self.player_since = Instant::now();
                }
                Event::Lyrics(id, lyrics) if id == self.lyrics.track => {
                    if let Ok(Some(lyrics)) = &lyrics {
                        self.fonts
                            .cover(ctx, lyrics.lines.iter().map(|(_, words)| words.as_str()));
                    }
                    self.lyrics.result = Some(lyrics);
                }
                Event::Lyrics(..) => {}
                Event::Artist(info) => {
                    let names = info.similar.iter().map(|card| card.title.as_str());
                    self.fonts
                        .cover(ctx, names.chain([info.about.as_str(), &info.artist.name]));
                    if let Some((id, shown)) = &mut self.artist
                        && *id == info.artist.id
                    {
                        *shown = Some(*info);
                    }
                }
                Event::Liked(ids) => self.library.liked.loaded(ids.iter()),
                Event::LikedByKey(id) => {
                    self.library.liked.set(&id, true);
                    self.update_liked_page(false);
                }
                Event::Followed(ids) => self.library.followed.loaded(ids.iter()),
                Event::FollowFailed(id, on, message) => {
                    self.library.followed.undo(&id, on);
                    self.pages.remove(&Route::Artists);
                    self.notice = None;
                    self.show_message(format!("Couldn't change your artists. {message}"));
                }
                Event::LikeFailed(id, on, message) => {
                    self.library.liked.undo(&id, on);
                    self.notice = None;
                    self.show_message(format!("Couldn't change Liked Songs. {message}"));
                }
                Event::Details(id, result) => {
                    if let Some(details) = &mut self.details
                        && details.track.id == id
                    {
                        details.result = Some(result);
                    }
                }
                Event::Go(route) => self.leave_full_and_go(ctx, route),
                Event::AddingFiles => {
                    self.adding += 1;
                    self.notify("Adding your files …".into());
                    self.show_files_again();
                }
                Event::FilesAdded(added, list) => {
                    self.adding = self.adding.saturating_sub(1);
                    self.files_changed(ctx);
                    self.files_added(ctx, added, list);
                }
                Event::FilesChanged => self.files_changed(ctx),
                Event::FilesFailed(message) => {
                    self.adding = self.adding.saturating_sub(1);
                    self.show_files_again();
                    self.show_message(message);
                }
                Event::HistoryImported(result) => self.history_imported(result),
                Event::Poster(Ok(image)) => {
                    self.notice = None;
                    self.share = Some(poster::Share::new(ctx, image));
                }
                Event::Poster(Err(message)) => {
                    self.notice = None;
                    self.show_message(message);
                }
                Event::Sound(sound) => self.setup.update(sound),
                Event::Update(state) => self.update_changed(state),
                Event::Volume(volume) => {
                    self.volume = volume;
                    self.volume_changed = Some(Instant::now());
                }
                Event::Error(message) => self.error = Some((message, Instant::now())),
            }
        }
    }

    fn save_start(&self) {
        let start = self.start.clone();
        std::thread::spawn(move || start.save());
    }

    /// Schriften für die Namen vom letzten Mal. Das geht erst, wenn schon gezeichnet wird.
    fn prepare_start(&mut self, ctx: &egui::Context) {
        if let Some(home) = &self.start.home {
            self.fonts.cover(ctx, home.texts());
        }
        self.fonts.cover(
            ctx,
            self.recent.cards.iter().map(|card| card.title.as_str()),
        );
        self.fonts
            .cover(ctx, self.tracks.values().flat_map(|track| track.texts()));
        if let Some(playlists) = &self.start.playlists {
            self.fonts
                .cover(ctx, playlists.iter().map(|card| card.title.as_str()));
        }
    }

    /// Kann das Hauptfenster gezeigt werden? Vor der Verbindung nur mit den Seiten vom letzten Mal.
    fn is_ready(&self) -> bool {
        match self.login {
            Login::Done => true,
            Login::Connecting => self.start.home.is_some(),
            _ => false,
        }
    }

    fn position(&self) -> u32 {
        let Some(track) = &self.player.track else {
            return 0;
        };
        let running = if self.player.paused {
            0
        } else {
            self.player_since.elapsed().as_millis() as u32
        };
        self.player
            .position_ms
            .saturating_add(running)
            .min(track.duration_ms)
    }

    // ---------- Seiten wechseln ----------

    fn go(&mut self, route: Route) {
        if route != self.route {
            self.back.push(std::mem::replace(&mut self.route, route));
            self.forward.clear();
        }
        // Tageszeit und Neuheiten ändern sich, auch wenn Rustify lange offen bleibt.
        if self.route == Route::Home && self.home_since.is_some_and(|at| at.elapsed() > HOME_AGE) {
            self.home_since = Some(Instant::now());
            self.send(Command::Open(Route::Home));
        }
        self.show_route();
    }

    fn go_back(&mut self) {
        if let Some(route) = self.back.pop() {
            self.forward.push(std::mem::replace(&mut self.route, route));
            self.show_route();
        }
    }

    fn go_forward(&mut self) {
        if let Some(route) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.route, route));
            self.show_route();
        }
    }

    /// Lädt die aktuelle Seite, falls sie noch nicht da ist oder fehlgeschlagen war.
    fn show_route(&mut self) {
        self.typed = None;
        if let Route::Search(query) = &self.route {
            self.query = query.clone();
        }
        self.load_route();
    }

    fn load_route(&mut self) {
        self.filter = Filter::default();
        if self.route == Route::Settings {
            self.autostart = desktop::autostart();
            return;
        }
        self.pages.retain(|route, _| !is_always_new(route));
        if let Route::Smart(id) = &self.route
            && self.library.smart(id).is_none()
        {
            self.route = Route::Home;
            return self.load_route();
        }
        if let Route::Own(id) = &self.route {
            let Some(list) = self.library.list(id) else {
                self.route = Route::Home;
                return self.load_route();
            };
            let mut page = Page::new(self.route.clone(), "Local playlist", list.name.clone());
            page.subtitle = if list.tracks.is_empty() {
                "Empty so far. Right-click any song to add it.".into()
            } else {
                plural_titles(list.tracks.len())
            };
            page.tracks = Arc::new(list.tracks.clone());
            self.pages.insert(self.route.clone(), Ok(Rc::new(page)));
            return;
        }
        if self.route == Route::Local {
            self.pages
                .insert(Route::Local, Ok(Rc::new(self.local_page())));
            return;
        }
        if self.route == Route::Liked {
            self.update_liked_page(true);
        }
        if !matches!(self.pages.get(&self.route), Some(Ok(_))) {
            if self.pages.len() >= MAX_PAGES {
                let recent: Vec<&Route> = self.back.iter().rev().take(MAX_PAGES / 3).collect();
                self.pages
                    .retain(|route, _| *route == Route::Home || recent.contains(&route));
            }
            self.pages.remove(&self.route);
            self.send(Command::Open(self.route.clone()));
        }
    }

    // ---------- Eigene Dateien ----------

    fn local_page(&self) -> Page {
        let tracks = local::all();
        let mut page = Page::new(Route::Local, "On this PC", "Local files");
        page.subtitle = if self.adding > 0 {
            "Adding your files …".into()
        } else if tracks.is_empty() {
            "Drop music files or folders into this window.".into()
        } else {
            let total = tracks.iter().map(|t| u64::from(t.duration_ms)).sum();
            let time = history::format_duration(total);
            format!("{} · {time}", plural_titles(tracks.len()))
        };
        page.tracks = Arc::new(tracks.iter().map(|track| track.id.clone()).collect());
        page
    }

    /// Baut die Seite neu auf, falls sie offen ist. Suche und Sortierung bleiben.
    fn show_files_again(&mut self) {
        self.pages.remove(&Route::Local);
        if self.route == Route::Local {
            self.pages
                .insert(Route::Local, Ok(Rc::new(self.local_page())));
        }
    }

    fn files_changed(&mut self, ctx: &egui::Context) {
        self.tracks.retain(|id, _| !local::is_local(id));
        self.requested.retain(|id| !local::is_local(id));
        for (id, track) in own_tracks() {
            self.fonts.cover(ctx, track.texts());
            self.tracks.insert(id, track);
        }
        self.folders = local::folders();
        self.show_files_again();
    }

    fn files_added(&mut self, ctx: &egui::Context, added: local::Added, list: Option<String>) {
        let local::Added { ids, new, broken } = added;
        let unread = match broken {
            0 => String::new(),
            _ => format!(" {} couldn't be read.", plural(broken, "file")),
        };
        if ids.is_empty() {
            let message = if broken > 0 {
                format!("Nothing added.{unread}")
            } else {
                "No music files found there.".into()
            };
            return self.show_message(message);
        }
        if let Some(list) = list.filter(|id| self.library.list(id).is_some()) {
            self.add_to_list(ctx, &list, ids);
        } else {
            self.notify(if new == 0 {
                format!("You already have these in your local files.{unread}")
            } else {
                format!("Added {} to your local files.{unread}", plural_titles(new))
            });
            if !matches!(self.route, Route::Local | Route::Settings) {
                self.leave_full_and_go(ctx, Route::Local);
            }
        }
    }

    /// Nimmt eine Datei oder einen ganzen Ordner wieder heraus. Auf dem PC bleibt alles da.
    fn files_removed(&mut self, ctx: &egui::Context, result: Result<(), String>) {
        if let Err(message) = result {
            return self.show_message(message);
        }
        let before: usize = self.library.lists.iter().map(|l| l.tracks.len()).sum();
        for list in &mut self.library.lists {
            let is_there = |id: &String| !local::is_local(id) || local::track(id).is_some();
            list.tracks.retain(is_there);
        }
        let after: usize = self.library.lists.iter().map(|l| l.tracks.len()).sum();
        self.files_changed(ctx);
        if before != after {
            self.library_changed(ctx);
        }
        self.notify("Removed from Rustify. Your files are still on your PC.".into());
    }

    fn history_imported(&mut self, result: Result<import::Imported, String>) {
        let import::Imported { new, years } = match result {
            Ok(imported) => imported,
            Err(message) => return self.show_message(message),
        };
        self.notify(if new == 0 {
            "You already have all of this history.".into()
        } else {
            let (first, last) = years;
            let plays = catalog::with_commas(new as u64);
            format!("Added {plays} plays. Your history goes from {first} to {last}.")
        });
        if matches!(self.route, Route::Stats(_)) {
            self.load_route();
        } else if self.route != Route::Settings {
            self.go(Route::Stats(Period::All));
        }
    }

    /// Dateien aus dem Explorer: Solange sie über dem Fenster schweben, steht da, wohin sie
    /// kommen. Auf der Seite einer eigenen Liste landen sie gleich dort.
    fn drop_files(&mut self, ctx: &egui::Context) {
        let list = match &self.route {
            Route::Own(id) if !self.full && self.mini.is_none() => self.library.list(id),
            _ => None,
        };
        let (hovering, hovers_history, dropped) = ctx.input(|i| {
            let dropped = i.raw.dropped_files.iter();
            let paths: Vec<PathBuf> = dropped.filter_map(|file| file.path.clone()).collect();
            let mut hovered = i.raw.hovered_files.iter();
            let hovering = !i.raw.hovered_files.is_empty();
            let history = hovered.any(|f| f.path.as_deref().is_some_and(import::is_history));
            (hovering, history, paths)
        });
        if dropped.iter().any(|path| import::is_history(path)) {
            self.dialog = None;
            self.notify("Reading your Spotify history …".into());
            self.send(Command::ImportHistory(dropped));
        } else if hovers_history {
            ui::drop_hint(ctx, "Drop to import your Spotify history");
        } else if !dropped.is_empty() {
            let list = list.map(|list| list.id.clone());
            self.send(Command::AddFiles {
                paths: dropped,
                list,
            });
        } else if hovering {
            let to = list.map_or("your local files".into(), |l| format!("“{}”", l.name));
            ui::drop_hint(ctx, &format!("Drop to add to {to}"));
        }
    }

    fn update_liked_page(&mut self, tidy: bool) {
        if let Some(Ok(page)) = self.pages.get_mut(&Route::Liked) {
            self.library.liked.update(Rc::make_mut(page), tidy);
        }
    }

    /// Sucht schon beim Tippen, sobald kurz Pause ist.
    fn search_while_typing(&mut self, ctx: &egui::Context) {
        const PAUSE: Duration = Duration::from_millis(350);
        let Some(typed) = self.typed else { return };
        if let Some(left) = PAUSE
            .checked_sub(typed.elapsed())
            .filter(|left| !left.is_zero())
        {
            ctx.request_repaint_after(left);
            return;
        }
        self.typed = None;
        let route = Route::Search(self.query.trim().to_string());
        if self.query.trim().chars().count() < 2 || route == self.route {
            return;
        }
        // Zwischenstände der Suche sollen nicht alle unter "Zurück" landen.
        let before = std::mem::replace(&mut self.route, route);
        if !matches!(before, Route::Search(_)) {
            self.back.push(before);
        }
        self.forward.clear();
        self.load_route();
    }

    // ---------- Eigene Listen und Gesperrtes ----------

    /// Schriften und Titelbilder für die Seitenleiste
    fn prepare_lists(&mut self, ctx: &egui::Context) {
        self.fonts.cover(
            ctx,
            self.library.lists.iter().map(|list| list.name.as_str()),
        );
        let first: Vec<String> = self
            .library
            .lists
            .iter()
            .filter_map(|list| list.tracks.first().cloned())
            .collect();
        self.request(
            first
                .into_iter()
                .filter(|id| !self.tracks.contains_key(id))
                .collect(),
        );
    }

    /// Nach jeder Änderung: speichern und die offene Seite neu aufbauen.
    fn library_changed(&mut self, ctx: &egui::Context) {
        if let Err(message) = self.library.save() {
            self.error = Some((message, Instant::now()));
        }
        self.prepare_lists(ctx);
        let library = &self.library;
        let exists = |route: &Route| match route {
            Route::Own(id) => library.list(id).is_some(),
            Route::Smart(id) => library.smart(id).is_some(),
            _ => true,
        };
        self.back.retain(exists);
        self.forward.retain(exists);
        self.pages
            .retain(|route, _| !matches!(route, Route::Own(_)));
        if !exists(&self.route) {
            return self.load_route();
        }
        if matches!(self.route, Route::Own(_)) {
            let Filter { text, sort, .. } = std::mem::take(&mut self.filter);
            self.load_route();
            if matches!(self.route, Route::Own(_)) {
                self.filter.text = text;
                self.filter.sort = sort;
            }
        }
    }

    fn blocks_changed(&mut self, ctx: &egui::Context, blocked: bool, what: &str) {
        self.send(Command::Block(self.library.blocked.clone()));
        self.library_changed(ctx);
        if self.route == Route::Blocked {
            self.send(Command::Open(Route::Blocked));
        }
        self.notify(if blocked {
            format!("{what} will be skipped from now on.")
        } else {
            format!("{what} is no longer blocked.")
        });
    }

    fn update_changed(&mut self, state: update::State) {
        use update::State;
        // Was bereitliegt, bleibt bereit, auch wenn die nächste Suche nichts findet.
        let is_ready = matches!(self.update, State::Ready(_));
        if is_ready && !matches!(state, State::Ready(_) | State::Downloading(_)) {
            return;
        }
        // Die stille Suche soll keine Antwort auf einen Knopfdruck wegwischen.
        if state == State::Idle && !matches!(self.update, State::Downloading(_)) {
            return;
        }
        if let State::Ready(version) = &state
            && !is_ready
        {
            self.notify(format!("Rustify {version} is ready to install."));
        }
        self.update = state;
    }

    /// Schließt Rustify, spielt das Update ein und öffnet es wieder.
    pub(crate) fn install_update(&mut self) {
        match install::start_update(false) {
            Ok(true) => {}
            Ok(false) => {
                self.update = update::State::Checking;
                self.send(Command::CheckUpdate(true));
            }
            Err(error) => {
                self.update = update::State::Idle;
                self.show_message(format!("Couldn't start the update: {error}"));
            }
        }
    }

    fn notify(&mut self, message: String) {
        self.notice = Some((message, Instant::now()));
    }

    fn add_to_list(&mut self, ctx: &egui::Context, id: &str, tracks: Vec<String>) {
        let added = self.library.add(id, tracks);
        let Some(name) = self.library.list(id).map(|list| list.name.clone()) else {
            return;
        };
        if added == 0 {
            self.notify(format!("Already in “{name}”."));
        } else {
            self.notify(format!("Added to “{name}”."));
            self.library_changed(ctx);
        }
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        match dialog.show(ctx) {
            Answer::Open => return,
            Answer::Cancelled => {
                self.dialog = None;
                return;
            }
            Answer::Confirmed => {}
        }
        match self.dialog.take() {
            Some(Dialog::Create { name, tracks }) => {
                let empty = tracks.is_empty();
                let id = self.library.create(name.trim(), tracks);
                self.library_changed(ctx);
                self.notify(format!("Created “{}”.", name.trim()));
                if empty {
                    self.go(Route::Own(id));
                }
            }
            Some(Dialog::Rename { id, name }) => {
                self.library.rename(&id, name.trim());
                self.library_changed(ctx);
            }
            Some(Dialog::Delete { id, .. }) => {
                self.library.delete(&id);
                self.library_changed(ctx);
            }
            Some(Dialog::Smart { id, name, rule }) => {
                let id = self.library.save_smart(id, name.trim(), rule);
                self.library_changed(ctx);
                let route = Route::Smart(id);
                self.pages.remove(&route);
                self.go(route);
            }
            Some(Dialog::CleanUp { of, name, indexes }) => {
                self.clean_up(ctx, &of, &name, &indexes);
            }
            Some(Dialog::ImportHistory) => {
                let commands = self.commands.clone();
                desktop::pick(desktop::Pick::History, move |paths| {
                    let _ = commands.send(Command::ImportHistory(paths));
                });
            }
            Some(Dialog::ClearHistory) => match history::clear().and_then(|()| taste::clear()) {
                Ok(()) => {
                    self.recent.clear();
                    self.notify("Your listening history is deleted.".into());
                }
                Err(error) => self.show_message(format!("That didn't work: {error}")),
            },
            None => {}
        }
    }

    fn show_share(&mut self, ctx: &egui::Context) {
        let Some(share) = &self.share else { return };
        match share.show(ctx) {
            poster::Choice::Open => {}
            poster::Choice::Closed => self.share = None,
            poster::Choice::Copy => {
                ctx.copy_image(share.image().clone());
                self.notify("Copied. Paste it wherever you like.".into());
            }
            poster::Choice::Save => match poster::save(share.image()) {
                Ok(path) => {
                    self.share = None;
                    self.notify("Saved to your Pictures folder.".into());
                    // Beim Testen soll kein Explorer aufgehen.
                    if !settings::is_test() {
                        desktop::show_in_folder(&path);
                    }
                }
                Err(message) => self.show_message(message),
            },
        }
    }

    /// Entfernt, was im Aufräumer angekreuzt war.
    fn clean_up(&mut self, ctx: &egui::Context, of: &Route, name: &str, indexes: &[usize]) {
        let route = Route::Cleanup(Box::new(of.clone()));
        let Some(Ok(page)) = self.pages.get_mut(&route) else {
            return;
        };
        let page = Rc::make_mut(page);
        let ids: Vec<String> = indexes.iter().map(|i| page.tracks[*i].clone()).collect();
        if let Some(found) = &mut page.cleanup {
            found.retain(|finding| !indexes.contains(&finding.index));
        }
        let count = plural_titles(ids.len());
        page.subtitle = format!("Removed {count}.");
        match of {
            Route::Liked => {
                // Erst aufheben, dann entfernen: So lässt sich alles zurückholen.
                let kept = self.library.lists.iter();
                let kept = kept.clone().find(|list| list.name == dialogs::REMOVED);
                let kept = match kept.map(|list| list.id.clone()) {
                    Some(id) => id,
                    None => self.library.create(dialogs::REMOVED, Vec::new()),
                };
                self.library.add(&kept, ids.clone());
                self.library_changed(ctx);
                for id in ids {
                    self.library.liked.set(&id, false);
                    self.send(Command::Like(id, false));
                }
                self.update_liked_page(true);
            }
            Route::Own(list) => {
                for id in &ids {
                    self.library.remove(list, id);
                }
                self.library_changed(ctx);
            }
            _ => return,
        }
        self.notify(format!("Removed {count} from “{name}”."));
    }

    /// Eine Playlist von Spotify bleibt, wie sie ist. Dafür gibt es eine saubere Kopie.
    fn clean_copy(&mut self, ctx: &egui::Context, name: &str, tracks: Vec<String>) {
        let name = format!("{name} (clean)");
        let id = self.library.create(&name, tracks);
        self.library_changed(ctx);
        self.notify(format!("Created “{name}”."));
        self.go(Route::Own(id));
    }

    fn findings(&mut self) -> Option<&mut Vec<cleanup::Finding>> {
        match self.pages.get_mut(&self.route) {
            Some(Ok(page)) => Rc::make_mut(page).cleanup.as_mut(),
            _ => None,
        }
    }

    pub(crate) fn show_message(&mut self, message: String) {
        self.error = Some((message, Instant::now()));
    }

    /// Fehlende Titel-Infos rund um die sichtbaren Zeilen anfordern.
    fn request_tracks(&mut self, page: &Page, visible: &[usize]) {
        let is_missing =
            |app: &Self, id: &String| !app.tracks.contains_key(id) && !app.requested.contains(id);
        // Zum Suchen und Sortieren werden alle Titel der Liste gebraucht.
        if self.filter.is_active() {
            let ids: Vec<String> = page
                .tracks
                .iter()
                .filter(|id| is_missing(self, id))
                .cloned()
                .collect();
            return self.request(ids);
        }
        let Some(first) = visible.iter().find(|i| is_missing(self, &page.tracks[**i])) else {
            return;
        };
        let start = first / TRACK_BLOCK * TRACK_BLOCK;
        let end = (start + TRACK_BLOCK).min(page.tracks.len());
        let ids: Vec<String> = page.tracks[start..end]
            .iter()
            .filter(|id| is_missing(self, id))
            .cloned()
            .collect();
        self.request(ids);
    }

    fn request(&mut self, mut ids: Vec<String>) {
        ids.retain(|id| self.requested.insert(id.clone()));
        if !ids.is_empty() {
            self.send(Command::NeedTracks(ids));
        }
    }

    /// Songtext und Künstler des laufenden Titels holen, falls sie gebraucht werden.
    fn request_song_info(&mut self) {
        if self.panel == Panel::Closed && !self.full {
            return;
        }
        let Some(track) = self.player.track.clone() else {
            return;
        };
        if track.id != self.lyrics.track {
            self.lyrics = LyricsView::loading(track.id.clone());
            self.send(Command::NeedLyrics(track.id.clone()));
        }
        if local::is_local(&track.id) {
            self.artist = None;
            return;
        }
        if let Some(artist) = track.artists.first()
            && self.artist.as_ref().is_none_or(|(id, _)| *id != artist.id)
        {
            self.artist = Some((artist.id.clone(), None));
            self.send(Command::NeedArtist(artist.clone()));
        }
    }

    /// Fach rechts: laufender Song, Songtext oder Warteschlange.
    fn side_panel(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        // Ohne Musik gäbe es dort nichts zu sehen.
        let empty = self.panel == Panel::Song && self.player.track.is_none();
        if self.panel == Panel::Closed || empty {
            return;
        }
        let position = self.position();
        let mut missing = Vec::new();
        egui::SidePanel::right("fach")
            .default_width(290.0)
            .width_range(240.0..=460.0)
            .show(ctx, |ui| {
                self.panel.tabs(ui);
                let mut view = view(
                    &mut self.covers,
                    &self.tracks,
                    &self.player,
                    &self.library,
                    &mut self.filter,
                    &self.recent,
                    actions,
                );
                let artist = self.artist.as_ref().and_then(|(_, info)| info.as_ref());
                match self.panel {
                    Panel::Song => {
                        let panel = &mut self.panel;
                        missing = view.song_panel(ui, &self.lyrics, artist, position, panel);
                    }
                    Panel::Queue => missing = view.queue_panel(ui),
                    Panel::Lyrics => view.lyrics_panel(ui, &mut self.lyrics, position),
                    Panel::Closed => {}
                }
            });
        self.request(missing);
    }

    /// Kleines Fenster, das über allen anderen bleibt, und zurück.
    fn toggle_mini(&mut self, ctx: &egui::Context) {
        use egui::{ViewportCommand as Window, WindowLevel};
        if let Some(big) = self.mini.take() {
            ctx.send_viewport_cmd(Window::WindowLevel(WindowLevel::Normal));
            ctx.send_viewport_cmd(Window::MinInnerSize(min_size(ctx)));
            ctx.send_viewport_cmd(Window::InnerSize(big.size));
            if let Some(position) = big.position {
                ctx.send_viewport_cmd(Window::OuterPosition(position));
            }
            if big.maximized {
                ctx.send_viewport_cmd(Window::Maximized(true));
            }
        } else {
            let (maximized, outer) = ctx.input(|i| {
                let window = i.viewport();
                (window.maximized == Some(true), window.outer_rect)
            });
            let normal = self.prefs.size.unwrap_or(DEFAULT_SIZE);
            self.mini = Some(BigWindow {
                size: egui::Vec2::from(normal) / ctx.zoom_factor(),
                position: outer.filter(|_| !maximized).map(|rect| rect.min),
                maximized,
            });
            ctx.send_viewport_cmd(Window::Maximized(false));
            ctx.send_viewport_cmd(Window::MinInnerSize(egui::vec2(300.0, MINI_SIZE.y)));
            ctx.send_viewport_cmd(Window::InnerSize(MINI_SIZE));
            ctx.send_viewport_cmd(Window::WindowLevel(WindowLevel::AlwaysOnTop));
        }
    }

    /// Im Vollbild wäre von der neuen Seite nichts zu sehen.
    fn leave_full_and_go(&mut self, ctx: &egui::Context, route: Route) {
        if self.full {
            self.toggle_full(ctx);
        }
        self.go(route);
    }

    fn toggle_full(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand as Window;
        self.full = !self.full;
        // Aus dem maximierten Fenster heraus bliebe die Taskleiste sichtbar.
        if self.full {
            self.was_maximized = ctx.input(|i| i.viewport().maximized == Some(true));
            if self.was_maximized {
                ctx.send_viewport_cmd(Window::Maximized(false));
            }
            ctx.send_viewport_cmd(Window::Fullscreen(true));
        } else {
            ctx.send_viewport_cmd(Window::Fullscreen(false));
            if std::mem::take(&mut self.was_maximized) {
                ctx.send_viewport_cmd(Window::Maximized(true));
            }
        }
    }

    /// Merkt sich laufend die Fenstergröße, damit sie auch beim Herunterfahren bekannt ist.
    fn note_window(&mut self, ctx: &egui::Context) {
        if self.start_hidden && desktop::is_visible() {
            self.start_hidden = false;
            // Das Fenster wurde an egui vorbei geöffnet, das muss es noch erfahren.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        let (maximized, minimized, inner) = ctx.input(|i| {
            let window = i.viewport();
            let is = |state: Option<bool>| state == Some(true);
            (
                is(window.maximized),
                is(window.minimized),
                window.inner_rect,
            )
        });
        if let Some(big) = &self.mini {
            self.prefs.maximized = big.maximized;
        } else if !minimized && !self.full {
            self.prefs.maximized = maximized;
            let size = inner.map(|rect| rect.size() * ctx.zoom_factor());
            if let Some(size) = size.filter(|size| !maximized && size.x > 1.0 && size.y > 1.0) {
                self.prefs.size = Some(size.into());
            }
            // Bei großer Schrift muss das Fenster auch größer bleiben.
            if !maximized && self.min_size_zoom != ctx.zoom_factor() {
                self.min_size_zoom = ctx.zoom_factor();
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_size(ctx)));
            }
        }
        if self.prefs.panel != self.panel.name() {
            self.prefs.panel = self.panel.name().into();
        }
        desktop::keep_prefs(&self.prefs);
    }

    /// Je nach Einstellung beendet das X Rustify oder versteckt nur das Fenster.
    fn close_or_hide(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let _ = self.prefs.save();
        if self.prefs.background && desktop::has_tray() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            desktop::hide_window();
        }
    }

    // ---------- Zeichnen ----------

    fn shortcuts(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if self.choosing_key.is_some() {
            // Die Tasten gehören gerade der Einstellungsseite, solange sie offen ist.
            if self.route == Route::Settings && !self.full && self.mini.is_none() {
                return;
            }
            self.stop_choosing_key();
        }
        // Leertaste = Pause/Weiter (außer beim Tippen)
        if self.player.track.is_some()
            && !ctx.wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::Space))
        {
            actions.push(Action::Do(Command::TogglePause));
        }
        let big = self.mini.is_none();
        if big && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            self.focus_search = true;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::M)) {
            actions.push(Action::ToggleMini);
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::L))
            && let Some(track) = &self.player.track
            && self.library.liked.is_known()
            && !local::is_local(&track.id)
        {
            let on = !self.library.liked.has(&track.id);
            actions.push(Action::Like(track.id.clone(), on));
        }
        let leave = self.full
            && self.details.is_none()
            && !self.equalizer_open
            && ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if big && (leave || ctx.input(|i| i.key_pressed(egui::Key::F11))) {
            actions.push(Action::ToggleFull);
        }
        if big && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Comma)) {
            actions.push(Action::Go(Route::Settings));
        }
        // Strg + Pfeiltasten: voriger oder nächster Titel (außer beim Tippen)
        if !ctx.wants_keyboard_input() {
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::ArrowRight)) {
                actions.push(Action::Do(Command::Next));
            }
            if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::ArrowLeft)) {
                actions.push(Action::Do(Command::Previous));
            }
        }
        // Seitentasten der Maus
        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1)) {
            actions.push(Action::Back);
        }
        if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2)) {
            actions.push(Action::Forward);
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let frame = egui::Frame::side_top_panel(&ctx.style()).inner_margin(0.0);
        let panel = egui::TopBottomPanel::top("kopf")
            .exact_height(52.0)
            .frame(frame);
        panel.show(ctx, |ui| {
            let bar = ui.max_rect();
            let y = bar.center().y;
            let mark = brand::square(egui::pos2(bar.left() + 27.0, y), 25.0);
            brand::mark(ui, mark, ui::accent());
            let name = egui::pos2(mark.right() + 8.0, y - 0.5);
            let name = name.x + brand::wordmark(ui, name, 28.0);

            let mut inner = bar;
            inner.min.x = name + 14.0;
            inner.max.x -= titlebar::BUTTONS + 6.0;
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(layout));
            self.top_tools(&mut content, actions);

            let buttons = titlebar::buttons(ui, bar);
            titlebar::publish(ctx, Some(bar), buttons);
        });
    }

    fn top_tools(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.spacing_mut().item_spacing.x = 4.0;
        if titlebar::tool(ui, Icon::Back, "Back", !self.back.is_empty()).clicked() {
            actions.push(Action::Back);
        }
        if titlebar::tool(ui, Icon::Forward, "Forward", !self.forward.is_empty()).clicked() {
            actions.push(Action::Forward);
        }
        ui.add_space(6.0);
        let not_ready = self.setup.sound.status != Status::Ready;
        let right =
            50.0 + if not_ready { 130.0 } else { 0.0 } + if self.offline { 60.0 } else { 0.0 };
        let width = (ui.available_width() - right).clamp(120.0, 440.0);
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Search for artists, songs or albums")
                .font(egui::FontId::proportional(15.0))
                .margin(egui::Margin {
                    left: 36,
                    right: 14,
                    top: 8,
                    bottom: 8,
                })
                .desired_width(width - 50.0),
        );
        titlebar::control(search.rect);
        let place = search.rect.left_center() + egui::vec2(20.0, 0.0);
        Icon::Search.paint(ui.painter(), place, 16.0, egui::Color32::from_gray(140));
        if std::mem::take(&mut self.focus_search) {
            search.request_focus();
        }
        if search.changed() {
            self.typed = Some(Instant::now());
        }
        if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            let query = self.query.trim();
            if !query.is_empty() {
                actions.push(Action::Go(Route::Search(query.to_string())));
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if titlebar::tool(ui, Icon::Faders, "Settings (Ctrl + ,)", true).clicked() {
                actions.push(Action::Go(Route::Settings));
            }
            if let update::State::Ready(version) = &self.update {
                ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
                let hint = format!("Rustify closes, installs version {version} and opens again");
                let button = ui.button("Update").on_hover_text(hint);
                titlebar::control(button.rect);
                if button.clicked() {
                    self.install_update();
                }
            }
            if self.offline {
                ui.weak("Offline");
            }
            if not_ready {
                ui.spacing_mut().button_padding = egui::vec2(10.0, 6.0);
                let hint = "Music won't play until this is done";
                let image = Icon::Warning.image(ui.ctx(), 15.0, ui::accent());
                let button = egui::Button::image_and_text(image, "Set up sound");
                let button = ui.add(button).on_hover_text(hint);
                titlebar::control(button.rect);
                if button.clicked() {
                    self.setup.open = true;
                }
            }
        });
    }

    fn login_screen(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.2);
            ui.add(
                egui::Image::new(ui::logo(ui.ctx())).fit_to_exact_size(egui::Vec2::splat(112.0)),
            );
            ui.add_space(16.0);
            ui.label(
                egui::RichText::new("Welcome to Rustify")
                    .size(26.0)
                    .strong(),
            );
            ui.add_space(6.0);
            ui.label("A lean music player, written in Rust.");
            ui.add_space(28.0);
            match self.login {
                Login::Waiting => {
                    ui.spinner();
                    ui.label("Log in with your browser …");
                    ui.add_space(12.0);
                    if ui.button("Cancel").clicked() {
                        worker::cancel_login();
                    }
                }
                Login::Needed => {
                    let text = egui::RichText::new("Log in with Spotify").size(18.0);
                    let button = egui::Button::new(text).min_size(egui::vec2(240.0, 46.0));
                    if ui.add(button).clicked() {
                        actions.push(Action::Do(Command::Login));
                    }
                    ui.add_space(12.0);
                    ui.weak("You need Spotify Premium.");
                }
                _ => {
                    ui.spinner();
                    ui.weak("Connecting …");
                    if self.offline {
                        ui.add_space(12.0);
                        if ui.button("Log in again").clicked() {
                            actions.push(Action::Do(Command::Login));
                        }
                    }
                }
            }
            if let Some((message, _)) = &self.error {
                ui.add_space(12.0);
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
        });
    }

    /// Eine neue Seite erscheint nicht hart, sondern blendet kurz ein.
    fn fade_in_page(&mut self, ui: &mut egui::Ui) {
        const FADE: f32 = 0.16;
        let loaded = matches!(self.pages.get(&self.route), Some(Ok(_)));
        let same = matches!(&self.shown, Some((route, was_loaded, _))
            if *route == self.route && *was_loaded == loaded);
        if !same {
            self.shown = Some((self.route.clone(), loaded, Instant::now()));
        }
        let since = self.shown.as_ref().map(|(.., since)| since.elapsed());
        let part = since.unwrap_or_default().as_secs_f32() / FADE;
        if brand::motion() && part < 1.0 {
            ui.set_opacity(0.15 + 0.85 * part);
            ui.ctx().request_repaint();
        }
    }

    fn main_area(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        self.fade_in_page(ui);
        if self.route == Route::Settings {
            return self.settings_page(ui, actions);
        }
        let mut page = self.pages.get(&self.route).cloned();
        if !matches!(self.route, Route::Search(_)) {
            self.last_search = None;
        } else if let Some(Ok(page)) = &page {
            self.last_search = Some(page.clone());
        } else if page.is_none() {
            page = self.last_search.clone().map(Ok);
        }
        match page {
            Some(Ok(page)) => {
                let mut view = view(
                    &mut self.covers,
                    &self.tracks,
                    &self.player,
                    &self.library,
                    &mut self.filter,
                    &self.recent,
                    actions,
                );
                view.page(ui, &page, self.playlists.as_deref());
                let visible = view.visible;
                self.request_tracks(&page, &visible);
            }
            Some(Err(message)) => {
                ui.vertical_centered(|ui| {
                    ui.add_space(120.0);
                    ui.colored_label(ui.visuals().error_fg_color, message);
                    ui.add_space(10.0);
                    if ui.button("Try again").clicked() {
                        actions.push(Action::Go(self.route.clone()));
                    }
                });
            }
            None => {
                ui.vertical_centered(|ui| {
                    ui.add_space(120.0);
                    if self.offline {
                        ui.weak("You're offline. This page opens as soon as you're back.");
                    } else {
                        ui.spinner();
                    }
                });
            }
        }
    }

    fn player_panel(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        egui::TopBottomPanel::bottom("player")
            .exact_height(90.0)
            .show(ctx, |ui| {
                let position = self.position();
                let mut view = view(
                    &mut self.covers,
                    &self.tracks,
                    &self.player,
                    &self.library,
                    &mut self.filter,
                    &self.recent,
                    actions,
                );
                let (drag, volume) = (&mut self.seek_drag, &mut self.volume);
                let before = self.panel;
                if view.player_bar(ui, position, drag, volume, &mut self.panel) {
                    self.volume_changed = Some(Instant::now());
                }
                // Im Vollbild gibt es kein Fach, dafür geht es zurück ins Fenster.
                if self.full && self.panel != before {
                    actions.push(Action::ToggleFull);
                }
            });
    }

    fn full_view(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let position = self.position();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                view(
                    &mut self.covers,
                    &self.tracks,
                    &self.player,
                    &self.library,
                    &mut self.filter,
                    &self.recent,
                    actions,
                )
                .full_view(ui, &mut self.lyrics, position);
            });
    }

    /// Das normale Fenster: Leiste, Seitenleiste, Seite, Fach und Player
    fn window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        self.top_bar(ctx, actions);
        self.player_panel(ctx, actions);

        let has_panel = match self.panel {
            Panel::Closed => false,
            Panel::Song => self.player.track.is_some(),
            _ => true,
        };
        let small = has_panel && ctx.screen_rect().width() < WIDE;
        let panel = if small {
            egui::SidePanel::left("bibliothek-klein")
                .resizable(false)
                .exact_width(56.0)
        } else {
            egui::SidePanel::left("bibliothek")
                .default_width(236.0)
                .width_range(180.0..=380.0)
        };
        panel.show(ctx, |ui| {
            let mut view = view(
                &mut self.covers,
                &self.tracks,
                &self.player,
                &self.library,
                &mut self.filter,
                &self.recent,
                actions,
            );
            let playlists = self.playlists.as_deref();
            if small {
                view.small_sidebar(ui, &self.route, playlists);
            } else {
                view.sidebar(ui, &self.route, playlists);
            }
        });
        self.side_panel(ctx, actions);

        let frame =
            egui::Frame::central_panel(&ctx.style()).inner_margin(egui::Margin::symmetric(18, 0));
        egui::CentralPanel::default()
            .frame(frame)
            .show(ctx, |ui| self.main_area(ui, actions));
    }

    /// Meldungen verschwinden nach ein paar Sekunden wieder.
    fn drop_old_messages(&mut self, ctx: &egui::Context) {
        const VISIBLE: Duration = Duration::from_secs(6);
        let old = |message: &mut (String, Instant)| message.1.elapsed() >= VISIBLE;
        self.error.take_if(old);
        self.notice.take_if(old);
        if let Some((_, since)) = self.error.as_ref().or(self.notice.as_ref()) {
            ctx.request_repaint_after(VISIBLE.saturating_sub(since.elapsed()));
        }
    }

    /// Fehlermeldung oder kurzer Hinweis
    fn show_error(&mut self, ctx: &egui::Context) {
        self.drop_old_messages(ctx);
        // Fehler gehen vor.
        let Some((message, _)) = self.error.as_ref().or(self.notice.as_ref()) else {
            return;
        };
        egui::Area::new("fehler".into())
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -104.0])
            .order(egui::Order::Foreground)
            .default_width(520.0)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    let error = self.error.is_some();
                    let color = if error {
                        ui.visuals().error_fg_color
                    } else {
                        ui::TEXT
                    };
                    ui.colored_label(color, message);
                });
            });
    }

    /// Erst speichern, wenn der Regler kurz in Ruhe gelassen wurde.
    fn save_volume_later(&mut self, ctx: &egui::Context) {
        const DELAY: Duration = Duration::from_millis(600);
        if let Some(changed) = self.volume_changed {
            if changed.elapsed() >= DELAY {
                settings::save_volume(self.volume);
                self.volume_changed = None;
            } else {
                ctx.request_repaint_after(DELAY);
            }
        }
    }

    fn apply(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Go(route) => self.leave_full_and_go(ctx, route),
            Action::Back => self.go_back(),
            Action::Forward => self.go_forward(),
            Action::ToggleMini => {
                if self.full {
                    self.toggle_full(ctx);
                }
                self.toggle_mini(ctx);
            }
            Action::ToggleFull => self.toggle_full(ctx),
            Action::PickFiles { folders, list } => {
                let commands = self.commands.clone();
                let what = if folders {
                    desktop::Pick::MusicFolders
                } else {
                    desktop::Pick::Music
                };
                desktop::pick(what, move |paths| {
                    let _ = commands.send(Command::AddFiles { paths, list });
                });
            }
            Action::ShareRecap => {
                if let Some(Ok(page)) = self.pages.get(&self.route) {
                    let page = Box::new((**page).clone());
                    self.notify("Painting your recap …".into());
                    self.send(Command::Poster(page));
                }
            }
            Action::ImportHistory => self.dialog = Some(Dialog::ImportHistory),
            Action::ShowFile(id) => match local::path(&id) {
                Some(path) if path.exists() => desktop::show_in_folder(&path),
                _ => self.show_message("The file isn't there anymore.".into()),
            },
            Action::RemoveFile(id) => self.files_removed(ctx, local::remove(&id)),
            Action::Follow(artist, on) => {
                self.library.followed.set(&artist.id, on);
                self.pages.remove(&Route::Artists);
                self.notify(if on {
                    format!("You're following {}.", artist.name)
                } else {
                    format!("You're no longer following {}.", artist.name)
                });
                self.send(Command::Follow(artist.id, on));
            }
            Action::Like(id, on) => {
                self.library.liked.set(&id, on);
                self.update_liked_page(false);
                self.notify(if on {
                    "Added to Liked Songs.".into()
                } else {
                    "Removed from Liked Songs.".into()
                });
                self.send(Command::Like(id, on));
            }
            Action::Dismiss(id) => {
                if let Some(Ok(page)) = self.pages.get_mut(&Route::Mix(Mix::Discover)) {
                    let page = Rc::make_mut(page);
                    Arc::make_mut(&mut page.tracks).retain(|other| *other != id);
                }
                self.notify("Got it. You'll see less like this.".into());
                self.send(Command::Dismiss(id));
            }
            Action::Equalizer => self.equalizer_open = true,
            Action::Details(track) => {
                self.send(Command::NeedDetails(track.id.clone()));
                self.details = Some(Details::new(track));
            }
            Action::NewPicks => {
                self.pages.remove(&Route::Mix(Mix::Discover));
                self.send(Command::NewPicks);
            }
            Action::NewList(tracks) => {
                self.dialog = Some(Dialog::Create {
                    name: String::new(),
                    tracks,
                });
            }
            Action::SaveAsList(tracks) => {
                self.dialog = Some(Dialog::Create {
                    name: String::new(),
                    tracks: tracks.to_vec(),
                });
            }
            Action::RenameList(id) => {
                if let Some(list) = self.library.list(&id) {
                    self.dialog = Some(Dialog::Rename {
                        id,
                        name: list.name.clone(),
                    });
                }
            }
            Action::DeleteList(id) => {
                let own = self.library.list(&id).map(|list| list.name.clone());
                let smart = || self.library.smart(&id).map(|list| list.name.clone());
                if let Some(name) = own.or_else(smart) {
                    self.dialog = Some(Dialog::Delete { id, name });
                }
            }
            Action::EditSmart(id) => {
                let list = id.as_ref().and_then(|id| self.library.smart(id));
                let (name, rule) = match list {
                    Some(list) => (list.name.clone(), list.rule),
                    None => (String::new(), smart::Rule::default()),
                };
                self.dialog = Some(Dialog::Smart { id, name, rule });
            }
            Action::Tick(place, on) => {
                if let Some(finding) = self.findings().and_then(|found| found.get_mut(place)) {
                    finding.chosen = on;
                }
            }
            Action::TickAll(on) => {
                let found = self.findings().into_iter().flatten();
                found.for_each(|finding| finding.chosen = on);
            }
            Action::CleanUp => {
                let (Route::Cleanup(of), Some(Ok(page))) =
                    (&self.route, self.pages.get(&self.route))
                else {
                    return;
                };
                let (of, page) = ((**of).clone(), page.clone());
                let found = page.cleanup.iter().flatten();
                let indexes: Vec<usize> = found.filter(|f| f.chosen).map(|f| f.index).collect();
                let name = page.artists.first().map_or("", |list| &list.name);
                if matches!(of, Route::Playlist(_)) {
                    let rest = page.tracks.iter().enumerate();
                    let rest = rest.filter(|(index, _)| !indexes.contains(index));
                    let rest = rest.map(|(_, id)| id.clone()).collect();
                    self.clean_copy(ctx, name, rest);
                } else {
                    let name = name.to_string();
                    self.dialog = Some(Dialog::CleanUp { of, name, indexes });
                }
            }
            Action::AddToList(id, tracks) => self.add_to_list(ctx, &id, tracks),
            Action::RemoveFromList(id, track) => {
                self.library.remove(&id, &track);
                self.library_changed(ctx);
            }
            Action::BlockTrack(id) => {
                self.library.blocked.toggle_track(&id);
                let name = self
                    .tracks
                    .get(&id)
                    .map_or("The song".into(), |t| t.name.clone());
                self.blocks_changed(ctx, self.library.blocked.has_track(&id), &name);
            }
            Action::BlockArtist(artist) => {
                self.library.blocked.toggle_artist(&artist);
                let blocked = self.library.blocked.has_artist(&artist.id);
                self.blocks_changed(ctx, blocked, &artist.name);
            }
            Action::Do(command) => {
                let from = match &command {
                    Command::PlayRoute(route) => Some(route.clone()),
                    Command::Play { .. } if self.route.is_playable() => Some(self.route.clone()),
                    _ => None,
                };
                // Eigene Listen kennt nur das Fenster, darum hier schon die Titel mitgeben.
                let titles = |id: &str| {
                    self.library
                        .list(id)
                        .map(|list| list.tracks.clone())
                        .unwrap_or_default()
                };
                let files = || local::all().iter().map(|t| t.id.clone()).collect();
                let command = match command {
                    Command::PlayRoute(Route::Local) => Command::Play {
                        tracks: files(),
                        start: None,
                    },
                    Command::EnqueueRoute(Route::Local) => Command::Enqueue {
                        tracks: files(),
                        next: false,
                    },
                    Command::PlayRoute(Route::Own(id)) => Command::Play {
                        tracks: titles(&id),
                        start: None,
                    },
                    Command::EnqueueRoute(Route::Own(id)) => Command::Enqueue {
                        tracks: titles(&id),
                        next: false,
                    },
                    Command::PlayRoute(route) => match self.pages.get(&route) {
                        Some(Ok(page)) => Command::Play {
                            tracks: page.queue(),
                            start: None,
                        },
                        _ => Command::PlayRoute(route),
                    },
                    Command::EnqueueRoute(route) => match self.pages.get(&route) {
                        Some(Ok(page)) => Command::Enqueue {
                            tracks: page.queue(),
                            next: false,
                        },
                        _ => Command::EnqueueRoute(route),
                    },
                    command => command,
                };
                // Eigene Dateien gehen auch ohne den Player von Spotify.
                let needs_soloist = match &command {
                    Command::Play { tracks, start } => worker::needs_soloist(tracks, *start),
                    Command::Enqueue { tracks, .. } => worker::needs_soloist(tracks, None),
                    Command::PlayRoute(_) | Command::EnqueueRoute(_) => true,
                    _ => false,
                };
                match command {
                    Command::Login => {
                        self.login = Login::Waiting;
                        self.error = None;
                    }
                    _ if needs_soloist && self.setup.sound.status != Status::Ready => {
                        self.setup.open = true;
                        return;
                    }
                    Command::Logout => {
                        self.recent.clear();
                        self.library.liked = Default::default();
                        self.library.followed = Default::default();
                    }
                    _ => {}
                }
                self.send(command);
                let card = from.and_then(|route| self.card_of(route));
                if let Some(card) = card.filter(|_| self.prefs.history) {
                    self.recent.note(card);
                }
            }
        }
    }

    /// Name und Bild einer Seite, soweit bekannt (für die Schnellwahl)
    fn card_of(&self, route: Route) -> Option<Card> {
        if let Some(Ok(page)) = self.pages.get(&route) {
            let artists: Vec<&str> = page.artists.iter().map(|a| a.name.as_str()).collect();
            let first = page.tracks.first().and_then(|id| self.tracks.get(id));
            let is_own = matches!(route, Route::Own(_));
            return Some(Card {
                title: page.title.clone(),
                subtitle: if artists.is_empty() {
                    page.kind.clone()
                } else {
                    format!("{} · {}", page.kind, artists.join(", "))
                },
                image: page
                    .image
                    .clone()
                    .or_else(|| first.filter(|_| is_own)?.cover.clone()),
                round: matches!(route, Route::Artist(_)),
                route,
            });
        }
        // Sonst wurde auf einer Kachel gestartet, dann steht alles auf der offenen Seite.
        let page = self
            .pages
            .get(&self.route)
            .and_then(|page| page.as_ref().ok());
        let sections = page
            .iter()
            .flat_map(|page| page.before.iter().chain(&page.after));
        let similar = self.artist.iter().filter_map(|(_, info)| info.as_ref());
        sections
            .flat_map(|section| &section.cards)
            .chain(self.playlists.iter().flatten())
            .chain(&self.recent.cards)
            .chain(similar.flat_map(|info| info.similar.iter().chain(&info.newest)))
            .find(|card| card.route == route)
            .cloned()
    }
}

/// Diese Seiten ändern sich mit jedem gehörten Titel und werden immer neu geladen.
fn is_always_new(route: &Route) -> bool {
    matches!(
        route,
        Route::Stats(_) | Route::Blocked | Route::Smart(_) | Route::Cleanup(_)
    )
}

/// Alle eigenen Dateien, wie das Fenster sich Titel merkt
fn own_tracks() -> impl Iterator<Item = (String, Arc<Track>)> {
    let tracks = local::all().into_iter();
    tracks.map(|track| (track.id.clone(), track))
}

/// Kleiner darf das Fenster nicht werden. Auf kleinen Bildschirmen muss es trotzdem passen.
fn min_size(ctx: &egui::Context) -> egui::Vec2 {
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    monitor.map_or(MIN_SIZE, |monitor| MIN_SIZE.min(monitor * 0.9))
}

fn view<'a>(
    covers: &'a mut Covers,
    tracks: &'a HashMap<String, Arc<Track>>,
    player: &'a PlayerState,
    library: &'a Library,
    filter: &'a mut Filter,
    recent: &'a Recent,
    actions: &'a mut Vec<Action>,
) -> View<'a> {
    View {
        covers,
        tracks,
        player,
        library,
        filter,
        recent: &recent.cards,
        visible: Vec::new(),
        actions,
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.cumulative_pass_nr() == 0 {
            self.prepare_start(ctx);
        }
        self.note_window(ctx);
        self.close_or_hide(ctx);
        #[cfg(debug_assertions)]
        self.script.keep_running(ctx);
        self.handle_events(ctx);
        self.covers.next_frame();
        titlebar::new_frame();
        // Bewegt wird nur, solange jemand hinschaut. Sonst soll Rustify nichts kosten.
        let playing = self.player.track.is_some() && !self.player.paused;
        let looking = ctx.input(|i| i.viewport().focused != Some(false));
        brand::set_live(playing && looking);
        // Verkleinert ist das Fenster 0 Punkte breit, da gibt es nichts zu zeichnen.
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if minimized || ctx.screen_rect().width() < 100.0 {
            brand::set_live(false);
            self.save_volume_later(ctx);
            if self.volume_changed.is_some() {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            return;
        }
        let mut actions = Vec::new();

        if !self.is_ready() {
            titlebar::plain(ctx);
            egui::CentralPanel::default().show(ctx, |ui| self.login_screen(ui, &mut actions));
        } else if self.mini.is_some() {
            self.shortcuts(ctx, &mut actions);
            let position = self.position();
            self.drop_old_messages(ctx);
            let message = self.error.as_ref().map(|(message, _)| message.as_str());
            let frame = egui::Frame::central_panel(&ctx.style()).inner_margin(10.0);
            egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                view(
                    &mut self.covers,
                    &self.tracks,
                    &self.player,
                    &self.library,
                    &mut self.filter,
                    &self.recent,
                    &mut actions,
                )
                .mini_player(ui, position, message);
            });
            titlebar::publish(ctx, Some(ctx.screen_rect()), Vec::new());
        } else {
            self.shortcuts(ctx, &mut actions);
            self.request_song_info();
            if self.full {
                self.player_panel(ctx, &mut actions);
                self.full_view(ctx, &mut actions);
                titlebar::publish(ctx, None, Vec::new());
            } else {
                self.window(ctx, &mut actions);
            }
            if let Some(request) = self.setup.show(ctx) {
                self.send(Command::Sound(request));
            }
            self.show_dialog(ctx);
            self.show_share(ctx);
            if let Some(details) = &self.details
                && !details.show(ctx, &mut self.covers, &mut actions)
            {
                self.details = None;
            }
            if self.equalizer_open {
                self.equalizer_window(ctx);
            }
            self.search_while_typing(ctx);
            self.drop_files(ctx);
            self.show_error(ctx);
            self.save_volume_later(ctx);
        }
        if playing {
            // 25 Bilder pro Sekunde reichen, damit das Logo flüssig wirkt.
            let pause = if brand::is_live() { 40 } else { 500 };
            ctx.request_repaint_after(Duration::from_millis(pause));
        }

        for action in actions {
            self.apply(ctx, action);
        }
    }

    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.script.run(ctx, input);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        desktop::save_before_exit(&self.commands);
    }
}
