//! Die Daten, die zwischen Hintergrund und Fenster ausgetauscht werden.

use std::{collections::HashMap, sync::Arc, time::Instant};

use serde::{Deserialize, Serialize};

use crate::cleanup::Finding;

/// Welche Seite im Hauptbereich gezeigt wird.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Route {
    Home,
    Search(String),
    Liked,
    /// Künstler, denen man folgt
    Artists,
    /// Neue Alben und Singles der eigenen Künstler
    News,
    /// Rückblick: was auf diesem PC gehört wurde
    Stats(Period),
    Mix(Mix),
    /// Eigene Liste, die es nur in Rustify gibt
    Own(String),
    /// Liste, die sich nach einer Regel selbst füllt
    Smart(String),
    /// Doppeltes und ständig Übersprungenes in dieser Playlist
    Cleanup(Box<Route>),
    /// Eigene Musikdateien von diesem PC
    Local,
    /// Gesperrte Titel und Künstler
    Blocked,
    Settings,
    Artist(String),
    Album(String),
    Playlist(String),
}

impl Route {
    pub fn is_playable(&self) -> bool {
        !matches!(
            self,
            Route::Home
                | Route::Search(_)
                | Route::Stats(_)
                | Route::News
                | Route::Artists
                | Route::Blocked
                | Route::Cleanup(_)
                | Route::Settings
        )
    }
}

/// Zeitraum im Rückblick
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Period {
    Week,
    Month,
    Year,
    All,
}

impl Period {
    pub const ALL: [(Self, &str); 4] = [
        (Self::Week, "7 days"),
        (Self::Month, "4 weeks"),
        (Self::Year, "12 months"),
        (Self::All, "All time"),
    ];

    pub fn seconds(self) -> Option<u64> {
        const DAY: u64 = 24 * 60 * 60;
        match self {
            Self::Week => Some(7 * DAY),
            Self::Month => Some(28 * DAY),
            Self::Year => Some(365 * DAY),
            Self::All => None,
        }
    }
}

/// Von Rustify zusammengestellte Listen, jeden Tag neu gemischt
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mix {
    Discover,
    Gems,
    Forgotten,
    /// Was gerade am häufigsten lief
    Repeat,
    /// Was vor etwa einem Monat lief
    Past,
    /// Was zu dieser Tageszeit gehört wird
    Daytime(Daytime),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Daytime {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl Daytime {
    pub fn at(hour: u8) -> Self {
        match hour {
            5..=11 => Self::Morning,
            12..=17 => Self::Afternoon,
            18..=22 => Self::Evening,
            _ => Self::Night,
        }
    }

    pub fn greeting(self) -> &'static str {
        match self {
            Self::Morning => "Good morning",
            Self::Afternoon => "Good afternoon",
            Self::Evening => "Good evening",
            Self::Night => "Still up?",
        }
    }
}

impl Mix {
    /// Eigene Nummer für Zufall und Bild
    pub fn number(self) -> u64 {
        match self {
            Self::Discover => 0,
            Self::Gems => 1,
            Self::Forgotten => 2,
            Self::Repeat => 3,
            Self::Past => 4,
            Self::Daytime(time) => 5 + time as u64,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Repeat => "On repeat",
            Self::Past => "A month ago",
            Self::Daytime(Daytime::Morning) => "Your mornings",
            Self::Daytime(Daytime::Afternoon) => "Your afternoons",
            Self::Daytime(Daytime::Evening) => "Your evenings",
            Self::Daytime(Daytime::Night) => "Late night",
            Self::Discover => "Discover",
            Self::Gems => "From your artists",
            Self::Forgotten => "Rediscover",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Repeat => "What you played most lately",
            Self::Past => "What you had on back then",
            Self::Daytime(_) => "What you play around this time",
            Self::Discover => "Like your songs, but new to you",
            Self::Gems => "Popular songs you haven't saved yet",
            Self::Forgotten => "Older Liked Songs you haven't played in a while",
        }
    }
}

/// Wann gehört wurde, in Millisekunden
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Habits {
    pub hours: [u64; 24],
    /// Ab Montag
    pub weekdays: [u64; 7],
    /// So viele Tage hintereinander wurde zuletzt etwas gehört
    pub streak: usize,
    /// Die längste Serie überhaupt
    #[serde(default)]
    pub longest: usize,
}

/// Alles, was der Rückblick außer den Listen zeigt
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Recap {
    pub facts: Vec<Fact>,
    pub activity: Vec<Span>,
    pub habits: Habits,
}

/// Eine Zahl im Rückblick
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub label: String,
    pub value: String,
    pub note: String,
}

/// Wie viel an einem Tag, in einem Monat oder in einem Jahr gehört wurde
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Span {
    /// Steht unter dem Balken
    pub short: String,
    pub name: String,
    pub ms: u64,
}

/// Künstler oder Album: Nummer und Name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Named {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub name: String,
    pub artists: Vec<Named>,
    pub album: Named,
    pub duration_ms: u32,
    pub cover_small: Option<String>,
    pub cover: Option<String>,
    /// Für die große Ansicht
    #[serde(default)]
    pub cover_large: Option<String>,
}

impl Track {
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        [self.name.as_str(), self.album.name.as_str()]
            .into_iter()
            .chain(self.artists.iter().map(|artist| artist.name.as_str()))
    }
}

/// Was das Fenster "Song details" zeigt
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SongDetails {
    pub id: String,
    /// "Album", "Single" oder "EP"
    pub kind: &'static str,
    /// Der wievielte Titel darauf und wie viele es sind
    pub number: usize,
    pub total: usize,
    pub released: String,
    pub label: String,
    pub copyright: String,
    /// Auf ganz Spotify, falls bekannt
    pub streams: Option<u64>,
    /// 0 bis 100
    pub popularity: u32,
    pub explicit: bool,
    /// Wie oft in Rustify gehört
    pub plays: usize,
    pub last_played: String,
}

/// Kachel mit Bild, z. B. ein Album.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub route: Route,
    pub title: String,
    pub subtitle: String,
    pub image: Option<String>,
    pub round: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub cards: Vec<Card>,
    pub max_rows: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Page {
    pub route: Route,
    /// Kleine Zeile über dem Titel, z. B. "Album"
    pub kind: String,
    pub title: String,
    pub artists: Vec<Named>,
    pub subtitle: String,
    pub image: Option<String>,
    #[serde(default)]
    pub recap: Option<Recap>,
    /// Vorschläge zum Aufräumen
    #[serde(default)]
    pub cleanup: Option<Vec<Finding>>,
    /// Abschnitte über der Titelliste
    pub before: Vec<Section>,
    pub tracks_title: String,
    pub tracks: Arc<Vec<String>>,
    /// Text neben einem Titel statt des Albums: bei Vorschlägen die eigenen Künstler, zu denen
    /// er passt, bei Künstlern und Alben die Streams, im Rückblick wie oft er lief
    #[serde(default)]
    pub notes: HashMap<String, String>,
    /// Wird nach `tracks` weitergespielt, aber nicht angezeigt
    pub more_tracks: Vec<String>,
    /// Abschnitte unter der Titelliste
    pub after: Vec<Section>,
    /// Text über den Künstler ganz unten
    #[serde(default)]
    pub about: String,
}

impl Page {
    pub fn new(route: Route, kind: &str, title: impl Into<String>) -> Self {
        Self {
            route,
            kind: kind.into(),
            title: title.into(),
            artists: Vec::new(),
            subtitle: String::new(),
            image: None,
            recap: None,
            cleanup: None,
            before: Vec::new(),
            tracks_title: String::new(),
            tracks: Arc::default(),
            notes: HashMap::new(),
            more_tracks: Vec::new(),
            after: Vec::new(),
            about: String::new(),
        }
    }

    /// Alle Namen auf der Seite (um passende Schriften zu laden)
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let cards = self
            .before
            .iter()
            .chain(&self.after)
            .flat_map(|section| &section.cards);
        std::iter::once(self.title.as_str())
            .chain(self.artists.iter().map(|artist| artist.name.as_str()))
            .chain(cards.flat_map(|card| [card.title.as_str(), card.subtitle.as_str()]))
            .chain(self.notes.values().map(String::as_str))
            .chain(std::iter::once(self.about.as_str()))
    }

    pub fn queue(&self) -> Vec<String> {
        self.tracks
            .iter()
            .chain(&self.more_tracks)
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    All,
    One,
}

/// Wann die Musik von selbst anhält.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sleep {
    #[default]
    Off,
    At(Instant),
    AfterTrack,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lyrics {
    /// Zeitpunkt in Millisekunden und Text der Zeile
    pub lines: Vec<(u32, String)>,
    /// Passen die Zeitpunkte zur Musik?
    pub synced: bool,
}

/// Was das Fach rechts über einen Künstler zeigt
#[derive(Clone, Debug, Default)]
pub struct ArtistInfo {
    pub artist: Named,
    pub image: Option<String>,
    pub about: String,
    pub similar: Vec<Card>,
    pub newest: Option<Card>,
}

#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub track: Option<Arc<Track>>,
    pub paused: bool,
    pub position_ms: u32,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Die nächsten Titel
    pub upcoming: Vec<String>,
    /// So viele davon hat der Nutzer selbst eingereiht
    pub queued: usize,
    pub sleep: Sleep,
}

pub fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

pub fn plural_titles(count: usize) -> String {
    plural(count, "song")
}
