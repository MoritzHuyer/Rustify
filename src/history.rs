//! Merkt sich auf diesem PC, was gehört wurde. Daraus entsteht die Seite "Rückblick".
//! Der Verlauf verlässt den PC nie.

use std::{
    collections::{HashMap, HashSet},
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

use time::{OffsetDateTime, UtcOffset};

use crate::{
    model::{Daytime, Habits},
    settings,
};

/// Erst ab dieser Zeit zählt ein Titel als gehört.
pub const MIN_MS: u32 = 30_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Play {
    /// Sekunden seit 1970
    pub at: u64,
    pub id: String,
    pub ms: u32,
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub total_ms: u64,
    pub plays: usize,
    /// Titelnummern und wie oft sie liefen, die häufigsten zuerst
    pub tracks: Vec<(String, usize)>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn add(id: &str, ms: u32) {
    let path = settings::history_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{}\t{id}\t{ms}", now());
    }
}

pub fn clear() -> std::io::Result<()> {
    match std::fs::remove_file(settings::history_file()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn load() -> Vec<Play> {
    parse(&std::fs::read_to_string(settings::history_file()).unwrap_or_default())
}

/// Kaputte Zeilen werden übersprungen.
fn parse(text: &str) -> Vec<Play> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some(Play {
                at: parts.next()?.parse().ok()?,
                id: parts.next().filter(|id| !id.is_empty())?.to_string(),
                ms: parts.next()?.parse().ok()?,
            })
        })
        .collect()
}

/// Wie oft und wann zuletzt ein Titel gehört wurde.
pub fn by_track(plays: &[Play]) -> HashMap<&str, (usize, u64)> {
    let mut tracks: HashMap<&str, (usize, u64)> = HashMap::new();
    for play in plays {
        let entry = tracks.entry(&play.id).or_default();
        *entry = (entry.0 + 1, entry.1.max(play.at));
    }
    tracks
}

/// Fasst alles zusammen, was seit `since` gehört wurde.
pub fn summarize(plays: &[Play], since: u64) -> Summary {
    let mut summary = Summary::default();
    let mut counts: HashMap<&str, (usize, u64)> = HashMap::new();
    for play in plays.iter().filter(|play| play.at >= since) {
        summary.total_ms += u64::from(play.ms);
        summary.plays += 1;
        let entry = counts.entry(&play.id).or_default();
        entry.0 += 1;
        entry.1 += u64::from(play.ms);
    }
    let mut tracks: Vec<_> = counts.into_iter().collect();
    // Bei gleicher Anzahl gewinnt, was länger lief.
    tracks.sort_by(|(a_id, a), (b_id, b)| b.cmp(a).then(a_id.cmp(b_id)));
    summary.tracks = tracks
        .into_iter()
        .map(|(id, (count, _))| (id.into(), count))
        .collect();
    summary
}

/// Uhrzeit und Datum auf diesem PC, mit richtiger Sommer- und Winterzeit
fn local_time(at: u64) -> OffsetDateTime {
    let time = OffsetDateTime::from_unix_timestamp(at as i64).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    time.to_offset(UtcOffset::local_offset_at(time).unwrap_or(UtcOffset::UTC))
}

/// Zum Beispiel "27 Dec 2026"
pub fn format_date(date: time::Date) -> String {
    let month = date.month().to_string();
    format!("{} {} {}", date.day(), &month[..3], date.year())
}

/// Wie oft ein Titel lief und an welchem Tag zuletzt
pub fn plays_of(plays: &[Play], id: &str) -> (usize, String) {
    let last = by_track(plays).get(id).copied();
    last.map_or((0, String::new()), |(count, at)| {
        (count, format_date(local_time(at).date()))
    })
}

/// Welche Tageszeit ist gerade?
pub fn daytime() -> Daytime {
    Daytime::at(local_time(now()).hour())
}

/// Alles, was zu dieser Tageszeit gehört wurde
pub fn at_daytime(plays: &[Play], wanted: Daytime) -> Vec<Play> {
    plays
        .iter()
        .filter(|play| Daytime::at(local_time(play.at).hour()) == wanted)
        .cloned()
        .collect()
}

pub fn habits(plays: &[Play], since: u64) -> Habits {
    habits_at(plays, since, now(), local_time)
}

fn habits_at(plays: &[Play], since: u64, now: u64, local: fn(u64) -> OffsetDateTime) -> Habits {
    let mut habits = Habits::default();
    let mut days = HashSet::new();
    for play in plays {
        // Eingetragen wird am Ende des Titels, gezählt wird ab dem Anfang.
        let time = local(play.at.saturating_sub(u64::from(play.ms) / 1000));
        days.insert(time.to_julian_day());
        if play.at >= since {
            habits.hours[usize::from(time.hour())] += u64::from(play.ms);
            let weekday = time.weekday().number_days_from_monday();
            habits.weekdays[usize::from(weekday)] += u64::from(play.ms);
        }
    }
    // Wer heute noch nichts gehört hat, verliert seine Serie nicht gleich.
    let today = local(now).to_julian_day();
    let last = if days.contains(&today) {
        today
    } else {
        today - 1
    };
    habits.streak = (0..)
        .take_while(|back| days.contains(&(last - back)))
        .count();
    habits
}

pub fn format_duration(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes / 60 {
        0 => format!("{minutes} min"),
        hours => format!("{hours} hr {} min", minutes % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_listening_habits() {
        const DAY: u64 = 24 * 60 * 60;
        let utc = |at: u64| OffsetDateTime::from_unix_timestamp(at as i64).unwrap();
        let play = |at: u64, ms: u32| Play {
            at,
            id: "a".into(),
            ms,
        };
        // Der 1. Januar 1970 war ein Donnerstag.
        let plays = [
            play(10 * DAY + 3600, 60_000),
            play(12 * DAY + 30, 60_000), // begann noch am Vortag
            play(12 * DAY + 5 * 3600, 90_000),
        ];
        let habits = habits_at(&plays, 11 * DAY, 13 * DAY, utc);
        assert_eq!(
            (habits.hours[0], habits.hours[23], habits.hours[4]),
            (0, 60_000, 90_000)
        );
        assert_eq!(habits.weekdays, [60_000, 90_000, 0, 0, 0, 0, 0]);
        assert_eq!(habits.streak, 3);
        assert_eq!(habits_at(&plays, 0, 14 * DAY, utc).streak, 0);
        assert_eq!(habits_at(&[], 0, DAY, utc), Habits::default());
    }

    #[test]
    fn knows_how_often_a_song_was_played() {
        // Mittags, damit es in jeder Zeitzone derselbe Tag ist
        let plays = parse("43200\ta\t60000\n129600\ta\t60000\n50000\tb\t60000");
        assert_eq!(plays_of(&plays, "a"), (2, "2 Jan 1970".into()));
        assert_eq!(plays_of(&plays, "c"), (0, String::new()));
    }

    #[test]
    fn counts_only_the_wanted_period_and_skips_broken_lines() {
        let plays =
            parse("100\talt\t60000\n200\ta\t60000\nkaputt\n210\tb\t90000\n220\ta\t3600000\n\t\t");
        assert_eq!(plays.len(), 4);
        let summary = summarize(&plays, 200);
        assert_eq!(summary.plays, 3);
        assert_eq!(summary.tracks, [("a".to_string(), 2), ("b".to_string(), 1)]);
        assert_eq!(format_duration(summary.total_ms), "1 hr 2 min");
        assert_eq!(summarize(&[], 0), Summary::default());
    }
}
