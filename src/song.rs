//! Alles rund um den laufenden Titel: das Fach rechts und die große Ansicht im Vollbild.

use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, Rect, Sense, Ui, Vec2, pos2, text::LayoutJob,
    vec2,
};

use crate::{
    brand,
    icons::Icon,
    model::{ArtistInfo, Lyrics, PlayerState, Route},
    panel::{LyricsView, Panel, current_line},
    ui::{Action, TEXT, View, WEAK, accent, draw_text, headline, strong, weak},
};

/// Dunkle Fläche in der Farbe des Covers
const NO_COLOR: Color32 = Color32::from_gray(44);

/// Neu zeichnen, sobald die nächste Zeile gesungen wird
pub fn wake_for_next_line(ctx: &egui::Context, player: &PlayerState, lyrics: &Lyrics, now: u32) {
    let next = current_line(lyrics, now).map_or(0, |line| line + 1);
    if let Some((next, _)) = lyrics.lines.get(next).filter(|_| !player.paused) {
        ctx.request_repaint_after(Duration::from_millis(next.saturating_sub(now).into()));
    }
}

impl View<'_> {
    /// Farbe des laufenden Covers, wechselt weich mit dem Titel
    pub fn song_color(&self, ctx: &egui::Context) -> Color32 {
        let track = self.player.track.as_ref();
        let color = track.and_then(|track| {
            self.covers
                .tint(track.cover_large.as_deref())
                .or(self.covers.tint(track.cover.as_deref()))
        });
        brand::blend(ctx, Id::new("songfarbe"), color.unwrap_or(NO_COLOR))
    }

    // ---------- Fach rechts ----------

    /// Liefert die Titel, zu denen noch Infos fehlen.
    pub fn song_panel(
        &mut self,
        ui: &mut Ui,
        lyrics: &LyricsView,
        info: Option<&ArtistInfo>,
        position_ms: u32,
        panel: &mut Panel,
    ) -> Vec<String> {
        let player = self.player;
        let Some(track) = &player.track else {
            ui.add_space(8.0);
            ui.label(weak("Play something and you'll see it here.", 13.0));
            return Vec::new();
        };
        let mut missing = Vec::new();
        let color = self.song_color(ui.ctx());
        egui::ScrollArea::vertical()
            .id_salt("song")
            .auto_shrink(false)
            .show(ui, |ui| {
                let width = ui.available_width();
                let (cover, response) = ui.allocate_exact_size(Vec2::splat(width), Sense::click());
                self.covers
                    .paint_sized(ui, cover, track.cover_large.as_deref(), false, true);
                let response = response.on_hover_cursor(CursorIcon::PointingHand);
                if response.clicked() {
                    self.go(Route::Album(track.album.id.clone()));
                }
                response.context_menu(|ui| self.track_menu(ui, track, &Route::Home));
                ui.add_space(10.0);
                let (line, _) = ui.allocate_exact_size(vec2(width, 48.0), Sense::hover());
                headline(ui, line.min, width - 38.0, &track.name, 20.0);
                let heart = pos2(line.right() - 14.0, line.top() + 22.0);
                let id = ui.id().with("song-herz");
                self.heart(ui, id, heart, &track.id, 21.0, accent());
                let id = ui.id().with("song-kuenstler");
                let artists = pos2(line.left(), line.top() + 27.0);
                self.artist_links(ui, id, artists, width - 38.0, &track.artists, 14.0);

                if let Some(Ok(Some(lyrics))) = &lyrics.result
                    && lyrics.synced
                {
                    ui.add_space(12.0);
                    let hint = "Open lyrics";
                    if lyrics_card(ui, lyrics, position_ms, color)
                        .on_hover_text(hint)
                        .clicked()
                    {
                        *panel = Panel::Lyrics;
                    }
                    wake_for_next_line(ui.ctx(), player, lyrics, position_ms);
                }

                let next: Vec<&String> = player.upcoming.iter().take(3).collect();
                let is_known = next.first().is_some_and(|id| self.tracks.contains_key(*id));
                if !is_known {
                    missing.extend(next.into_iter().cloned());
                } else {
                    ui.add_space(18.0);
                    if title_with_link(ui, "Next up", Some("Show queue")) {
                        *panel = Panel::Queue;
                    }
                    for (index, id) in next.into_iter().enumerate() {
                        self.upcoming_row(ui, index, id, &mut missing);
                    }
                }

                if let Some(info) = info {
                    self.about_artist(ui, info);
                }
                ui.add_space(16.0);
            });
        missing
    }

    fn about_artist(&mut self, ui: &mut Ui, info: &ArtistInfo) {
        let width = ui.available_width();
        ui.add_space(18.0);
        title_with_link(ui, "About the artist", None);
        let route = Route::Artist(info.artist.id.clone());
        let (rect, response) = ui.allocate_exact_size(vec2(width, 64.0), Sense::click());
        let on = brand::fade(ui.ctx(), response.id, response.hovered());
        ui.painter()
            .rect_filled(rect, 6.0, Color32::from_gray(38).gamma_multiply(on));
        let image = Rect::from_min_size(rect.min + vec2(4.0, 4.0), Vec2::splat(56.0));
        self.covers.paint(ui, image, info.image.as_deref(), true);
        let left = image.right() + 12.0;
        let room = rect.right() - left - 4.0;
        draw_text(
            ui,
            pos2(left, rect.top() + 13.0),
            room,
            strong(&info.artist.name, 15.0),
        );
        draw_text(
            ui,
            pos2(left, rect.top() + 33.0),
            room,
            weak("Go to artist", 12.5),
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            self.go(route);
        }
        if !info.about.is_empty() {
            ui.add_space(8.0);
            let galley = wrapped(ui, &info.about, 13.0, Color32::from_gray(175), width, 6);
            let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
            ui.painter().galley(rect.min, galley, WEAK);
        }
        if let Some(newest) = &info.newest {
            ui.add_space(12.0);
            self.tile(ui, "neu", newest, width);
        }
        if !info.similar.is_empty() {
            ui.add_space(18.0);
            title_with_link(ui, "Similar artists", None);
            for (index, card) in info.similar.iter().enumerate() {
                self.tile(ui, ("aehnlich", index), card, width);
                ui.add_space(6.0);
            }
        }
    }

    // ---------- Große Ansicht ----------

    pub fn full_view(&mut self, ui: &mut Ui, lyrics: &mut LyricsView, position_ms: u32) {
        let rect = ui.max_rect();
        let color = self.song_color(ui.ctx());
        ui.painter().rect_filled(rect, 0.0, color);
        let shade = Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max);
        brand::rise(ui.painter(), shade, Color32::from_black_alpha(120));

        let close = brand::square(pos2(rect.right() - 34.0, rect.top() + 34.0), 40.0);
        let button = ui
            .interact(close, ui.id().with("kleiner"), Sense::click())
            .on_hover_text("Leave full screen (Esc)");
        let on = brand::fade(ui.ctx(), button.id, button.hovered());
        ui.painter()
            .rect_filled(close, 8.0, Color32::from_black_alpha((90.0 * on) as u8));
        Icon::Close.paint(ui.painter(), close.center(), 20.0, Color32::WHITE);
        if button.clicked() {
            self.actions.push(Action::ToggleFull);
        }

        let player = self.player;
        let Some(track) = &player.track else {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Nothing is playing",
                FontId::proportional(24.0),
                TEXT,
            );
            return;
        };
        let has_lyrics = matches!(&lyrics.result, Some(Ok(Some(_))));
        let left_width = if has_lyrics {
            rect.width() * 0.44
        } else {
            rect.width()
        };
        let size = (rect.height() - 190.0)
            .min(left_width - 120.0)
            .clamp(120.0, 620.0);
        let top = rect.center().y - (size + 96.0) / 2.0;
        let cover = Rect::from_min_size(
            pos2(rect.left() + (left_width - size) / 2.0, top),
            Vec2::splat(size),
        );
        self.covers
            .paint_sized(ui, cover, track.cover_large.as_deref(), false, true);
        ui.interact(cover, ui.id().with("gross-bild"), Sense::click())
            .context_menu(|ui| self.track_menu(ui, track, &Route::Home));
        let line = pos2(cover.left(), cover.bottom() + 20.0);
        headline(ui, line, size - 56.0, &track.name, 30.0);
        let heart = pos2(cover.right() - 18.0, line.y + 28.0);
        let id = ui.id().with("gross-herz");
        self.heart(ui, id, heart, &track.id, 30.0, Color32::WHITE);
        let names: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
        let light = Color32::from_white_alpha(190);
        draw_text(
            ui,
            line + vec2(0.0, 42.0),
            size - 56.0,
            strong(names.join(", "), 18.0).color(light),
        );

        if has_lyrics {
            let area = Rect::from_min_max(
                pos2(rect.left() + left_width, rect.top() + 60.0),
                pos2(rect.right() - 60.0, rect.bottom() - 20.0),
            );
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt("gross"));
            self.lyrics_lines(&mut ui, lyrics, position_ms, 30.0);
        }
    }
}

/// Drei Zeilen Songtext: die vorige, die aktuelle und die nächste
fn lyrics_card(ui: &mut Ui, lyrics: &Lyrics, position_ms: u32, color: Color32) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 116.0), Sense::click());
    ui.painter().rect_filled(rect, 6.0, color);
    let inner = rect.shrink2(vec2(14.0, 12.0));
    let current = current_line(lyrics, position_ms);
    let words = |line: Option<usize>| {
        let words = line.and_then(|line| lyrics.lines.get(line));
        words.map_or("", |(_, words)| if words.is_empty() { "♪" } else { words })
    };
    let quiet = Color32::from_white_alpha(130);
    let before = words(current.and_then(|line| line.checked_sub(1)));
    let after = words(Some(current.map_or(0, |line| line + 1)));
    draw_text(
        ui,
        inner.min,
        inner.width(),
        strong(before, 13.5).color(quiet),
    );
    // Noch vor der ersten Zeile
    let now = if current.is_some() {
        words(current)
    } else {
        "♪"
    };
    let galley = wrapped(ui, now, 17.0, Color32::WHITE, inner.width(), 2);
    let y = inner.center().y - galley.size().y / 2.0;
    ui.painter()
        .galley(pos2(inner.left(), y), galley, Color32::WHITE);
    let last = pos2(inner.left(), inner.bottom() - 17.0);
    draw_text(ui, last, inner.width(), strong(after, 13.5).color(quiet));
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Überschrift im Fach, rechts daneben vielleicht etwas zum Anklicken
fn title_with_link(ui: &mut Ui, title: &str, link: Option<&str>) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
    headline(ui, rect.min, width * 0.65, title, 15.5);
    let Some(link) = link else { return false };
    let font = FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(link.into(), font, WEAK);
    let area = Align2::RIGHT_TOP.anchor_size(rect.right_top() + vec2(0.0, 3.0), galley.size());
    let response = ui.interact(area, ui.id().with(title), Sense::click());
    let color = if response.hovered() { TEXT } else { WEAK };
    ui.painter()
        .galley_with_override_text_color(area.min, galley, color);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// Mehrzeiliger Text, der nach `rows` Zeilen mit "…" endet
fn wrapped(
    ui: &Ui,
    text: &str,
    size: f32,
    color: Color32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple(text.into(), FontId::proportional(size), color, width);
    job.wrap.max_rows = rows;
    ui.fonts(|fonts| fonts.layout_job(job))
}
