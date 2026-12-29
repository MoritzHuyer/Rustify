//! Der Aufräumer: findet in einer Playlist, was doppelt ist oder fast immer übersprungen wird.
//! Er schlägt nur vor, entfernt wird erst auf Knopfdruck.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use crate::{
    history::{self, Play},
    model::Track,
    taste::{Note, Reaction},
};

/// Dieselbe Aufnahme ist auf Single und Album fast genau gleich lang (Millisekunden).
const SAME_LENGTH: u32 = 3_000;
/// So oft muss ein Titel mindestens übersprungen worden sein.
const SKIPS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Duplicate,
    Skipped,
}

/// Ein Vorschlag zum Entfernen
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// Platz in der Playlist
    pub index: usize,
    pub id: String,
    pub kind: Kind,
    pub reason: String,
    pub chosen: bool,
}

/// `tracks`: Infos zu den Titeln. Was fehlt, wird nicht vorgeschlagen.
pub fn find(
    ids: &[String],
    tracks: &HashMap<&str, &Arc<Track>>,
    plays: &[Play],
    notes: &[Note],
) -> Vec<Finding> {
    let mut found = duplicates(ids, tracks, plays);
    let double: HashSet<usize> = found.iter().map(|finding| finding.index).collect();
    let mut skipped = skipped(ids, notes);
    skipped.retain(|finding| !double.contains(&finding.index) && tracks.contains_key(&*finding.id));
    found.extend(skipped);
    found
}

/// Behalten wird die Fassung, die am häufigsten lief, sonst die erste.
fn duplicates(ids: &[String], tracks: &HashMap<&str, &Arc<Track>>, plays: &[Play]) -> Vec<Finding> {
    let heard = history::by_track(plays);
    let count = |id: &str| heard.get(id).map_or(0, |(count, _)| *count);
    let mut songs: HashMap<String, Vec<(usize, &Arc<Track>)>> = HashMap::new();
    for (index, id) in ids.iter().enumerate() {
        if let Some(track) = tracks.get(&**id)
            && let Some(name) = recording(track)
        {
            songs.entry(name).or_default().push((index, track));
        }
    }
    let mut found = Vec::new();
    for mut group in songs.into_values() {
        group.sort_by_key(|(index, track)| (std::cmp::Reverse(count(&track.id)), *index));
        while group.len() > 1 {
            let (_, keep) = group.remove(0);
            let same = |track: &Track| track.duration_ms.abs_diff(keep.duration_ms) <= SAME_LENGTH;
            let (double, rest) = group.into_iter().partition(|(_, track)| same(track));
            group = rest;
            let double: Vec<(usize, &Arc<Track>)> = double;
            found.extend(double.into_iter().map(|(index, track)| {
                let reason = if track.id == keep.id {
                    "In here twice".to_string()
                } else if track.album.name == keep.album.name {
                    "Also in here from another edition".to_string()
                } else {
                    format!("Also in here from “{}”", keep.album.name)
                };
                Finding {
                    index,
                    id: track.id.clone(),
                    kind: Kind::Duplicate,
                    reason,
                    chosen: true,
                }
            }));
        }
    }
    found.sort_by_key(|finding| finding.index);
    found
}

/// Was mindestens dreimal so oft übersprungen wurde, wie es zu Ende lief
fn skipped(ids: &[String], notes: &[Note]) -> Vec<Finding> {
    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
    for note in notes {
        let entry = counts.entry(&note.id).or_default();
        match note.reaction {
            Reaction::Finished => entry.0 += 1,
            Reaction::Skipped => entry.1 += 1,
            Reaction::Rejected => {}
        }
    }
    let mut seen = HashSet::new();
    let mut found: Vec<(usize, Finding)> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| seen.insert(*id))
        .filter_map(|(index, id)| {
            let (finished, skipped) = counts.get(&**id).copied()?;
            (skipped >= SKIPS && skipped >= 3 * finished).then(|| {
                let finding = Finding {
                    index,
                    id: id.clone(),
                    kind: Kind::Skipped,
                    reason: format!("Skipped {skipped} of {} times", skipped + finished),
                    chosen: false,
                };
                (skipped, finding)
            })
        })
        .collect();
    found.sort_by_key(|(skipped, finding)| (std::cmp::Reverse(*skipped), finding.index));
    found.into_iter().map(|(_, finding)| finding).collect()
}

/// Künstler und Titel ohne Zusätze, die an der Aufnahme nichts ändern. Remixe, Live-Fassungen
/// und Ähnliches bleiben eigene Lieder.
fn recording(track: &Track) -> Option<String> {
    let artist = track.artists.first()?.name.to_lowercase();
    let mut name = track.name.to_lowercase();
    for (open, close) in [('(', ')'), ('[', ']')] {
        let mut from = 0;
        while let Some(start) = name[from..].find(open).map(|at| at + from) {
            let Some(end) = name[start..].find(close).map(|at| at + start) else {
                break;
            };
            if is_harmless(&name[start + 1..end]) {
                name.replace_range(start..=end, "");
            } else {
                from = end;
            }
        }
    }
    if let Some((start, end)) = name.split_once(" - ")
        && is_harmless(end)
    {
        name = start.to_string();
    }
    let name: Vec<&str> = name.split_whitespace().collect();
    (!name.is_empty()).then(|| format!("{artist}\n{}", name.join(" ")))
}

fn is_harmless(extra: &str) -> bool {
    let extra = extra.trim();
    let guest = ["feat", "ft.", "ft ", "with ", "featuring"];
    let sound = extra
        .split(|c: char| c.is_whitespace() || c.is_ascii_digit())
        .filter(|word| !word.is_empty());
    let sound: Vec<&str> = sound.collect();
    let only_remaster = !sound.is_empty()
        && sound
            .iter()
            .all(|w| ["remaster", "remastered", "version"].contains(w));
    guest.iter().any(|word| extra.starts_with(word))
        || (only_remaster && sound.iter().any(|word| word.starts_with("remaster")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Named;

    fn track(id: &str, name: &str, album: &str, seconds: u32) -> Arc<Track> {
        let named = |name: &str| Named {
            id: name.into(),
            name: name.into(),
        };
        Arc::new(Track {
            id: id.into(),
            name: name.into(),
            artists: vec![named("Artist")],
            album: named(album),
            duration_ms: seconds * 1000,
            cover_small: None,
            cover: None,
            cover_large: None,
        })
    }

    fn check(tracks: &[Arc<Track>], plays: &[Play], notes: &[Note]) -> Vec<Finding> {
        let ids: Vec<String> = tracks.iter().map(|track| track.id.clone()).collect();
        let tracks = tracks.iter().map(|track| (&*track.id, track)).collect();
        find(&ids, &tracks, plays, notes)
    }

    #[test]
    fn finds_the_same_recording_only() {
        let tracks = [
            track("single", "Song (feat. Guest)", "Song", 180),
            track("album", "Song", "Album", 181),
            track("live", "Song - Live", "Tour", 181),
            track("remix", "Song (Club Remix)", "Remixes", 180),
            track("long", "Song", "Extended", 300),
            track("old", "Other - Remastered 2011", "Best of", 200),
            track("older", "Other", "First", 200),
            track("album", "Song", "Album", 181),
        ];
        let plays = [Play {
            at: 1,
            id: "album".into(),
            ms: 60_000,
        }];
        let found = check(&tracks, &plays, &[]);
        let short: Vec<(usize, &str)> = found.iter().map(|f| (f.index, &*f.reason)).collect();
        // Das gehörte Album bleibt, die Single und der zweite Eintrag gehen.
        assert_eq!(
            short,
            [
                (0, "Also in here from “Album”"),
                (6, "Also in here from “Best of”"),
                (7, "In here twice"),
            ]
        );
        assert!(found.iter().all(|finding| finding.chosen));
    }

    #[test]
    fn finds_what_is_always_skipped() {
        let note = |id: &str, reaction| Note {
            at: 1,
            id: id.into(),
            reaction,
        };
        let mut notes = vec![note("bad", Reaction::Skipped); 4];
        notes.push(note("bad", Reaction::Finished));
        notes.extend(vec![note("mixed", Reaction::Skipped); 4]);
        notes.extend(vec![note("mixed", Reaction::Finished); 2]);
        notes.extend(vec![note("once", Reaction::Skipped); 2]);
        notes.extend(vec![note("elsewhere", Reaction::Skipped); 9]);
        let tracks = ["mixed", "bad", "once"].map(|id| track(id, id, id, 100));
        let found = check(&tracks, &[], &notes);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].index, &*found[0].reason),
            (1, "Skipped 4 of 5 times")
        );
        // Das ist Geschmackssache, darum ist es nicht gleich angekreuzt.
        assert!(!found[0].chosen);
    }
}
