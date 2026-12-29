//! Die Seite "Discover": sucht mit dem Geschmack (siehe `taste.rs`) nach neuer Musik.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};

use crate::{
    catalog::Catalog,
    history,
    library::Blocked,
    local,
    model::{Mix, Page, Route, Section, Track},
    settings,
    taste::{self, Note, Seed, Taste},
};

/// So viele neue Titel gibt es auf einmal.
const PICKS: usize = 40;
/// Von so vielen eigenen Titeln aus wird gesucht.
const SEEDS: usize = 18;
/// So viele alte Vorschläge kommen nicht noch einmal.
const REMEMBER: usize = 400;
const DAY: u64 = 24 * 60 * 60;
/// Was in dieser Zeit lief, sagt etwas über den Geschmack, aber nur die häufigsten Titel.
const TASTE_DAYS: u64 = 2 * 365;
const TASTE_TRACKS: usize = 2000;

/// Was sich die Suche während der Laufzeit merkt
#[derive(Default)]
pub struct Discovery {
    /// Immer nur eine Suche auf einmal
    turn: tokio::sync::Mutex<()>,
    blocked: Mutex<Blocked>,
    /// Vorgeschlagene Titel. Läuft einer davon als letzter, geht es mit Neuem weiter.
    suggested: Mutex<HashSet<String>>,
}

/// Die Vorschläge des Tages auf der Festplatte
#[derive(Serialize, Deserialize)]
struct Saved {
    day: u64,
    /// Der wievielte Satz an diesem Tag
    round: u64,
    page: Page,
    /// Schon einmal vorgeschlagen, das Neueste zuletzt
    shown: Vec<String>,
}

impl Saved {
    fn load() -> Option<Self> {
        let text = std::fs::read_to_string(settings::picks_file()).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn save(&self) {
        if let Ok(text) = serde_json::to_string(self) {
            let _ = std::fs::write(settings::picks_file(), text);
        }
    }
}

/// Alles Gelernte, mit den Titeln, aus denen es stammt
struct Knowledge {
    taste: Taste,
    liked: Vec<Arc<Track>>,
    plays: Vec<(Arc<Track>, usize)>,
}

impl Catalog {
    pub fn set_blocked(&self, blocked: Blocked) {
        *self.discovery.blocked.lock().unwrap() = blocked;
    }

    /// Neue Titel zum Geschmack. Sie bleiben einen Tag lang gleich, außer mit `again`.
    pub async fn discover(&self, again: bool) -> Result<Page, String> {
        let _turn = self.discovery.turn.lock().await;
        let today = history::now() / DAY;
        let saved = Saved::load();
        if let Some(saved) = &saved
            && saved.day == today
            && !again
        {
            let mut page = saved.page.clone();
            let rejected: HashSet<String> = taste::load()
                .into_iter()
                .filter(|note| note.reaction == taste::Reaction::Rejected)
                .map(|note| note.id)
                .collect();
            let mut tracks = page.tracks.to_vec();
            tracks.retain(|id| !rejected.contains(id));
            page.tracks = Arc::new(tracks);
            self.suggest(&page.tracks);
            return Ok(page);
        }
        let round = match &saved {
            Some(saved) if saved.day == today => saved.round + 1,
            _ => 0,
        };
        let mut shown = saved.map(|saved| saved.shown).unwrap_or_default();
        let page = self.search_new(today * 100 + round, &shown).await?;
        if page.tracks.is_empty() {
            return Ok(page);
        }
        self.suggest(&page.tracks);
        shown.extend(page.tracks.iter().cloned());
        shown.drain(..shown.len().saturating_sub(REMEMBER));
        Saved {
            day: today,
            round,
            page: page.clone(),
            shown,
        }
        .save();
        Ok(page)
    }

    fn suggest(&self, ids: &[String]) {
        let mut suggested = self.discovery.suggested.lock().unwrap();
        suggested.extend(ids.iter().cloned());
    }

    async fn search_new(&self, number: u64, shown: &[String]) -> Result<Page, String> {
        let mut random = fastrand::Rng::with_seed(number);
        let mut page = Page::new(Route::Mix(Mix::Discover), "Picked for you", "Discover");
        let known = self.learn().await?;
        let mut seeds = known
            .taste
            .seeds(&known.liked, &known.plays, SEEDS, &mut random);
        if seeds.is_empty() {
            page.subtitle = "Like a few songs first, then Rustify knows what to look for.".into();
            return Ok(page);
        }
        let mut tracks = self.look_around(&mut seeds).await?;
        for id in shown {
            tracks.remove(id);
        }
        let blocked = self.discovery.blocked.lock().unwrap().clone();
        tracks.retain(|_, track| !blocked.covers(track));

        let picks = known.taste.pick(&seeds, &tracks, PICKS, &mut random);
        let artists = known.taste.new_artists(&seeds, &tracks, 12);
        page.subtitle = "New songs that fit your taste".into();
        page.tracks = Arc::new(picks.iter().map(|pick| pick.id.clone()).collect());
        page.notes = picks
            .into_iter()
            .map(|pick| (pick.id, pick.because))
            .collect();
        page.after = vec![Section {
            title: "Artists you might like".into(),
            cards: self.artist_cards(&artists, 12).await.unwrap_or_default(),
            max_rows: 2,
        }];
        Ok(page)
    }

    /// Sammelt alles, was über den Geschmack bekannt ist.
    async fn learn(&self) -> Result<Knowledge, String> {
        let ids = self.liked_ids().await?;
        let liked = self.tracks(&ids).await?;
        // Ein alter Verlauf reicht weit zurück, aber der Geschmack ändert sich.
        let since = history::now().saturating_sub(TASTE_DAYS * DAY);
        let mut summary = history::summarize(&history::load(), since);
        summary.tracks.truncate(TASTE_TRACKS);
        let notes = taste::load();
        let mut wanted: Vec<String> = summary.tracks.iter().map(|(id, _)| id.clone()).collect();
        wanted.extend(notes.iter().map(|note| note.id.clone()));
        wanted.retain(|id| !local::is_local(id));
        let infos: HashMap<String, Arc<Track>> = self
            .tracks(&wanted)
            .await?
            .into_iter()
            .map(|track| (track.id.clone(), track))
            .collect();
        let plays: Vec<(Arc<Track>, usize)> = summary
            .tracks
            .iter()
            .filter_map(|(id, count)| Some((infos.get(id)?.clone(), *count)))
            .collect();
        let notes: Vec<(Arc<Track>, &Note)> = notes
            .iter()
            .filter_map(|note| Some((infos.get(&note.id)?.clone(), note)))
            .collect();
        let mut taste = Taste::learn(&liked, &plays, &notes, history::now());
        taste.remember_ids(ids.iter());
        Ok(Knowledge {
            taste,
            liked,
            plays,
        })
    }

    /// Holt zu jedem Startpunkt ähnliche Titel und deren Infos.
    async fn look_around(&self, seeds: &mut [Seed]) -> Result<HashMap<String, Arc<Track>>, String> {
        let ids: Vec<String> = seeds.iter().map(|seed| seed.track.clone()).collect();
        let lists: Vec<Result<Vec<String>, String>> = stream::iter(ids)
            .map(|id| self.similar(id))
            .buffered(4)
            .collect()
            .await;
        // Einzelne dürfen fehlen, alle nicht.
        if let Some(Err(message)) = lists.first()
            && lists.iter().all(Result::is_err)
        {
            return Err(message.clone());
        }
        for (seed, list) in seeds.iter_mut().zip(lists) {
            seed.similar = list.unwrap_or_default();
        }
        let mut seen = HashSet::new();
        let all: Vec<String> = seeds
            .iter()
            .flat_map(|seed| &seed.similar)
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect();
        let tracks = self.tracks(&all).await?;
        Ok(tracks
            .into_iter()
            .map(|track| (track.id.clone(), track))
            .collect())
    }

    /// Womit es nach dem letzten Titel weitergeht. Nach Vorschlägen kommt nur Neues.
    pub async fn go_on(&self, last: &str) -> Result<Vec<String>, String> {
        let similar = self.similar(last.to_string()).await?;
        let is_new = self.discovery.suggested.lock().unwrap().contains(last);
        let (Ok(known), Ok(tracks)) = (self.learn().await, self.tracks(&similar).await) else {
            return Ok(similar);
        };
        let ids: Vec<String> = tracks
            .iter()
            .filter(|track| known.taste.affinity(track) > -1.0)
            .filter(|track| !is_new || !known.taste.knows(track))
            .map(|track| track.id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(similar);
        }
        if is_new {
            self.suggest(&ids);
        }
        Ok(ids)
    }
}
