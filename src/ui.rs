//! Die Bausteine der Oberfläche: Seitenleiste, Kacheln, Titelliste, Playerleiste.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use eframe::egui::{
    self, Align2, Color32, FontId, Id, Rect, Response, RichText, Sense, TextStyle, TextWrapMode,
    Ui, Vec2, WidgetText, pos2, vec2,
};

use crate::{
    brand, charts,
    cleanup::{Finding, Kind},
    covers::Covers,
    filter::{Filter, Sort},
    fonts::is_invisible,
    history,
    icons::Icon,
    library::{Library, OwnList},
    local,
    model::{
        Card, Mix, Named, Page, Period, PlayerState, Repeat, Route, Sleep, Track, plural_titles,
    },
    panel::{Panel, sleep_hint},
    titlebar,
    worker::Command,
};

/// Farbe für das, was gerade läuft oder eingeschaltet ist. Die erste ist die normale.
pub const COLORS: [(&str, Color32); 7] = [
    ("Rust", Color32::from_rgb(228, 108, 62)),
    ("Red", Color32::from_rgb(228, 96, 92)),
    ("Gold", Color32::from_rgb(214, 170, 64)),
    ("Teal", Color32::from_rgb(72, 180, 170)),
    ("Blue", Color32::from_rgb(96, 152, 232)),
    ("Purple", Color32::from_rgb(166, 128, 232)),
    ("Pink", Color32::from_rgb(228, 114, 172)),
];
static COLOR: AtomicUsize = AtomicUsize::new(0);

pub fn accent() -> Color32 {
    COLORS[COLOR.load(Ordering::Relaxed)].1
}

/// Dunkle Fassung der gewählten Farbe für Flächen
fn accent_dark() -> Color32 {
    let [r, g, b, _] = accent().to_array();
    let dark = |value: u8| (f32::from(value) * 0.41) as u8;
    Color32::from_rgb(dark(r), dark(g), dark(b))
}

/// Das Logo als Bild, einmal geladen und dann wiederverwendet
pub fn logo(ctx: &egui::Context) -> egui::load::SizedTexture {
    let id = Id::new("logo");
    let texture = ctx
        .data(|data| data.get_temp::<egui::TextureHandle>(id))
        .unwrap_or_else(|| {
            let icon = crate::icon();
            let size = [icon.width as usize, icon.height as usize];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            let options =
                egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
            let texture = ctx.load_texture("logo", image, options);
            ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
            texture
        });
    egui::load::SizedTexture::from_handle(&texture)
}

pub fn choose_color(ctx: &egui::Context, name: &str) {
    if let Some(index) = COLORS.iter().position(|(other, _)| *other == name) {
        COLOR.store(index, Ordering::Relaxed);
    }
    // Auch markierter Text und Auswahllisten sollen dazu passen.
    ctx.all_styles_mut(|style| style.visuals.selection.bg_fill = accent_dark());
}

pub const TEXT: Color32 = Color32::from_gray(225);
pub const WEAK: Color32 = Color32::from_gray(150);
pub const HOVER: Color32 = Color32::from_gray(42);

const ROW_HEIGHT: f32 = 54.0;
/// Platz rechts in jeder Titelzeile für Herz und Länge
const TRACK_END: f32 = 96.0;
const CARD_WIDTH: f32 = 156.0;
const SMALL_CARD: f32 = 122.0;

pub enum Action {
    Do(Command),
    Go(Route),
    Back,
    Forward,
    /// Herz setzen oder entfernen
    Like(String, bool),
    Follow(Named, bool),
    /// Dieser Vorschlag gefällt nicht
    Dismiss(String),
    /// Andere Vorschläge holen
    NewPicks,
    /// Zwischen großem Fenster und Mini-Player wechseln
    ToggleMini,
    /// Fenster mit allem Wissenswerten zu einem Titel
    Details(Arc<Track>),
    /// Fenster mit den Klangreglern
    Equalizer,
    /// Vollbild mit großem Cover und Songtext
    ToggleFull,
    /// Eigene Dateien aussuchen (`folders`: ganze Ordner), auf Wunsch für eine eigene Liste
    PickFiles {
        folders: bool,
        list: Option<String>,
    },
    /// Erklärt, wie der alte Verlauf von Spotify in den Rückblick kommt
    ImportHistory,
    /// Den Rückblick als Bild
    ShareRecap,
    /// Eigene Datei im Explorer zeigen
    ShowFile(String),
    /// Eigene Datei aus Rustify nehmen (sie bleibt auf dem PC)
    RemoveFile(String),
    /// Eigene Listen (Nummer der Liste, Titelnummern)
    NewList(Vec<String>),
    SaveAsList(Arc<Vec<String>>),
    RenameList(String),
    DeleteList(String),
    /// Schlaue Liste ändern, ohne Nummer eine neue anlegen
    EditSmart(Option<String>),
    /// Vorschlag zum Aufräumen an- oder abwählen (Platz in den Vorschlägen)
    Tick(usize, bool),
    TickAll(bool),
    /// Alles Angewählte entfernen
    CleanUp,
    AddToList(String, Vec<String>),
    RemoveFromList(String, String),
    /// Sperren oder wieder erlauben
    BlockTrack(String),
    BlockArtist(Named),
}

/// Alles, was die Bausteine zum Zeichnen brauchen.
pub struct View<'a> {
    pub covers: &'a mut Covers,
    pub tracks: &'a HashMap<String, Arc<Track>>,
    pub player: &'a PlayerState,
    pub library: &'a Library,
    pub filter: &'a mut Filter,
    /// Zuletzt gespielte Playlists, Alben und Künstler
    pub recent: &'a [Card],
    /// Hier landen die Nummern der gerade sichtbaren Titelzeilen
    pub visible: Vec<usize>,
    pub actions: &'a mut Vec<Action>,
}

impl View<'_> {
    pub fn go(&mut self, route: Route) {
        self.actions.push(Action::Go(route));
    }

    pub fn run(&mut self, command: Command) {
        self.actions.push(Action::Do(command));
    }

    /// Text, der beim Anklicken eine Seite öffnet.
    fn link(
        &mut self,
        ui: &Ui,
        id: Id,
        left_top: egui::Pos2,
        width: f32,
        text: RichText,
        route: Route,
    ) -> Rect {
        let rect = draw_text(ui, left_top, width, text);
        let response = ui
            .interact(rect, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter()
                .hline(rect.x_range(), rect.bottom() - 1.0, (1.0, WEAK));
        }
        if response.clicked() {
            self.go(route);
        }
        rect
    }

    /// Mehrere Künstler hintereinander, jeder einzeln anklickbar.
    pub fn artist_links(
        &mut self,
        ui: &Ui,
        id: Id,
        left_top: egui::Pos2,
        width: f32,
        artists: &[Named],
        size: f32,
    ) -> f32 {
        let end = left_top.x + width;
        let mut x = left_top.x;
        for (index, artist) in artists.iter().enumerate() {
            if index > 0 {
                x = draw_text(ui, pos2(x, left_top.y), 12.0, weak(", ", size)).right();
            }
            if end - x < 24.0 {
                break;
            }
            let text = weak(&artist.name, size);
            let Some(route) = artist_route(artist) else {
                x = draw_text(ui, pos2(x, left_top.y), end - x, text).right();
                continue;
            };
            x = self
                .link(
                    ui,
                    id.with(index),
                    pos2(x, left_top.y),
                    end - x,
                    text,
                    route,
                )
                .right();
        }
        x
    }

    // ---------- Seitenleiste ----------

    pub fn sidebar(&mut self, ui: &mut Ui, route: &Route, playlists: Option<&[Card]>) {
        ui.add_space(8.0);
        for (icon, label, target) in places() {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
            row_background(ui, rect, &response, is_same_place(route, &target));
            let y = rect.center().y;
            let color = place_color(is_same_place(route, &target));
            icon.paint(ui.painter(), pos2(rect.left() + 20.0, y), 18.0, color);
            let font = FontId::proportional(14.5);
            ui.painter().text(
                pos2(rect.left() + 40.0, y),
                Align2::LEFT_CENTER,
                label,
                font,
                TEXT,
            );
            if response.clicked() {
                self.go(target);
            }
        }
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(weak("Your library", 13.0));
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
            let center = pos2(rect.right() - 16.0, rect.center().y);
            let id = ui.id().with("neue-liste");
            let hint = "New playlist";
            let plus = icon_button(ui, id, center, Icon::Plus, hint, 15.0, false, true);
            egui::Popup::menu(&plus).show(|ui| {
                ui.set_min_width(190.0);
                if ui.button("New local playlist").clicked() {
                    self.actions.push(Action::NewList(Vec::new()));
                }
                let smart = ui.button("New smart playlist");
                if smart.on_hover_text("Fills itself by your rules").clicked() {
                    self.actions.push(Action::EditSmart(None));
                }
            });
        });
        ui.add_space(4.0);
        if playlists.is_none() {
            ui.spinner();
        }
        let own = self.library_cards();
        let playlists = playlists.unwrap_or_default();
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            52.0,
            own.len() + playlists.len(),
            |ui, range| {
                for card in own
                    .iter()
                    .chain(playlists)
                    .skip(range.start)
                    .take(range.len())
                {
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
                    row_background(ui, rect, &response, *route == card.route);
                    let cover = Rect::from_min_size(rect.min + vec2(6.0, 6.0), Vec2::splat(40.0));
                    self.picture(ui, cover, card);
                    let left = cover.right() + 10.0;
                    let width = rect.right() - left - 6.0;
                    draw_text(
                        ui,
                        pos2(left, rect.top() + 8.0),
                        width,
                        strong(&card.title, 14.0),
                    );
                    draw_text(
                        ui,
                        pos2(left, rect.top() + 28.0),
                        width,
                        weak(&card.subtitle, 12.0),
                    );
                    if response.clicked() {
                        self.go(card.route.clone());
                    }
                    response.context_menu(|ui| self.card_menu(ui, card));
                }
            },
        );
    }

    /// Schmale Seitenleiste nur mit Bildern, wenn das Fenster klein ist
    pub fn small_sidebar(&mut self, ui: &mut Ui, route: &Route, playlists: Option<&[Card]>) {
        ui.add_space(8.0);
        let size = ui.available_width();
        for (icon, label, target) in places() {
            let (rect, response) = ui.allocate_exact_size(vec2(size, 42.0), Sense::click());
            row_background(ui, rect, &response, is_same_place(route, &target));
            let color = place_color(is_same_place(route, &target));
            icon.paint(ui.painter(), rect.center(), 21.0, color);
            if response.on_hover_text(label).clicked() {
                self.go(target);
            }
        }
        ui.add_space(4.0);
        ui.separator();
        let cards: Vec<Card> = self
            .library_cards()
            .into_iter()
            .chain(playlists.unwrap_or_default().iter().cloned())
            .collect();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show_rows(ui, size, cards.len(), |ui, range| {
                for card in &cards[range] {
                    let (rect, response) =
                        ui.allocate_exact_size(Vec2::splat(size), Sense::click());
                    row_background(ui, rect, &response, *route == card.route);
                    self.picture(ui, brand::square(rect.center(), 42.0), card);
                    let response = response.on_hover_text(&card.title);
                    if response.clicked() {
                        self.go(card.route.clone());
                    }
                    response.context_menu(|ui| self.card_menu(ui, card));
                }
            });
    }

    /// Was über den Playlists von Spotify steht: Lieblingssongs, eigene Dateien, eigene Listen
    fn library_cards(&self) -> Vec<Card> {
        let fixed = |route, title: &str, subtitle: &str| Card {
            route,
            title: title.into(),
            subtitle: subtitle.into(),
            image: None,
            round: false,
        };
        let own = self.library.lists.iter().map(|list| self.own_card(list));
        [
            fixed(Route::Liked, "Liked Songs", "Playlist"),
            fixed(Route::Local, "Local files", "Music on this PC"),
        ]
        .into_iter()
        .chain(self.smart_cards())
        .chain(own)
        .collect()
    }

    fn smart_cards(&self) -> impl Iterator<Item = Card> {
        self.library.smart.iter().map(|list| Card {
            route: Route::Smart(list.id.clone()),
            title: list.name.clone(),
            subtitle: "Smart playlist".into(),
            image: None,
            round: false,
        })
    }

    pub fn own_card(&self, list: &OwnList) -> Card {
        let first = list.tracks.first().and_then(|id| self.tracks.get(id));
        Card {
            route: Route::Own(list.id.clone()),
            title: list.name.clone(),
            subtitle: format!("Local playlist · {}", plural_titles(list.tracks.len())),
            image: first.and_then(|track| track.cover.clone()),
            round: false,
        }
    }

    // ---------- Hauptbereich ----------

    pub fn page(&mut self, ui: &mut Ui, page: &Page, playlists: Option<&[Card]>) {
        egui::ScrollArea::vertical()
            .id_salt(&page.route)
            .auto_shrink(false)
            .show(ui, |ui| {
                if page.route.is_playable() {
                    // Oben in der Farbe des Bildes, nach unten verläuft sie ins Grau.
                    let color = self.page_color(page);
                    let color = brand::blend(ui.ctx(), Id::new("seitenfarbe"), color);
                    let area = ui.clip_rect().expand2(vec2(18.0, 0.0));
                    let top = ui.cursor().top();
                    let glow = Rect::from_x_y_ranges(area.x_range(), top..=top + 380.0);
                    brand::glow(&ui.painter().with_clip_rect(area), glow, color);
                }
                ui.add_space(20.0);
                if page.route == Route::Home {
                    self.home_top(ui, playlists.unwrap_or_default());
                } else {
                    self.header(ui, page);
                }
                if matches!(page.route, Route::Artists | Route::News) {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding = vec2(10.0, 5.0);
                        let tabs = [(Route::Artists, "Following"), (Route::News, "New releases")];
                        for (route, label) in tabs {
                            if ui.selectable_label(route == page.route, label).clicked() {
                                self.go(route);
                            }
                        }
                    });
                }
                if let Route::Stats(current) = page.route {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding = vec2(10.0, 5.0);
                        for (period, label) in Period::ALL {
                            if ui.selectable_label(period == current, label).clicked() {
                                self.go(Route::Stats(period));
                            }
                        }
                        let right = egui::Layout::right_to_left(egui::Align::Center);
                        ui.with_layout(right, |ui| {
                            if ui.button("Import from Spotify").clicked() {
                                self.actions.push(Action::ImportHistory);
                            }
                            if page.recap.is_some() && ui.button("Share as image").clicked() {
                                self.actions.push(Action::ShareRecap);
                            }
                        });
                    });
                }
                if let Some(recap) = &page.recap {
                    charts::recap(ui, recap);
                }
                for section in &page.before {
                    self.cards(ui, &section.title, &section.cards, section.max_rows);
                }
                if let Some(found) = &page.cleanup {
                    self.cleanup(ui, page, found);
                } else if !page.tracks.is_empty() {
                    if page.tracks_title.is_empty() {
                        ui.add_space(16.0);
                    } else {
                        heading(ui, &page.tracks_title);
                    }
                    let can_filter =
                        page.route.is_playable() && !matches!(page.route, Route::Artist(_));
                    if can_filter && page.tracks.len() > 1 {
                        self.filter_bar(ui, page);
                    }
                    if page.route.is_playable() {
                        track_columns(ui, page);
                    }
                    self.track_list(ui, page);
                }
                for (index, section) in page.after.iter().enumerate() {
                    self.cards(ui, &section.title, &section.cards, section.max_rows);
                    if index == 0 && page.route == Route::Home {
                        self.cards(ui, "Your playlists", playlists.unwrap_or_default(), 2);
                    }
                }
                if !page.about.is_empty() {
                    heading(ui, "About");
                    let width = ui.available_width().min(720.0);
                    let text = weak(&page.about, 14.0).line_height(Some(21.0));
                    ui.scope(|ui| {
                        ui.set_max_width(width);
                        ui.add(egui::Label::new(text).wrap());
                    });
                }
                ui.add_space(28.0);
            });
    }

    /// Begrüßung, Weiterhören und Schnellwahl
    fn home_top(&mut self, ui: &mut Ui, playlists: &[Card]) {
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
        let greeting = history::daytime().greeting();
        headline(ui, line.min, line.width(), greeting, 28.0);
        ui.add_space(8.0);
        let mut cards: Vec<Card> = self.recent.to_vec();
        if !cards.is_empty() {
            let last = cards.remove(0);
            self.hero(ui, &last);
            ui.add_space(10.0);
        }
        let liked = Card {
            route: Route::Liked,
            title: "Liked Songs".into(),
            subtitle: "Playlist".into(),
            image: None,
            round: false,
        };
        let own = self.library.lists.iter().map(|list| self.own_card(list));
        let more: Vec<Card> = std::iter::once(liked)
            .chain(self.smart_cards())
            .chain(playlists.iter().cloned())
            .chain(own)
            .collect();
        let hero = self.recent.first().map(|card| &card.route);
        for card in more {
            if Some(&card.route) != hero && cards.iter().all(|other| other.route != card.route) {
                cards.push(card);
            }
        }
        // Zwei volle Reihen, bei wenig Auswahl eine
        let gap = 8.0;
        let columns = (((ui.available_width() + gap) / 224.0) as usize).clamp(2, 4);
        let count = cards.len().min(2 * columns);
        let count = if count > columns {
            count / columns * columns
        } else {
            count
        };
        let width = (ui.available_width() + gap) / columns as f32 - gap;
        for (row, cards) in cards[..count].chunks(columns).enumerate() {
            if row > 0 {
                ui.add_space(gap - ui.spacing().item_spacing.y);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (column, card) in cards.iter().enumerate() {
                    self.tile(ui, ("schnell", row, column), card, width);
                }
            });
        }
    }

    /// Das zuletzt Gespielte groß oben auf der Startseite
    fn hero(&mut self, ui: &mut Ui, card: &Card) {
        let size = vec2(ui.available_width(), 148.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let color = match &card.route {
            Route::Liked | Route::Local | Route::Smart(_) => accent_dark(),
            Route::Mix(mix) => brand::mix_colors(*mix).0,
            _ => self
                .covers
                .tint(card.image.as_deref())
                .unwrap_or(Color32::from_gray(44)),
        };
        let color = brand::blend(ui.ctx(), Id::new("weiterhoeren-farbe"), color);
        ui.painter().rect_filled(rect, 8.0, color);
        let cover = Rect::from_min_size(rect.min + Vec2::splat(16.0), Vec2::splat(116.0));
        self.picture(ui, cover, card);
        let left = cover.right() + 18.0;
        let width = rect.right() - left - 16.0;
        let light = Color32::from_white_alpha(185);
        let text = strong("Pick up where you left off", 13.0).color(light);
        draw_text(ui, pos2(left, rect.top() + 18.0), width, text);
        let top = pos2(left, rect.top() + 38.0);
        headline(ui, top, width, &card.title, 27.0);
        let button = Rect::from_min_size(pos2(left, rect.bottom() - 50.0), vec2(104.0, 34.0));
        if primary_button(ui, response.id.with("play"), button, "Play").clicked() {
            self.run(Command::PlayRoute(card.route.clone()));
        } else if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.go(card.route.clone());
        }
    }

    /// Flache Kachel: links das Bild, rechts der Name
    pub fn tile(&mut self, ui: &mut Ui, id: impl std::hash::Hash, card: &Card, width: f32) {
        let size = vec2(width.max(0.0), 56.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let id = ui.id().with(id);
        let response = ui.interact(rect, id, Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        let on = brand::fade(ui.ctx(), id, hovered);
        let gray = egui::lerp(37.0..=54.0, on) as u8;
        ui.painter()
            .rect_filled(rect, 5.0, Color32::from_gray(gray));
        let image = Rect::from_min_size(rect.min, Vec2::splat(56.0));
        let image = if card.round { image.shrink(5.0) } else { image };
        self.picture(ui, image, card);
        let left = rect.left() + 68.0;
        let room = rect.right() - left - egui::lerp(8.0..=46.0, on);
        draw_text(
            ui,
            pos2(left, rect.top() + 10.0),
            room,
            strong(&card.title, 14.0),
        );
        draw_text(
            ui,
            pos2(left, rect.top() + 30.0),
            room,
            weak(&card.subtitle, 12.0),
        );
        if on > 0.0 {
            let center = pos2(rect.right() - 26.0, rect.center().y);
            if play_circle(ui, id.with("play"), center, 16.0, on).clicked() {
                self.run(Command::PlayRoute(card.route.clone()));
            }
        }
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.go(card.route.clone());
        }
        ui.interact(rect, id, Sense::click())
            .context_menu(|ui| self.card_menu(ui, card));
    }

    /// Bild einer Karte. Lieblingssongs und Mixe haben ein eigenes.
    fn picture(&mut self, ui: &Ui, rect: Rect, card: &Card) {
        match &card.route {
            Route::Liked => heart_art(ui, rect),
            Route::Local => folder_art(ui, rect),
            Route::Smart(_) => smart_art(ui, rect),
            Route::Mix(mix) => brand::mix_art(ui.painter(), rect, *mix),
            _ => self
                .covers
                .paint(ui, rect, card.image.as_deref(), card.round),
        }
    }

    fn page_color(&self, page: &Page) -> Color32 {
        let first = page.tracks.first().and_then(|id| self.tracks.get(id));
        let color = match &page.route {
            Route::Liked | Route::Local | Route::Smart(_) => Some(accent_dark()),
            Route::Mix(mix) => Some(brand::mix_colors(*mix).0),
            _ => self
                .covers
                .tint(page.image.as_deref())
                .or_else(|| self.covers.tint(first?.cover.as_deref())),
        };
        color.unwrap_or(Color32::from_gray(38))
    }

    fn header(&mut self, ui: &mut Ui, page: &Page) {
        if !page.route.is_playable() {
            let (line, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
            headline(ui, line.min, line.width(), &page.title, 27.0);
            if !page.subtitle.is_empty() {
                ui.label(weak(&page.subtitle, 14.0));
            }
            return;
        }
        let round = matches!(page.route, Route::Artist(_));
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 172.0), Sense::hover());
        let cover = Rect::from_min_size(rect.min, Vec2::splat(172.0));
        if page.route == Route::Liked {
            heart_art(ui, cover);
        } else if page.route == Route::Local {
            folder_art(ui, cover);
        } else if matches!(page.route, Route::Smart(_)) {
            smart_art(ui, cover);
        } else if let Route::Mix(mix) = page.route {
            brand::mix_art(ui.painter(), cover, mix);
        } else {
            // Bei eigenen Listen ist das Bild erst da, wenn der erste Titel geladen ist.
            let first = page
                .tracks
                .first()
                .filter(|_| matches!(page.route, Route::Own(_)));
            let first = first
                .and_then(|id| self.tracks.get(id))
                .and_then(|t| t.cover.as_deref());
            self.covers
                .paint(ui, cover, page.image.as_deref().or(first), round);
        }

        let left = cover.right() + 22.0;
        let width = rect.right() - left;
        draw_text(
            ui,
            pos2(left, rect.top() + 14.0),
            width,
            weak(&page.kind, 13.0).color(TEXT),
        );
        let (size, top) = if page.title.chars().count() as f32 * 21.0 > width {
            (26.0, 42.0)
        } else {
            (42.0, 32.0)
        };
        headline(ui, pos2(left, rect.top() + top), width, &page.title, size);
        let line = rect.top() + 86.0;
        let mut x = left;
        if !page.artists.is_empty() {
            let id = ui.id().with("kopf-kuenstler");
            x = self.artist_links(ui, id, pos2(x, line), width * 0.6, &page.artists, 14.0);
            x = draw_text(ui, pos2(x, line), 30.0, weak("  ·  ", 14.0)).right();
        }
        draw_text(
            ui,
            pos2(x, line),
            rect.right() - x,
            weak(&page.subtitle, 14.0).color(Color32::from_white_alpha(165)),
        );

        let button = Rect::from_min_size(pos2(left, rect.bottom() - 48.0), vec2(136.0, 38.0));
        let id = ui.id().with("seite-abspielen");
        if primary_button(ui, id, button, "Play").clicked() {
            self.run(Command::Play {
                tracks: page.queue(),
                start: None,
            });
        }
        self.header_tools(ui, page, button.right() + 10.0, button.center().y);
    }

    /// Weitere Knöpfe neben "Abspielen", je nach Art der Seite.
    fn header_tools(&mut self, ui: &mut Ui, page: &Page, left: f32, y: f32) {
        let mut buttons: Vec<(&str, Action)> = Vec::new();
        match &page.route {
            Route::Own(id) => {
                buttons.push(("Rename", Action::RenameList(id.clone())));
                buttons.push(("Delete", Action::DeleteList(id.clone())));
                let list = Some(id.clone());
                let folders = false;
                buttons.push(("Add files", Action::PickFiles { folders, list }));
                if !page.tracks.is_empty() {
                    buttons.push(clean_up(&page.route));
                }
            }
            Route::Smart(id) => {
                buttons.push(("Edit", Action::EditSmart(Some(id.clone()))));
                buttons.push(("Delete", Action::DeleteList(id.clone())));
                if !page.tracks.is_empty() {
                    let tracks = page.tracks.clone();
                    buttons.push(("Save as local playlist", Action::SaveAsList(tracks)));
                }
            }
            Route::Liked if !page.tracks.is_empty() => buttons.push(clean_up(&page.route)),
            Route::Local => {
                for (label, folders) in [("Add files", false), ("Add folder", true)] {
                    let list = None;
                    buttons.push((label, Action::PickFiles { folders, list }));
                }
            }
            Route::Mix(_) | Route::Playlist(_) if !page.tracks.is_empty() => {
                if page.route == Route::Mix(Mix::Discover) {
                    buttons.push(("New picks", Action::NewPicks));
                }
                buttons.push((
                    "Save as local playlist",
                    Action::SaveAsList(page.tracks.clone()),
                ));
                if matches!(page.route, Route::Playlist(_)) {
                    buttons.push(clean_up(&page.route));
                }
            }
            Route::Artist(id) => {
                let blocked = self.library.blocked.has_artist(id);
                let label = if blocked { "Unblock" } else { "Block" };
                let artist = Named {
                    id: id.clone(),
                    name: page.title.clone(),
                };
                let followed = &self.library.followed;
                if followed.is_known() {
                    let on = followed.has(id);
                    let label = if on { "Following" } else { "Follow" };
                    buttons.push((label, Action::Follow(artist.clone(), !on)));
                }
                buttons.push((label, Action::BlockArtist(artist)));
            }
            _ => {}
        }
        let mut x = left;
        let end = ui.max_rect().right();
        let width_of = |label: &str| 30.0 + label.chars().count() as f32 * 8.0;
        let mut buttons = std::collections::VecDeque::from(buttons);
        while let Some((label, _)) = buttons.front() {
            let width = width_of(label);
            let rect = Rect::from_min_size(pos2(x, y - 19.0), vec2(width, 38.0));
            // Was nicht mehr hinpasst, kommt in ein Menü.
            let needed = if buttons.len() > 1 { 46.0 } else { 0.0 };
            if rect.right() + needed > end {
                let center = pos2(x + 19.0, y);
                let id = ui.id().with("seite-mehr");
                let more = icon_button(ui, id, center, Icon::More, "More", 18.0, false, true);
                egui::Popup::menu(&more).show(|ui| {
                    ui.set_min_width(170.0);
                    for (label, action) in buttons {
                        if ui.button(label).clicked() {
                            self.actions.push(action);
                        }
                    }
                });
                return;
            }
            let Some((label, action)) = buttons.pop_front() else {
                return;
            };
            let button = egui::Button::new(RichText::new(label).size(14.0));
            if ui.put(rect, button).clicked() {
                self.actions.push(action);
            }
            x = rect.right() + 8.0;
        }
    }

    fn cards(&mut self, ui: &mut Ui, title: &str, cards: &[Card], max_rows: usize) {
        if cards.is_empty() {
            return;
        }
        if title.is_empty() {
            ui.add_space(16.0);
        } else {
            heading(ui, title);
        }
        ui.push_id(title, |ui| {
            let gap = 8.0;
            let room = ui.available_width() + gap;
            let mut columns = (room / (CARD_WIDTH + gap)).floor().max(1.0);
            // Lieber etwas kleinere Kacheln als eine einzelne in der nächsten Reihe
            let all = cards.len() as f32;
            if max_rows > 1 && all > columns && room / all - gap >= SMALL_CARD {
                columns = all;
            }
            let width = ((ui.available_width() + gap) / columns - gap).min(CARD_WIDTH * 1.25);
            let size = vec2(width, width + 44.0);
            for (row, cards) in cards.chunks(columns as usize).take(max_rows).enumerate() {
                let (line, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), size.y), Sense::hover());
                if !ui.is_rect_visible(line) {
                    continue;
                }
                for (column, card) in cards.iter().enumerate() {
                    let left_top = line.min + vec2(column as f32 * (width + gap), 0.0);
                    let rect = Rect::from_min_size(left_top, size);
                    self.card(ui, ui.id().with((row, column)), rect, card);
                }
            }
        });
    }

    fn card(&mut self, ui: &Ui, id: Id, rect: Rect, card: &Card) {
        let response = ui.interact(rect, id, Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        let on = brand::fade(ui.ctx(), id, hovered);
        ui.painter()
            .rect_filled(rect, 6.0, HOVER.gamma_multiply(on));
        let cover = Rect::from_min_size(rect.min, Vec2::splat(rect.width())).shrink(8.0);
        self.picture(ui, cover, card);
        let (left, width) = (cover.left(), cover.width());
        draw_text(
            ui,
            pos2(left, cover.bottom() + 7.0),
            width,
            strong(&card.title, 14.0),
        );
        draw_text(
            ui,
            pos2(left, cover.bottom() + 26.0),
            width,
            weak(&card.subtitle, 12.0),
        );

        if on > 0.0 {
            // Der Knopf kommt ein kleines Stück von unten.
            let center = cover.right_bottom() - vec2(26.0, 26.0 - (1.0 - on) * 8.0);
            if play_circle(ui, id.with("play"), center, 20.0, on).clicked() {
                self.run(Command::PlayRoute(card.route.clone()));
            }
        }
        if response
            .clone()
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.go(card.route.clone());
        }
        response.context_menu(|ui| self.card_menu(ui, card));
    }

    fn card_menu(&mut self, ui: &mut Ui, card: &Card) {
        ui.set_min_width(180.0);
        if ui.button("Play").clicked() {
            self.run(Command::PlayRoute(card.route.clone()));
        }
        if !matches!(card.route, Route::Artist(_)) && ui.button("Add to queue").clicked() {
            self.run(Command::EnqueueRoute(card.route.clone()));
        }
        match &card.route {
            Route::Artist(id) => {
                let blocked = self.library.blocked.has_artist(id);
                if ui
                    .button(if blocked { "Unblock" } else { "Block artist" })
                    .clicked()
                {
                    let artist = Named {
                        id: id.clone(),
                        name: card.title.clone(),
                    };
                    self.actions.push(Action::BlockArtist(artist));
                }
            }
            Route::Own(id) => {
                ui.separator();
                if ui.button("Rename").clicked() {
                    self.actions.push(Action::RenameList(id.clone()));
                }
                if ui.button("Delete").clicked() {
                    self.actions.push(Action::DeleteList(id.clone()));
                }
            }
            Route::Smart(id) => {
                ui.separator();
                if ui.button("Edit").clicked() {
                    self.actions.push(Action::EditSmart(Some(id.clone())));
                }
                if ui.button("Delete").clicked() {
                    self.actions.push(Action::DeleteList(id.clone()));
                }
            }
            _ => {}
        }
        if matches!(
            card.route,
            Route::Liked | Route::Own(_) | Route::Playlist(_)
        ) {
            let (label, action) = clean_up(&card.route);
            if ui.button(label).clicked() {
                self.actions.push(action);
            }
        }
    }

    // ---------- Aufräumen ----------

    /// Die Vorschläge des Aufräumers zum Ankreuzen
    fn cleanup(&mut self, ui: &mut Ui, page: &Page, found: &[Finding]) {
        let Route::Cleanup(of) = &page.route else {
            return;
        };
        if found.is_empty() {
            ui.add_space(8.0);
            ui.label(weak(
                "Rustify also notices which songs you keep skipping. Check back later.",
                13.0,
            ));
            return;
        }
        let chosen = found.iter().filter(|finding| finding.chosen).count();
        // An Playlists bei Spotify ändert Rustify nichts, dort gibt es eine saubere Kopie.
        let is_copy = matches!(**of, Route::Playlist(_));
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = vec2(12.0, 7.0);
            let label = if is_copy {
                format!("Save a copy without {}", these(chosen))
            } else {
                format!("Remove {}", these(chosen))
            };
            let label = RichText::new(label).color(Color32::from_gray(20)).strong();
            let button = egui::Button::new(label).fill(accent());
            if ui.add_enabled(chosen > 0, button).clicked() {
                self.actions.push(Action::CleanUp);
            }
            let all = chosen < found.len();
            let label = if all { "Select all" } else { "Select none" };
            if ui.button(label).clicked() {
                self.actions.push(Action::TickAll(all));
            }
        });
        if is_copy {
            ui.add_space(4.0);
            ui.label(weak(
                "Your playlist on Spotify stays as it is. The copy is a local playlist.",
                12.5,
            ));
        }
        for (kind, title, hint) in [
            (
                Kind::Duplicate,
                "Duplicates",
                "The version you play most is kept.",
            ),
            (
                Kind::Skipped,
                "Songs you keep skipping",
                "Still like one? Just leave it unticked.",
            ),
        ] {
            let all = || found.iter().enumerate().filter(|(_, f)| f.kind == kind);
            if all().next().is_none() {
                continue;
            }
            heading(ui, &format!("{title} ({})", all().count()));
            ui.label(weak(hint, 13.0));
            ui.add_space(6.0);
            for (place, finding) in all() {
                self.finding(ui, page, place, finding);
            }
        }
    }

    fn finding(&mut self, ui: &mut Ui, page: &Page, place: usize, finding: &Finding) {
        let size = vec2(ui.available_width(), ROW_HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        if !ui.is_rect_visible(rect) {
            return;
        }
        self.visible.push(finding.index);
        row_background(ui, rect, &response, false);
        let square = brand::square(pos2(rect.left() + 22.0, rect.center().y), 18.0);
        let on = brand::fade(ui.ctx(), response.id.with("an"), finding.chosen);
        let edge = (1.5, Color32::from_gray(120));
        ui.painter()
            .rect_stroke(square, 4.0, edge, egui::StrokeKind::Inside);
        let full = accent().gamma_multiply(on);
        ui.painter().rect_filled(square, 4.0, full);
        let dark = Color32::from_gray(20).gamma_multiply(on);
        Icon::Check.paint(ui.painter(), square.center(), 14.0, dark);

        let left = rect.left() + 46.0;
        if let Some(track) = self.tracks.get(&page.tracks[finding.index]).cloned() {
            let cover = Rect::from_min_size(pos2(left, rect.top() + 7.0), Vec2::splat(40.0));
            self.covers
                .paint(ui, cover, track.cover_small.as_deref(), false);
            let left = cover.right() + 12.0;
            let end = rect.right() - 60.0;
            let middle = left + (end - left) * 0.52;
            let width = middle - left - 14.0;
            draw_text(
                ui,
                pos2(left, rect.top() + 9.0),
                width,
                strong(&track.name, 14.5),
            );
            let artists: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
            let artists = format!("{}  ·  {}", artists.join(", "), track.album.name);
            draw_text(
                ui,
                pos2(left, rect.top() + 29.0),
                width,
                weak(artists, 12.5),
            );
            draw_text(
                ui,
                pos2(middle, rect.top() + 18.0),
                end - middle,
                weak(&finding.reason, 13.0),
            );
            ui.painter().text(
                pos2(rect.right() - 14.0, rect.center().y),
                Align2::RIGHT_CENTER,
                format_time(track.duration_ms),
                FontId::proportional(13.0),
                WEAK,
            );
            response.context_menu(|ui| self.track_menu(ui, &track, &Route::Home));
        }
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.actions.push(Action::Tick(place, !finding.chosen));
        }
    }

    /// Suchen und Sortieren in der Liste.
    fn filter_bar(&mut self, ui: &mut Ui, page: &Page) {
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding = vec2(8.0, 5.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.filter.text)
                    .hint_text("Search in this playlist")
                    .margin(vec2(10.0, 6.0))
                    .desired_width(230.0),
            );
            if !self.filter.text.is_empty() {
                let image = Icon::Close.image(ui.ctx(), 13.0, TEXT);
                let button = ui.add(egui::Button::image(image));
                if button.on_hover_text("Clear").clicked() {
                    self.filter.text.clear();
                }
            }
            ui.add_space(8.0);
            ui.label(weak("Sort by", 13.0));
            egui::ComboBox::from_id_salt("sortieren")
                .selected_text(self.filter.sort.label())
                .width(150.0)
                .show_ui(ui, |ui| {
                    for (sort, label) in Sort::ALL {
                        ui.selectable_value(&mut self.filter.sort, sort, label);
                    }
                });
            if self.filter.is_active() {
                let missing = page
                    .tracks
                    .iter()
                    .filter(|id| !self.tracks.contains_key(*id))
                    .count();
                if missing > 0 {
                    ui.spinner();
                    ui.label(weak(format!("Loading {missing} more …"), 13.0));
                } else if let Some(shown) = self.filter.shown(page, self.tracks) {
                    ui.label(weak(plural_titles(shown.len()), 13.0));
                }
            }
        });
        ui.add_space(8.0);
    }

    /// Zeichnet nur die sichtbaren Zeilen, darum sind auch tausende Titel kein Problem.
    fn track_list(&mut self, ui: &mut Ui, page: &Page) {
        let shown = self.filter.shown(page, self.tracks);
        let count = shown
            .as_ref()
            .map_or(page.tracks.len(), |shown| shown.len());
        let height = count as f32 * ROW_HEIGHT;
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let clip = ui.clip_rect();
        let first = ((clip.top() - area.top()) / ROW_HEIGHT).floor().max(0.0) as usize;
        let last = ((clip.bottom() - area.top()) / ROW_HEIGHT).ceil().max(0.0) as usize;
        for row in first..last.min(count) {
            let index = shown.as_ref().map_or(row, |shown| shown[row]);
            let top = area.top() + row as f32 * ROW_HEIGHT;
            let rect = Rect::from_min_size(pos2(area.left(), top), vec2(area.width(), ROW_HEIGHT));
            self.visible.push(index);
            self.track_row(
                ui,
                rect,
                page,
                index,
                shown.as_deref().map(|shown| (row, &shown[..])),
            );
        }
    }

    /// `shown`: Zeile und alle gezeigten Titel, falls die Liste gefiltert oder sortiert ist
    fn track_row(
        &mut self,
        ui: &Ui,
        rect: Rect,
        page: &Page,
        index: usize,
        shown: Option<(usize, &[usize])>,
    ) {
        let id = ui.id().with(("titel", index));
        let response = ui.interact(rect, id, Sense::click());
        let hovered = ui.rect_contains_pointer(rect);
        let on = brand::fade(ui.ctx(), id, hovered);
        ui.painter()
            .rect_filled(rect, 5.0, Color32::from_white_alpha(18).gamma_multiply(on));
        let is_current = self
            .player
            .track
            .as_ref()
            .is_some_and(|track| track.id == page.tracks[index]);
        let color = if is_current { accent() } else { TEXT };

        // Nummer, beim Darüberfahren ein Play-Zeichen
        let center = pos2(rect.left() + 24.0, rect.center().y);
        if hovered {
            let icon = if is_current && !self.player.paused {
                Icon::Pause
            } else {
                Icon::Play
            };
            icon.paint(ui.painter(), center, 16.0, color);
        } else if is_current {
            brand::levels(ui, center, 15.0, color);
        } else {
            let font = FontId::proportional(13.0);
            let number = (index + 1).to_string();
            ui.painter()
                .text(center, Align2::CENTER_CENTER, number, font, WEAK);
        }

        let mut left = rect.left() + 50.0;
        let Some(track) = self.tracks.get(&page.tracks[index]).cloned() else {
            draw_text(ui, pos2(left, rect.top() + 18.0), 100.0, weak("…", 14.0));
            return;
        };
        let is_album = matches!(page.route, Route::Album(_));
        if !is_album {
            let cover = Rect::from_min_size(pos2(left, rect.top() + 7.0), Vec2::splat(40.0));
            self.covers
                .paint(ui, cover, track.cover_small.as_deref(), false);
            left = cover.right() + 12.0;
        }

        let right = rect.right() - TRACK_END;
        let has_column = middle_column(page).is_some() && rect.width() > 560.0;
        let title_end = if has_column {
            left + (right - left) * 0.58
        } else {
            right
        };
        let width = title_end - left - 14.0;
        let blocked = self.library.blocked.covers(&track);
        let color = if blocked && !is_current {
            Color32::from_gray(105)
        } else {
            color
        };
        let title = strong(&track.name, 14.5).color(color);
        draw_text(ui, pos2(left, rect.top() + 9.0), width, title);
        let line = pos2(left, rect.top() + 29.0);
        self.artist_links(ui, id.with("kuenstler"), line, width, &track.artists, 12.5);
        if hovered && page.route == Route::Mix(Mix::Discover) {
            let center = pos2(rect.right() - 107.0, rect.center().y);
            self.dismiss(ui, id.with("weg"), center, &track.id);
        }
        if has_column && !page.notes.is_empty() {
            let note = page.notes.get(&track.id).map_or("", String::as_str);
            let top = pos2(title_end, rect.top() + 18.0);
            draw_text(ui, top, right - title_end - 26.0, weak(note, 13.0));
        } else if has_column && track.album.id.is_empty() {
            let top = pos2(title_end, rect.top() + 18.0);
            let width = right - title_end - 10.0;
            draw_text(ui, top, width, weak(&track.album.name, 13.0));
        } else if has_column {
            self.link(
                ui,
                id.with("album"),
                pos2(title_end, rect.top() + 18.0),
                right - title_end - 10.0,
                weak(&track.album.name, 13.0),
                Route::Album(track.album.id.clone()),
            );
        }
        // Auf "Liked Songs" hat fast alles ein Herz, da reicht es beim Darüberfahren.
        let special = self.library.liked.has(&track.id) != (page.route == Route::Liked);
        if hovered || special {
            let center = pos2(rect.right() - 76.0, rect.center().y);
            self.heart(ui, id.with("herz"), center, &track.id, 17.0, accent());
        }
        ui.painter().text(
            pos2(rect.right() - 14.0, rect.center().y),
            Align2::RIGHT_CENTER,
            format_time(track.duration_ms),
            FontId::proportional(13.0),
            WEAK,
        );

        if response.clicked() {
            if is_current {
                self.run(Command::TogglePause);
            } else if let Some((row, shown)) = shown {
                let tracks = shown
                    .iter()
                    .map(|index| page.tracks[*index].clone())
                    .collect();
                self.run(Command::Play {
                    tracks,
                    start: Some(row),
                });
            } else {
                self.run(Command::Play {
                    tracks: page.queue(),
                    start: Some(index),
                });
            }
        }
        response.context_menu(|ui| self.track_menu(ui, &track, &page.route));
    }

    /// Knopf, der einen Vorschlag ablehnt
    fn dismiss(&mut self, ui: &Ui, id: Id, center: egui::Pos2, track: &str) {
        let response = ui
            .interact(brand::square(center, 28.0), id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Not for me");
        let color = if response.hovered() {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(150)
        };
        Icon::Close.paint(ui.painter(), center, 14.0, color);
        if response.clicked() {
            self.actions.push(Action::Dismiss(track.into()));
        }
    }

    /// Herz-Knopf für einen Titel. `color`: Farbe, wenn er schon eins hat.
    pub fn heart(
        &mut self,
        ui: &Ui,
        id: Id,
        center: egui::Pos2,
        track: &str,
        size: f32,
        color: Color32,
    ) {
        let liked = &self.library.liked;
        // Lieblingssongs sind bei Spotify, dort gibt es eigene Dateien nicht.
        if !liked.is_known() || local::is_local(track) {
            return;
        }
        let on = liked.has(track);
        let area = brand::square(center, size + 14.0);
        titlebar::control(area);
        let response = ui
            .interact(area, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if on {
                "Remove from Liked Songs"
            } else {
                "Add to Liked Songs"
            });
        // Beim Setzen hüpft es kurz.
        let part = brand::fade(ui.ctx(), id.with((track, "an")), on);
        let jump = if on {
            (part * std::f32::consts::PI).sin() * 0.3
        } else {
            0.0
        };
        let (icon, color) = match (on, response.hovered()) {
            (true, _) => (Icon::Heart, color),
            (false, true) => (Icon::HeartEmpty, Color32::WHITE),
            (false, false) => (Icon::HeartEmpty, Color32::from_white_alpha(150)),
        };
        icon.paint(ui.painter(), center, (size * (1.0 + jump)).round(), color);
        if response.clicked() {
            self.actions.push(Action::Like(track.into(), !on));
        }
    }

    // ---------- Playerleiste ----------

    /// Liefert `true`, wenn die Lautstärke geändert wurde.
    pub fn player_bar(
        &mut self,
        ui: &mut Ui,
        position_ms: u32,
        drag: &mut Option<f32>,
        volume: &mut f32,
        panel: &mut Panel,
    ) -> bool {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, Sense::hover());
        let side = (rect.width() * 0.29).min(330.0);
        let player = self.player;

        // Links: was gerade läuft
        if let Some(track) = &player.track {
            let cover = Rect::from_min_size(
                pos2(rect.left() + 4.0, rect.center().y - 30.0),
                Vec2::splat(60.0),
            );
            self.covers.paint(ui, cover, track.cover.as_deref(), false);
            let open = *panel == Panel::Song;
            let response = ui
                .interact(cover, ui.id().with("laeuft-bild"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if open { "Hide details" } else { "Show details" });
            let on = brand::fade(ui.ctx(), response.id, response.hovered());
            let shade = Color32::from_black_alpha((150.0 * on) as u8);
            ui.painter().rect_filled(cover, 4.0, shade);
            let icon = if open { Icon::Forward } else { Icon::Back };
            let white = Color32::WHITE.gamma_multiply(on);
            icon.paint(ui.painter(), cover.center(), 24.0, white);
            if response.clicked() {
                panel.toggle(Panel::Song);
            }
            response.context_menu(|ui| self.track_menu(ui, track, &Route::Home));
            let left = cover.right() + 12.0;
            let heart = pos2(rect.left() + side - 14.0, rect.center().y);
            let width = heart.x - 22.0 - left;
            self.heart(
                ui,
                ui.id().with("laeuft-herz"),
                heart,
                &track.id,
                19.0,
                accent(),
            );
            let id = ui.id().with("laeuft");
            let route = home_of(track);
            let top = rect.center().y - 20.0;
            self.link(
                ui,
                id,
                pos2(left, top),
                width,
                strong(&track.name, 14.5),
                route,
            );
            self.artist_links(ui, id, pos2(left, top + 22.0), width, &track.artists, 12.5);
        }

        // Mitte: Knöpfe und Fortschritt
        let middle = Rect::from_min_max(
            pos2(rect.left() + side + 12.0, rect.top()),
            pos2(rect.right() - side - 12.0, rect.bottom()),
        );
        let active = player.track.is_some();
        let y = rect.top() + 27.0;
        let (repeat_icon, repeat_hint) = match player.repeat {
            Repeat::Off => (Icon::Repeat, "Repeat: off"),
            Repeat::All => (Icon::Repeat, "Repeat: all"),
            Repeat::One => (Icon::RepeatOne, "Repeat: this song"),
        };
        let shuffle_hint = if player.shuffle {
            "Shuffle: on"
        } else {
            "Shuffle: off"
        };
        let play = if active && !player.paused {
            (Icon::Pause, "Pause")
        } else {
            (Icon::Play, "Play")
        };
        let repeat_on = player.repeat != Repeat::Off;
        let buttons = [
            (
                Icon::Shuffle,
                shuffle_hint,
                18.0,
                player.shuffle,
                true,
                Command::ToggleShuffle,
            ),
            (
                Icon::Previous,
                "Previous",
                20.0,
                false,
                active,
                Command::Previous,
            ),
            (play.0, play.1, 26.0, false, active, Command::TogglePause),
            (Icon::Next, "Next", 20.0, false, active, Command::Next),
            (
                repeat_icon,
                repeat_hint,
                18.0,
                repeat_on,
                true,
                Command::CycleRepeat,
            ),
        ];
        for (index, (icon, hint, size, on, enabled, command)) in buttons.into_iter().enumerate() {
            let center = pos2(middle.center().x + (index as f32 - 2.0) * 46.0, y);
            let id = ui.id().with(("knopf", index));
            if index == 2 {
                if play_button(ui, id, center, icon, hint, enabled).clicked() {
                    self.run(command);
                }
                continue;
            }
            if icon_button(ui, id, center, icon, hint, size, on, enabled).clicked() {
                self.run(command);
            }
        }

        let duration = player.track.as_ref().map_or(0, |track| track.duration_ms);
        let playing = position_ms as f32 / duration.max(1) as f32;
        let shown = drag.unwrap_or(playing).clamp(0.0, 1.0);
        let line = rect.top() + 63.0;
        let bar_width = (middle.width() - 100.0).clamp(40.0, 560.0);
        let bar = Rect::from_center_size(pos2(middle.center().x, line), vec2(bar_width, 16.0));
        let time = |x: f32, align: Align2, ms: u32| {
            let font = FontId::proportional(12.0);
            ui.painter()
                .text(pos2(x, line), align, format_time(ms), font, WEAK);
        };
        time(
            bar.left() - 8.0,
            Align2::RIGHT_CENTER,
            (shown * duration as f32) as u32,
        );
        time(bar.right() + 8.0, Align2::LEFT_CENTER, duration);
        let (response, value) = slider(ui, "fortschritt", bar, shown, active);
        if value.is_some() {
            *drag = value;
        }
        if (response.drag_stopped() || response.clicked())
            && let Some(value) = drag.take()
        {
            self.run(Command::Seek((value * duration as f32) as u32));
        }

        // Rechts: Songtext, Warteschlange, Weiteres und Lautstärke. Der Einschlaf-Timer
        // zeigt sich nur, solange er läuft.
        #[derive(PartialEq)]
        enum Tool {
            Lyrics,
            Queue,
            Timer,
            More,
        }
        let mut tools = vec![Tool::Lyrics, Tool::Queue];
        if player.sleep != Sleep::Off {
            tools.push(Tool::Timer);
        }
        tools.push(Tool::More);
        let gaps = (tools.len() - 1) as f32;
        let gap = ((side - 142.0) / gaps).clamp(34.0, 44.0);
        let width = (side - 92.0 - gap * gaps).clamp(50.0, 110.0);
        let bar = Rect::from_center_size(
            pos2(rect.right() - 14.0 - width / 2.0, rect.center().y),
            vec2(width, 16.0),
        );
        let icon = match *volume {
            volume if volume <= 0.0 => Icon::Mute,
            volume if volume < 0.4 => Icon::Quiet,
            _ => Icon::Loud,
        };
        let speaker = pos2(bar.left() - 20.0, bar.center().y);
        for (index, tool) in tools.into_iter().enumerate() {
            let (icon, hint, on) = match tool {
                Tool::Lyrics => (Icon::Microphone, "Lyrics".into(), *panel == Panel::Lyrics),
                Tool::Queue => (Icon::Queue, "Queue".into(), *panel == Panel::Queue),
                Tool::Timer => (Icon::Moon, sleep_hint(player.sleep), true),
                Tool::More => (Icon::More, "More".to_string(), false),
            };
            let x = bar.left() - 62.0 - (gaps - index as f32) * gap;
            let center = pos2(x, rect.center().y);
            let id = ui.id().with(("werkzeug", icon));
            let button = icon_button(ui, id, center, icon, &hint, 18.0, on, true);
            match tool {
                Tool::Lyrics if button.clicked() => panel.toggle(Panel::Lyrics),
                Tool::Queue if button.clicked() => panel.toggle(Panel::Queue),
                Tool::Timer => {
                    egui::Popup::menu(&button).show(|ui| self.sleep_menu(ui));
                }
                Tool::More => {
                    egui::Popup::menu(&button).show(|ui| self.more_menu(ui));
                }
                _ => {}
            }
        }
        let (response, value) = slider(ui, "lautstaerke", bar, *volume, true);
        response.on_hover_text("Volume");
        let mute = icon_button(
            ui,
            ui.id().with("stumm"),
            speaker,
            icon,
            if *volume > 0.0 { "Mute" } else { "Unmute" },
            18.0,
            false,
            true,
        );
        // Nach dem Stummschalten wieder so laut wie vorher
        let before = Id::new("lautstaerke-vorher");
        let value = if mute.clicked() {
            Some(if *volume > 0.0 {
                ui.data_mut(|data| data.insert_temp(before, *volume));
                0.0
            } else {
                ui.data(|data| data.get_temp(before)).unwrap_or(0.5)
            })
        } else {
            value.or_else(|| {
                let area = mute.rect.union(bar.expand2(vec2(8.0, 12.0)));
                scrolled(ui, area).map(|step| (*volume + step).clamp(0.0, 1.0))
            })
        };
        if let Some(value) = value.filter(|value| value != volume) {
            *volume = value;
            self.run(Command::Volume(value));
        }
        value.is_some()
    }
}

/// Die festen Seiten in der Seitenleiste. Alles andere steht darunter in der Bibliothek.
fn places() -> [(Icon, &'static str, Route); 4] {
    [
        (Icon::Home, "Home", Route::Home),
        (Icon::Compass, "Discover", Route::Mix(Mix::Discover)),
        (Icon::Person, "Artists", Route::Artists),
        (Icon::Chart, "Recap", Route::Stats(Period::Month)),
    ]
}

/// Die offene Seite leuchtet in der gewählten Farbe.
fn place_color(open: bool) -> Color32 {
    if open {
        accent()
    } else {
        Color32::from_gray(200)
    }
}

fn is_same_place(route: &Route, place: &Route) -> bool {
    route == place
        || matches!(
            (route, place),
            (Route::Stats(_), Route::Stats(_)) | (Route::News, Route::Artists)
        )
}

/// Rundere Knöpfe und Menüs
pub fn prepare_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        let widgets = &mut style.visuals.widgets;
        for state in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            state.corner_radius = 6.into();
        }
        style.visuals.menu_corner_radius = 8.into();
        style.visuals.window_corner_radius = 10.into();
        style.interaction.tooltip_delay = 0.35;
    });
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(printable(text)).size(size).color(TEXT)
}

pub fn weak(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(printable(text)).size(size).color(WEAK)
}

/// Entfernt unsichtbare Emoji-Steuerzeichen, die sonst als Kästchen erscheinen.
fn printable(text: impl Into<String>) -> String {
    let mut text = text.into();
    text.retain(|c| !is_invisible(c));
    text
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(24.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::hover());
    headline(ui, line.min, line.width(), text, 19.5);
    ui.add_space(4.0);
}

/// Kräftige Überschrift. Die eingebaute Schrift gibt es nur in dünn, darum wird sie
/// zweimal ganz leicht versetzt gezeichnet.
pub fn headline(ui: &Ui, left_top: egui::Pos2, width: f32, text: &str, size: f32) -> Rect {
    let shift = (size * 0.022).clamp(0.35, 0.8);
    let text = strong(text, size).color(Color32::from_gray(242));
    draw_text(ui, left_top + vec2(shift, 0.0), width - shift, text.clone());
    draw_text(ui, left_top, width - shift, text)
}

/// Titelbild der Lieblingssongs
fn heart_art(ui: &Ui, rect: Rect) {
    ui.painter().rect_filled(rect, 4.0, accent_dark());
    let size = rect.height() * 0.5;
    Icon::Heart.paint(ui.painter(), rect.center(), size, accent());
}

/// Verdunkelt das Fenster, solange Dateien darüber schweben.
pub fn drop_hint(ctx: &egui::Context, text: &str) {
    let area = ctx.screen_rect();
    let layer = egui::LayerId::new(egui::Order::Foreground, Id::new("reinziehen"));
    let painter = ctx.layer_painter(layer);
    painter.rect_filled(area, 0.0, Color32::from_black_alpha(225));
    let frame = area.shrink(18.0);
    let line = (2.0, accent());
    painter.rect_stroke(frame, 12.0, line, egui::StrokeKind::Inside);
    let center = area.center();
    Icon::Folder.paint(&painter, center - vec2(0.0, 34.0), 58.0, accent());
    let font = FontId::proportional(21.0);
    let place = center + vec2(0.0, 28.0);
    painter.text(place, Align2::CENTER_CENTER, text, font, TEXT);
}

/// Titelbild der Listen, die sich selbst füllen
fn smart_art(ui: &Ui, rect: Rect) {
    ui.painter().rect_filled(rect, 4.0, accent_dark());
    let size = rect.height() * 0.5;
    Icon::Magic.paint(ui.painter(), rect.center(), size, accent());
}

/// Titelbild der eigenen Dateien
fn folder_art(ui: &Ui, rect: Rect) {
    ui.painter().rect_filled(rect, 4.0, accent_dark());
    let size = rect.height() * 0.5;
    Icon::Folder.paint(ui.painter(), rect.center(), size, accent());
}

/// Wohin ein Künstlername führt. Von eigenen Dateien ist nur der Name bekannt, damit wird
/// bei Spotify gesucht.
pub fn artist_route(artist: &Named) -> Option<Route> {
    if !artist.id.is_empty() {
        Some(Route::Artist(artist.id.clone()))
    } else if artist.name == local::UNKNOWN_ARTIST {
        None
    } else {
        Some(Route::Search(artist.name.clone()))
    }
}

/// Die Seite, von der ein Titel kommt
pub fn home_of(track: &Track) -> Route {
    if local::is_local(&track.id) {
        Route::Local
    } else {
        Route::Album(track.album.id.clone())
    }
}

/// Der wichtigste Knopf einer Seite, in der gewählten Farbe
fn primary_button(ui: &Ui, id: Id, rect: Rect, label: &str) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    let on = brand::fade(ui.ctx(), id, response.hovered());
    let color = egui::lerp(
        egui::Rgba::from(accent())..=egui::Rgba::from(Color32::WHITE),
        on * 0.18,
    );
    let shape = if response.is_pointer_button_down_on() {
        rect.shrink(1.0)
    } else {
        rect
    };
    ui.painter().rect_filled(shape, 6.0, color);
    let font = FontId::proportional(15.5);
    let dark = Color32::from_gray(20);
    let text = ui.painter().layout_no_wrap(label.into(), font, dark);
    // Icon und Wort zusammen in die Mitte
    let (icon, gap) = (17.0, 7.0);
    let left = rect.center().x - (icon + gap + text.size().x) / 2.0;
    let place = pos2(left + icon / 2.0, rect.center().y);
    Icon::Play.paint(ui.painter(), place, icon, dark);
    let top = rect.center().y - text.size().y / 2.0;
    ui.painter()
        .galley(pos2(left + icon + gap, top), text, dark);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Runder Play-Knopf auf Kacheln, `on` von 0 (unsichtbar) bis 1
fn play_circle(ui: &Ui, id: Id, center: egui::Pos2, radius: f32, on: f32) -> Response {
    let area = brand::square(center, radius * 2.0);
    let response = ui
        .interact(area, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Play");
    let grow = brand::fade(ui.ctx(), id, response.hovered());
    let color = accent().gamma_multiply(on);
    ui.painter()
        .circle_filled(center, radius * (1.0 + 0.07 * grow), color);
    let dark = Color32::from_gray(20).gamma_multiply(on);
    Icon::Play.paint(ui.painter(), center, (radius * 1.05).round(), dark);
    response
}

/// Der große helle Knopf in der Mitte der Playerleiste
fn play_button(
    ui: &Ui,
    id: Id,
    center: egui::Pos2,
    icon: Icon,
    hint: &str,
    enabled: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(brand::square(center, 40.0), id, sense);
    let grow = brand::fade(ui.ctx(), id, enabled && response.hovered());
    let mut radius = 18.0 + 1.3 * grow;
    if response.is_pointer_button_down_on() {
        radius -= 1.6;
    }
    let gray = if enabled { 236 } else { 80 };
    ui.painter()
        .circle_filled(center, radius, Color32::from_gray(gray));
    icon.paint(ui.painter(), center, 20.0, Color32::from_gray(22));
    response.on_hover_text(hint)
}

/// Knopf zum Aufräumer dieser Playlist
fn clean_up(route: &Route) -> (&'static str, Action) {
    let page = Route::Cleanup(Box::new(route.clone()));
    ("Clean up", Action::Go(page))
}

fn these(count: usize) -> String {
    if count == 0 {
        "songs".into()
    } else {
        plural_titles(count)
    }
}

/// Was zwischen Titel und Länge steht
fn middle_column(page: &Page) -> Option<&'static str> {
    match page.route {
        Route::Mix(Mix::Discover) => Some("Because you like"),
        Route::Stats(_) | Route::Smart(_) => Some("Played"),
        _ if !page.notes.is_empty() => Some("Streams"),
        Route::Album(_) => None,
        _ => Some("Album"),
    }
}

/// Kopfzeile über den Titeln
fn track_columns(ui: &mut Ui, page: &Page) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    let y = rect.center().y - 2.0;
    let is_album = matches!(page.route, Route::Album(_));
    let left = rect.left() + if is_album { 50.0 } else { 102.0 };
    let right = rect.right() - TRACK_END;
    let text = |x: f32, align: Align2, label: &str| {
        let font = FontId::proportional(12.5);
        ui.painter().text(pos2(x, y), align, label, font, WEAK);
    };
    text(rect.left() + 24.0, Align2::CENTER_CENTER, "#");
    text(left, Align2::LEFT_CENTER, "Title");
    if rect.width() > 560.0
        && let Some(label) = middle_column(page)
    {
        text(left + (right - left) * 0.58, Align2::LEFT_CENTER, label);
    }
    text(rect.right() - 14.0, Align2::RIGHT_CENTER, "Time");
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 2.0,
        (1.0, Color32::from_white_alpha(18)),
    );
    ui.add_space(2.0);
}

/// Einzeiliger Text, der bei Platzmangel mit "…" endet. Liefert die belegte Fläche.
pub fn draw_text(ui: &Ui, left_top: egui::Pos2, width: f32, text: RichText) -> Rect {
    let galley = WidgetText::from(text).into_galley(
        ui,
        Some(TextWrapMode::Truncate),
        width.max(0.0),
        TextStyle::Body,
    );
    let rect = Rect::from_min_size(left_top, galley.size());
    ui.painter().galley(left_top, galley, TEXT);
    rect
}

fn row_background(ui: &Ui, rect: Rect, response: &Response, selected: bool) {
    let selected = brand::fade(ui.ctx(), response.id.with("gewaehlt"), selected);
    let hovered = brand::fade(ui.ctx(), response.id, response.hovered());
    let hover = HOVER.gamma_multiply(hovered * (1.0 - selected));
    ui.painter().rect_filled(rect, 5.0, hover);
    let color = Color32::from_gray(55).gamma_multiply(selected);
    ui.painter().rect_filled(rect, 5.0, color);
}

#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    ui: &Ui,
    id: Id,
    center: egui::Pos2,
    icon: Icon,
    hint: &str,
    size: f32,
    on: bool,
    enabled: bool,
) -> Response {
    // Kleine Icons stehen enger beieinander und bekommen eine kleinere Fläche.
    let area = if size > 18.0 { 38.0 } else { 32.0 };
    let rect = Rect::from_center_size(center, Vec2::splat(area));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    titlebar::control(rect);
    let color = match (enabled, on, response.hovered()) {
        (false, ..) => Color32::from_gray(80),
        (_, true, _) => accent(),
        (_, _, true) => Color32::WHITE,
        _ => Color32::from_gray(190),
    };
    let glow = brand::fade(ui.ctx(), id, enabled && response.hovered());
    ui.painter()
        .circle_filled(center, area / 2.0, HOVER.gamma_multiply(glow));
    let pressed = enabled && response.is_pointer_button_down_on();
    let size = if pressed { size * 0.9 } else { size };
    icon.paint(ui.painter(), center, size, color);
    response.on_hover_text(hint)
}

/// Mausrad über dieser Fläche: 5 % je Raste, mit dem Touchpad entsprechend feiner
pub fn scrolled(ui: &Ui, area: Rect) -> Option<f32> {
    if !ui.rect_contains_pointer(area) {
        return None;
    }
    let step: f32 = ui.input(|input| {
        let wheel = input.events.iter().map(|event| match event {
            egui::Event::MouseWheel { unit, delta, .. } => match unit {
                egui::MouseWheelUnit::Point => delta.y / 50.0,
                _ => delta.y,
            },
            _ => 0.0,
        });
        wheel.sum()
    });
    (step != 0.0).then_some(step * 0.05)
}

/// Schmaler Schieberegler. Liefert den neuen Wert (0 bis 1), solange er bewegt wird.
pub fn slider(
    ui: &Ui,
    name: &str,
    rect: Rect,
    value: f32,
    enabled: bool,
) -> (Response, Option<f32>) {
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.id().with(name), sense);
    titlebar::control(rect);
    let line = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
    ui.painter().rect_filled(line, 2.0, Color32::from_gray(75));
    let mut filled = line;
    filled.set_width(line.width() * value.clamp(0.0, 1.0));
    let active = enabled && (response.hovered() || response.dragged());
    ui.painter().rect_filled(
        filled,
        2.0,
        if active {
            accent()
        } else {
            Color32::from_gray(200)
        },
    );
    if active {
        ui.painter()
            .circle_filled(filled.right_center(), 6.0, Color32::WHITE);
    }
    let moved = (response.dragged() || response.clicked())
        .then(|| response.interact_pointer_pos())
        .flatten()
        .map(|pointer| ((pointer.x - line.left()) / line.width()).clamp(0.0, 1.0));
    (response, moved)
}

pub fn format_time(ms: u32) -> String {
    let seconds = ms / 1000;
    match seconds / 3600 {
        0 => format!("{}:{:02}", seconds / 60, seconds % 60),
        hours => format!("{hours}:{:02}:{:02}", seconds / 60 % 60, seconds % 60),
    }
}
