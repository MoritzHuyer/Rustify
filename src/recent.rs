//! Merkt sich, welche Playlists, Alben und Künstler zuletzt abgespielt wurden.
//! Daraus entsteht die Schnellwahl oben auf der Startseite.

use std::path::PathBuf;

use crate::{model::Card, settings};

const KEEP: usize = 12;

fn file() -> PathBuf {
    settings::data_dir().join("zuletzt-gespielt.json")
}

#[derive(Default)]
pub struct Recent {
    pub cards: Vec<Card>,
}

impl Recent {
    pub fn load() -> Self {
        let cards = std::fs::read(file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { cards }
    }

    /// Kommt ganz nach vorn. Liefert `false`, wenn es dort schon steht.
    fn put_first(&mut self, card: Card) -> bool {
        let same = self
            .cards
            .first()
            .is_some_and(|first| first.route == card.route && first.image == card.image);
        self.cards.retain(|other| other.route != card.route);
        self.cards.insert(0, card);
        self.cards.truncate(KEEP);
        !same
    }

    pub fn note(&mut self, card: Card) {
        if self.put_first(card)
            && let Ok(text) = serde_json::to_vec(&self.cards)
        {
            let _ = settings::replace_file(&file(), &text);
        }
    }

    pub fn clear(&mut self) {
        self.cards.clear();
        let _ = std::fs::remove_file(file());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Route;

    #[test]
    fn newest_first_without_duplicates() {
        let card = |id: usize| Card {
            route: Route::Album(id.to_string()),
            title: String::new(),
            subtitle: String::new(),
            image: None,
            round: false,
        };
        let mut recent = Recent::default();
        assert!(recent.put_first(card(1)));
        assert!(!recent.put_first(card(1)));
        recent.put_first(card(2));
        recent.put_first(card(1));
        let order: Vec<_> = recent.cards.iter().map(|c| c.route.clone()).collect();
        assert_eq!(order, [Route::Album("1".into()), Route::Album("2".into())]);
        (0..40).for_each(|id| {
            recent.put_first(card(id));
        });
        assert_eq!(recent.cards.len(), KEEP);
    }
}
