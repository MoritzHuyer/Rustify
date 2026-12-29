//! Merkt sich auf diesem PC, was gehört wurde. Daraus entsteht die Seite "Rückblick".
//! Der Verlauf verlässt den PC nie.

use std::{
    collections::{HashMap, HashSet},
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};

use time::{OffsetDateTime, UtcOffset};

use crate::{
    catalog::with_commas,
    model::{Daytime, Habits, Period, Span},
    settings,
};

/// Was Rustify selbst mitgezählt hat und was von Spotify kam, ist derselbe Titel, wenn beides
/// höchstens so viele Sekunden auseinanderliegt.
const SAME: u64 = 120;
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
    /// Wie lange jeder Titel insgesamt lief
    pub time: HashMap<String, u64>,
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
    for file in [settings::history_file(), settings::imported_file()] {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Ist auch der ältere Verlauf von Spotify dabei?
pub fn has_import() -> bool {
    settings::imported_file().exists()
}

pub fn load() -> Vec<Play> {
    let read = |file| parse(&std::fs::read_to_string(file).unwrap_or_default());
    join(
        read(settings::history_file()),
        read(settings::imported_file()),
    )
}

/// Der eigene Verlauf und der von Spotify, nach Zeit sortiert. Dort steht auch, was mit
/// Rustify gehört wurde, das soll nicht doppelt zählen.
fn join(own: Vec<Play>, imported: Vec<Play>) -> Vec<Play> {
    if imported.is_empty() {
        return own;
    }
    let mut times: HashMap<&str, Vec<u64>> = HashMap::new();
    for play in &own {
        times.entry(&play.id).or_default().push(play.at);
    }
    let is_new = |play: &Play| {
        let times = times.get(&*play.id);
        !times.is_some_and(|times| times.iter().any(|at| at.abs_diff(play.at) <= SAME))
    };
    let mut plays: Vec<Play> = imported.into_iter().filter(is_new).collect();
    drop(times);
    plays.extend(own);
    plays.sort_by_key(|play| play.at);
    plays
}

/// So steht es in der Datei.
pub fn format(plays: &[Play]) -> String {
    let lines = plays
        .iter()
        .map(|play| format!("{}\t{}\t{}\n", play.at, play.id, play.ms));
    lines.collect()
}

pub fn year(at: u64) -> i32 {
    local_time(at).year()
}

/// Kaputte Zeilen werden übersprungen.
pub fn parse(text: &str) -> Vec<Play> {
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
pub fn by_track<'a>(plays: impl IntoIterator<Item = &'a Play>) -> HashMap<&'a str, (usize, u64)> {
    let mut tracks: HashMap<&str, (usize, u64)> = HashMap::new();
    for play in plays {
        let entry = tracks.entry(&play.id).or_default();
        *entry = (entry.0 + 1, entry.1.max(play.at));
    }
    tracks
}

/// Fasst alles zusammen, was seit `since` gehört wurde.
pub fn summarize(plays: &[Play], since: u64) -> Summary {
    summarize_between(plays, since, u64::MAX)
}

/// Wie `summarize`, aber nur bis vor `until`
pub fn summarize_between(plays: &[Play], since: u64, until: u64) -> Summary {
    let mut summary = Summary::default();
    let mut counts: HashMap<&str, (usize, u64)> = HashMap::new();
    let wanted = |play: &&Play| (since..until).contains(&play.at);
    for play in plays.iter().filter(wanted) {
        summary.total_ms += u64::from(play.ms);
        summary.plays += 1;
        let entry = counts.entry(&play.id).or_default();
        entry.0 += 1;
        entry.1 += u64::from(play.ms);
    }
    let mut tracks: Vec<_> = counts.into_iter().collect();
    summary.time = tracks
        .iter()
        .map(|(id, (_, ms))| (id.to_string(), *ms))
        .collect();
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

/// Der Tag eines Zeitpunkts, z. B. "27 Dec 2026"
pub fn format_day(at: u64) -> String {
    format_date(local_time(at).date())
}

/// "Today, 14:03", "Yesterday, 9:10" oder "24 Dec, 20:15"
pub fn format_moment(at: u64) -> String {
    let (then, today) = (local_time(at), local_time(now()).date());
    let day = match (today - then.date()).whole_days() {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ => format!("{} {}", then.day(), short_month(then.month())),
    };
    format!("{day}, {}:{:02}", then.hour(), then.minute())
}

fn short_month(month: time::Month) -> String {
    month.to_string()[..3].into()
}

/// Der Tag mit der meisten Musik
pub fn best_day(plays: &[Play], since: u64) -> Option<(String, u64)> {
    let mut days: HashMap<time::Date, u64> = HashMap::new();
    for play in plays.iter().filter(|play| play.at >= since) {
        *days.entry(started(play, local_time).date()).or_default() += u64::from(play.ms);
    }
    let best = days.into_iter().max_by_key(|(day, ms)| (*ms, *day))?;
    Some((format_date(best.0), best.1))
}

/// Wie viel wann gehört wurde: je nach Zeitraum pro Tag, Monat oder Jahr
pub fn activity(plays: &[Play], period: Period) -> Vec<Span> {
    activity_at(plays, period, now(), local_time)
}

fn activity_at(
    plays: &[Play],
    period: Period,
    now: u64,
    local: fn(u64) -> OffsetDateTime,
) -> Vec<Span> {
    let today = local(now).date();
    let first = plays.iter().map(|play| started(play, local).date()).min();
    let first = first.unwrap_or(today).min(today);
    let days_ago = |days| today - time::Duration::days(days);
    let months = |date: time::Date| date.year() * 12 + i32::from(u8::from(date.month())) - 1;
    let (start, unit) = match period {
        Period::Week => (days_ago(6), Unit::Day),
        Period::Month => (days_ago(27), Unit::Day),
        Period::Year => (days_ago(334), Unit::Month),
        Period::All if first >= days_ago(27) => (first, Unit::Day),
        Period::All if months(today) - months(first) < 24 => (first, Unit::Month),
        Period::All => (first, Unit::Year),
    };
    let place = |date: time::Date| match unit {
        Unit::Day => date.to_julian_day() - start.to_julian_day(),
        Unit::Month => months(date) - months(start),
        Unit::Year => date.year() - start.year(),
    };
    let mut spans: Vec<Span> = (0..=place(today))
        .map(|index| {
            let (short, name) = match unit {
                Unit::Day => {
                    let day = start + time::Duration::days(index.into());
                    let weekday = day.weekday().to_string();
                    let short = if period == Period::Week {
                        weekday[..3].into()
                    } else {
                        format!("{} {}", day.day(), short_month(day.month()))
                    };
                    (short, format!("{weekday}, {}", format_date(day)))
                }
                Unit::Month => {
                    let month = months(start) + index;
                    let name = time::Month::January.nth_next((month % 12) as u8);
                    (short_month(name), format!("{name} {}", month / 12))
                }
                Unit::Year => {
                    let year = (start.year() + index).to_string();
                    (year.clone(), year)
                }
            };
            Span { short, name, ms: 0 }
        })
        .collect();
    for play in plays {
        let place = usize::try_from(place(started(play, local).date()));
        if let Some(span) = place.ok().and_then(|place| spans.get_mut(place)) {
            span.ms += u64::from(play.ms);
        }
    }
    spans
}

#[derive(Clone, Copy)]
enum Unit {
    Day,
    Month,
    Year,
}

/// Eingetragen wird am Ende des Titels, gezählt wird ab dem Anfang.
fn started(play: &Play, local: fn(u64) -> OffsetDateTime) -> OffsetDateTime {
    local(play.at.saturating_sub(u64::from(play.ms) / 1000))
}

pub fn habits(plays: &[Play], since: u64) -> Habits {
    habits_at(plays, since, now(), local_time)
}

fn habits_at(plays: &[Play], since: u64, now: u64, local: fn(u64) -> OffsetDateTime) -> Habits {
    let mut habits = Habits::default();
    let mut days = HashSet::new();
    for play in plays {
        let time = started(play, local);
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
    let mut days: Vec<i32> = days.into_iter().collect();
    days.sort_unstable();
    habits.longest = days
        .chunk_by(|day, next| day + 1 == *next)
        .map(<[i32]>::len)
        .max()
        .unwrap_or(0);
    habits
}

pub fn format_duration(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes / 60 {
        0 => format!("{minutes} min"),
        // Bei so viel zählt die einzelne Minute nicht mehr.
        hours @ 1000.. => format!("{} hr", with_commas(hours)),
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
        assert_eq!((habits.streak, habits.longest), (3, 3));
        assert_eq!(habits_at(&plays, 0, 14 * DAY, utc).streak, 0);
        assert_eq!(habits_at(&[], 0, DAY, utc), Habits::default());
    }

    #[test]
    fn shows_when_music_was_played() {
        const DAY: u64 = 24 * 60 * 60;
        let utc = |at: u64| OffsetDateTime::from_unix_timestamp(at as i64).unwrap();
        let play = |day: u64| Play {
            at: day * DAY + 40_000,
            id: "a".into(),
            ms: 60_000,
        };
        let now = 800 * DAY; // 11. März 1972
        let plays = [play(1), play(790), play(799), play(800)];
        let week = activity_at(&plays, Period::Week, now, utc);
        assert_eq!(week.len(), 7);
        assert_eq!((week[5].ms, week[6].ms), (60_000, 60_000));
        assert_eq!(week[6].name, "Saturday, 11 Mar 1972");
        assert_eq!(activity_at(&plays, Period::Month, now, utc).len(), 28);
        let year = activity_at(&plays, Period::Year, now, utc);
        assert_eq!((year.len(), year[11].ms), (12, 180_000));
        assert_eq!((&*year[0].name, &*year[11].short), ("April 1971", "Mar"));
        // Bei "All time" kommt es darauf an, wie weit der Verlauf zurückreicht.
        let count = |plays: &[Play]| activity_at(plays, Period::All, now, utc).len();
        assert_eq!(count(&plays), 3);
        assert_eq!(count(&plays[1..]), 11);
        assert_eq!(count(&[play(700), play(800)]), 4);
        assert_eq!(count(&[]), 1);
    }

    #[test]
    fn counts_songs_from_both_sources_once() {
        let own = parse("5000\ta\t60000\n9000\tb\t60000");
        let imported = parse("100\ta\t60000\n4990\ta\t60000\n9000\ta\t60000");
        let plays = join(own, imported);
        assert_eq!(format(&plays).lines().count(), 4);
        assert_eq!(parse(&format(&plays)), plays);
        assert!(plays.is_sorted_by_key(|play| play.at));
        assert_eq!(plays.iter().filter(|play| play.at == 4990).count(), 0);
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
        assert_eq!(format_duration(3_600_000 * 4_321), "4,321 hr");
        assert_eq!(summarize(&[], 0), Summary::default());
    }
}
