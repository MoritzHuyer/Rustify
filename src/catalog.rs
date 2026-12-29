//! Holt Künstler, Alben, Playlists und Titel von Spotify und baut daraus Seiten.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{StreamExt, TryStreamExt, stream};
use librespot_core::{SpotifyUri, session::Session, spotify_id::SpotifyId};
use librespot_metadata::{
    self as metadata, Metadata,
    album::AlbumType,
    image::{ImageSize, Images},
};
use librespot_protocol::{
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    playlist4_external::{MetaItem, SelectedListContent},
};
use protobuf::{CodedInputStream, CodedOutputStream, EnumOrUnknown, Message, rt::WireType};
use reqwest::{
    Method,
    header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderValue},
};

use crate::{
    cleanup,
    discover::Discovery,
    history,
    library::{Blocked, Library},
    local,
    model::{
        ArtistInfo, Card, Fact, Lyrics, Mix, Named, Page, Period, Recap, Route, Section,
        SongDetails, Track, plural, plural_titles,
    },
    smart,
    taste::{self, song_name},
};

const BATCH: usize = 100;
const PLAYLIST: &str = "spotify:playlist:";
/// So viele der neuesten Lieblingssongs bestimmen, welche Künstler "deine" sind.
const TASTE: usize = 500;
/// So viele Titel hat ein Mix.
const MIX: usize = 50;
/// Mit weniger verschiedenen Titeln lohnt sich ein Mix aus dem Verlauf noch nicht.
const MIN_PLAYED: usize = 6;
const DAY: u64 = 24 * 60 * 60;
/// Höchstens so viele verschiedene Titel schlägt der Rückblick nach.
const RECAP_TRACKS: usize = 1500;
const SIMILAR_WAIT: Duration = Duration::from_millis(1500);
const STREAMS_WAIT: Duration = Duration::from_millis(1500);

type TrackCache = Arc<Mutex<HashMap<String, Arc<Track>>>>;

#[derive(Clone)]
pub struct Catalog {
    session: Session,
    tracks: TrackCache,
    pub(crate) discovery: Arc<Discovery>,
}

impl Catalog {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            tracks: TrackCache::default(),
            discovery: Arc::default(),
        }
    }

    pub fn set_session(&mut self, session: Session) {
        self.session = session;
    }

    pub async fn page(&self, route: Route) -> Result<Page, String> {
        match route.clone() {
            Route::Home => self.home().await,
            Route::Search(query) => self.search(route, &query).await,
            Route::Liked => self.liked(route).await,
            Route::News => self.news().await,
            Route::Artists => self.followed_artists().await,
            Route::Stats(period) => self.stats(period).await,
            Route::Mix(Mix::Discover) => self.discover(false).await,
            Route::Mix(mix) => self.mix(mix).await,
            Route::Smart(id) => self.smart(route, &id).await,
            Route::Cleanup(of) => self.cleanup(route, *of).await,
            Route::Own(_) | Route::Local | Route::Blocked | Route::Settings => {
                Err("This page only exists in the window.".into())
            }
            Route::Artist(id) => self.artist(route, &id).await,
            Route::Album(id) => self.album(route, &id).await,
            Route::Playlist(id) => self.playlist(route, &id).await,
        }
    }

    /// Titel-Infos in der gewünschten Reihenfolge. Bekannte kommen aus dem Zwischenspeicher.
    pub async fn tracks(&self, ids: &[String]) -> Result<Vec<Arc<Track>>, String> {
        let missing: Vec<SpotifyUri> = {
            let cache = self.tracks.lock().unwrap();
            ids.iter()
                .filter(|id| !cache.contains_key(*id))
                .filter_map(|id| track_uri(id))
                .collect()
        };
        let loaded = self
            .batch::<metadata::Track>(ExtensionKind::TRACK_V4, &missing)
            .await?;
        let mut cache = self.tracks.lock().unwrap();
        for (id, track) in loaded {
            cache.insert(id.clone(), Arc::new(convert_track(id, &track)));
        }
        let known = |id: &String| cache.get(id).cloned().or_else(|| local::track(id));
        Ok(ids.iter().filter_map(known).collect())
    }

    pub fn known_track(&self, id: &str) -> Option<Arc<Track>> {
        self.tracks.lock().unwrap().get(id).cloned()
    }

    /// Titel, deren Infos schon da sind, und die Nummern der übrigen.
    pub fn known_tracks(&self, ids: &[String]) -> (Vec<Arc<Track>>, Vec<String>) {
        let cache = self.tracks.lock().unwrap();
        let (mut known, mut unknown) = (Vec::new(), Vec::new());
        for id in ids {
            match cache.get(id).cloned().or_else(|| local::track(id)) {
                Some(track) => known.push(track),
                // Eigene Dateien kennt Spotify nicht, da lohnt das Nachfragen nicht.
                None if local::is_local(id) => {}
                None => unknown.push(id.clone()),
            }
        }
        (known, unknown)
    }

    /// Alle eigenen Playlists für die Seitenleiste.
    pub async fn playlists(&self) -> Result<Vec<Card>, String> {
        let mut lists: Vec<(String, Option<Card>)> = Vec::new();
        loop {
            let bytes = self
                .session
                .spclient()
                .get_rootlist(lists.len(), Some(BATCH))
                .await
                .map_err(load_error)?;
            let list = SelectedListContent::parse_from_bytes(&bytes).map_err(load_error)?;
            let items = &list.contents.items;
            let infos = &list.contents.meta_items;
            lists.extend(items.iter().enumerate().map(|(index, item)| {
                let uri = item.uri().to_string();
                let card = infos.get(index).and_then(|info| ready_card(&uri, info));
                (uri, card)
            }));
            if items.is_empty() || lists.len() >= list.length() as usize {
                break;
            }
        }
        // Nur was in der Übersicht fehlt, muss einzeln geholt werden.
        let ready = lists.iter().filter(|(_, card)| card.is_some()).count();
        log::info!("Playlists: {} insgesamt, {ready} sofort", lists.len());
        let cards = stream::iter(lists)
            .map(|(uri, card)| async move {
                match (card, uri.strip_prefix(PLAYLIST)) {
                    (Some(card), _) => Some(card),
                    (None, Some(id)) => self.playlist_card(id.into()).await.ok().flatten(),
                    (None, None) => None,
                }
            })
            .buffered(6)
            .filter_map(|card| async { card })
            .collect()
            .await;
        Ok(cards)
    }

    /// Leere Listen (auch Spotifys "DJ") haben nichts zum Abspielen und werden ausgelassen.
    async fn playlist_card(&self, id: String) -> Result<Option<Card>, String> {
        let playlist = self.fetch_playlist(&id).await?;
        let count = track_ids(playlist.contents.items.iter().map(|item| &item.id)).len();
        if count == 0 {
            return Ok(None);
        }
        let image = self.playlist_image(&playlist).await;
        Ok(Some(Card {
            route: Route::Playlist(id),
            title: playlist.name().to_string(),
            subtitle: format!("Playlist · {}", plural_titles(count)),
            image,
            round: false,
        }))
    }

    async fn home(&self) -> Result<Page, String> {
        let mut page = Page::new(Route::Home, "", "");
        // Künstler und Alben aus den neuesten Lieblingssongs
        let liked = self.liked_ids().await.unwrap_or_default();
        let recent = self
            .tracks(&liked[..liked.len().min(BATCH)])
            .await
            .unwrap_or_default();
        let artists: Vec<Named> = most_common(recent.iter().filter_map(|t| t.artists.first()));
        let (cards, news, similar) = futures_util::join!(
            self.artist_cards(&artists, 12),
            self.news(),
            self.like_one_of(&artists)
        );
        let section = |title: &str, cards: Vec<Card>, max_rows: usize| Section {
            title: title.into(),
            cards,
            max_rows,
        };
        page.before = vec![section("Made for you", mix_cards(!liked.is_empty()), 2)];
        // Alles, was in den letzten Wochen herauskam, das Neueste zuerst
        let fresh = news.map(|news| news.after).unwrap_or_default();
        let fresh = fresh.into_iter().flat_map(|part| part.cards);
        page.after = vec![section(
            "New from your artists",
            fresh.take(12).collect(),
            1,
        )];
        page.after.extend(similar);
        page.after.extend([
            section("Your artists", cards?, 1),
            section("Albums from your Liked Songs", album_cards(&recent, 12), 1),
        ]);
        Ok(page)
    }

    /// "More like …": jeden Tag ein anderer der eigenen Künstler
    async fn like_one_of(&self, artists: &[Named]) -> Option<Section> {
        let artists = &artists[..artists.len().min(10)];
        let loaded = self.load_artists(artists).await.ok()?;
        let known: HashSet<&str> = artists.iter().map(|artist| artist.id.as_str()).collect();
        let day = (history::now() / DAY) as usize;
        let artist = artists.get(day.checked_rem(artists.len())?)?;
        let mut similar = self.similar_artists(loaded.get(&artist.id)?).await;
        similar.retain(|other| !known.contains(other.id.as_str()));
        Some(Section {
            title: format!("More like {}", artist.name),
            cards: self.artist_cards(&similar, 12).await.ok()?,
            max_rows: 1,
        })
    }

    /// Ähnliche Künstler. Spotify nennt sie oft nicht, dann zählt, wer in den Listen zu den
    /// beliebtesten Titeln am häufigsten vorkommt.
    async fn similar_artists(&self, artist: &metadata::Artist) -> Vec<Named> {
        let related = named_artists(&artist.related);
        if !related.is_empty() {
            return related;
        }
        let country = self.session.country();
        let mut seeds = track_ids(artist.top_tracks.for_country(&country).iter());
        seeds.truncate(3);
        let ids = take_turns(self.similar_lists(seeds).await);
        let tracks = self.tracks(&ids).await.unwrap_or_default();
        let mut similar = most_common(tracks.iter().flat_map(|track| &track.artists));
        similar.retain(|other| other.name != artist.name);
        similar
    }

    async fn search(&self, route: Route, query: &str) -> Result<Page, String> {
        let encoded: String = form_urlencoded::byte_serialize(query.as_bytes()).collect();
        let ids = self.context(&format!("spotify:search:{encoded}")).await?;
        let tracks = self.tracks(&ids).await?;

        // Passt der Name genau zur Suche, steht der Künstler ganz vorn.
        let wanted = query.trim().to_lowercase();
        let mut artists = most_common(tracks.iter().flat_map(|t| &t.artists));
        artists.sort_by_key(|artist| {
            let name = artist.name.to_lowercase();
            if name == wanted {
                0
            } else if name.contains(&wanted) {
                1
            } else {
                2
            }
        });

        let mut page = Page::new(route, "", format!("Results for “{query}”"));
        if tracks.is_empty() {
            page.subtitle = "Nothing found. Try a different search.".into();
            return Ok(page);
        }
        page.before = vec![Section {
            title: "Artists".into(),
            cards: self.artist_cards(&artists, 8).await?,
            max_rows: 1,
        }];
        page.tracks_title = "Songs".into();
        page.tracks = Arc::new(tracks.iter().map(|t| t.id.clone()).collect());
        page.after = vec![Section {
            title: "Albums".into(),
            cards: album_cards(&tracks, 12),
            max_rows: 2,
        }];
        Ok(page)
    }

    /// Die eigenen Künstler nach den neuesten Lieblingssongs, die häufigsten zuerst.
    async fn own_artists(&self, limit: usize) -> Result<Vec<Named>, String> {
        let liked = self.liked_ids().await?;
        let tracks = self.tracks(&liked[..liked.len().min(TASTE)]).await?;
        let mut artists = most_common(tracks.iter().flat_map(|track| &track.artists));
        artists.truncate(limit);
        Ok(artists)
    }

    async fn load_artists(
        &self,
        artists: &[Named],
    ) -> Result<HashMap<String, metadata::Artist>, String> {
        let uris: Vec<SpotifyUri> = artists
            .iter()
            .filter_map(|artist| parse_id(&artist.id).ok())
            .map(|id| SpotifyUri::Artist { id })
            .collect();
        self.batch(ExtensionKind::ARTIST_V4, &uris).await
    }

    /// Was die eigenen Künstler in den letzten drei Monaten veröffentlicht haben.
    async fn news(&self) -> Result<Page, String> {
        const DAY_MS: i64 = 24 * 60 * 60 * 1000;
        let artists = self.own_artists(60).await?;
        let loaded = self.load_artists(&artists).await?;
        let mut seen = HashSet::new();
        let releases: Vec<SpotifyUri> = loaded
            .values()
            .flat_map(|artist| artist.albums_current().chain(artist.singles_current()))
            .filter(|uri| uri.to_id().is_ok_and(|id| seen.insert(id)))
            .cloned()
            .collect();
        let albums = self
            .batch::<metadata::Album>(ExtensionKind::ALBUM_V4, &releases)
            .await?;
        let now = history::now() as i64 * 1000;
        let mut fresh: Vec<(i64, String, metadata::Album)> = albums
            .into_iter()
            .map(|(id, album)| (now - album.date.as_timestamp_ms(), id, album))
            .filter(|(age, ..)| (0..=90 * DAY_MS).contains(age))
            .collect();
        fresh.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.name.cmp(&b.2.name)));

        let mut page = Page::new(Route::News, "", "New releases");
        page.subtitle = if fresh.is_empty() {
            "Your artists haven't released anything in the last three months.".into()
        } else {
            "New music from the artists in your Liked Songs".into()
        };
        let mut sections =
            ["This week", "Last 30 days", "Last three months"].map(|title| Section {
                title: title.into(),
                cards: Vec::new(),
                max_rows: usize::MAX,
            });
        // Manche Veröffentlichungen gibt es doppelt, z. B. mit und ohne Schimpfwörter.
        let mut names = HashSet::new();
        for (age, id, album) in fresh {
            let artists: Vec<&str> = album.artists.iter().map(|a| a.name.as_str()).collect();
            let artists = artists.join(", ");
            if !names.insert((album.name.to_lowercase(), artists.to_lowercase())) {
                continue;
            }
            let section = if age < 7 * DAY_MS {
                0
            } else {
                usize::from(age >= 30 * DAY_MS) + 1
            };
            let date = album.date.as_utc();
            let month = date.month().to_string();
            sections[section].cards.push(Card {
                route: Route::Album(id),
                title: album.name.clone(),
                subtitle: format!("{} {} · {artists}", &month[..3], date.day()),
                image: image_url(&album.covers, ImageSize::DEFAULT),
                round: false,
            });
        }
        page.after = sections.into();
        Ok(page)
    }

    async fn mix(&self, mix: Mix) -> Result<Page, String> {
        // Den ganzen Tag über bleibt der Mix gleich.
        let day = history::now() / DAY;
        let mut random = fastrand::Rng::with_seed(day * 10 + mix.number());
        let liked = self.liked_ids().await?;
        let mut known: HashSet<String> = liked.iter().cloned().collect();
        let plays = history::load();

        let ids = match mix {
            Mix::Repeat | Mix::Past => played(&plays, mix),
            Mix::Daytime(_) => {
                // Was sonst um diese Zeit läuft, aufgefüllt mit Ähnlichem
                let mut own = played(&plays, mix);
                own.truncate(MIX / 2);
                let mut seeds = own.clone();
                seeds.retain(|id| !local::is_local(id));
                random.shuffle(&mut seeds);
                seeds.truncate(3);
                let mut lists = self.similar_lists(seeds).await;
                random.shuffle(&mut own);
                lists.insert(0, own);
                take_turns(lists)
            }
            Mix::Forgotten => {
                let heard: HashSet<&str> = plays.iter().map(|play| play.id.as_str()).collect();
                let old = if liked.len() > 3 * MIX {
                    &liked[liked.len() / 3..]
                } else {
                    &liked[..]
                };
                let mut old: Vec<String> = old
                    .iter()
                    .filter(|id| !heard.contains(id.as_str()))
                    .cloned()
                    .collect();
                random.shuffle(&mut old);
                old
            }
            Mix::Gems => {
                let artists = self.own_artists(40).await?;
                let loaded = self.load_artists(&artists).await?;
                let country = self.session.country();
                let mut lists: Vec<Vec<String>> = artists
                    .iter()
                    .filter_map(|artist| loaded.get(&artist.id))
                    .map(|artist| track_ids(artist.top_tracks.for_country(&country).iter()))
                    .collect();
                random.shuffle(&mut lists);
                take_turns(lists)
            }
            // Hat eine eigene Seite (siehe `discover.rs`)
            Mix::Discover => Vec::new(),
        };

        let ids: Vec<String> = if !matches!(mix, Mix::Gems) {
            ids.into_iter().take(MIX).collect()
        } else {
            // Schon gespeicherte Titel auch dann auslassen, wenn es eine andere Fassung ist.
            let saved = self.tracks(&liked[..liked.len().min(TASTE)]).await?;
            let mut names: HashSet<String> = saved.iter().map(|track| song_name(track)).collect();
            let fresh: Vec<String> = ids
                .into_iter()
                .filter(|id| known.insert(id.clone()))
                .take(4 * MIX)
                .collect();
            self.tracks(&fresh)
                .await?
                .iter()
                .filter(|track| names.insert(song_name(track)))
                .map(|track| track.id.clone())
                .take(MIX)
                .collect()
        };

        let mut page = Page::new(Route::Mix(mix), "Today's mix", mix.title());
        page.subtitle = if ids.is_empty() {
            "Listen a little more, then this one fills up.".into()
        } else {
            format!("{} · {}", mix.description(), plural_titles(ids.len()))
        };
        page.tracks = Arc::new(ids);
        Ok(page)
    }

    async fn similar_lists(&self, seeds: Vec<String>) -> Vec<Vec<String>> {
        stream::iter(seeds)
            .map(|id| self.similar(id))
            .buffered(3)
            .filter_map(|list| async { list.ok() })
            .collect()
            .await
    }

    /// Titel, die zu diesem passen
    pub async fn similar(&self, id: String) -> Result<Vec<String>, String> {
        let Route::Playlist(id) = self.radio(&id).await? else {
            return Ok(Vec::new());
        };
        let playlist = self.fetch_playlist(&id).await?;
        Ok(track_ids(
            playlist.contents.items.iter().map(|item| &item.id),
        ))
    }

    pub async fn blocked(&self, blocked: &Blocked) -> Result<Page, String> {
        let mut page = Page::new(Route::Blocked, "", "Blocked");
        page.subtitle = if *blocked == Blocked::default() {
            "Nothing is blocked. Right-click a song or artist to block it."
        } else {
            "Rustify skips these when playing. Right-click to unblock."
        }
        .into();
        page.before = vec![Section {
            title: "Artists".into(),
            cards: self.artist_cards(&blocked.artists, usize::MAX).await?,
            max_rows: usize::MAX,
        }];
        page.tracks_title = "Songs".into();
        page.tracks = Arc::new(blocked.tracks.clone());
        Ok(page)
    }

    /// Eine schlaue Liste, frisch nach ihrer Regel gefüllt
    async fn smart(&self, route: Route, id: &str) -> Result<Page, String> {
        let library = Library::load();
        let list = library.smart(id);
        let list = list.ok_or("This playlist doesn't exist anymore.")?;
        let liked = match list.rule.source {
            smart::Source::Liked => self.liked_ids().await?,
            smart::Source::Heard => Vec::new(),
        };
        let plays = history::load();
        let mut ids = list.rule.choose(&liked, &plays, history::now());
        // Eigene Dateien, die es inzwischen nicht mehr gibt
        ids.retain(|id| !local::is_local(id) || local::track(id).is_some());

        let mut page = Page::new(route, "Smart playlist", list.name.clone());
        page.subtitle = if ids.is_empty() {
            format!("{} · no songs fit right now", list.rule.describe())
        } else {
            format!("{} · {}", list.rule.describe(), plural_titles(ids.len()))
        };
        let heard = history::by_track(&plays);
        let note = |id: &String| match heard.get(&**id) {
            Some((count, last)) => {
                let last = history::format_day(*last);
                format!("{} · {last}", plural(*count, "play"))
            }
            None => "Never".into(),
        };
        page.notes = ids.iter().map(|id| (id.clone(), note(id))).collect();
        page.tracks = Arc::new(ids);
        Ok(page)
    }

    /// Was sich in einer Playlist aufräumen lässt
    async fn cleanup(&self, route: Route, of: Route) -> Result<Page, String> {
        let (name, ids) = match &of {
            Route::Liked => ("Liked Songs".to_string(), self.liked_ids().await?),
            Route::Own(id) => {
                let library = Library::load();
                let list = library.list(id);
                let list = list.ok_or("This playlist doesn't exist anymore.")?;
                (list.name.clone(), list.tracks.clone())
            }
            Route::Playlist(id) => {
                let page = self.playlist(of.clone(), id).await?;
                (page.title, page.tracks.to_vec())
            }
            _ => return Err("This page can't be cleaned up.".into()),
        };
        let tracks = self.tracks(&ids).await?;
        let tracks: HashMap<&str, &Arc<Track>> = tracks.iter().map(|t| (&*t.id, t)).collect();
        let found = cleanup::find(&ids, &tracks, &history::load(), &taste::load());

        let mut page = Page::new(route, "", format!("Clean up “{name}”"));
        let checked = with_commas(ids.len() as u64);
        page.subtitle = if found.is_empty() {
            format!("Checked {checked} songs. Nothing to clean up here.")
        } else {
            format!("Checked {checked} songs and found {}.", found.len())
        };
        // Der Name der Playlist, für die Rückfrage und die Kopie
        page.artists = vec![Named {
            id: String::new(),
            name,
        }];
        page.tracks = Arc::new(ids);
        page.cleanup = Some(found);
        Ok(page)
    }

    /// Rückblick auf das, was auf diesem PC gehört wurde.
    async fn stats(&self, period: Period) -> Result<Page, String> {
        let plays = history::load();
        let since = period
            .seconds()
            .map_or(0, |seconds| history::now().saturating_sub(seconds));
        let recent = history::summarize(&plays, since);

        let mut page = Page::new(Route::Stats(period), "", "Your recap");
        if recent.plays == 0 {
            page.subtitle = if plays.is_empty() {
                "Play a few songs and your favorites will show up here."
            } else {
                "You didn't play anything in Rustify during this time."
            }
            .into();
            return Ok(page);
        }
        page.subtitle = if history::has_import() {
            "From Rustify and your Spotify history. It stays on this PC."
        } else {
            "Only what you play in Rustify counts. It stays on this PC."
        }
        .into();
        // Der gleich lange Zeitraum davor, falls der Verlauf überhaupt so weit zurückreicht
        let before = period.seconds().and_then(|seconds| {
            let start = since.saturating_sub(seconds);
            let first = plays.iter().map(|play| play.at).min()?;
            (first <= start).then(|| history::summarize_between(&plays, start, since))
        });

        let top = &recent.tracks[..recent.tracks.len().min(RECAP_TRACKS)];
        let ids: Vec<String> = top.iter().map(|(id, _)| id.clone()).collect();
        let tracks = self.tracks(&ids).await?;
        let counts: HashMap<&str, usize> = top.iter().map(|(id, n)| (&**id, *n)).collect();
        let heard = |id: &str| {
            let ms = recent.time.get(id).copied().unwrap_or(0);
            (counts.get(id).copied().unwrap_or(0), ms)
        };
        // Künstler und Alben nach Name, denn eigene Dateien haben keine Nummer.
        let mut artists: HashMap<&Named, (usize, u64)> = HashMap::new();
        let mut albums: HashMap<&Named, (usize, u64, &Arc<Track>)> = HashMap::new();
        for track in &tracks {
            let (count, ms) = heard(&track.id);
            if let Some(artist) = track.artists.first() {
                let entry = artists.entry(artist).or_default();
                *entry = (entry.0 + count, entry.1 + ms);
            }
            if !track.album.id.is_empty() {
                let entry = albums.entry(&track.album).or_insert((0, 0, track));
                (entry.0, entry.1) = (entry.0 + count, entry.1 + ms);
            }
        }
        let most = artists.iter().max_by_key(|(_, heard)| **heard);
        let most = most.map_or(String::new(), |(artist, _)| {
            format!("Most: {}", artist.name)
        });
        page.recap = Some(Recap {
            facts: facts(
                &plays,
                since,
                &recent,
                before.as_ref(),
                (artists.len(), most),
            ),
            activity: history::activity(&plays, period),
            habits: history::habits(&plays, since),
        });

        let mut artists: Vec<_> = artists
            .into_iter()
            .filter(|(artist, _)| !artist.id.is_empty() && artist.name != local::UNKNOWN_ARTIST)
            .collect();
        artists.sort_by(|(a, a_heard), (b, b_heard)| {
            b_heard.cmp(a_heard).then_with(|| a.name.cmp(&b.name))
        });
        let names: Vec<Named> = artists.iter().map(|(a, _)| (*a).clone()).collect();
        let mut cards = self.artist_cards(&names, 10).await?;
        for (rank, (card, (_, heard))) in cards.iter_mut().zip(&artists).enumerate() {
            card.title = format!("{}. {}", rank + 1, card.title);
            card.subtitle = format_heard(heard.0, heard.1);
        }
        let mut albums: Vec<_> = albums.into_iter().collect();
        albums.sort_by(|(a, a_heard), (b, b_heard)| {
            let by_plays = (b_heard.0, b_heard.1).cmp(&(a_heard.0, a_heard.1));
            by_plays.then_with(|| a.name.cmp(&b.name))
        });
        let album_cards = albums.iter().take(10).enumerate();
        let album_cards = album_cards.map(|(rank, (album, (count, ms, track)))| Card {
            route: Route::Album(album.id.clone()),
            title: format!("{}. {}", rank + 1, album.name),
            subtitle: format_heard(*count, *ms),
            image: track.cover.clone(),
            round: false,
        });
        let section = |title: &str, cards| Section {
            title: title.into(),
            cards,
            max_rows: 1,
        };
        page.before = vec![section("Top artists", cards)];
        page.tracks_title = "Top songs".into();
        let songs = tracks.iter().take(50);
        page.tracks = Arc::new(songs.clone().map(|track| track.id.clone()).collect());
        let old_ranks: Option<HashMap<&str, usize>> = before.as_ref().map(|before| {
            let ranks = before.tracks.iter().enumerate();
            ranks.map(|(rank, (id, _))| (&**id, rank)).collect()
        });
        page.notes = songs
            .enumerate()
            .map(|(rank, track)| {
                let (count, ms) = heard(&track.id);
                let mut note = format_heard(count, ms);
                if let Some(ranks) = &old_ranks {
                    note += &match ranks.get(&*track.id) {
                        None => "  ·  new".into(),
                        Some(old) if *old > rank => format!("  ·  ↑ {}", old - rank),
                        Some(old) if *old < rank => format!("  ·  ↓ {}", rank - old),
                        Some(_) => String::new(),
                    };
                }
                (track.id.clone(), note)
            })
            .collect();
        page.after = vec![
            section("Top albums", album_cards.collect()),
            section("Recently played", self.recently_played(&plays).await?),
        ];
        Ok(page)
    }

    /// Was zuletzt lief, jeder Titel nur einmal
    async fn recently_played(&self, plays: &[history::Play]) -> Result<Vec<Card>, String> {
        let mut seen = HashSet::new();
        let latest = plays.iter().rev().filter(|play| seen.insert(&play.id));
        let latest: Vec<&history::Play> = latest.take(10).collect();
        let ids: Vec<String> = latest.iter().map(|play| play.id.clone()).collect();
        let tracks = self.tracks(&ids).await?;
        let cards = latest.into_iter().filter_map(|play| {
            let track = tracks.iter().find(|track| track.id == play.id)?;
            Some(Card {
                route: if local::is_local(&track.id) {
                    Route::Local
                } else {
                    Route::Album(track.album.id.clone())
                },
                title: track.name.clone(),
                subtitle: history::format_moment(play.at),
                image: track.cover.clone(),
                round: false,
            })
        });
        Ok(cards.collect())
    }

    /// Songtext. `None`: Für diesen Titel gibt es keinen.
    pub async fn lyrics(&self, id: &str) -> Result<Option<Lyrics>, String> {
        match self.session.spclient().get_lyrics(&parse_id(id)?).await {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)
                .ok()
                .and_then(|v| parse_lyrics(&v))),
            Err(e) if e.kind == librespot_core::error::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(load_error(e)),
        }
    }

    /// Playlist mit ähnlichen Titeln, von Spotify zusammengestellt.
    pub async fn radio(&self, id: &str) -> Result<Route, String> {
        let uri = track_uri(id).ok_or("Invalid Spotify ID")?;
        let bytes = self
            .session
            .spclient()
            .get_radio_for_track(&uri)
            .await
            .map_err(load_error)?;
        String::from_utf8_lossy(&bytes)
            .split("spotify:playlist:")
            .nth(1)
            .map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect::<String>()
            })
            .filter(|id| !id.is_empty())
            .map(Route::Playlist)
            .ok_or_else(|| "There's no radio for this song.".into())
    }

    async fn liked(&self, route: Route) -> Result<Page, String> {
        let ids = self.liked_ids().await?;
        let mut page = Page::new(route, "Playlist", "Liked Songs");
        page.subtitle = plural_titles(ids.len());
        page.tracks = Arc::new(ids);
        Ok(page)
    }

    pub async fn liked_ids(&self) -> Result<Vec<String>, String> {
        self.context(&format!(
            "spotify:user:{}:collection",
            self.session.username()
        ))
        .await
    }

    /// Setzt oder entfernt das Herz bei Spotify.
    pub async fn like(&self, id: &str, on: bool) -> Result<(), String> {
        let uri = track_uri(id).and_then(|uri| uri.to_uri().ok());
        let uri = uri.ok_or("This song can't be saved.")?;
        let user = self.session.username();
        let body = write_request(&user, "collection", &uri, on, history::now());
        self.collection("write", &body).await.map(drop)
    }

    /// Folgt einem Künstler oder nicht mehr.
    pub async fn follow(&self, id: &str, on: bool) -> Result<(), String> {
        parse_id(id)?;
        let uri = format!("spotify:artist:{id}");
        let user = self.session.username();
        let body = write_request(&user, "artist", &uri, on, history::now());
        self.collection("write", &body).await.map(drop)
    }

    /// Wem man auf Spotify folgt, zuletzt Gefolgte zuerst
    pub async fn followed_ids(&self) -> Result<Vec<String>, String> {
        let mut found: Vec<(i32, String)> = Vec::new();
        let mut next = String::new();
        // Mehr als ein paar Tausend Künstler hat niemand, das schützt vor einer Endlosschleife.
        for _ in 0..20 {
            let request = page_request(&self.session.username(), "artist", &next);
            let answer = self.collection("paging", &request).await?;
            let (items, token) = read_page(&answer).ok_or("Couldn't read your artists.")?;
            found.extend(items);
            if token.is_empty() || token == next {
                break;
            }
            next = token;
        }
        found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        Ok(found.into_iter().map(|(_, id)| id).collect())
    }

    async fn followed_artists(&self) -> Result<Page, String> {
        let ids = self.followed_ids().await?;
        let uris: Vec<SpotifyUri> = ids
            .iter()
            .filter_map(|id| parse_id(id).ok())
            .map(|id| SpotifyUri::Artist { id })
            .collect();
        let loaded: HashMap<String, metadata::Artist> =
            self.batch(ExtensionKind::ARTIST_V4, &uris).await?;
        let cards = ids.into_iter().filter_map(|id| {
            let artist = loaded.get(&id)?;
            Some(Card {
                route: Route::Artist(id),
                title: artist.name.clone(),
                subtitle: "Artist".into(),
                image: portrait(artist),
                round: true,
            })
        });
        let mut page = Page::new(Route::Artists, "", "Artists");
        page.after = vec![Section {
            title: String::new(),
            cards: cards.collect(),
            max_rows: usize::MAX,
        }];
        Ok(page)
    }

    /// Fragt oder ändert, was im Spotify-Konto gespeichert ist.
    async fn collection(&self, what: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        let format = HeaderValue::from_static("application/vnd.collection-v2.spotify.proto");
        let headers = HeaderMap::from_iter([(CONTENT_TYPE, format.clone()), (ACCEPT, format)]);
        let path = format!("/collection/v2/{what}");
        self.session
            .spclient()
            .request(&Method::POST, &path, Some(headers), Some(body))
            .await
            .map(|bytes| bytes.to_vec())
            .map_err(load_error)
    }

    async fn artist(&self, route: Route, id: &str) -> Result<Page, String> {
        let uri = SpotifyUri::Artist { id: parse_id(id)? };
        let artist = metadata::Artist::get(&self.session, &uri)
            .await
            .map_err(load_error)?;

        let albums: Vec<SpotifyUri> = artist.albums_current().cloned().collect();
        let singles: Vec<SpotifyUri> = artist.singles_current().cloned().collect();
        let all: Vec<SpotifyUri> = albums.iter().chain(&singles).cloned().collect();
        // Auf die ähnlichen Künstler wartet die Seite nur kurz.
        let similar = async {
            let similar = self.similar_artists(&artist).await;
            self.artist_cards(&similar, 12).await.unwrap_or_default()
        };
        let (loaded, similar) = futures_util::join!(
            self.batch::<metadata::Album>(ExtensionKind::ALBUM_V4, &all),
            tokio::time::timeout(SIMILAR_WAIT, similar)
        );
        let loaded = loaded?;
        let newest_first = |uris: &[SpotifyUri]| {
            let mut list: Vec<(String, &metadata::Album)> = uris
                .iter()
                .filter_map(|uri| uri.to_id().ok())
                .filter_map(|id| loaded.get(&id).map(|album| (id, album)))
                .collect();
            list.sort_by_key(|(_, album)| std::cmp::Reverse(album.date.as_timestamp_ms()));
            list
        };
        let (albums, singles) = (newest_first(&albums), newest_first(&singles));
        let cards = |list: &[(String, &metadata::Album)]| {
            list.iter()
                .map(|(id, album)| Card {
                    route: Route::Album(id.clone()),
                    title: album.name.clone(),
                    subtitle: album.date.year().to_string(),
                    image: image_url(&album.covers, ImageSize::DEFAULT),
                    round: false,
                })
                .collect::<Vec<_>>()
        };

        let mut page = Page::new(route, "Artist", artist.name.clone());
        page.subtitle = format!(
            "{} · {} and EPs",
            plural(albums.len(), "album"),
            plural(singles.len(), "single")
        );
        page.image = portrait(&artist);
        page.about = biography(&artist);
        page.tracks_title = "Popular".into();
        page.tracks = Arc::new(track_ids(
            artist
                .top_tracks
                .for_country(&self.session.country())
                .iter(),
        ));
        page.notes = self.stream_notes(&page.tracks).await;
        page.more_tracks = track_ids(albums.iter().flat_map(|(_, album)| album.tracks()));
        page.after = vec![
            Section {
                title: "Albums".into(),
                cards: cards(&albums),
                max_rows: usize::MAX,
            },
            Section {
                title: "Singles and EPs".into(),
                cards: cards(&singles),
                max_rows: usize::MAX,
            },
            Section {
                title: "Similar artists".into(),
                cards: similar.unwrap_or_default(),
                max_rows: 1,
            },
        ];
        Ok(page)
    }

    /// Kurzfassung fürs Fach rechts
    pub async fn artist_info(&self, artist: Named) -> Result<ArtistInfo, String> {
        let loaded = self.load_artists(std::slice::from_ref(&artist)).await?;
        let Some(found) = loaded.get(&artist.id) else {
            return Err("Couldn't load this artist.".into());
        };
        let releases: Vec<SpotifyUri> = found
            .albums_current()
            .chain(found.singles_current())
            .cloned()
            .collect();
        let newest = self
            .batch::<metadata::Album>(ExtensionKind::ALBUM_V4, &releases)
            .await?
            .into_iter()
            .max_by_key(|(_, album)| album.date.as_timestamp_ms())
            .map(|(id, album)| Card {
                route: Route::Album(id),
                title: album.name.clone(),
                subtitle: format!("Newest release · {}", album.date.year()),
                image: image_url(&album.covers, ImageSize::DEFAULT),
                round: false,
            });
        Ok(ArtistInfo {
            image: portrait(found),
            about: biography(found),
            similar: self
                .artist_cards(&self.similar_artists(found).await, 4)
                .await
                .unwrap_or_default(),
            newest,
            artist,
        })
    }

    pub async fn details(&self, id: &str) -> Result<SongDetails, String> {
        let missing = || "Couldn't load the details.".to_string();
        let uri = track_uri(id).ok_or_else(missing)?;
        let tracks = self
            .batch::<metadata::Track>(ExtensionKind::TRACK_V4, &[uri])
            .await?;
        let track = tracks.into_values().next().ok_or_else(missing)?;
        let (own, album) = ([id.to_string()], [track.album.id.clone()]);
        let (streams, albums) = futures_util::join!(
            self.streams(&own),
            self.batch::<metadata::Album>(ExtensionKind::ALBUM_V4, &album)
        );
        let album = albums?.into_values().next().ok_or_else(missing)?;
        let ids = track_ids(album.tracks());
        let (plays, last_played) = history::plays_of(&history::load(), id);
        Ok(SongDetails {
            id: id.into(),
            kind: match album.album_type {
                AlbumType::SINGLE => "Single",
                AlbumType::EP => "EP",
                AlbumType::COMPILATION => "Compilation",
                _ => "Album",
            },
            // Manche Titel haben auf dem Album eine andere Nummer. Dann gilt, was am Titel steht.
            number: ids
                .iter()
                .position(|other| other == id)
                .map_or(track.number.max(0) as usize, |index| index + 1),
            total: ids.len(),
            released: release_date(album.date.as_utc().date()),
            label: album.label.clone(),
            copyright: album
                .copyrights
                .first()
                .map_or(String::new(), |copyright| copyright.text.clone()),
            streams: streams.get(id).copied(),
            popularity: track.popularity.clamp(0, 100) as u32,
            explicit: track.is_explicit,
            plays,
            last_played,
        })
    }

    async fn album(&self, route: Route, id: &str) -> Result<Page, String> {
        let uri = SpotifyUri::Album { id: parse_id(id)? };
        let album = metadata::Album::get(&self.session, &uri)
            .await
            .map_err(load_error)?;
        let tracks = track_ids(album.tracks());
        let mut page = Page::new(route, "Album", album.name.clone());
        page.notes = self.stream_notes(&tracks).await;
        page.artists = named_artists(&album.artists);
        page.subtitle = format!("{} · {}", album.date.year(), plural_titles(tracks.len()));
        page.image = image_url(&album.covers, ImageSize::DEFAULT);
        page.tracks = Arc::new(tracks);
        Ok(page)
    }

    async fn playlist(&self, route: Route, id: &str) -> Result<Page, String> {
        let playlist = self.fetch_playlist(id).await?;
        let tracks = track_ids(playlist.contents.items.iter().map(|item| &item.id));
        let mut page = Page::new(route, "Playlist", playlist.name());
        page.subtitle = plural_titles(tracks.len());
        page.image = self.playlist_image(&playlist).await;
        page.tracks = Arc::new(tracks);
        Ok(page)
    }

    async fn fetch_playlist(&self, id: &str) -> Result<metadata::Playlist, String> {
        let uri = SpotifyUri::Playlist {
            id: parse_id(id)?,
            user: None,
        };
        metadata::Playlist::get(&self.session, &uri)
            .await
            .map_err(load_error)
    }

    /// Eigenes Playlist-Bild, sonst das Cover des ersten Titels.
    async fn playlist_image(&self, playlist: &metadata::Playlist) -> Option<String> {
        let sizes = &playlist.attributes.picture_sizes;
        let size = sizes
            .iter()
            .find(|s| s.target_name == "default")
            .or(sizes.first());
        if let Some(size) = size.filter(|s| s.url.starts_with("https://")) {
            return Some(size.url.clone());
        }
        let first = track_ids(playlist.contents.items.iter().take(1).map(|item| &item.id));
        self.tracks(&first).await.ok()?.first()?.cover.clone()
    }

    pub async fn artist_cards(&self, artists: &[Named], limit: usize) -> Result<Vec<Card>, String> {
        let artists = &artists[..artists.len().min(limit)];
        let loaded = self.load_artists(artists).await?;
        Ok(artists
            .iter()
            .map(|artist| Card {
                route: Route::Artist(artist.id.clone()),
                title: artist.name.clone(),
                subtitle: "Artist".into(),
                image: loaded.get(&artist.id).and_then(portrait),
                round: true,
            })
            .collect())
    }

    /// Titelnummern einer Spotify-Liste (Suche, Lieblingssongs).
    async fn context(&self, uri: &str) -> Result<Vec<String>, String> {
        let context = self
            .session
            .spclient()
            .get_context(uri)
            .await
            .map_err(load_error)?;
        Ok(context
            .pages
            .iter()
            .flat_map(|page| &page.tracks)
            .filter_map(|track| track.uri().strip_prefix("spotify:track:"))
            .map(String::from)
            .collect())
    }

    /// Lädt viele Einträge mit wenigen Anfragen.
    async fn batch<T: Metadata>(
        &self,
        kind: ExtensionKind,
        uris: &[SpotifyUri],
    ) -> Result<HashMap<String, T>, String> {
        let parse = |(uri, bytes): (SpotifyUri, Vec<u8>)| {
            let message = T::Message::parse_from_bytes(&bytes).ok()?;
            Some((uri.to_id().ok()?, T::parse(&message, &uri).ok()?))
        };
        let loaded = self.raw_batch(kind, uris).await?;
        Ok(loaded.into_iter().filter_map(parse).collect())
    }

    /// Wie oft diese Titel auf Spotify gehört wurden. Was Spotify nicht verrät, fehlt.
    async fn streams(&self, ids: &[String]) -> HashMap<String, u64> {
        let uris: Vec<SpotifyUri> = ids.iter().filter_map(|id| track_uri(id)).collect();
        let loading = self.raw_batch(ExtensionKind::ON_PLATFORM_REPUTATION_TRAIT, &uris);
        // Die Zahlen sind eine Zugabe, darauf wartet eine Seite nicht lange.
        let loaded = tokio::time::timeout(STREAMS_WAIT, loading).await;
        let parse =
            |(uri, bytes): (SpotifyUri, Vec<u8>)| Some((uri.to_id().ok()?, stream_count(&bytes)?));
        let loaded = loaded
            .unwrap_or_else(|_| Ok(Vec::new()))
            .unwrap_or_default();
        loaded.into_iter().filter_map(parse).collect()
    }

    /// Dasselbe als fertiger Text für die Spalte neben den Titeln
    async fn stream_notes(&self, ids: &[String]) -> HashMap<String, String> {
        let streams = self.streams(ids).await;
        let text = |(id, count)| (id, with_commas(count));
        streams.into_iter().map(text).collect()
    }

    /// Fragt eine Art von Infos zu vielen Dingen auf einmal ab.
    async fn raw_batch(
        &self,
        kind: ExtensionKind,
        uris: &[SpotifyUri],
    ) -> Result<Vec<(SpotifyUri, Vec<u8>)>, String> {
        let request = |chunk: &[SpotifyUri]| {
            let entity_request = chunk
                .iter()
                .filter_map(|uri| uri.to_uri().ok())
                .map(|entity_uri| EntityRequest {
                    entity_uri,
                    query: vec![ExtensionQuery {
                        extension_kind: EnumOrUnknown::new(kind),
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect();
            BatchedEntityRequest {
                entity_request,
                ..Default::default()
            }
        };
        let requests: Vec<_> = uris.chunks(BATCH).map(request).collect();
        let responses: Vec<_> = stream::iter(requests)
            .map(|request| async {
                self.session
                    .spclient()
                    .get_extended_metadata(request)
                    .await
                    .map_err(load_error)
            })
            .buffer_unordered(4)
            .try_collect()
            .await?;
        let answers = responses
            .into_iter()
            .flat_map(|response| response.extended_metadata)
            .flat_map(|list| list.extension_data);
        Ok(answers
            .filter_map(|data| {
                let content = data.extension_data.into_option()?;
                Some((SpotifyUri::from_uri(&data.entity_uri).ok()?, content.value))
            })
            .collect())
    }
}

/// Die Zahl der Streams steht in Feld 3 der Antwort.
fn stream_count(bytes: &[u8]) -> Option<u64> {
    let mut input = CodedInputStream::from_bytes(bytes);
    while let Some(tag) = input.read_raw_tag_or_eof().ok()? {
        // Feldnummer und Art: 3 << 3 | 0
        if tag == 24 {
            return input.read_uint64().ok().filter(|count| *count > 0);
        }
        input.skip_field(WireType::new(tag & 7)?).ok()?;
    }
    None
}

/// 1234567 wird zu "1,234,567".
pub fn with_commas(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// Playlist-Kachel aus der Übersicht. `None`: Name, Bild oder Titel fehlen dort.
fn ready_card(uri: &str, info: &MetaItem) -> Option<Card> {
    let id = uri.strip_prefix(PLAYLIST)?;
    let sizes = &info.attributes.picture_size;
    let image = sizes
        .iter()
        .find(|size| size.target_name() == "default")
        .or(sizes.first())
        .map(|size| size.url().to_string())
        .filter(|url| url.starts_with("https://"))?;
    if info.attributes.name().is_empty() || info.length() <= 0 {
        return None;
    }
    Some(Card {
        route: Route::Playlist(id.into()),
        title: info.attributes.name().into(),
        subtitle: format!("Playlist · {}", plural_titles(info.length() as usize)),
        image: Some(image),
        round: false,
    })
}

fn parse_lyrics(value: &serde_json::Value) -> Option<Lyrics> {
    let lyrics = &value["lyrics"];
    let lines: Vec<(u32, String)> = lyrics["lines"]
        .as_array()?
        .iter()
        .filter_map(|line| {
            let ms = line["startTimeMs"]
                .as_str()
                .and_then(|ms| ms.parse().ok())
                .unwrap_or(0);
            Some((ms, line["words"].as_str()?.trim().to_string()))
        })
        .collect();
    let synced = lyrics["syncType"]
        .as_str()
        .is_some_and(|sync| sync != "UNSYNCED");
    lines
        .iter()
        .any(|(_, words)| !words.is_empty())
        .then_some(Lyrics { lines, synced })
}

/// "12 plays · 41 min"
fn format_heard(plays: usize, ms: u64) -> String {
    let time = history::format_duration(ms);
    format!("{} · {time}", plural(plays, "play"))
}

/// Die Zahlen oben im Rückblick
fn facts(
    plays: &[history::Play],
    since: u64,
    recent: &history::Summary,
    before: Option<&history::Summary>,
    (artists, most): (usize, String),
) -> Vec<Fact> {
    let habits = history::habits(plays, since);
    let first = plays.iter().map(|play| play.at).min().unwrap_or(since);
    let days = (history::now().saturating_sub(since.max(first)) / DAY).max(1);
    let daily = history::format_duration(recent.total_ms / days);
    let time_note = before
        .and_then(|before| change(recent.total_ms, before.total_ms))
        .unwrap_or(format!("{daily} a day"));
    let plays_note = before
        .and_then(|before| change(recent.plays as u64, before.plays as u64))
        .unwrap_or(format!("{} a day", (recent.plays as u64 / days).max(1)));
    let again = 100 - recent.tracks.len() * 100 / recent.plays.max(1);
    let (best_day, best_ms) = history::best_day(plays, since).unwrap_or_default();
    // Bei sehr langen Verläufen werden nicht alle Titel nachgeschlagen.
    let more = if recent.tracks.len() > RECAP_TRACKS {
        "+"
    } else {
        ""
    };
    let fact = |label: &str, value: String, note: String| Fact {
        label: label.into(),
        value,
        note,
    };
    vec![
        fact("Time", history::format_duration(recent.total_ms), time_note),
        fact("Plays", with_commas(recent.plays as u64), plays_note),
        fact(
            "Songs",
            with_commas(recent.tracks.len() as u64),
            format!("{again}% repeats"),
        ),
        fact(
            "Artists",
            format!("{}{more}", with_commas(artists as u64)),
            most,
        ),
        fact("Best day", history::format_duration(best_ms), best_day),
        fact(
            "Streak",
            plural(habits.streak, "day"),
            format!("Longest: {}", plural(habits.longest, "day")),
        ),
    ]
}

/// Verglichen mit dem Zeitraum davor
fn change(now: u64, before: u64) -> Option<String> {
    let percent = (now * 100).checked_div(before)?;
    Some(match percent {
        100 => "Same as before".into(),
        101.. => format!("{}% more than before", percent - 100),
        _ => format!("{}% less than before", 100 - percent),
    })
}

fn load_error(error: impl std::fmt::Display) -> String {
    format!("Couldn't load this from Spotify: {error}")
}

fn parse_id(id: &str) -> Result<SpotifyId, String> {
    SpotifyId::from_base62(id).map_err(|_| "Invalid Spotify ID".to_string())
}

fn track_uri(id: &str) -> Option<SpotifyUri> {
    parse_id(id).ok().map(|id| SpotifyUri::Track { id })
}

fn encode(fill: impl Fn(&mut CodedOutputStream) -> protobuf::Result<()>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut out = CodedOutputStream::vec(&mut bytes);
    // In den Speicher zu schreiben kann nicht fehlschlagen.
    let _ = fill(&mut out).and_then(|()| out.flush());
    drop(out);
    bytes
}

/// Bitte an Spotify, etwas im Konto zu speichern oder zu entfernen. `set`: "collection" für
/// Lieblingssongs, "artist" für Künstler, denen man folgt
fn write_request(user: &str, set: &str, uri: &str, on: bool, now: u64) -> Vec<u8> {
    let item = encode(|out| {
        out.write_string(1, uri)?;
        out.write_int32(2, now as i32)?;
        if on { Ok(()) } else { out.write_bool(3, true) }
    });
    let number: String = (0..16).map(|_| fastrand::digit(16)).collect();
    encode(|out| {
        out.write_string(1, user)?;
        out.write_string(2, set)?;
        out.write_bytes(3, &item)?;
        out.write_string(4, &number)
    })
}

fn page_request(user: &str, set: &str, next: &str) -> Vec<u8> {
    encode(|out| {
        out.write_string(1, user)?;
        out.write_string(2, set)?;
        if !next.is_empty() {
            out.write_string(3, next)?;
        }
        out.write_int32(4, 300)
    })
}

/// Künstler (seit wann und Nummer) und das Zeichen für die nächste Seite
fn read_page(bytes: &[u8]) -> Option<(Vec<(i32, String)>, String)> {
    let (mut items, mut next) = (Vec::new(), String::new());
    let mut input = CodedInputStream::from_bytes(bytes);
    while let Some(tag) = input.read_raw_tag_or_eof().ok()? {
        match tag {
            // Feld 1: ein Eintrag, Feld 2: nächste Seite
            10 => items.extend(read_item(&input.read_bytes().ok()?)?),
            18 => next = input.read_string().ok()?,
            _ => input.skip_field(WireType::new(tag & 7)?).ok()?,
        }
    }
    Some((items, next))
}

/// `Some(None)`: kein Künstler oder schon entfernt
fn read_item(bytes: &[u8]) -> Option<Option<(i32, String)>> {
    let (mut uri, mut at, mut removed) = (String::new(), 0, false);
    let mut input = CodedInputStream::from_bytes(bytes);
    while let Some(tag) = input.read_raw_tag_or_eof().ok()? {
        match tag {
            10 => uri = input.read_string().ok()?,
            16 => at = input.read_int32().ok()?,
            24 => removed = input.read_bool().ok()?,
            _ => input.skip_field(WireType::new(tag & 7)?).ok()?,
        }
    }
    let id = uri.strip_prefix("spotify:artist:").filter(|_| !removed);
    Some(id.map(|id| (at, id.to_string())))
}

fn track_ids<'a>(uris: impl Iterator<Item = &'a SpotifyUri>) -> Vec<String> {
    uris.filter(|uri| matches!(uri, SpotifyUri::Track { .. }))
        .filter_map(|uri| uri.to_id().ok())
        .collect()
}

fn named_artists(artists: &metadata::artist::Artists) -> Vec<Named> {
    artists
        .iter()
        .filter_map(|a| {
            Some(Named {
                id: a.id.to_id().ok()?,
                name: a.name.clone(),
            })
        })
        .collect()
}

fn convert_track(id: String, track: &metadata::Track) -> Track {
    Track {
        id,
        name: track.name.clone(),
        artists: named_artists(&track.artists),
        album: Named {
            id: track.album.id.to_id().unwrap_or_default(),
            name: track.album.name.clone(),
        },
        duration_ms: track.duration.max(0) as u32,
        cover_small: image_url(&track.album.covers, ImageSize::SMALL),
        cover: image_url(&track.album.covers, ImageSize::DEFAULT),
        cover_large: image_url(&track.album.covers, ImageSize::LARGE),
    }
}

/// Bei alten Alben kennt Spotify oft nur das Jahr und nennt den 1. Januar.
fn release_date(date: time::Date) -> String {
    if date.ordinal() == 1 {
        date.year().to_string()
    } else {
        history::format_date(date)
    }
}

fn portrait(artist: &metadata::Artist) -> Option<String> {
    image_url(&artist.portrait_group, ImageSize::DEFAULT)
        .or_else(|| image_url(&artist.portraits, ImageSize::DEFAULT))
}

fn image_url(images: &Images, size: ImageSize) -> Option<String> {
    let image = images
        .iter()
        .find(|image| image.size == size)
        .or(images.first())?;
    Some(format!("https://i.scdn.co/image/{}", image.id))
}

/// Text über den Künstler, ohne die Links darin
fn biography(artist: &metadata::Artist) -> String {
    let text = artist
        .biographies
        .first()
        .map_or("", |biography| biography.text.as_str());
    plain_text(text)
}

fn plain_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => plain.push(c),
            _ => {}
        }
    }
    for (code, c) in [
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#34;", "\""),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&nbsp;", " "),
        ("&amp;", "&"),
    ] {
        plain = plain.replace(code, c);
    }
    plain.trim().to_string()
}

/// Die Mixe für die Startseite. Manche gibt es erst, wenn genug gehört wurde.
fn mix_cards(has_liked: bool) -> Vec<Card> {
    let plays = history::load();
    let daytime = Mix::Daytime(history::daytime());
    let all = [
        daytime,
        Mix::Discover,
        Mix::Repeat,
        Mix::Gems,
        Mix::Forgotten,
        Mix::Past,
    ];
    all.into_iter()
        .filter(|mix| match mix {
            Mix::Discover | Mix::Gems | Mix::Forgotten => has_liked,
            _ => played(&plays, *mix).len() >= MIN_PLAYED,
        })
        .map(|mix| Card {
            route: Route::Mix(mix),
            title: mix.title().into(),
            subtitle: mix.description().into(),
            image: None,
            round: false,
        })
        .collect()
}

/// Titel aus dem Verlauf, die zu diesem Mix gehören, die häufigsten zuerst
fn played(plays: &[history::Play], mix: Mix) -> Vec<String> {
    let now = history::now();
    let (plays, since) = match mix {
        Mix::Repeat => (plays.to_vec(), now.saturating_sub(28 * DAY)),
        Mix::Past => {
            let days = 24 * DAY..=38 * DAY;
            let old = plays
                .iter()
                .filter(|play| days.contains(&now.saturating_sub(play.at)));
            (old.cloned().collect(), 0)
        }
        Mix::Daytime(time) => (
            history::at_daytime(plays, time),
            now.saturating_sub(60 * DAY),
        ),
        _ => return Vec::new(),
    };
    let summary = history::summarize(&plays, since);
    summary.tracks.into_iter().map(|(id, _)| id).collect()
}

/// Einträge ohne Doppelte, die häufigsten zuerst.
fn most_common<'a>(items: impl Iterator<Item = &'a Named>) -> Vec<Named> {
    let mut counted: Vec<(&Named, usize)> = Vec::new();
    for item in items {
        match counted.iter_mut().find(|(known, _)| known.id == item.id) {
            Some((_, count)) => *count += 1,
            None => counted.push((item, 1)),
        }
    }
    counted.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    counted.into_iter().map(|(item, _)| item.clone()).collect()
}

/// Reihum aus jeder Liste einen Titel, ohne Doppelte.
fn take_turns(lists: Vec<Vec<String>>) -> Vec<String> {
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut seen = HashSet::new();
    (0..longest)
        .flat_map(|index| lists.iter().filter_map(move |list| list.get(index)))
        .filter(|id| seen.insert(id.as_str()))
        .cloned()
        .collect()
}

fn album_cards(tracks: &[Arc<Track>], limit: usize) -> Vec<Card> {
    let mut cards: Vec<Card> = Vec::new();
    for track in tracks {
        let route = Route::Album(track.album.id.clone());
        if cards.len() < limit && cards.iter().all(|card| card.route != route) {
            cards.push(Card {
                route,
                title: track.album.name.clone(),
                subtitle: track
                    .artists
                    .first()
                    .map(|a| a.name.clone())
                    .unwrap_or_default(),
                image: track.cover.clone(),
                round: false,
            });
        }
    }
    cards
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_stream_counts() {
        // Echte Antwort von Spotify
        assert_eq!(stream_count(&[0x18, 0xde, 0xbf, 0x44]), Some(1_122_270));
        // Unbekannte Felder davor stören nicht.
        assert_eq!(stream_count(&[0x0a, 1, 7, 0x10, 9, 0x18, 5]), Some(5));
        for nothing in [&[][..], &[0x18, 0], &[0x10, 9], &[0x18, 0xff], &[0x0a, 99]] {
            assert_eq!(stream_count(nothing), None);
        }
        assert_eq!(with_commas(0), "0");
        assert_eq!(with_commas(999), "999");
        assert_eq!(with_commas(1_122_270), "1,122,270");
    }

    #[test]
    fn mixes_lists_evenly() {
        let list = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let lists = vec![list(&["a", "b", "c"]), list(&["d"]), list(&["b", "e"])];
        assert_eq!(take_turns(lists), ["a", "d", "b", "e", "c"]);
        assert!(take_turns(Vec::new()).is_empty());
    }

    #[test]
    fn writes_likes_the_way_spotify_expects() {
        let bytes = write_request("me", "collection", "x", true, 5);
        // Nutzer, Sammlung, dann der Eintrag mit Titel und Zeitpunkt
        let start = b"\x0a\x02me\x12\x0acollection\x1a\x05\x0a\x01x\x10\x05\x22\x10";
        assert!(bytes.starts_with(start));
        assert_eq!(bytes.len(), start.len() + 16);
        let removed = write_request("me", "collection", "x", false, 5);
        assert!(removed.windows(4).any(|part| part == b"\x10\x05\x18\x01"));
    }

    #[test]
    fn reads_followed_artists() {
        let item = |uri: &str, at: i32, removed: bool| {
            encode(|out| {
                out.write_string(1, uri)?;
                out.write_int32(2, at)?;
                out.write_bool(3, removed)
            })
        };
        let page = encode(|out| {
            out.write_bytes(1, &item("spotify:artist:a", 5, false))?;
            out.write_bytes(1, &item("spotify:artist:b", 6, true))?;
            out.write_bytes(1, &item("spotify:show:c", 7, false))?;
            out.write_string(2, "weiter")?;
            out.write_string(3, "egal")
        });
        let (items, next) = read_page(&page).unwrap();
        assert_eq!(items, [(5, "a".to_string())]);
        assert_eq!(next, "weiter");
        assert_eq!(read_page(b"").unwrap(), (Vec::new(), String::new()));
        assert!(read_page(b"<html>").is_none());
    }

    #[test]
    fn removes_links_from_biographies() {
        let text = "A &amp; B met <a href=\"spotify:artist:1\">C</a> &quot;early&quot;. ";
        assert_eq!(plain_text(text), "A & B met C \"early\".");
    }

    #[test]
    fn reads_lyrics() {
        let value = json!({ "lyrics": { "syncType": "LINE_SYNCED", "lines": [
            { "startTimeMs": "1200", "words": "Erste Zeile" },
            { "startTimeMs": "3400", "words": "" }
        ] } });
        let lyrics = parse_lyrics(&value).unwrap();
        assert!(lyrics.synced);
        assert_eq!(
            lyrics.lines,
            [(1200, "Erste Zeile".to_string()), (3400, String::new())]
        );
        assert_eq!(parse_lyrics(&json!({ "lyrics": { "lines": [] } })), None);
        assert_eq!(parse_lyrics(&json!({})), None);
    }
}
