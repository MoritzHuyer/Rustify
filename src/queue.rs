//! Warteschlange mit Zufallswiedergabe und Wiederholen.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Value, json};

use crate::{history, model::Repeat};

/// So lange gilt ein Titel beim Mischen als "gerade erst gehört".
const FRESH: f64 = 14.0 * 24.0 * 60.0 * 60.0;

#[derive(Default)]
pub struct Queue {
    tracks: Vec<String>,
    /// Reihenfolge, in der `tracks` gespielt wird
    order: Vec<usize>,
    position: usize,
    /// Vom Nutzer eingereiht, kommt vor dem Rest der Liste dran
    extra: VecDeque<String>,
    /// Läuft gerade ein eingereihter Titel?
    extra_current: Option<String>,
    /// Werden übersprungen, außer man klickt sie selbst an
    pub blocked: HashSet<String>,
    /// Wann ein Titel zuletzt gehört wurde. Frisch Gehörtes kommt beim Mischen später dran.
    pub heard: HashMap<String, u64>,
    pub shuffle: bool,
    pub repeat: Repeat,
}

impl Queue {
    /// Neue Liste spielen. Ohne `start` beginnt sie vorn (oder zufällig).
    pub fn start(&mut self, tracks: Vec<String>, start: Option<usize>) {
        self.extra_current = None;
        self.order = (0..tracks.len()).collect();
        self.tracks = tracks;
        self.position = match start {
            Some(start) => start.min(self.tracks.len().saturating_sub(1)),
            None => {
                if self.shuffle {
                    self.mix(0);
                }
                let free = |place: &usize| !self.is_blocked(&self.tracks[self.order[*place]]);
                (0..self.tracks.len()).find(free).unwrap_or(0)
            }
        };
        if self.shuffle && !self.tracks.is_empty() {
            self.shuffle_around_current();
        }
    }

    /// Alles, was zum Weiterhören nach einem Neustart nötig ist.
    pub fn save(&self) -> Value {
        json!({
            "titel": self.tracks,
            "reihenfolge": self.order,
            "platz": self.position,
            "eingereiht": self.extra,
            "laeuft_eingereiht": self.extra_current,
            "zufall": self.shuffle,
            "wiederholen": match self.repeat {
                Repeat::Off => 0,
                Repeat::All => 1,
                Repeat::One => 2,
            },
        })
    }

    /// `None`, wenn die Daten unvollständig oder kaputt sind.
    pub fn restore(value: &Value) -> Option<Self> {
        let texts = |value: &Value| -> Option<Vec<String>> {
            value
                .as_array()?
                .iter()
                .map(|text| Some(text.as_str()?.to_string()))
                .collect()
        };
        let tracks = texts(&value["titel"])?;
        let order: Vec<usize> = value["reihenfolge"]
            .as_array()?
            .iter()
            .map(|index| Some(index.as_u64()? as usize))
            .collect::<Option<_>>()?;
        // Jeder Titel muss genau einmal vorkommen.
        let mut sorted = order.clone();
        sorted.sort_unstable();
        let position = value["platz"].as_u64()? as usize;
        if !sorted.into_iter().eq(0..tracks.len()) || position >= tracks.len() {
            return None;
        }
        Some(Self {
            tracks,
            order,
            position,
            extra: texts(&value["eingereiht"])?.into(),
            extra_current: value["laeuft_eingereiht"].as_str().map(String::from),
            blocked: HashSet::new(),
            heard: HashMap::new(),
            shuffle: value["zufall"].as_bool()?,
            repeat: match value["wiederholen"].as_u64()? {
                1 => Repeat::All,
                2 => Repeat::One,
                _ => Repeat::Off,
            },
        })
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.order.clear();
        self.position = 0;
        self.extra.clear();
        self.extra_current = None;
    }

    /// Titel einreihen: `next` ganz vorn, sonst hinter die schon eingereihten.
    pub fn add(&mut self, tracks: Vec<String>, next: bool) {
        if next {
            for track in tracks.into_iter().rev() {
                self.extra.push_front(track);
            }
        } else {
            self.extra.extend(tracks);
        }
    }

    /// Ähnliche Titel hinten anhängen, damit die Musik nicht aufhört.
    /// `last` prüft, ob noch dieselbe Liste läuft. Was schon darin steht, kommt nicht noch einmal.
    pub fn extend(&mut self, last: &str, tracks: Vec<String>) {
        if self.last() != Some(last) {
            return;
        }
        let mut known: HashSet<String> = self.tracks.iter().cloned().collect();
        for id in tracks {
            if !self.is_blocked(&id) && known.insert(id.clone()) {
                self.order.push(self.tracks.len());
                self.tracks.push(id);
            }
        }
    }

    /// Der Titel ganz am Ende der Liste
    pub fn last(&self) -> Option<&str> {
        self.at(self.order.len().checked_sub(1)?)
    }

    /// Ist die Liste bald zu Ende?
    pub fn runs_out(&self) -> bool {
        self.repeat == Repeat::Off && self.following().take(3).count() < 3
    }

    /// Die nächsten Titel, zuerst die eingereihten.
    pub fn upcoming(&self, limit: usize) -> Vec<String> {
        self.following()
            .map(|(_, id)| id)
            .take(limit)
            .cloned()
            .collect()
    }

    /// Alles, was noch kommt, ohne Gesperrtes. Die Nummer zählt das Gesperrte mit.
    fn following(&self) -> impl Iterator<Item = (usize, &String)> {
        let rest = self
            .order
            .iter()
            .skip(self.position + 1)
            .map(|index| &self.tracks[*index]);
        self.extra
            .iter()
            .chain(rest)
            .enumerate()
            .filter(|(_, id)| !self.is_blocked(id))
    }

    pub fn is_blocked(&self, id: &str) -> bool {
        self.blocked.contains(id)
    }

    pub fn extra_len(&self) -> usize {
        self.extra.iter().filter(|id| !self.is_blocked(id)).count()
    }

    /// Direkt zu einem der nächsten Titel springen. Die Nummer wird geprüft,
    /// weil sich die Liste seit dem Klick geändert haben kann.
    pub fn jump(&mut self, index: usize, id: &str) -> bool {
        let Some(index) = self.find_upcoming(index, id) else {
            return false;
        };
        if index < self.extra.len() {
            self.extra.drain(..index);
            self.extra_current = self.extra.pop_front();
        } else {
            self.extra_current = None;
            self.position += 1 + index - self.extra.len();
        }
        true
    }

    pub fn remove(&mut self, index: usize, id: &str) {
        let Some(index) = self.find_upcoming(index, id) else {
            return;
        };
        if index < self.extra.len() {
            self.extra.remove(index);
        } else {
            let removed = self
                .order
                .remove(self.position + 1 + index - self.extra.len());
            self.tracks.remove(removed);
            for other in &mut self.order {
                *other -= usize::from(*other > removed);
            }
        }
    }

    fn find_upcoming(&self, index: usize, id: &str) -> Option<usize> {
        self.following()
            .nth(index)
            .filter(|(_, track)| *track == id)
            .map(|(index, _)| index)
    }

    pub fn current(&self) -> Option<&str> {
        self.extra_current
            .as_deref()
            .or_else(|| self.at(self.position))
    }

    /// Welcher Titel kommt als Nächstes? `auto`: der aktuelle ist von selbst zu Ende.
    #[cfg(test)]
    fn peek_next(&self, auto: bool) -> Option<&str> {
        self.at(self.next_position(auto)?)
    }

    pub fn advance(&mut self, auto: bool) -> bool {
        if auto && self.repeat == Repeat::One && self.current().is_some() {
            return true;
        }
        while let Some(track) = self.extra.pop_front() {
            if !self.is_blocked(&track) {
                self.extra_current = Some(track);
                return true;
            }
        }
        match self.next_position(auto) {
            Some(position) => {
                self.extra_current = None;
                // Ist beim Wiederholen alles einmal gelaufen, wird neu gemischt.
                self.position = if self.shuffle && position <= self.position {
                    self.mix_again()
                } else {
                    position
                };
                true
            }
            None => false,
        }
    }

    pub fn go_back(&mut self) {
        // Nach einem eingereihten Titel geht es zu dem zurück, der davor lief.
        if self.extra_current.take().is_none() {
            let before = (0..self.position).rev();
            let free = before
                .into_iter()
                .find(|p| self.at(*p).is_some_and(|id| !self.is_blocked(id)));
            self.position = free.unwrap_or(self.position);
        }
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if self.order.is_empty() {
            return;
        }
        if self.shuffle {
            self.shuffle_around_current();
        } else {
            self.position = self.order[self.position];
            self.order.sort_unstable();
        }
    }

    pub fn cycle_repeat(&mut self) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
    }

    fn at(&self, position: usize) -> Option<&str> {
        self.order
            .get(position)
            .map(|index| self.tracks[*index].as_str())
    }

    fn next_position(&self, auto: bool) -> Option<usize> {
        let count = self.order.len();
        if count > 0 && auto && self.repeat == Repeat::One {
            return Some(self.position);
        }
        let around = self.repeat != Repeat::Off;
        (self.position + 1..=self.position + count)
            .take_while(|position| around || *position < count)
            .map(|position| position % count)
            .find(|position| self.at(*position).is_some_and(|id| !self.is_blocked(id)))
    }

    /// Mischt alles ab diesem Platz. Was in den letzten Tagen lief, rutscht eher nach hinten.
    fn mix(&mut self, from: usize) {
        let now = history::now();
        let mut places: Vec<(f64, usize)> = self.order[from..]
            .iter()
            .map(|index| {
                let heard = self.heard.get(&self.tracks[*index]);
                let age = heard.map_or(FRESH, |at| now.saturating_sub(*at) as f64);
                (fastrand::f64() + (1.0 - age / FRESH).max(0.0), *index)
            })
            .collect();
        places.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (place, (_, index)) in self.order[from..].iter_mut().zip(places) {
            *place = index;
        }
    }

    /// Neue Runde: alles neu mischen, aber nicht mit dem eben gehörten Titel anfangen.
    fn mix_again(&mut self) -> usize {
        let last = self.order[self.position];
        self.mix(0);
        let end = self.order.len() - 1;
        if self.order[0] == last {
            self.order.swap(0, end);
        }
        let free = |place: &usize| self.at(*place).is_some_and(|id| !self.is_blocked(id));
        (0..=end).find(free).unwrap_or(0)
    }

    /// Aktueller Titel bleibt vorn, alle anderen werden gemischt.
    fn shuffle_around_current(&mut self) {
        let current = self.order[self.position];
        self.order.swap(0, self.position);
        self.mix(1);
        debug_assert_eq!(self.order[0], current);
        self.position = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(start: Option<usize>, shuffle: bool) -> Queue {
        let mut queue = Queue {
            shuffle,
            ..Default::default()
        };
        queue.start(["a", "b", "c", "d"].map(String::from).to_vec(), start);
        queue
    }

    #[test]
    fn plays_in_order_and_stops_at_the_end() {
        let mut q = queue(Some(2), false);
        assert_eq!(q.current(), Some("c"));
        assert!(q.advance(true));
        assert_eq!(q.current(), Some("d"));
        assert!(!q.advance(true));
        assert_eq!(q.current(), Some("d"));
    }

    #[test]
    fn shuffle_starts_a_new_round_with_a_new_order() {
        let mut q = queue(None, true);
        q.repeat = Repeat::All;
        for _ in 0..50 {
            let mut round = vec![q.current().unwrap().to_string()];
            for _ in 0..3 {
                assert!(q.advance(true));
                round.push(q.current().unwrap().to_string());
            }
            let last = round.last().cloned();
            round.sort();
            assert_eq!(round, ["a", "b", "c", "d"]);
            assert!(q.advance(true));
            assert_ne!(q.current().map(String::from), last);
        }
    }

    #[test]
    fn shuffle_plays_fresh_tracks_later() {
        let mut late = 0;
        for _ in 0..200 {
            let mut q = Queue {
                shuffle: true,
                heard: [("a".to_string(), history::now())].into(),
                ..Default::default()
            };
            q.start(["a", "b", "c", "d"].map(String::from).to_vec(), None);
            late += usize::from(q.last() == Some("a"));
        }
        assert_eq!(late, 200);
    }

    #[test]
    fn extends_only_the_list_it_was_meant_for() {
        let mut q = queue(Some(1), false);
        assert!(q.runs_out());
        q.extend("andere", vec!["x".into()]);
        assert_eq!(q.upcoming(9), ["c", "d"]);
        q.blocked.insert("y".into());
        q.extend("d", ["b", "x", "x", "y", "z"].map(String::from).into());
        assert_eq!(q.upcoming(9), ["c", "d", "x", "z"]);
        assert!(!q.runs_out());
    }

    #[test]
    fn repeat_modes() {
        let mut q = queue(Some(3), false);
        q.cycle_repeat(); // alle
        assert_eq!(q.peek_next(true), Some("a"));
        q.cycle_repeat(); // einen
        assert_eq!(q.peek_next(true), Some("d"));
        assert_eq!(q.peek_next(false), Some("a")); // "Weiter" springt trotzdem
    }

    #[test]
    fn shuffle_plays_every_track_once_and_can_be_undone() {
        let mut q = queue(Some(1), true);
        assert_eq!(q.current(), Some("b"));
        let mut heard = vec![q.current().unwrap().to_string()];
        while q.advance(true) {
            heard.push(q.current().unwrap().to_string());
        }
        heard.sort();
        assert_eq!(heard, ["a", "b", "c", "d"]);

        let mut q = queue(Some(1), true);
        q.toggle_shuffle();
        assert_eq!(q.current(), Some("b"));
        assert_eq!(q.peek_next(true), Some("c"));
    }

    #[test]
    fn queued_tracks_come_first_and_the_list_continues_after_them() {
        let mut q = queue(Some(0), false);
        q.add(vec!["x".into()], false);
        q.add(vec!["y".into()], false);
        q.add(vec!["jetzt".into()], true);
        assert_eq!(q.upcoming(10), ["jetzt", "x", "y", "b", "c", "d"]);
        q.toggle_shuffle();
        q.toggle_shuffle();
        assert!(q.advance(true));
        assert_eq!(q.current(), Some("jetzt"));
        q.remove(0, "y"); // falsche Nummer: nichts passiert
        q.remove(0, "x");
        assert_eq!(q.upcoming(10), ["y", "b", "c", "d"]);
        assert!(q.jump(2, "c")); // Eingereihtes bleibt erhalten
        assert_eq!(q.current(), Some("c"));
        assert_eq!(q.upcoming(10), ["y", "d"]);
        q.advance(false);
        q.go_back();
        assert_eq!(q.current(), Some("c"));
        // Eine neue Liste behält das Eingereihte
        q.add(vec!["z".into()], false);
        q.start(vec!["neu".into()], None);
        assert_eq!(
            (q.current(), q.upcoming(9)),
            (Some("neu"), vec!["z".to_string()])
        );
    }

    #[test]
    fn removing_from_a_shuffled_list_keeps_the_rest() {
        let mut q = queue(Some(1), true);
        let next = q.upcoming(1).remove(0);
        q.remove(0, &next);
        assert_eq!(q.current(), Some("b"));
        let mut rest = q.upcoming(9);
        rest.sort();
        let mut expected = vec!["a", "c", "d"];
        expected.retain(|id| *id != next);
        assert_eq!(rest, expected);
        q.toggle_shuffle();
        assert_eq!(q.current(), Some("b"));
    }

    #[test]
    fn survives_saving_and_rejects_broken_data() {
        let mut q = queue(Some(1), true);
        q.add(vec!["x".into(), "y".into()], false);
        q.advance(true);
        q.cycle_repeat();
        let saved = q.save();
        let restored = Queue::restore(&saved).unwrap();
        assert_eq!(restored.current(), Some("x"));
        assert_eq!(restored.upcoming(9), q.upcoming(9));
        assert_eq!((restored.shuffle, restored.repeat), (true, Repeat::All));

        for (field, wrong) in [
            ("platz", json!(99)),
            ("reihenfolge", json!([0, 0, 1, 2])),
            ("reihenfolge", json!([0, 1])),
            ("titel", json!([1, 2, 3, 4])),
        ] {
            let mut broken = saved.clone();
            broken[field] = wrong;
            assert!(Queue::restore(&broken).is_none(), "{field}");
        }
        assert!(Queue::restore(&Value::Null).is_none());
    }

    #[test]
    fn skips_blocked_tracks() {
        let mut q = queue(Some(0), false);
        q.blocked = ["b", "x"].map(String::from).into();
        q.add(vec!["x".into(), "y".into()], false);
        assert_eq!(q.upcoming(9), ["y", "c", "d"]);
        assert_eq!(q.extra_len(), 1);
        q.remove(1, "c"); // die Nummern zählen ohne Gesperrtes
        assert_eq!(q.upcoming(9), ["y", "d"]);
        assert!(q.advance(true));
        assert_eq!(q.current(), Some("y"));
        assert!(q.jump(0, "d"));
        q.go_back();
        assert_eq!(q.current(), Some("a"));
        q.repeat = Repeat::All;
        q.advance(true);
        assert_eq!(q.current(), Some("d"));

        // Selbst angeklickt läuft auch Gesperrtes, sonst nicht.
        q.start(vec!["b".into(), "c".into()], Some(0));
        assert_eq!(q.current(), Some("b"));
        for shuffle in [false, true] {
            q.shuffle = shuffle;
            q.start(vec!["b".into(), "c".into(), "x".into()], None);
            assert_eq!(q.current(), Some("c"));
        }
        q.start(vec!["b".into(), "x".into()], None);
        assert!(!q.advance(true));
    }

    #[test]
    fn empty_queue_is_harmless() {
        let mut q = Queue {
            shuffle: true,
            repeat: Repeat::All,
            ..Default::default()
        };
        q.start(Vec::new(), None);
        q.toggle_shuffle();
        q.go_back();
        assert!(!q.advance(true));
        assert_eq!(q.current(), None);
    }
}
