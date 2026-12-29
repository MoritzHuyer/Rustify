//! Eigene Musikdateien von diesem PC. Rustify merkt sich nur, wo sie liegen und wie sie heißen.
//! Die Dateien selbst werden nie verändert, verschoben oder gelöscht.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use lofty::{
    file::{AudioFile, TaggedFileExt},
    picture::PictureType,
    tag::{ItemKey, Tag},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    local_player,
    model::{Lyrics, Named, Track},
    settings,
};

/// So fangen die Nummern eigener Dateien an. Bei Spotify kommt kein Bindestrich vor.
const PREFIX: &str = "local-";
/// Was Rustify abspielen kann
pub const ENDINGS: [&str; 10] = [
    "mp3", "m4a", "flac", "wav", "ogg", "oga", "aac", "aif", "aiff", "m4b",
];
pub const UNKNOWN_ARTIST: &str = "Unknown artist";
/// Größer muss ein Cover nicht sein.
const COVER_SIZE: u32 = 640;
/// Tiefer verschachtelte Ordner werden nicht durchsucht.
const DEPTH: usize = 16;

pub fn is_local(id: &str) -> bool {
    id.starts_with(PREFIX)
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    /// Daran ist zu erkennen, ob die Datei seitdem geändert wurde.
    changed: u64,
    size: u64,
    track: Arc<Track>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Files {
    /// Werden bei jedem Start nach neuen Dateien durchsucht
    folders: Vec<PathBuf>,
    /// Aus der Liste genommen, obwohl sie in einem der Ordner liegen
    hidden: HashSet<String>,
    /// Das Neueste zuerst
    entries: Vec<Entry>,
    /// Platz in `entries` für jede Nummer
    #[serde(skip)]
    places: HashMap<String, usize>,
}

static FILES: Mutex<Option<Files>> = Mutex::new(None);
/// Immer nur eine Suche auf einmal
static SEARCHING: Mutex<()> = Mutex::new(());

fn index_file() -> PathBuf {
    settings::data_dir().join("eigene-dateien.json")
}

fn cover_dir() -> PathBuf {
    settings::data_dir().join("eigene-cover")
}

impl Files {
    fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        let mut files: Self = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            // Nichts überschreiben, was vielleicht noch zu retten ist.
            let _ = fs::rename(path, path.with_extension("kaputt.json"));
            Self::default()
        });
        files.sort_places();
        files
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        settings::replace_file(path, &text)
            .map_err(|e| format!("Couldn't save your local files: {e}"))
    }

    fn sort_places(&mut self) {
        let ids = self.entries.iter().map(|entry| entry.track.id.clone());
        self.places = ids.enumerate().map(|(place, id)| (id, place)).collect();
    }

    fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.get(*self.places.get(id)?)
    }

    /// Neues kommt nach vorn, Bekanntes wird an seinem Platz erneuert.
    fn put(&mut self, entries: Vec<Entry>) {
        let mut new = Vec::new();
        for entry in entries {
            match self.places.get(&entry.track.id) {
                Some(place) => self.entries[*place] = entry,
                None => new.push(entry),
            }
        }
        if !new.is_empty() {
            self.entries.splice(..0, new);
            self.sort_places();
        }
    }
}

fn files() -> MutexGuard<'static, Option<Files>> {
    let mut files = FILES.lock().unwrap();
    files.get_or_insert_with(|| Files::load(&index_file()));
    files
}

fn with<T>(act: impl FnOnce(&mut Files) -> T) -> T {
    act(files().as_mut().expect("gerade geladen"))
}

pub fn track(id: &str) -> Option<Arc<Track>> {
    if !is_local(id) {
        return None;
    }
    with(|files| files.get(id).map(|entry| entry.track.clone()))
}

pub fn path(id: &str) -> Option<PathBuf> {
    with(|files| files.get(id).map(|entry| entry.path.clone()))
}

/// Alle eigenen Titel, die neuesten zuerst
pub fn all() -> Vec<Arc<Track>> {
    with(|files| files.entries.iter().map(|e| e.track.clone()).collect())
}

/// Die Ordner, die Rustify im Blick behält, und wie viele Titel daraus kommen
pub fn folders() -> Vec<(PathBuf, usize)> {
    with(|files| {
        let count = |folder: &PathBuf| {
            let inside = |entry: &&Entry| entry.path.starts_with(folder);
            files.entries.iter().filter(inside).count()
        };
        let folders = files.folders.iter();
        folders.map(|f| (f.clone(), count(f))).collect()
    })
}

#[derive(Debug, Default, PartialEq)]
pub struct Added {
    /// Alles, was gemeint war, auch wenn es schon bekannt war
    pub ids: Vec<String>,
    /// So viele davon sind wirklich neu
    pub new: usize,
    /// Ließen sich nicht lesen
    pub broken: usize,
}

/// Nimmt Dateien und ganze Ordner auf. Das kann bei großen Sammlungen eine Weile dauern.
pub fn add(paths: Vec<PathBuf>) -> Result<Added, String> {
    let _turn = SEARCHING.lock().unwrap();
    let (folders, single): (Vec<_>, Vec<_>) = paths.into_iter().partition(|path| path.is_dir());
    let mut found = Vec::new();
    for folder in &folders {
        search(folder, DEPTH, &mut found);
    }
    let broken = single.iter().filter(|path| !is_music(path)).count();
    found.extend(single.into_iter().filter(|path| is_music(path)));
    let mut seen = HashSet::new();
    found.retain(|path| seen.insert(id_of(path)));

    let known: HashSet<String> = with(|files| files.places.keys().cloned().collect());
    let (entries, unreadable) = read_all(&found);
    let ids: Vec<String> = found
        .iter()
        .map(|path| id_of(path))
        .filter(|id| known.contains(id) || entries.iter().any(|entry| entry.track.id == *id))
        .collect();
    let new = ids.iter().filter(|id| !known.contains(*id)).count();
    with(|files| {
        for folder in folders {
            // Liegt er in einem anderen, wird er dort schon gefunden.
            if !files.folders.iter().any(|other| folder.starts_with(other)) {
                files.folders.retain(|other| !other.starts_with(&folder));
                files.folders.push(folder);
            }
        }
        files.hidden.retain(|id| !ids.contains(id));
        files.put(entries);
        files.save(&index_file())
    })?;
    Ok(Added {
        ids,
        new,
        broken: broken + unreadable,
    })
}

/// Sieht in den Ordnern nach, was neu, geändert oder verschwunden ist. Liefert, ob sich
/// etwas getan hat. Läuft schon eine Suche, passiert nichts.
pub fn refresh() -> bool {
    let Ok(_turn) = SEARCHING.try_lock() else {
        return false;
    };
    let (folders, hidden) = with(|files| (files.folders.clone(), files.hidden.clone()));
    // Ein Laufwerk, das gerade nicht da ist, soll nichts aus der Liste werfen.
    let folders: Vec<PathBuf> = folders.into_iter().filter(|f| f.is_dir()).collect();
    let mut found = Vec::new();
    for folder in &folders {
        search(folder, DEPTH, &mut found);
    }
    found.retain(|path| !hidden.contains(&id_of(path)));
    let (entries, _) = read_all(&found);
    let there: HashSet<String> = found.iter().map(|path| id_of(path)).collect();
    with(|files| {
        let before = files.entries.len();
        let gone = |entry: &Entry| {
            folders.iter().any(|folder| entry.path.starts_with(folder))
                && !there.contains(&entry.track.id)
                && !entry.path.exists()
        };
        files.entries.retain(|entry| !gone(entry));
        let changed = files.entries.len() != before || !entries.is_empty();
        if changed {
            files.sort_places();
            files.put(entries);
            if let Err(message) = files.save(&index_file()) {
                log::warn!("{message}");
            }
        }
        tidy_covers(files);
        changed
    })
}

/// Nimmt einen Titel aus der Liste. Die Datei bleibt, wo sie ist.
pub fn remove(id: &str) -> Result<(), String> {
    with(|files| {
        files.entries.retain(|entry| entry.track.id != id);
        files.hidden.insert(id.into());
        files.sort_places();
        files.save(&index_file())
    })
}

/// Vergisst einen Ordner samt allem, was daraus kam.
pub fn remove_folder(folder: &Path) -> Result<(), String> {
    with(|files| {
        files.folders.retain(|other| other != folder);
        files
            .entries
            .retain(|entry| !entry.path.starts_with(folder));
        files.sort_places();
        files.save(&index_file())
    })
}

/// Löscht gespeicherte Cover, zu denen es keinen Titel mehr gibt.
fn tidy_covers(files: &Files) {
    let used: HashSet<&str> = files
        .entries
        .iter()
        .filter_map(|entry| entry.track.cover.as_deref())
        .collect();
    for file in fs::read_dir(cover_dir()).into_iter().flatten().flatten() {
        if !used.contains(cover_url(&file.path()).as_str()) {
            let _ = fs::remove_file(file.path());
        }
    }
}

// ---------- Suchen ----------

/// Dieselbe Datei hat immer dieselbe Nummer. Windows unterscheidet groß und klein nicht.
fn id_of(path: &Path) -> String {
    let sum = Sha256::digest(path.to_string_lossy().to_lowercase().as_bytes());
    let sum: String = sum[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("{PREFIX}{sum}")
}

pub fn is_music(path: &Path) -> bool {
    let ending = path.extension().map(|end| end.to_ascii_lowercase());
    ending.is_some_and(|end| ENDINGS.iter().any(|known| end == *known)) && path.is_file()
}

/// Alle Musikdateien in einem Ordner, wie im Explorer sortiert
fn search(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(content) = fs::read_dir(folder) else {
        return;
    };
    let (mut folders, mut music) = (Vec::new(), Vec::new());
    for item in content.flatten() {
        let path = item.path();
        // Verknüpfte Ordner könnten im Kreis führen.
        match item.file_type() {
            Ok(kind) if kind.is_dir() => folders.push(path),
            Ok(kind) if kind.is_file() && is_music(&path) => music.push(path),
            _ => {}
        }
    }
    let name = |path: &PathBuf| natural(&path.file_name().unwrap_or_default().to_string_lossy());
    music.sort_by_cached_key(name);
    found.extend(music);
    if depth > 0 {
        folders.sort_by_cached_key(name);
        for folder in folders {
            search(&folder, depth - 1, found);
        }
    }
}

/// Zum Sortieren: "Song 2" kommt vor "Song 10".
fn natural(name: &str) -> Vec<(u64, String)> {
    let mut parts: Vec<(u64, String)> = Vec::new();
    let mut digits = false;
    for letter in name.to_lowercase().chars() {
        if parts.is_empty() || letter.is_ascii_digit() != digits {
            digits = letter.is_ascii_digit();
            // Zahlen kommen vor Buchstaben.
            let start = if digits { 0 } else { u64::MAX };
            parts.push((start, String::new()));
        }
        if let Some((number, text)) = parts.last_mut() {
            match letter.to_digit(10).filter(|_| digits) {
                Some(digit) => *number = number.saturating_mul(10).saturating_add(digit.into()),
                None => text.push(letter),
            }
        }
    }
    parts
}

// ---------- Lesen ----------

/// Liest alles, was noch nicht (oder nicht so) bekannt ist. Dazu, wie viele nicht gingen.
fn read_all(paths: &[PathBuf]) -> (Vec<Entry>, usize) {
    let unknown: Vec<(&PathBuf, u64, u64)> = paths
        .iter()
        .filter_map(|path| {
            let info = fs::metadata(path).ok()?;
            let changed = info.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            let (changed, size) = (changed.as_secs(), info.len());
            let known = with(|files| {
                files
                    .get(&id_of(path))
                    .is_some_and(|entry| (entry.changed, entry.size) == (changed, size))
            });
            (!known).then_some((path, changed, size))
        })
        .collect();
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<(usize, Entry)>> = Mutex::new(Vec::new());
    // Zu viert geht es schneller, und der PC bleibt trotzdem flott.
    std::thread::scope(|threads| {
        for _ in 0..unknown.len().min(4) {
            threads.spawn(|| {
                loop {
                    let place = next.fetch_add(1, Ordering::Relaxed);
                    let Some((path, changed, size)) = unknown.get(place).copied() else {
                        break;
                    };
                    // Eine kaputte Datei darf höchstens sich selbst fehlen lassen.
                    let track = std::panic::catch_unwind(|| read(path)).ok().flatten();
                    if let Some(track) = track {
                        let entry = Entry {
                            path: path.clone(),
                            changed,
                            size,
                            track: Arc::new(track),
                        };
                        done.lock().unwrap().push((place, entry));
                    }
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(place, _)| *place);
    let broken = unknown.len() - done.len();
    (done.into_iter().map(|(_, entry)| entry).collect(), broken)
}

/// `None`: Rustify kann die Datei nicht abspielen.
fn read(path: &Path) -> Option<Track> {
    let file = lofty::read_from_path(path).ok();
    let tag = file.as_ref().and_then(best_tag);
    let length = file.as_ref().map(|file| file.properties().duration());
    // Ob sie sich abspielen lässt, zeigt nur ein Versuch.
    let source = local_player::Source::open(path).ok()?;
    let length = length
        .filter(|length| !length.is_zero())
        .unwrap_or(Duration::from_millis(source.duration_ms().into()));

    let text = |key: ItemKey| -> Option<String> {
        let text = tag?.get_string(key)?.trim().trim_matches('\0');
        (!text.is_empty()).then(|| text.to_string())
    };
    let name = path.file_stem()?.to_string_lossy().trim().to_string();
    let (name_artist, name_title) = split_name(&name);
    let mut artists: Vec<String> = tag
        .map(|tag| {
            let names = tag.get_strings(ItemKey::TrackArtist);
            names.map(|name| name.trim().to_string()).collect()
        })
        .unwrap_or_default();
    artists.retain(|name| !name.is_empty());
    if artists.is_empty() {
        artists.extend(text(ItemKey::AlbumArtist));
    }
    let title = text(ItemKey::TrackTitle);
    if artists.is_empty() {
        // Der Dateiname hilft nur, wenn auch der Titel daraus kommt.
        let guess = name_artist.filter(|_| title.is_none());
        artists.push(guess.unwrap_or(UNKNOWN_ARTIST).into());
    }
    let cover = tag
        .and_then(embedded_cover)
        .or_else(|| folder_cover(path))
        .and_then(|bytes| save_cover(&bytes));
    Some(Track {
        id: id_of(path),
        name: title.unwrap_or_else(|| name_title.into()),
        artists: artists
            .into_iter()
            .map(|name| Named {
                id: String::new(),
                name,
            })
            .collect(),
        album: Named {
            id: String::new(),
            name: text(ItemKey::AlbumTitle).unwrap_or_default(),
        },
        duration_ms: length.as_millis().min(u32::MAX.into()) as u32,
        cover_small: cover.clone(),
        cover: cover.clone(),
        cover_large: cover,
    })
}

fn best_tag(file: &lofty::file::TaggedFile) -> Option<&Tag> {
    file.primary_tag().or_else(|| file.first_tag())
}

/// "Künstler - Titel" ist bei Dateien ohne weitere Infos üblich.
fn split_name(name: &str) -> (Option<&str>, &str) {
    match name.split_once(" - ") {
        Some((artist, title)) if !artist.trim().is_empty() && !title.trim().is_empty() => {
            (Some(artist.trim()), title.trim())
        }
        _ => (None, name),
    }
}

fn embedded_cover(tag: &Tag) -> Option<Vec<u8>> {
    let pictures = tag.pictures();
    let front = |picture: &&lofty::picture::Picture| picture.pic_type() == PictureType::CoverFront;
    let picture = pictures.iter().find(front).or_else(|| pictures.first())?;
    Some(picture.data().to_vec())
}

/// Viele Alben haben ihr Bild daneben liegen.
fn folder_cover(path: &Path) -> Option<Vec<u8>> {
    ["cover", "folder", "front", "album"]
        .iter()
        .flat_map(|name| ["jpg", "jpeg", "png", "webp"].map(|end| format!("{name}.{end}")))
        .find_map(|name| fs::read(path.with_file_name(name)).ok())
}

fn cover_url(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// Der Weg zur Datei, wenn es eins der eigenen Cover ist
pub fn cover_path(url: &str) -> Option<&Path> {
    let path = Path::new(url.strip_prefix("file://")?);
    path.starts_with(cover_dir()).then_some(path)
}

/// Legt das Bild klein genug ab. Titel vom selben Album teilen es sich.
fn save_cover(bytes: &[u8]) -> Option<String> {
    let sum = Sha256::digest(bytes);
    let sum: String = sum[..12].iter().map(|b| format!("{b:02x}")).collect();
    let path = cover_dir().join(format!("{sum}.jpg"));
    if !path.exists() {
        let image = image::load_from_memory(bytes).ok()?;
        let image = if image.width().max(image.height()) > COVER_SIZE {
            image.thumbnail(COVER_SIZE, COVER_SIZE)
        } else {
            image
        };
        let mut small = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut small, 90)
            .encode_image(&image.to_rgb8())
            .ok()?;
        // Mehrere Threads könnten dasselbe Bild gerade ablegen, darum je ein eigener Name.
        let new = path.with_extension(format!("{:016x}", fastrand::u64(..)));
        fs::create_dir_all(cover_dir()).ok()?;
        fs::write(&new, &small).ok()?;
        if fs::rename(&new, &path).is_err() {
            let _ = fs::remove_file(&new);
        }
    }
    Some(cover_url(&path))
}

// ---------- Songtext ----------

/// Aus einer .lrc-Datei daneben oder aus der Musikdatei selbst
pub fn lyrics(id: &str) -> Option<Lyrics> {
    let path = path(id)?;
    if let Ok(bytes) = fs::read(path.with_extension("lrc")) {
        let text = String::from_utf8_lossy(&bytes);
        if let Some(lyrics) = parse_lyrics(&text) {
            return Some(lyrics);
        }
    }
    let file = lofty::read_from_path(path).ok()?;
    let tag = best_tag(&file)?;
    let text = tag
        .get_string(ItemKey::Lyrics)
        .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))?;
    parse_lyrics(text)
}

/// Zeilen wie "[01:23.45] Text". Ohne Zeiten ist es einfach nur Text.
fn parse_lyrics(text: &str) -> Option<Lyrics> {
    let (mut timed, mut plain) = (Vec::new(), Vec::new());
    for line in text.trim_start_matches('\u{feff}').lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        let mut is_info = false;
        while let Some((inside, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            match parse_time(inside) {
                Some(ms) => times.push(ms),
                // Angaben wie "[ar:Künstler]", aber nicht "[Chorus]"
                None if inside.contains(':') => is_info = true,
                None => break,
            }
            rest = after.trim();
        }
        if !is_info {
            plain.push((0, rest.to_string()));
        }
        timed.extend(times.into_iter().map(|ms| (ms, rest.to_string())));
    }
    let synced = !timed.is_empty();
    let mut lines = if synced { timed } else { plain };
    lines.sort_by_key(|(ms, _)| *ms);
    let has_words = lines.iter().any(|(_, words)| !words.is_empty());
    has_words.then_some(Lyrics { lines, synced })
}

fn parse_time(text: &str) -> Option<u32> {
    let (minutes, seconds) = text.split_once(':')?;
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: f32 = seconds.replace(':', ".").parse().ok()?;
    (minutes < 1000 && (0.0..60.0).contains(&seconds))
        .then(|| minutes * 60_000 + (seconds * 1000.0).round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_like_the_explorer() {
        let mut names = ["Song 10", "song 2", "Song 1", "Intro", "02 b", "1 a"];
        names.sort_by_cached_key(|name| natural(name));
        assert_eq!(
            names,
            ["1 a", "02 b", "Intro", "Song 1", "song 2", "Song 10"]
        );
    }

    #[test]
    fn numbers_stay_the_same() {
        let id = id_of(Path::new(r"C:\Musik\Lied.mp3"));
        assert_eq!(id, id_of(Path::new(r"c:\musik\LIED.MP3")));
        assert!(is_local(&id) && id.len() == PREFIX.len() + 16);
        assert!(!is_local("2JRo0gjbX4GrCqBYdRohoo"));
    }

    #[test]
    fn guesses_from_the_file_name() {
        assert_eq!(split_name("Mk.gee - Alesis"), (Some("Mk.gee"), "Alesis"));
        assert_eq!(split_name("Alesis"), (None, "Alesis"));
        assert_eq!(split_name(" - Alesis"), (None, " - Alesis"));
    }

    #[test]
    fn reads_timed_and_plain_lyrics() {
        let text = "\u{feff}[ar:Someone]\n[00:10.50]Second\n[00:01.20][01:00.00] First\n[00:12]\n";
        let lyrics = parse_lyrics(text).unwrap();
        assert!(lyrics.synced);
        let lines: Vec<_> = lyrics.lines.iter().map(|(ms, t)| (*ms, &**t)).collect();
        assert_eq!(
            lines,
            [
                (1200, "First"),
                (10_500, "Second"),
                (12_000, ""),
                (60_000, "First")
            ]
        );
        let plain = parse_lyrics("[Chorus]\nLa la").unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.lines[0].1, "[Chorus]");
        assert_eq!(parse_lyrics("\n \n"), None);
    }

    #[test]
    fn new_files_come_first_and_known_ones_stay() {
        let entry = |name: &str, size| Entry {
            path: name.into(),
            changed: 1,
            size,
            track: Arc::new(Track {
                id: name.into(),
                name: name.into(),
                artists: Vec::new(),
                album: Named::default(),
                duration_ms: 0,
                cover_small: None,
                cover: None,
                cover_large: None,
            }),
        };
        let mut files = Files::default();
        files.put(vec![entry("a", 1), entry("b", 1)]);
        files.put(vec![entry("b", 2), entry("c", 1)]);
        let order: Vec<_> = files.entries.iter().map(|e| &*e.track.id).collect();
        assert_eq!(order, ["c", "a", "b"]);
        assert_eq!(files.get("b").unwrap().size, 2);

        let path =
            std::env::temp_dir().join(format!("rustify-dateien-{}.json", std::process::id()));
        files.save(&path).unwrap();
        let loaded = Files::load(&path);
        assert_eq!(loaded.entries.len(), 3);
        assert_eq!(loaded.get("a").unwrap().size, 1);
        let _ = fs::remove_file(path);
    }
}
