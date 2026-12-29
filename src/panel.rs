//! Das Fach rechts (Warteschlange und Songtext), der Mini-Player und das Rechtsklick-Menü.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{self, Align, Color32, Rect, Sense, Ui, Vec2, pos2, vec2};

use crate::{
    brand,
    icons::Icon,
    local,
    model::{Lyrics, Mix, Route, Sleep, Track},
    song::wake_for_next_line,
    ui::{
        Action, HOVER, TEXT, View, WEAK, accent, artist_route, draw_text, icon_button, slider,
        strong, weak,
    },
    worker::Command,
};

const ROW: f32 = 48.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Closed,
    Song,
    Queue,
    Lyrics,
}

impl Panel {
    const TABS: [(Self, &str); 3] = [
        (Self::Song, "Song"),
        (Self::Lyrics, "Lyrics"),
        (Self::Queue, "Queue"),
    ];

    /// Name in den Einstellungen
    pub fn name(self) -> &'static str {
        match self {
            Self::Closed => "",
            Self::Song => "song",
            Self::Queue => "queue",
            Self::Lyrics => "lyrics",
        }
    }

    pub fn from_name(name: &str) -> Self {
        Self::TABS
            .into_iter()
            .map(|(panel, _)| panel)
            .find(|panel| panel.name() == name)
            .unwrap_or_default()
    }

    /// Die Reiter oben im Fach
    pub fn tabs(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
        let mut x = bar.left();
        for (panel, label) in Self::TABS {
            let font = egui::FontId::proportional(14.0);
            let galley = ui.painter().layout_no_wrap(label.into(), font, TEXT);
            let size = vec2(galley.size().x + 20.0, 28.0);
            let rect = Rect::from_min_size(pos2(x, bar.top() + 2.0), size);
            let response = ui.interact(rect, ui.id().with(label), Sense::click());
            let on = *self == panel;
            let hover = brand::fade(ui.ctx(), response.id, response.hovered() && !on);
            let back = if on {
                Color32::from_gray(58)
            } else {
                HOVER.gamma_multiply(hover)
            };
            ui.painter().rect_filled(rect, 14.0, back);
            let color = if on { Color32::WHITE } else { WEAK };
            let place = egui::Align2::CENTER_CENTER.anchor_size(rect.center(), galley.size());
            ui.painter()
                .galley_with_override_text_color(place.min, galley, color);
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                *self = panel;
            }
            x = rect.right() + 4.0;
        }
        let center = pos2(bar.right() - 14.0, bar.center().y);
        let id = ui.id().with("fach-zu");
        if icon_button(ui, id, center, Icon::Close, "Close", 14.0, false, true).clicked() {
            *self = Self::Closed;
        }
        ui.add_space(8.0);
    }

    pub fn toggle(&mut self, panel: Self) {
        *self = if *self == panel { Self::Closed } else { panel };
    }
}

/// Songtext des laufenden Titels.
#[derive(Default)]
pub struct LyricsView {
    /// Zu welchem Titel er gehört
    pub track: String,
    /// `None`: wird noch geladen
    pub result: Option<Result<Option<Lyrics>, String>>,
    /// Zu welcher Zeile zuletzt gescrollt wurde
    scrolled_to: Option<usize>,
}

impl LyricsView {
    pub fn loading(track: String) -> Self {
        Self {
            track,
            ..Default::default()
        }
    }
}

/// Welche Zeile wird zu diesem Zeitpunkt gesungen?
pub fn current_line(lyrics: &Lyrics, position_ms: u32) -> Option<usize> {
    if !lyrics.synced {
        return None;
    }
    lyrics
        .lines
        .partition_point(|(ms, _)| *ms <= position_ms)
        .checked_sub(1)
}

impl View<'_> {
    // ---------- Warteschlange ----------

    /// Liefert die Titel, zu denen noch Infos fehlen.
    pub fn queue_panel(&mut self, ui: &mut Ui) -> Vec<String> {
        let player = self.player;
        if let Some(track) = &player.track {
            ui.label(weak("Now playing", 12.5));
            let track = track.clone();
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            self.small_track(ui, rect, &track, true, 0.0);
            ui.add_space(8.0);
        }
        if player.upcoming.is_empty() {
            ui.add_space(8.0);
            ui.label(weak(
                "This is where you see what plays next. Right-click a song to add it.",
                13.0,
            ));
            return Vec::new();
        }

        let mut missing = Vec::new();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                for (index, id) in player.upcoming.iter().enumerate() {
                    if index == 0 && player.queued > 0 {
                        ui.label(weak("Added by you", 12.5));
                    } else if index == player.queued {
                        ui.add_space(if index > 0 { 8.0 } else { 0.0 });
                        ui.label(weak("Next up", 12.5));
                    }
                    self.upcoming_row(ui, index, id, &mut missing);
                }
                ui.add_space(12.0);
            });
        missing
    }

    /// Eine Zeile der Warteschlange
    pub fn upcoming_row(
        &mut self,
        ui: &mut Ui,
        index: usize,
        id: &String,
        missing: &mut Vec<String>,
    ) {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let Some(track) = self.tracks.get(id).cloned() else {
            missing.push(id.clone());
            return;
        };
        let hovered = ui.rect_contains_pointer(rect);
        let on = brand::fade(ui.ctx(), response.id, hovered);
        ui.painter()
            .rect_filled(rect, 5.0, HOVER.gamma_multiply(on));
        self.small_track(ui, rect, &track, false, if hovered { 30.0 } else { 0.0 });
        if hovered {
            let center = pos2(rect.right() - 18.0, rect.center().y);
            let button = ui.id().with(("entfernen", index));
            if icon_button(ui, button, center, Icon::Close, "Remove", 13.0, false, true).clicked() {
                self.run(Command::RemoveUpcoming(index, id.clone()));
            }
        }
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.run(Command::Jump(index, id.clone()));
        }
    }

    fn small_track(&mut self, ui: &Ui, rect: Rect, track: &Track, current: bool, right: f32) {
        let cover = Rect::from_min_size(rect.min + vec2(4.0, 5.0), Vec2::splat(38.0));
        self.covers
            .paint(ui, cover, track.cover_small.as_deref(), false);
        let left = cover.right() + 10.0;
        let width = rect.right() - left - 6.0 - right;
        let color = if current { accent() } else { TEXT };
        draw_text(
            ui,
            pos2(left, rect.top() + 6.0),
            width,
            strong(&track.name, 13.5).color(color),
        );
        let artists: Vec<&str> = track
            .artists
            .iter()
            .map(|artist| artist.name.as_str())
            .collect();
        draw_text(
            ui,
            pos2(left, rect.top() + 25.0),
            width,
            weak(artists.join(", "), 12.0),
        );
    }

    // ---------- Songtext ----------

    pub fn lyrics_panel(&mut self, ui: &mut Ui, view: &mut LyricsView, position_ms: u32) {
        if self.player.track.is_none() {
            ui.label(weak("Play a song to see its lyrics here.", 13.0));
            return;
        }
        match &view.result {
            None => {
                ui.spinner();
            }
            Some(Err(message)) => {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            Some(Ok(None)) => {
                ui.label(weak("There are no lyrics for this song.", 13.0));
            }
            Some(Ok(Some(lyrics))) => {
                if !lyrics.synced {
                    ui.label(weak("These lyrics aren't synced to the music.", 12.5));
                }
                self.lyrics_lines(ui, view, position_ms, 17.0);
            }
        }
    }

    /// Der Songtext selbst. Die aktuelle Zeile bleibt in der Mitte.
    pub fn lyrics_lines(
        &mut self,
        ui: &mut Ui,
        view: &mut LyricsView,
        position_ms: u32,
        size: f32,
    ) {
        let Some(Ok(Some(lyrics))) = &view.result else {
            return;
        };
        let current = current_line(lyrics, position_ms);
        // Groß im Vollbild steht der Text auf der Farbe des Covers.
        let big = size > 24.0;
        let (now, past, next) = if big {
            let white = Color32::from_white_alpha;
            (Color32::WHITE, white(80), white(130))
        } else {
            (accent(), Color32::from_gray(110), TEXT)
        };
        egui::ScrollArea::vertical()
            .id_salt((&view.track, big))
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.add_space(8.0);
                for (index, (ms, words)) in lyrics.lines.iter().enumerate() {
                    let words = if words.is_empty() { "♪" } else { words };
                    let color = match current {
                        Some(line) if line == index => now,
                        Some(line) if index < line => past,
                        Some(_) => next,
                        None => TEXT,
                    };
                    let text = strong(words, size).color(color);
                    let sense = if lyrics.synced {
                        Sense::click()
                    } else {
                        Sense::hover()
                    };
                    let line = ui.add(egui::Label::new(text).wrap().selectable(false).sense(sense));
                    if current == Some(index) && view.scrolled_to != current {
                        line.scroll_to_me(Some(Align::Center));
                    }
                    if lyrics.synced
                        && line
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                    {
                        self.run(Command::Seek(*ms));
                    }
                    ui.add_space(size * 0.55);
                }
                // Platz, damit auch die letzte Zeile in die Mitte passt
                ui.add_space(ui.clip_rect().height() * 0.4);
            });

        // Mitlaufen: nur beim Zeilenwechsel, damit man zwischendurch selbst scrollen kann.
        view.scrolled_to = current;
        wake_for_next_line(ui.ctx(), self.player, lyrics, position_ms);
    }

    // ---------- Rechtsklick-Menü ----------

    pub fn track_menu(&mut self, ui: &mut Ui, track: &Arc<Track>, route: &Route) {
        ui.set_min_width(200.0);
        if ui.button("Play next").clicked() {
            self.run(Command::Enqueue {
                tracks: vec![track.id.clone()],
                next: true,
            });
        }
        if ui.button("Add to queue").clicked() {
            self.run(Command::Enqueue {
                tracks: vec![track.id.clone()],
                next: false,
            });
        }
        let is_local = local::is_local(&track.id);
        if !is_local && ui.button("Go to song radio").clicked() {
            self.run(Command::Radio(track.id.clone()));
        }
        let liked = &self.library.liked;
        if liked.is_known() && !is_local {
            let (on, label) = if liked.has(&track.id) {
                (false, "Remove from Liked Songs")
            } else {
                (true, "Add to Liked Songs")
            };
            if ui.button(label).clicked() {
                self.actions.push(Action::Like(track.id.clone(), on));
            }
        }
        ui.menu_button("Add to local playlist", |ui| {
            if ui.button("New playlist …").clicked() {
                self.actions.push(Action::NewList(vec![track.id.clone()]));
            }
            let library = self.library;
            if !library.lists.is_empty() {
                ui.separator();
            }
            for list in &library.lists {
                if ui.button(&list.name).clicked() {
                    self.actions
                        .push(Action::AddToList(list.id.clone(), vec![track.id.clone()]));
                }
            }
        });
        if let Route::Own(list) = route
            && ui.button("Remove from this playlist").clicked()
        {
            self.actions
                .push(Action::RemoveFromList(list.clone(), track.id.clone()));
        }
        ui.separator();
        if is_local {
            return self.file_menu(ui, track, route);
        }
        for artist in &track.artists {
            if ui.button(format!("Go to {}", artist.name)).clicked() {
                self.go(Route::Artist(artist.id.clone()));
            }
        }
        if ui.button("Go to album").clicked() {
            self.go(Route::Album(track.album.id.clone()));
        }
        if ui.button("Song details").clicked() {
            self.actions.push(Action::Details(track.clone()));
        }
        ui.separator();
        if *route == Route::Mix(Mix::Discover) && ui.button("Not for me").clicked() {
            self.actions.push(Action::Dismiss(track.id.clone()));
        }
        self.block_button(ui, track);
        let blocked = &self.library.blocked;
        for artist in &track.artists {
            let word = if blocked.has_artist(&artist.id) {
                "Unblock"
            } else {
                "Block"
            };
            if ui.button(format!("{word} {}", artist.name)).clicked() {
                self.actions.push(Action::BlockArtist(artist.clone()));
            }
        }
        ui.separator();
        if ui.button("Copy link").clicked() {
            ui.ctx()
                .copy_text(format!("https://open.spotify.com/track/{}", track.id));
        }
    }

    fn block_button(&mut self, ui: &mut Ui, track: &Track) {
        let label = if self.library.blocked.has_track(&track.id) {
            "Unblock song"
        } else {
            "Never play this song"
        };
        if ui.button(label).clicked() {
            self.actions.push(Action::BlockTrack(track.id.clone()));
        }
    }

    /// Der untere Teil des Menüs bei eigenen Dateien
    fn file_menu(&mut self, ui: &mut Ui, track: &Track, route: &Route) {
        for artist in &track.artists {
            if let Some(search) = artist_route(artist)
                && ui.button(format!("Search for {}", artist.name)).clicked()
            {
                self.go(search);
            }
        }
        if ui.button("Show in folder").clicked() {
            self.actions.push(Action::ShowFile(track.id.clone()));
        }
        ui.separator();
        self.block_button(ui, track);
        if *route == Route::Local
            && ui
                .button("Remove from Rustify")
                .on_hover_text("The file stays on your PC")
                .clicked()
        {
            self.actions.push(Action::RemoveFile(track.id.clone()));
        }
    }

    /// Was unten rechts keinen eigenen Knopf braucht
    pub fn more_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(190.0);
        if ui
            .add(egui::Button::new("Full screen").shortcut_text("F11"))
            .clicked()
        {
            self.actions.push(Action::ToggleFull);
        }
        if ui
            .add(egui::Button::new("Mini player").shortcut_text("Ctrl+M"))
            .clicked()
        {
            self.actions.push(Action::ToggleMini);
        }
        ui.separator();
        if ui.button("Equalizer").clicked() {
            self.actions.push(Action::Equalizer);
        }
        ui.menu_button("Sleep timer", |ui| self.sleep_menu(ui));
        if let Some(track) = &self.player.track
            && ui.button("Song details").clicked()
        {
            self.actions.push(Action::Details(track.clone()));
        }
    }

    // ---------- Einschlaf-Timer ----------

    pub fn sleep_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(190.0);
        ui.label(weak("Stop playing", 12.5));
        for minutes in [15, 30, 45, 60, 90] {
            if ui.button(format!("in {minutes} minutes")).clicked() {
                let at = Instant::now() + Duration::from_secs(minutes * 60);
                self.run(Command::Sleep(Sleep::At(at)));
            }
        }
        let playing = self.player.track.is_some();
        if ui
            .add_enabled(playing, egui::Button::new("after this song"))
            .clicked()
        {
            self.run(Command::Sleep(Sleep::AfterTrack));
        }
        if self.player.sleep != Sleep::Off {
            ui.separator();
            if ui.button("Turn off timer").clicked() {
                self.run(Command::Sleep(Sleep::Off));
            }
        }
    }

    // ---------- Mini-Player ----------

    /// `message`: Fehler, der kurz statt der Künstler erscheint
    pub fn mini_player(&mut self, ui: &mut Ui, position_ms: u32, message: Option<&str>) {
        let rect = ui.max_rect();
        let cover = Rect::from_min_size(rect.min, Vec2::splat(rect.height()));
        let track = self.player.track.clone();
        let image = track.as_ref().and_then(|track| track.cover.as_deref());
        self.covers.paint(ui, cover, image, false);

        let left = cover.right() + 12.0;
        let width = rect.right() - left - 64.0;
        match &track {
            Some(track) => {
                let heart = pos2(rect.right() - 44.0, rect.top() + 12.0);
                let id = ui.id().with("mini-herz");
                self.heart(ui, id, heart, &track.id, 17.0, accent());
                draw_text(ui, pos2(left, rect.top()), width, strong(&track.name, 14.0));
                let artists: Vec<&str> = track
                    .artists
                    .iter()
                    .map(|artist| artist.name.as_str())
                    .collect();
                if message.is_none() {
                    let line = pos2(left, rect.top() + 19.0);
                    draw_text(ui, line, width, weak(artists.join(", "), 12.0));
                }
            }
            None => {
                draw_text(
                    ui,
                    pos2(left, rect.top()),
                    width,
                    weak("Nothing is playing", 13.5),
                );
            }
        }

        if let Some(message) = message {
            let color = ui.visuals().error_fg_color;
            let line = pos2(left, rect.top() + 19.0);
            draw_text(ui, line, width, weak(message, 12.0).color(color));
        }

        let active = track.is_some();
        let play = if active && !self.player.paused {
            (Icon::Pause, "Pause")
        } else {
            (Icon::Play, "Play")
        };
        let buttons = [
            (Icon::Previous, "Previous", 18.0, Command::Previous),
            (play.0, play.1, 24.0, Command::TogglePause),
            (Icon::Next, "Next", 18.0, Command::Next),
        ];
        let middle = (left + rect.right()) / 2.0;
        for (index, (icon, hint, size, command)) in buttons.into_iter().enumerate() {
            let center = pos2(middle + (index as f32 - 1.0) * 42.0, rect.top() + 54.0);
            let id = ui.id().with(("mini", index));
            if icon_button(ui, id, center, icon, hint, size, false, active).clicked() {
                self.run(command);
            }
        }

        let duration = track.as_ref().map_or(0, |track| track.duration_ms);
        let bar = Rect::from_min_max(
            pos2(left, rect.bottom() - 12.0),
            pos2(rect.right() - 4.0, rect.bottom()),
        );
        let value = position_ms as f32 / duration.max(1) as f32;
        let (response, value) = slider(ui, "mini-fortschritt", bar, value, active);
        if (response.clicked() || response.drag_stopped())
            && let Some(value) = value
        {
            self.run(Command::Seek((value * duration as f32) as u32));
        }

        let center = pos2(rect.right() - 14.0, rect.top() + 12.0);
        let id = ui.id().with("gross");
        if icon_button(ui, id, center, Icon::Full, "Full window", 16.0, false, true).clicked() {
            self.actions.push(Action::ToggleMini);
        }
    }
}

/// Zeigt, wie lange der Einschlaf-Timer noch läuft.
pub fn sleep_hint(sleep: Sleep) -> String {
    match sleep {
        Sleep::Off => "Sleep timer".into(),
        Sleep::AfterTrack => "Stops after this song".into(),
        Sleep::At(at) => {
            let left = at
                .saturating_duration_since(Instant::now())
                .as_secs()
                .div_ceil(60);
            format!("Stops in {left} min")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_line_being_sung() {
        let mut lyrics = Lyrics {
            lines: vec![(1000, "a".into()), (2000, "b".into()), (2000, "c".into())],
            synced: true,
        };
        assert_eq!(current_line(&lyrics, 0), None);
        assert_eq!(current_line(&lyrics, 1000), Some(0));
        assert_eq!(current_line(&lyrics, 9000), Some(2));
        lyrics.synced = false;
        assert_eq!(current_line(&lyrics, 9000), None);
    }
}
