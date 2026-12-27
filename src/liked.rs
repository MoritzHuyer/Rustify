//! Welche Titel ein Herz haben. Das Herz selbst liegt im Spotify-Konto, hier steht nur,
//! was Rustify davon weiß.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::model::{Page, Route, plural, plural_titles};

/// So lange kann es dauern, bis eine Änderung in Spotifys Liste auftaucht.
const LAG: Duration = Duration::from_secs(120);

#[derive(Debug, Default, PartialEq)]
pub struct Liked {
    /// `None`: noch nicht geladen
    ids: Option<HashSet<String>>,
    /// Gerade erst geändert. Zählt mehr als eine vielleicht veraltete Liste.
    changes: HashMap<String, (bool, Instant)>,
}

impl Liked {
    pub fn is_known(&self) -> bool {
        self.ids.is_some()
    }

    pub fn has(&self, id: &str) -> bool {
        self.ids.as_ref().is_some_and(|ids| ids.contains(id))
    }

    pub fn loaded<'a>(&mut self, ids: impl Iterator<Item = &'a String>) {
        self.changes.retain(|_, (_, at)| at.elapsed() < LAG);
        let mut ids: HashSet<String> = ids.cloned().collect();
        for (id, (on, _)) in &self.changes {
            if *on {
                ids.insert(id.clone());
            } else {
                ids.remove(id);
            }
        }
        self.ids = Some(ids);
    }

    pub fn set(&mut self, id: &str, on: bool) {
        self.changes.insert(id.into(), (on, Instant::now()));
        if let Some(ids) = &mut self.ids {
            if on {
                ids.insert(id.into());
            } else {
                ids.remove(id);
            }
        }
    }

    /// Spotify hat die Änderung nicht angenommen.
    pub fn undo(&mut self, id: &str, on: bool) {
        self.set(id, !on);
        self.changes.remove(id);
    }

    /// Auf der Künstlerseite soll niemand stehen, dem man gerade nicht mehr folgt.
    pub fn update_cards(&self, page: &mut Page) {
        let mut count = 0;
        for section in &mut page.after {
            section.cards.retain(|card| match &card.route {
                Route::Artist(id) => !matches!(self.changes.get(id), Some((false, _))),
                _ => true,
            });
            count += section.cards.len();
        }
        page.subtitle = if count == 0 {
            "Follow an artist on their page and you'll find them here.".into()
        } else {
            format!("You're following {}", plural(count, "artist"))
        };
    }

    /// Bringt die Seite "Liked Songs" auf den neuesten Stand: Neues nach oben. Entferntes
    /// verschwindet nur mit `tidy`, sonst bliebe nach einem Fehlklick kein Herz zum Anklicken.
    pub fn update(&self, page: &mut Page, tidy: bool) {
        let mut tracks = page.tracks.to_vec();
        if tidy && self.is_known() {
            tracks.retain(|id| self.has(id));
        }
        let mut new: Vec<_> = self
            .changes
            .iter()
            .filter(|(id, (on, _))| *on && !page.tracks.contains(id))
            .collect();
        new.sort_by_key(|(_, (_, at))| std::cmp::Reverse(*at));
        tracks.splice(..0, new.into_iter().map(|(id, _)| id.clone()));
        if tracks != *page.tracks {
            page.subtitle = plural_titles(tracks.len());
            page.tracks = Arc::new(tracks);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Route;

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn keeps_new_hearts_when_spotify_is_behind() {
        let mut liked = Liked::default();
        assert!(!liked.is_known());
        liked.loaded(list(&["a", "b"]).iter());
        liked.set("c", true);
        liked.set("a", false);
        // Spotify kennt die Änderungen noch nicht.
        liked.loaded(list(&["a", "b"]).iter());
        assert!(liked.has("c") && liked.has("b") && !liked.has("a"));
        liked.undo("c", true);
        assert!(!liked.has("c"));
        liked.loaded(list(&["a", "b"]).iter());
        assert!(!liked.has("c"));
    }

    #[test]
    fn updates_the_page() {
        let mut liked = Liked::default();
        liked.loaded(list(&["a", "b"]).iter());
        let mut page = Page::new(Route::Liked, "Playlist", "Liked Songs");
        page.tracks = Arc::new(list(&["a", "b"]));
        liked.set("c", true);
        liked.set("a", false);
        liked.update(&mut page, false);
        assert_eq!(*page.tracks, list(&["c", "a", "b"]));
        liked.update(&mut page, true);
        assert_eq!(*page.tracks, list(&["c", "b"]));
        assert_eq!(page.subtitle, plural_titles(2));
    }
}
