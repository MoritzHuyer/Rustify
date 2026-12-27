//! Der Geschmack: lernt aus Herzen, Gehörtem und Übersprungenem und bewertet damit neue Titel.
//! Alles wird auf diesem PC gerechnet, die Notizen dazu verlassen ihn nie.

use std::{
    collections::{HashMap, HashSet},
    io::Write,
    sync::Arc,
};

use crate::{
    history,
    model::{Named, Track},
    settings,
};

/// Was jemand mit einem Titel gemacht hat
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reaction {
    Finished,
    Skipped,
    /// Ausdrücklich abgelehnt
    Rejected,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub at: u64,
    pub id: String,
    pub reaction: Reaction,
}

impl Reaction {
    /// Deutet, wie lange ein Titel lief. `changed`: Danach kam gleich etwas anderes.
    pub fn from_listening(heard_ms: u32, duration_ms: u32, changed: bool) -> Option<Self> {
        let part = heard_ms as f32 / duration_ms.max(1) as f32;
        if part >= 0.8 {
            Some(Self::Finished)
        } else if changed && (1500..45_000).contains(&heard_ms) && part < 0.35 {
            Some(Self::Skipped)
        } else {
            None
        }
    }

    fn sign(self) -> &'static str {
        match self {
            Self::Finished => "+",
            Self::Skipped => "-",
            Self::Rejected => "x",
        }
    }
}

pub fn add(id: &str, reaction: Reaction) {
    let path = settings::taste_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{}\t{id}\t{}", history::now(), reaction.sign());
    }
}

pub fn load() -> Vec<Note> {
    parse(&std::fs::read_to_string(settings::taste_file()).unwrap_or_default())
}

pub fn clear() -> std::io::Result<()> {
    for file in [settings::taste_file(), settings::picks_file()] {
        match std::fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

fn parse(text: &str) -> Vec<Note> {
    let all = [Reaction::Finished, Reaction::Skipped, Reaction::Rejected];
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some(Note {
                at: parts.next()?.parse().ok()?,
                id: parts.next().filter(|id| !id.is_empty())?.to_string(),
                reaction: {
                    let sign = parts.next()?;
                    all.into_iter().find(|reaction| reaction.sign() == sign)?
                },
            })
        })
        .collect()
}

/// Künstler und Titel ohne Zusätze: Verschiedene Fassungen zählen als dasselbe Lied.
pub fn song_name(track: &Track) -> String {
    let artist = track
        .artists
        .first()
        .map_or("", |artist| artist.name.as_str());
    let name = track.name.split(" - ").next().unwrap_or_default();
    let name = name.split(" (").next().unwrap_or_default();
    format!("{artist}\n{name}").to_lowercase()
}

/// Was über den Geschmack bekannt ist
#[derive(Default)]
pub struct Taste {
    /// Künstler und wie gern sie gehört werden, unter 0: eher nicht
    artists: HashMap<String, f32>,
    /// Von diesen Künstlern gibt es schon Lieblingssongs oder Gehörtes.
    known_artists: HashSet<String>,
    /// Schon gespeichert, gehört oder abgelehnt
    known: HashSet<String>,
    names: HashSet<String>,
}

impl Taste {
    /// `liked`: das Neueste zuerst. `plays`: gehörte Titel und wie oft.
    pub fn learn(
        liked: &[Arc<Track>],
        plays: &[(Arc<Track>, usize)],
        notes: &[(Arc<Track>, &Note)],
        now: u64,
    ) -> Self {
        let mut taste = Self::default();
        let mut good: HashMap<&str, f32> = HashMap::new();
        let mut bad: HashMap<&str, f32> = HashMap::new();
        // Wer nur mitmacht, zählt halb.
        fn spread<'a>(to: &mut HashMap<&'a str, f32>, track: &'a Track, weight: f32) {
            for (index, artist) in track.artists.iter().enumerate() {
                let share = if index == 0 { 1.0 } else { 0.5 };
                *to.entry(&artist.id).or_default() += weight * share;
            }
        }
        for (index, track) in liked.iter().enumerate() {
            // Neue Herzen sagen mehr über den heutigen Geschmack als alte.
            spread(&mut good, track, 0.5f32.powf(index as f32 / 400.0));
            taste.know_artist(track);
            taste.remember(track);
        }
        for (track, count) in plays {
            taste.know_artist(track);
            spread(&mut good, track, 0.4 * (*count as f32).sqrt());
            taste.remember(track);
        }
        for (track, note) in notes {
            let days = now.saturating_sub(note.at) as f32 / 86_400.0;
            let fresh = 0.5f32.powf(days / 90.0);
            match note.reaction {
                Reaction::Finished => spread(&mut good, track, 0.3 * fresh),
                Reaction::Skipped => spread(&mut bad, track, 0.5 * fresh),
                Reaction::Rejected => spread(&mut bad, track, 1.6 * fresh),
            }
            taste.remember(track);
        }
        for (artist, weight) in good {
            *taste.artists.entry(artist.into()).or_default() += weight.ln_1p();
        }
        for (artist, weight) in bad {
            *taste.artists.entry(artist.into()).or_default() -= weight;
        }
        taste
    }

    fn know_artist(&mut self, track: &Track) {
        if let Some(artist) = track.artists.first() {
            self.known_artists.insert(artist.id.clone());
        }
    }

    fn remember(&mut self, track: &Track) {
        self.known.insert(track.id.clone());
        self.names.insert(song_name(track));
    }

    /// Auch ohne Titel-Infos, z. B. bei sehr vielen Herzen
    pub fn remember_ids<'a>(&mut self, ids: impl Iterator<Item = &'a String>) {
        self.known.extend(ids.cloned());
    }

    pub fn knows(&self, track: &Track) -> bool {
        self.knows_id(&track.id) || self.names.contains(&song_name(track))
    }

    pub fn knows_id(&self, id: &str) -> bool {
        self.known.contains(id)
    }

    /// Wie gern die Künstler dieses Titels gehört werden. Der unbeliebteste zieht ihn runter.
    pub fn affinity(&self, track: &Track) -> f32 {
        let scores = track.artists.iter().map(|artist| {
            let score = self.artists.get(&artist.id);
            score.copied().unwrap_or_default()
        });
        let (low, high) = scores.fold((0.0f32, 0.0f32), |(low, high), score| {
            (low.min(score), high.max(score))
        });
        low + high
    }

    fn is_known_artist(&self, track: &Track) -> bool {
        let first = track.artists.first();
        first.is_some_and(|artist| self.known_artists.contains(&artist.id))
    }

    /// Titel, von denen aus gesucht wird: gern Gehörtes, von möglichst verschiedenen Künstlern.
    pub fn seeds(
        &self,
        liked: &[Arc<Track>],
        plays: &[(Arc<Track>, usize)],
        count: usize,
        random: &mut fastrand::Rng,
    ) -> Vec<Seed> {
        let hearts = liked
            .iter()
            .enumerate()
            .map(|(index, track)| (track, 0.5f32.powf(index as f32 / 120.0) + 0.03));
        let heard = plays
            .iter()
            .map(|(track, count)| (track, 0.7 * (*count as f32).sqrt()));
        let mut drawn: Vec<(f32, &Arc<Track>, f32)> = hearts
            .chain(heard)
            .map(|(track, weight)| {
                let affinity = self.affinity(track);
                let weight = weight * (0.5 * affinity.clamp(-4.0, 2.0)).exp();
                // Ziehen ohne Zurücklegen: Schweres kommt eher dran, aber nicht immer.
                (random.f32().max(1e-6).powf(1.0 / weight), track, affinity)
            })
            .collect();
        drawn.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut artists = HashSet::new();
        drawn
            .into_iter()
            .filter(|(_, track, affinity)| {
                *affinity >= 0.0
                    && track
                        .artists
                        .first()
                        .is_some_and(|artist| artists.insert(artist.id.clone()))
            })
            .take(count)
            .map(|(_, track, affinity)| Seed {
                track: track.id.clone(),
                artist: track.artists[0].clone(),
                weight: 1.0 + 0.3 * affinity.min(4.0),
                similar: Vec::new(),
            })
            .collect()
    }

    /// Bewertet alles, was zu den Startpunkten passt, und stellt daraus eine bunte Liste
    /// zusammen. `tracks`: Infos zu den Titeln, was fehlt, fällt weg.
    pub fn pick(
        &self,
        seeds: &[Seed],
        tracks: &HashMap<String, Arc<Track>>,
        count: usize,
        random: &mut fastrand::Rng,
    ) -> Vec<Pick> {
        let mut candidates = self.score(seeds, tracks, random);
        // Höchstens ein Drittel von Künstlern, die schon bekannt sind: Es geht ums Entdecken.
        let mut known_left = count / 3;
        let mut by_artist: HashMap<&str, i32> = HashMap::new();
        let mut by_seed: HashMap<usize, i32> = HashMap::new();
        let mut names = HashSet::new();
        let mut picks = Vec::new();
        while picks.len() < count {
            // Wer schon dran war, muss beim nächsten Mal deutlich besser passen.
            let worth = |candidate: &Candidate| {
                let artist = candidate.track.artists.first();
                let again = artist.map_or(0, |artist| {
                    by_artist.get(artist.id.as_str()).copied().unwrap_or(0)
                });
                let seed = by_seed.get(&candidate.seeds[0]).copied().unwrap_or(0);
                candidate.score * 0.45f32.powi(again) * 0.85f32.powi(seed)
            };
            let best = (0..candidates.len())
                .max_by(|a, b| worth(&candidates[*a]).total_cmp(&worth(&candidates[*b])));
            let Some(best) = best else { break };
            let candidate = candidates.swap_remove(best);
            if !names.insert(song_name(candidate.track)) {
                continue;
            }
            if self.is_known_artist(candidate.track) {
                if known_left == 0 {
                    continue;
                }
                known_left -= 1;
            }
            if let Some(artist) = candidate.track.artists.first() {
                *by_artist.entry(&artist.id).or_default() += 1;
            }
            *by_seed.entry(candidate.seeds[0]).or_default() += 1;
            picks.push(Pick {
                id: candidate.track.id.clone(),
                because: reason(seeds, &candidate),
            });
        }
        picks
    }

    /// Unbekannte Künstler, die am besten passen
    pub fn new_artists(
        &self,
        seeds: &[Seed],
        tracks: &HashMap<String, Arc<Track>>,
        count: usize,
    ) -> Vec<Named> {
        let mut artists: HashMap<&str, (&Named, f32)> = HashMap::new();
        let candidates = self.score(seeds, tracks, &mut fastrand::Rng::with_seed(1));
        for candidate in &candidates {
            if let Some(artist) = candidate.track.artists.first()
                && !self.is_known_artist(candidate.track)
            {
                artists.entry(&artist.id).or_insert((artist, 0.0)).1 += candidate.score;
            }
        }
        let mut artists: Vec<_> = artists.into_values().collect();
        artists.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
        artists.truncate(count);
        artists
            .into_iter()
            .map(|(artist, _)| artist.clone())
            .collect()
    }

    fn score<'a>(
        &self,
        seeds: &[Seed],
        tracks: &'a HashMap<String, Arc<Track>>,
        random: &mut fastrand::Rng,
    ) -> Vec<Candidate<'a>> {
        let mut found: HashMap<&str, Vec<(usize, f32)>> = HashMap::new();
        for (index, seed) in seeds.iter().enumerate() {
            for (rank, id) in seed.similar.iter().enumerate() {
                // Weit vorn in der Liste passt besser. Passt etwas zu mehreren
                // Startpunkten, addiert sich das.
                let points = seed.weight / (1.0 + rank as f32 / 25.0);
                found.entry(id).or_default().push((index, points));
            }
        }
        let mut candidates: Vec<Candidate> = found
            .into_iter()
            .filter_map(|(id, mut points)| {
                let track = tracks.get(id)?;
                if self.knows(track) {
                    return None;
                }
                points.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                let sum: f32 = points.iter().map(|(_, points)| points).sum();
                let affinity = self.affinity(track).clamp(-6.0, 2.0);
                Some(Candidate {
                    track,
                    score: sum * (0.3 * affinity).exp(),
                    seeds: points.into_iter().map(|(seed, _)| seed).collect(),
                })
            })
            .collect();
        // Feste Reihenfolge, damit derselbe Tag immer dieselbe Liste ergibt
        candidates.sort_by(|a, b| a.track.id.cmp(&b.track.id));
        for candidate in &mut candidates {
            candidate.score *= 0.85 + 0.3 * random.f32();
        }
        candidates
    }
}

/// Von hier aus wird nach Ähnlichem gesucht.
pub struct Seed {
    pub track: String,
    pub artist: Named,
    pub weight: f32,
    /// Passende Titel, die besten zuerst
    pub similar: Vec<String>,
}

pub struct Pick {
    pub id: String,
    /// Zu welchen eigenen Künstlern es passt
    pub because: String,
}

struct Candidate<'a> {
    track: &'a Arc<Track>,
    score: f32,
    /// Startpunkte, zu denen es passt, die wichtigsten zuerst
    seeds: Vec<usize>,
}

fn reason(seeds: &[Seed], candidate: &Candidate) -> String {
    let own = candidate.track.artists.first().map(|artist| &artist.id);
    let mut names = candidate
        .seeds
        .iter()
        .map(|seed| &seeds[*seed].artist)
        .filter(|artist| Some(&artist.id) != own)
        .map(|artist| artist.name.as_str());
    match (names.next(), names.next()) {
        (Some(first), Some(second)) => format!("{first}, {second}"),
        (Some(first), None) => first.into(),
        // Nur über den Künstler selbst gefunden
        _ => candidate
            .track
            .artists
            .first()
            .map_or(String::new(), |artist| artist.name.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, artist: &str) -> Arc<Track> {
        let named = |id: &str| Named {
            id: id.into(),
            name: id.to_uppercase(),
        };
        Arc::new(Track {
            id: id.into(),
            name: format!("Song {id}"),
            artists: vec![named(artist)],
            album: named("album"),
            duration_ms: 1000,
            cover_small: None,
            cover: None,
            cover_large: None,
        })
    }

    fn seed(artist: &str, similar: &[&str]) -> Seed {
        Seed {
            track: "s".into(),
            artist: track("s", artist).artists[0].clone(),
            weight: 1.0,
            similar: similar.iter().map(|id| id.to_string()).collect(),
        }
    }

    fn all(tracks: &[Arc<Track>]) -> HashMap<String, Arc<Track>> {
        tracks.iter().map(|t| (t.id.clone(), t.clone())).collect()
    }

    #[test]
    fn understands_listening() {
        let listen = Reaction::from_listening;
        assert_eq!(listen(170_000, 200_000, true), Some(Reaction::Finished));
        assert_eq!(listen(12_000, 200_000, true), Some(Reaction::Skipped));
        // Rustify wurde geschlossen, der Titel kann nichts dafür.
        assert_eq!(listen(12_000, 200_000, false), None);
        assert_eq!(listen(500, 200_000, true), None);
        assert_eq!(listen(100_000, 200_000, true), None);
        let notes = parse(
            "5	a	+
6	b	x
kaputt
7	c	?
",
        );
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[1].reaction, Reaction::Rejected);
    }

    #[test]
    fn prefers_what_fits_several_favourites() {
        let liked = [track("l1", "a"), track("l2", "b")];
        let taste = Taste::learn(&liked, &[], &[], 0);
        let seeds = [seed("a", &["x", "both", "l2"]), seed("b", &["y", "both"])];
        let tracks = all(&[
            track("x", "x"),
            track("y", "y"),
            track("both", "z"),
            track("l2", "b"),
        ]);
        let picks = taste.pick(&seeds, &tracks, 10, &mut fastrand::Rng::with_seed(1));
        assert_eq!(picks[0].id, "both");
        assert_eq!(picks[0].because, "A, B");
        // Bekanntes kommt nicht vor.
        assert_eq!(picks.len(), 3);
        assert_eq!(taste.new_artists(&seeds, &tracks, 1)[0].id, "z");
    }

    #[test]
    fn learns_from_rejection_and_spreads_artists() {
        let bad = track("bad", "loud");
        let note = Note {
            at: 0,
            id: "bad".into(),
            reaction: Reaction::Rejected,
        };
        let notes = [(bad, &note)];
        let taste = Taste::learn(&[track("l", "a")], &[], &notes, 0);
        let seeds = [seed("a", &["1", "2", "3", "4", "bad"])];
        let tracks = all(&[
            track("1", "loud"),
            track("2", "same"),
            track("3", "same"),
            track("4", "other"),
            track("bad", "loud"),
        ]);
        let picks = taste.pick(&seeds, &tracks, 10, &mut fastrand::Rng::with_seed(1));
        let ids: Vec<&str> = picks.iter().map(|pick| pick.id.as_str()).collect();
        assert_eq!(ids.len(), 4);
        // Erst verschiedene Künstler, dann der zweite Titel, der abgelehnte Künstler weit hinten
        assert!(ids[..2].contains(&"4"), "{ids:?}");
        assert!(ids[2..].contains(&"1"), "{ids:?}");
    }
}
