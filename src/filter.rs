//! Suchen und Sortieren innerhalb einer Titelliste.

use std::{cmp::Ordering, collections::HashMap, rc::Rc, sync::Arc};

use crate::{
    history,
    model::{Page, Route, Track},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Original,
    Title,
    Artist,
    Album,
    Duration,
    MostHeard,
    NotHeard,
}

impl Sort {
    pub const ALL: [(Self, &str); 7] = [
        (Self::Original, "Custom order"),
        (Self::Title, "Title"),
        (Self::Artist, "Artist"),
        (Self::Album, "Album"),
        (Self::Duration, "Duration"),
        (Self::MostHeard, "Most played"),
        (Self::NotHeard, "Not played lately"),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(sort, _)| *sort == self)
            .map_or("", |(_, label)| label)
    }
}

type Tracks = HashMap<String, Arc<Track>>;

#[derive(Default)]
pub struct Filter {
    pub text: String,
    pub sort: Sort,
    /// Womit `shown` berechnet wurde
    key: Option<(Route, String, Sort, usize, usize)>,
    shown: Rc<Vec<usize>>,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        !self.text.trim().is_empty() || self.sort != Sort::Original
    }

    /// Welche Titel der Seite gezeigt werden. `None`: alle in normaler Reihenfolge.
    pub fn shown(&mut self, page: &Page, tracks: &Tracks) -> Option<Rc<Vec<usize>>> {
        if !self.is_active() {
            return None;
        }
        // Eigene Listen können sich ändern, darum zählt auch ihre Länge.
        let key = (
            page.route.clone(),
            self.text.clone(),
            self.sort,
            tracks.len(),
            page.tracks.len(),
        );
        if self.key.as_ref() != Some(&key) {
            let plays = match self.sort {
                Sort::MostHeard | Sort::NotHeard => history::load(),
                _ => Vec::new(),
            };
            let plays = history::by_track(&plays);
            self.shown = Rc::new(select(&page.tracks, tracks, &self.text, self.sort, &plays));
            self.key = Some(key);
        }
        Some(self.shown.clone())
    }
}

/// `plays`: wie oft und wann zuletzt gehört
fn select(
    ids: &[String],
    tracks: &Tracks,
    text: &str,
    sort: Sort,
    plays: &HashMap<&str, (usize, u64)>,
) -> Vec<usize> {
    // Jedes Wort muss irgendwo in Titel, Künstler oder Album vorkommen.
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    let mut shown: Vec<usize> = (0..ids.len())
        .filter(|index| {
            words.is_empty()
                || tracks.get(&ids[*index]).is_some_and(|track| {
                    let all = track.texts().collect::<Vec<_>>().join(" ").to_lowercase();
                    words.iter().all(|word| all.contains(word))
                })
        })
        .collect();

    let name = |track: &Track| match sort {
        Sort::Artist => track
            .artists
            .first()
            .map(|a| a.name.to_lowercase())
            .unwrap_or_default(),
        Sort::Album => track.album.name.to_lowercase(),
        _ => track.name.to_lowercase(),
    };
    match sort {
        Sort::Original => {}
        Sort::MostHeard => {
            let count = |i: &usize| plays.get(ids[*i].as_str()).map_or(0, |(count, _)| *count);
            shown.sort_by_key(|i| std::cmp::Reverse(count(i)));
        }
        // Noch nie Gehörtes steht ganz vorn.
        Sort::NotHeard => {
            shown.sort_by_key(|i| plays.get(ids[*i].as_str()).map_or(0, |(_, last)| *last));
        }
        Sort::Duration => shown.sort_by_key(|i| {
            tracks
                .get(&ids[*i])
                .map_or(u32::MAX, |track| track.duration_ms)
        }),
        _ => {
            let names: HashMap<usize, String> = shown
                .iter()
                .filter_map(|i| Some((*i, name(tracks.get(&ids[*i])?))))
                .collect();
            // Noch nicht geladene Titel kommen ans Ende.
            shown.sort_by(|a, b| match (names.get(a), names.get(b)) {
                (Some(a), Some(b)) => a.cmp(b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            });
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Named;

    fn track(id: &str, name: &str, artist: &str, duration_ms: u32) -> (String, Arc<Track>) {
        let track = Track {
            id: id.into(),
            name: name.into(),
            artists: vec![Named {
                id: String::new(),
                name: artist.into(),
            }],
            album: Named::default(),
            duration_ms,
            cover_small: None,
            cover: None,
            cover_large: None,
        };
        (id.into(), Arc::new(track))
    }

    #[test]
    fn finds_and_sorts_tracks() {
        let tracks: Tracks = [
            track("1", "Zebra", "Anna", 3),
            track("2", "affe", "Bert", 2),
            track("3", "Maus", "Änna", 1),
        ]
        .into();
        let ids = ["1", "2", "3", "fehlt"].map(String::from);
        let plays = [("2", (5, 100)), ("3", (1, 200))].into();
        assert_eq!(
            select(&ids, &tracks, "", Sort::Original, &plays),
            [0, 1, 2, 3]
        );
        assert_eq!(
            select(&ids, &tracks, "ANNA zeb", Sort::Original, &plays),
            [0]
        );
        assert_eq!(select(&ids, &tracks, "änna", Sort::Original, &plays), [2]);
        assert_eq!(select(&ids, &tracks, "", Sort::Title, &plays), [1, 2, 0, 3]);
        assert_eq!(
            select(&ids, &tracks, "", Sort::Duration, &plays),
            [2, 1, 0, 3]
        );
        assert_eq!(
            select(&ids, &tracks, "", Sort::MostHeard, &plays),
            [1, 2, 0, 3]
        );
        assert_eq!(
            select(&ids, &tracks, "", Sort::NotHeard, &plays),
            [0, 3, 1, 2]
        );
        assert!(select(&ids, &tracks, "gibt es nicht", Sort::Title, &plays).is_empty());
    }
}
