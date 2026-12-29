//! Holt den alten Verlauf aus der Datei, die Spotify auf Anfrage schickt ("Extended streaming
//! history"). Übernommen werden nur Zeitpunkt, Titel und Dauer. Alles bleibt auf diesem PC.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

use serde::Deserialize;
use time::{Date, Month, PrimitiveDateTime, Time};

use crate::{
    history::{self, MIN_MS, Play},
    settings,
};

/// Größer ist keine echte Datei von Spotify (dort sind es etwa 12 MB je Datei).
const MAX_SIZE: u64 = 300 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub struct Imported {
    /// So viele Einträge sind neu dazugekommen
    pub new: usize,
    /// Von wann bis wann, als Jahre
    pub years: (i32, i32),
}

/// Ein Eintrag bei Spotify. Was sonst noch darin steht, etwa Adressen, wird nicht gelesen.
#[derive(Deserialize)]
struct Entry {
    /// Ende der Wiedergabe, z. B. "2021-03-05T17:20:11Z"
    ts: Option<String>,
    ms_played: Option<u64>,
    spotify_track_uri: Option<String>,
    /// Gibt es nur im kurzen Verlauf, dem die Titelnummern fehlen
    #[serde(rename = "endTime")]
    end_time: Option<String>,
}

#[derive(Default)]
struct Found {
    plays: Vec<Play>,
    /// Nur der kurze Verlauf ohne Titelnummern war dabei
    short: bool,
}

pub fn is_history(path: &Path) -> bool {
    let ending = path.extension().map(|end| end.to_ascii_lowercase());
    ending.is_some_and(|end| end == "zip" || end == "json")
}

/// Liest Archive, einzelne Dateien oder den entpackten Ordner. Doppeltes kommt nur einmal an.
pub fn import(paths: &[PathBuf]) -> Result<Imported, String> {
    let mut found = Found::default();
    for path in paths {
        read(path, &mut found)?;
    }
    if found.plays.is_empty() {
        return Err(if found.short {
            "This is Spotify's short history, which doesn't say which songs they are. \
             Ask Spotify for the “Extended streaming history” instead."
        } else {
            "There's no Spotify listening history in there."
        }
        .into());
    }
    let path = settings::imported_file();
    let old = history::parse(&fs::read_to_string(&path).unwrap_or_default());
    let (plays, new) = merge(old, found.plays);
    let years = match (plays.first(), plays.last()) {
        (Some(first), Some(last)) => (history::year(first.at), history::year(last.at)),
        _ => (0, 0),
    };
    settings::replace_file(&path, history::format(&plays).as_bytes())
        .map_err(|e| format!("Couldn't save the history: {e}"))?;
    Ok(Imported { new, years })
}

fn read(path: &Path, found: &mut Found) -> Result<(), String> {
    let broken = |_| format!("Couldn't open {}.", path.display());
    if path.is_dir() {
        for item in fs::read_dir(path).map_err(broken)?.flatten() {
            if is_history(&item.path()) {
                read(&item.path(), found)?;
            }
        }
        return Ok(());
    }
    let file = BufReader::new(File::open(path).map_err(broken)?);
    if path
        .extension()
        .is_some_and(|end| end.eq_ignore_ascii_case("zip"))
    {
        let unreadable = || format!("{} is damaged.", path.display());
        let mut archive = zip::ZipArchive::new(file).map_err(|_| unreadable())?;
        for index in 0..archive.len() {
            let file = archive.by_index(index).map_err(|_| unreadable())?;
            let name = file.name().map_err(|_| unreadable())?;
            if name.to_ascii_lowercase().ends_with(".json") {
                read_json(file, found).map_err(|_| unreadable())?;
            }
        }
    } else {
        read_json(file, found).map_err(broken)?;
    }
    Ok(())
}

fn read_json(file: impl Read, found: &mut Found) -> std::io::Result<()> {
    let mut bytes = Vec::new();
    file.take(MAX_SIZE).read_to_end(&mut bytes)?;
    // Im Archiv liegen auch andere Dateien, die ganz anders aufgebaut sind.
    let Ok(entries) = serde_json::from_slice::<Vec<Entry>>(&bytes) else {
        return Ok(());
    };
    found.short |= entries.iter().any(|entry| entry.end_time.is_some());
    found.plays.extend(entries.iter().filter_map(convert));
    Ok(())
}

/// Videos und Podcasts fehlen im Rückblick, genauso wie kurz Angespieltes.
fn convert(entry: &Entry) -> Option<Play> {
    let id = entry
        .spotify_track_uri
        .as_deref()?
        .strip_prefix("spotify:track:")?;
    let ms = u32::try_from(entry.ms_played?).ok()?;
    let is_id = id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric());
    (is_id && ms >= MIN_MS).then_some(Play {
        at: parse_time(entry.ts.as_deref()?)?,
        id: id.into(),
        ms,
    })
}

/// "2021-03-05T17:20:11Z" in Sekunden seit 1970
fn parse_time(text: &str) -> Option<u64> {
    let (date, time) = text.strip_suffix('Z').unwrap_or(text).split_once('T')?;
    let mut date = date.split('-');
    let year = date.next()?.parse().ok()?;
    let month = Month::try_from(date.next()?.parse::<u8>().ok()?).ok()?;
    let date = Date::from_calendar_date(year, month, date.next()?.parse().ok()?).ok()?;
    let mut time = time
        .split(':')
        .map(|part| part.get(..2)?.parse::<u8>().ok());
    let time = Time::from_hms(time.next()??, time.next()??, time.next()??).ok()?;
    let at = PrimitiveDateTime::new(date, time).assume_utc();
    u64::try_from(at.unix_timestamp()).ok()
}

/// Alles nach Zeit sortiert und ohne Doppelte. Dazu, wie viele neu sind.
fn merge(old: Vec<Play>, found: Vec<Play>) -> (Vec<Play>, usize) {
    let mut known: HashSet<(u64, String)> = HashSet::new();
    let mut plays = old;
    plays.retain(|play| known.insert((play.at, play.id.clone())));
    let before = plays.len();
    plays.extend(
        found
            .into_iter()
            .filter(|play| known.insert((play.at, play.id.clone()))),
    );
    let new = plays.len() - before;
    plays.sort_by_key(|play| play.at);
    (plays, new)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;

    const LONG: &str = r#"[
        {"ts": "2021-03-05T17:20:11Z", "ms_played": 200000, "ip_addr": "1.2.3.4",
         "spotify_track_uri": "spotify:track:2JRo0gjbX4GrCqBYdRohoo", "skipped": null},
        {"ts": "2021-03-05T17:20:11Z", "ms_played": 200000,
         "spotify_track_uri": "spotify:track:2JRo0gjbX4GrCqBYdRohoo"},
        {"ts": "2021-03-05T17:21:00Z", "ms_played": 4000,
         "spotify_track_uri": "spotify:track:2JRo0gjbX4GrCqBYdRohoo"},
        {"ts": "2021-03-05T18:00:00Z", "ms_played": 900000, "spotify_track_uri": null,
         "spotify_episode_uri": "spotify:episode:2JRo0gjbX4GrCqBYdRohoo"}
    ]"#;

    #[test]
    fn reads_the_time() {
        assert_eq!(parse_time("1970-01-02T00:00:05Z"), Some(86_405));
        assert_eq!(parse_time("2021-03-05T17:20:11Z"), Some(1_614_964_811));
        for wrong in [
            "2021-13-05T17:20:11Z",
            "2021-03-05",
            "",
            "1950-01-01T00:00:00Z",
        ] {
            assert_eq!(parse_time(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn takes_only_songs_and_each_once() {
        let mut found = Found::default();
        read_json(LONG.as_bytes(), &mut found).unwrap();
        // Andere Dateien aus dem Archiv stören nicht.
        read_json(&b"{\"username\": \"x\"}"[..], &mut found).unwrap();
        assert_eq!((found.plays.len(), found.short), (2, false));
        let (plays, new) = merge(Vec::new(), found.plays);
        assert_eq!((plays.len(), new), (1, 1));
        assert_eq!((plays[0].at, plays[0].ms), (1_614_964_811, 200_000));
        // Noch einmal dieselbe Datei ändert nichts.
        let mut again = Found::default();
        read_json(LONG.as_bytes(), &mut again).unwrap();
        let (plays, new) = merge(plays, again.plays);
        assert_eq!((plays.len(), new), (1, 0));
    }

    #[test]
    fn knows_the_short_history() {
        let mut found = Found::default();
        let short = r#"[{"endTime": "2021-03-05 17:20", "artistName": "a", "msPlayed": 90000}]"#;
        read_json(short.as_bytes(), &mut found).unwrap();
        assert!(found.short && found.plays.is_empty());
    }

    #[test]
    fn opens_archives() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in [
            ("Spotify/ReadMe.pdf", "%PDF"),
            ("Spotify/Streaming_History_Audio_2021_0.json", LONG),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        let name = format!("rustify-verlauf-{}.zip", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::write(&path, zip.finish().unwrap().into_inner()).unwrap();
        let mut found = Found::default();
        read(&path, &mut found).unwrap();
        assert_eq!(found.plays.len(), 2);
        fs::write(&path, "kaputt").unwrap();
        assert!(read(&path, &mut found).is_err());
        let _ = fs::remove_file(path);
    }
}
