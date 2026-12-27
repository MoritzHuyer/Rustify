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
    image::{ImageSize, Images},
};
use librespot_protocol::{
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    playlist4_external::{MetaItem, SelectedListContent},
};
use protobuf::{CodedOutputStream, EnumOrUnknown, Message};
use reqwest::{
    Method,
    header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderValue},
};

use crate::{
    history,
    library::Blocked,
    model::{
        ArtistInfo, Card, Lyrics, Mix, Named, Page, Period, Route, Section, Track, plural,
        plural_titles,
    },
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
const SIMILAR_WAIT: Duration = Duration::from_millis(1500);

type TrackCache = Arc<Mutex<HashMap<String, Arc<Track>>>>;

#[derive(Clone)]
pub struct Catalog {
    session: Session,
    tracks: TrackCache,
}

impl Catalog {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            tracks: TrackCache::default(),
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
            Route::Stats(period) => self.stats(period).await,
            Route::Mix(mix) => self.mix(mix).await,
            Route::Own(_) | Route::Blocked | Route::Settings => {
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
        Ok(ids.iter().filter_map(|id| cache.get(id).cloned()).collect())
    }

    pub fn known_track(&self, id: &str) -> Option<Arc<Track>> {
        self.tracks.lock().unwrap().get(id).cloned()
    }

    /// Titel, deren Infos schon da sind, und die Nummern der übrigen.
    pub fn known_tracks(&self, ids: &[String]) -> (Vec<Arc<Track>>, Vec<String>) {
        let cache = self.tracks.lock().unwrap();
        let known = ids.iter().filter_map(|id| cache.get(id).cloned()).collect();
        (
            known,
            ids.iter()
                .filter(|id| !cache.contains_key(*id))
                .cloned()
                .collect(),
        )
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
            Mix::Discover => {
                known.extend(plays.iter().map(|play| play.id.clone()));
                let mut seeds = liked[..liked.len().min(MIX)].to_vec();
                random.shuffle(&mut seeds);
                seeds.truncate(6);
                take_turns(self.similar_lists(seeds).await)
            }
        };

        let ids: Vec<String> = if !matches!(mix, Mix::Discover | Mix::Gems) {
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

    /// Rückblick auf das, was auf diesem PC gehört wurde.
    async fn stats(&self, period: Period) -> Result<Page, String> {
        let plays = history::load();
        let since = period
            .seconds()
            .map_or(0, |seconds| history::now().saturating_sub(seconds));
        let recent = history::summarize(&plays, since);
        let habits = history::habits(&plays, since);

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
        page.subtitle = format!(
            "{} of music  ·  {} played",
            history::format_duration(recent.total_ms),
            plural_titles(recent.plays),
        );
        if habits.streak > 1 {
            page.subtitle += &format!("  ·  {}-day streak", habits.streak);
        }
        page.habits = Some(habits);
        let top = &recent.tracks[..recent.tracks.len().min(500)];
        let ids: Vec<String> = top.iter().map(|(id, _)| id.clone()).collect();
        let tracks = self.tracks(&ids).await?;

        let mut counts: HashMap<&Named, usize> = HashMap::new();
        for track in &tracks {
            if let Some(artist) = track.artists.first() {
                let count = top
                    .iter()
                    .find(|(id, _)| *id == track.id)
                    .map_or(0, |(_, n)| *n);
                *counts.entry(artist).or_default() += count;
            }
        }
        let mut artists: Vec<(&Named, usize)> = counts.into_iter().collect();
        artists
            .sort_by(|(a, a_count), (b, b_count)| b_count.cmp(a_count).then(a.name.cmp(&b.name)));
        let names: Vec<Named> = artists
            .iter()
            .map(|(artist, _)| (*artist).clone())
            .collect();
        let mut cards = self.artist_cards(&names, 10).await?;
        for (card, (_, count)) in cards.iter_mut().zip(&artists) {
            card.subtitle = format!("Played {}", plural(*count, "time"));
        }
        page.before = vec![Section {
            title: "Your top artists".into(),
            cards,
            max_rows: 1,
        }];
        page.tracks_title = "Your top songs".into();
        page.tracks = Arc::new(
            tracks
                .iter()
                .take(50)
                .map(|track| track.id.clone())
                .collect(),
        );
        Ok(page)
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
        let body = like_request(&self.session.username(), &uri, on, history::now());
        let format = HeaderValue::from_static("application/vnd.collection-v2.spotify.proto");
        let headers = HeaderMap::from_iter([(CONTENT_TYPE, format.clone()), (ACCEPT, format)]);
        self.session
            .spclient()
            .request(
                &Method::POST,
                "/collection/v2/write",
                Some(headers),
                Some(&body),
            )
            .await
            .map(drop)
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

    async fn album(&self, route: Route, id: &str) -> Result<Page, String> {
        let uri = SpotifyUri::Album { id: parse_id(id)? };
        let album = metadata::Album::get(&self.session, &uri)
            .await
            .map_err(load_error)?;
        let tracks = track_ids(album.tracks());
        let mut page = Page::new(route, "Album", album.name.clone());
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

    async fn artist_cards(&self, artists: &[Named], limit: usize) -> Result<Vec<Card>, String> {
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
        let mut result = HashMap::with_capacity(uris.len());
        for response in responses {
            for data in response
                .extended_metadata
                .iter()
                .flat_map(|list| &list.extension_data)
            {
                let Some(content) = data.extension_data.as_ref() else {
                    continue;
                };
                let Ok(uri) = SpotifyUri::from_uri(&data.entity_uri) else {
                    continue;
                };
                let Ok(message) = T::Message::parse_from_bytes(&content.value) else {
                    continue;
                };
                if let (Ok(id), Ok(item)) = (uri.to_id(), T::parse(&message, &uri)) {
                    result.insert(id, item);
                }
            }
        }
        Ok(result)
    }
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

fn load_error(error: impl std::fmt::Display) -> String {
    format!("Couldn't load this from Spotify: {error}")
}

fn parse_id(id: &str) -> Result<SpotifyId, String> {
    SpotifyId::from_base62(id).map_err(|_| "Invalid Spotify ID".to_string())
}

fn track_uri(id: &str) -> Option<SpotifyUri> {
    parse_id(id).ok().map(|id| SpotifyUri::Track { id })
}

/// Nachricht im Format von Spotify (WriteRequest aus collection2v2.proto)
fn like_request(user: &str, uri: &str, on: bool, now: u64) -> Vec<u8> {
    let write = |fill: &dyn Fn(&mut CodedOutputStream) -> protobuf::Result<()>| {
        let mut bytes = Vec::new();
        let mut out = CodedOutputStream::vec(&mut bytes);
        // In den Speicher zu schreiben kann nicht fehlschlagen.
        let _ = fill(&mut out).and_then(|()| out.flush());
        drop(out);
        bytes
    };
    let item = write(&|out| {
        out.write_string(1, uri)?;
        out.write_int32(2, now as i32)?;
        if on { Ok(()) } else { out.write_bool(3, true) }
    });
    let number: String = (0..16).map(|_| fastrand::digit(16)).collect();
    write(&|out| {
        out.write_string(1, user)?;
        out.write_string(2, "collection")?;
        out.write_bytes(3, &item)?;
        out.write_string(4, &number)
    })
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

/// Gleicher Name und gleicher Künstler gelten als derselbe Song.
fn song_name(track: &Track) -> String {
    let artist = track
        .artists
        .first()
        .map_or("", |artist| artist.name.as_str());
    let name = track.name.split(" - ").next().unwrap_or_default();
    let name = name.split(" (").next().unwrap_or_default();
    format!("{artist}\n{name}").to_lowercase()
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
    fn mixes_lists_evenly() {
        let list = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let lists = vec![list(&["a", "b", "c"]), list(&["d"]), list(&["b", "e"])];
        assert_eq!(take_turns(lists), ["a", "d", "b", "e", "c"]);
        assert!(take_turns(Vec::new()).is_empty());
    }

    #[test]
    fn writes_likes_the_way_spotify_expects() {
        let bytes = like_request("me", "x", true, 5);
        // Nutzer, Sammlung, dann der Eintrag mit Titel und Zeitpunkt
        let start = b"\x0a\x02me\x12\x0acollection\x1a\x05\x0a\x01x\x10\x05\x22\x10";
        assert!(bytes.starts_with(start));
        assert_eq!(bytes.len(), start.len() + 16);
        let removed = like_request("me", "x", false, 5);
        assert!(removed.windows(4).any(|part| part == b"\x10\x05\x18\x01"));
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
