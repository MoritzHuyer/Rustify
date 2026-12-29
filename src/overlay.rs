//! Die Einblendung mit dem laufenden Lied, auch über Spielen und anderen Programmen. Es ist ein
//! eigenes kleines Fenster, durch das man hindurchklickt und das nie die Tastatur bekommt.
//! Gezeichnet wird mit egui wie der Rest von Rustify, nur ohne Grafikkarte.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::{
    egui::{
        self, Align2, Color32, ColorImage, FontId, Rect, TextureId, TextureOptions, Vec2,
        epaint::{ImageDelta, Mesh, Primitive, RectShape, text::LayoutJob},
        pos2, vec2,
    },
    epaint::text::TextWrapping,
};
use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
            GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
            SelectObject,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, GetForegroundWindow, HWND_TOPMOST, RegisterClassW,
                SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos,
                ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW, WS_EX_LAYERED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::w,
};

use crate::{
    desktop,
    fonts::Fonts,
    hotkeys::{Config, Corner, Note, Popup, Task},
    icons::Icon,
    model::{PlayerState, Track},
    ui::{TEXT, WEAK, accent},
    worker::Command,
};

const SIZE_POINTS: Vec2 = vec2(330.0, 76.0);
const COVER: f32 = 52.0;
/// Abstand zum Rand des Bildschirms
const MARGIN: f32 = 24.0;
const APPEAR: Duration = Duration::from_millis(140);
const STAY: Duration = Duration::from_millis(2800);
const VANISH: Duration = Duration::from_millis(320);
/// So lange gehört ein neues Lied noch zum Tastendruck.
const ANSWER: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, PartialEq)]
struct Content {
    title: String,
    second: String,
    icon: Icon,
    cover: Option<String>,
    /// Statt der zweiten Zeile ein Balken
    volume: Option<u8>,
}

pub struct Overlay {
    commands: UnboundedSender<Command>,
    state: State,
    canvas: Option<Canvas>,
    window: Option<HWND>,
    content: Option<Content>,
    /// Das laufende Lied
    current: Option<Arc<Track>>,
    /// Letztes Cover mit seiner Adresse
    cover: Option<(String, ColorImage)>,
    corner: Corner,
    shown: Option<Instant>,
    /// Bis wann die Einblendung voll zu sehen ist
    until: Instant,
}

/// Was zuletzt lief und welche Taste noch auf eine Antwort wartet
#[derive(Default)]
struct State {
    started: bool,
    track: Option<String>,
    pressed: Option<(Task, Instant)>,
}

impl State {
    /// Welches Zeichen jetzt eingeblendet werden soll, wenn überhaupt.
    fn player(&mut self, player: &PlayerState, popup: Popup, now: Instant) -> Option<Icon> {
        let id = player.track.as_ref().map(|track| track.id.clone());
        let changed = id != self.track;
        self.track = id.clone();
        // Beim Start ist noch das Lied vom letzten Mal da, das ist keine Neuigkeit.
        let started = std::mem::replace(&mut self.started, true);
        id?;
        let pressed = self.pressed.filter(|(_, at)| now - *at < ANSWER);
        if popup == Popup::Off {
            return None;
        }
        match pressed {
            Some((Task::Toggle, _)) => {
                self.pressed = None;
                Some(if player.paused {
                    Icon::Pause
                } else {
                    Icon::Play
                })
            }
            Some((Task::Next | Task::Previous, _)) => {
                self.pressed = None;
                Some(Icon::Levels)
            }
            _ if popup == Popup::Songs && changed && started && !player.paused => {
                Some(Icon::Levels)
            }
            _ => None,
        }
    }
}

impl Overlay {
    pub fn new(commands: UnboundedSender<Command>) -> Self {
        Self {
            commands,
            state: State::default(),
            canvas: None,
            window: None,
            content: None,
            current: None,
            cover: None,
            corner: Corner::TopRight,
            shown: None,
            until: Instant::now(),
        }
    }

    pub fn key(&mut self, task: Task) {
        self.state.pressed = Some((task, Instant::now()));
    }

    pub fn note(&mut self, note: Note, config: &Config) {
        self.corner = config.corner;
        let on = config.popup != Popup::Off;
        match note {
            Note::Player(player) => {
                let by_key = self.state.pressed.is_some();
                let icon = self.state.player(&player, config.popup, Instant::now());
                let track = player.track;
                if let (Some(icon), Some(track)) = (icon, &track)
                    // In Rustify selbst sieht man ja schon, was läuft.
                    && (by_key || !is_in_front())
                {
                    self.show(song(track, icon));
                } else if let (Some(content), Some(track)) = (&self.content, &track)
                    && self.shown.is_some()
                    && content.icon == Icon::Levels
                    && content.title != track.name
                {
                    // Der Name kam erst nach, oder es ging schnell weiter.
                    self.show(song(track, Icon::Levels));
                }
                self.current = track;
            }
            Note::Volume(volume) if on => {
                let icon = match volume {
                    0 => Icon::Mute,
                    1..=50 => Icon::Quiet,
                    _ => Icon::Loud,
                };
                let mut content = match &self.current {
                    Some(track) => song(track, icon),
                    None => Content::plain("Volume", icon),
                };
                content.volume = Some(volume);
                self.show(content);
            }
            Note::Liked(new) if on => {
                if let Some(track) = &self.current {
                    let mut content = song(track, Icon::Heart);
                    content.second = if new {
                        "Added to Liked Songs"
                    } else {
                        "Already in Liked Songs"
                    }
                    .into();
                    self.show(content);
                }
            }
            Note::Cover(url, image) => {
                let wanted = self
                    .content
                    .as_ref()
                    .and_then(|content| content.cover.as_ref());
                if wanted == Some(&url) {
                    self.cover = Some((url, image));
                    self.draw();
                }
            }
            Note::Preview => {
                let content = match &self.current {
                    Some(track) => song(track, Icon::Levels),
                    None => Content::plain("This is where your song shows up", Icon::Levels),
                };
                self.show(content);
            }
            _ => {}
        }
    }

    fn show(&mut self, content: Content) {
        let known = self.cover.as_ref().map(|(url, _)| url);
        if let Some(url) = content.cover.as_ref().filter(|url| known != Some(url)) {
            let _ = self.commands.send(Command::PopupCover(url.clone()));
        }
        let now = Instant::now();
        let same = self.content.as_ref() == Some(&content) && self.shown.is_some();
        self.content = Some(content);
        // Ist sie schon zu sehen, ändert sich nur der Inhalt.
        if self.shown.is_none() || now > self.until {
            self.shown = Some(now);
        }
        self.until = now + STAY;
        if !same {
            self.draw();
        }
    }

    /// Blendet ein und aus. Liefert, wann es weitergeht (`None`: es ist nichts zu tun).
    pub fn step(&mut self, now: Instant) -> Option<Duration> {
        let shown = self.shown?;
        let alpha = visibility(now, shown, self.until);
        if alpha == 0.0 && now > self.until {
            self.shown = None;
            if let Some(window) = self.window {
                let _ = unsafe { ShowWindow(window, SW_HIDE) };
            }
            return None;
        }
        self.set_alpha(alpha);
        let steady = now >= shown + APPEAR && now < self.until;
        Some(if steady {
            self.until - now
        } else {
            Duration::from_millis(15)
        })
    }

    fn set_alpha(&self, alpha: f32) {
        if let Some(window) = self.window {
            let blend = blend(alpha);
            let _ = unsafe {
                UpdateLayeredWindow(
                    window,
                    None,
                    None,
                    None,
                    None,
                    None,
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
            };
        }
    }

    fn draw(&mut self) {
        let Some(content) = &self.content else { return };
        let Some((corner, scale)) = place(self.corner) else {
            return;
        };
        let cover = self.cover.as_ref();
        let cover = cover.filter(|(url, _)| content.cover.as_ref() == Some(url));
        let canvas = self.canvas.get_or_insert_with(Canvas::new);
        let image = canvas.paint(content, cover.map(|(_, image)| image), scale);
        if self.window.is_none() {
            self.window = create_window();
        }
        if let Some(window) = self.window {
            let shown = self.shown.unwrap_or_else(Instant::now);
            let alpha = visibility(Instant::now(), shown, self.until);
            present(window, &image, corner, alpha);
        }
    }
}

impl Content {
    fn plain(title: &str, icon: Icon) -> Self {
        Self {
            title: title.into(),
            second: "Rustify".into(),
            icon,
            cover: None,
            volume: None,
        }
    }
}

fn song(track: &Track, icon: Icon) -> Content {
    let artists: Vec<&str> = track.artists.iter().map(|a| a.name.as_str()).collect();
    Content {
        title: track.name.clone(),
        second: artists.join(", "),
        icon,
        cover: track.cover.clone(),
        volume: None,
    }
}

/// Wie deutlich die Einblendung gerade zu sehen ist, von 0 bis 1
fn visibility(now: Instant, shown: Instant, until: Instant) -> f32 {
    let part = |time: Duration, whole: Duration| time.as_secs_f32() / whole.as_secs_f32();
    let come = part(now.saturating_duration_since(shown), APPEAR);
    let go = 1.0 - part(now.saturating_duration_since(until), VANISH);
    come.min(go).clamp(0.0, 1.0)
}

// ---------- Zeichnen ----------

struct Canvas {
    ctx: egui::Context,
    fonts: Fonts,
    textures: HashMap<TextureId, ColorImage>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            ctx: egui::Context::default(),
            fonts: Fonts::default(),
            textures: HashMap::new(),
        }
    }

    fn paint(&mut self, content: &Content, cover: Option<&ColorImage>, scale: f32) -> ColorImage {
        let size = SIZE_POINTS * scale;
        let size = [size.x.round() as usize, size.y.round() as usize];
        self.ctx.set_pixels_per_point(scale);
        let cover = cover.map(|image| {
            // Vorher genau passend verkleinern, sonst flimmert das Bild.
            let image = shrink(image, (COVER * scale).round() as usize);
            self.ctx
                .load_texture("einblendung", image, TextureOptions::LINEAR)
        });
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), SIZE_POINTS)),
            ..Default::default()
        };
        // Der erste Durchgang lädt fehlende Schriften nach, erst der zweite zählt.
        let mut result = None;
        for _ in 0..2 {
            let fonts = &mut self.fonts;
            let output = self.ctx.run(input(), |ctx| {
                fonts.cover(ctx, [&*content.title, &*content.second].into_iter());
                card(ctx, content, cover.as_ref());
            });
            for (id, delta) in &output.textures_delta.set {
                update_texture(&mut self.textures, *id, delta);
            }
            result = Some(output);
        }
        let mut image = ColorImage::filled(size, Color32::TRANSPARENT);
        let Some(output) = result else { return image };
        for part in self.ctx.tessellate(output.shapes, scale) {
            if let Primitive::Mesh(mesh) = part.primitive
                && let Some(texture) = self.textures.get(&mesh.texture_id)
            {
                fill(&mut image, &mesh, texture, part.clip_rect * scale, scale);
            }
        }
        // Das Cover gehört egui, sein Bild wird beim nächsten Mal ersetzt.
        drop(cover);
        for id in &output.textures_delta.free {
            self.textures.remove(id);
        }
        image
    }
}

fn card(ctx: &egui::Context, content: &Content, cover: Option<&egui::TextureHandle>) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let area = Rect::from_min_size(pos2(0.0, 0.0), SIZE_POINTS);
    let back = Color32::from_rgba_unmultiplied(27, 27, 27, 247);
    painter.rect(
        area.shrink(1.0),
        10.0,
        back,
        (1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
        egui::StrokeKind::Inside,
    );
    let picture = Rect::from_min_size(pos2(12.0, 12.0), Vec2::splat(COVER));
    match cover {
        Some(texture) => {
            let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            let shape = RectShape::filled(picture, 5.0, Color32::WHITE);
            painter.add(shape.with_texture(texture.id(), whole));
        }
        None => {
            painter.rect_filled(picture, 5.0, Color32::from_gray(45));
            Icon::Levels.paint(&painter, picture.center(), 24.0, Color32::from_gray(110));
        }
    }
    let left = picture.right() + 13.0;
    let width = area.right() - 50.0 - left;
    let line = |text: &str, size: f32, color: Color32| {
        let mut job = LayoutJob::simple_singleline(text.into(), FontId::proportional(size), color);
        job.wrap = TextWrapping::truncate_at_width(width);
        ctx.fonts(|fonts| fonts.layout_job(job))
    };
    let title = line(&content.title, 15.5, TEXT);
    let middle = area.center().y;
    let second = |galley: Arc<egui::Galley>| {
        painter.galley(pos2(left, middle + 2.0), galley, WEAK);
    };
    painter.galley(pos2(left, middle - 1.0 - title.size().y), title, TEXT);
    if let Some(volume) = content.volume {
        let bar = Rect::from_min_size(pos2(left, middle + 9.0), vec2(width - 44.0, 4.0));
        painter.rect_filled(bar, 2.0, Color32::from_gray(75));
        let mut full = bar;
        full.set_width(bar.width() * f32::from(volume) / 100.0);
        painter.rect_filled(full, 2.0, accent());
        let at = pos2(left + width, bar.center().y);
        let font = FontId::proportional(13.0);
        painter.text(at, Align2::RIGHT_CENTER, format!("{volume} %"), font, WEAK);
    } else {
        second(line(&content.second, 13.0, WEAK));
    }
    let at = pos2(area.right() - 27.0, middle);
    content.icon.paint(&painter, at, 20.0, accent());
}

fn update_texture(
    textures: &mut HashMap<TextureId, ColorImage>,
    id: TextureId,
    delta: &ImageDelta,
) {
    let egui::ImageData::Color(new) = &delta.image;
    let Some([left, top]) = delta.pos else {
        textures.insert(id, (**new).clone());
        return;
    };
    if let Some(old) = textures.get_mut(&id) {
        let [width, height] = new.size;
        for y in 0..height {
            let from = &new.pixels[y * width..][..width];
            let start = (top + y) * old.size[0] + left;
            old.pixels[start..][..width].copy_from_slice(from);
        }
    }
}

/// Verkleinert ein Bild auf ein Quadrat, jeder Bildpunkt ist der Durchschnitt seiner Fläche.
fn shrink(image: &ColorImage, side: usize) -> ColorImage {
    let [width, height] = image.size;
    if side == 0 || width <= side || height <= side {
        return image.clone();
    }
    let mut small = ColorImage::filled([side, side], Color32::BLACK);
    for y in 0..side {
        for x in 0..side {
            let rows = y * height / side..(y + 1) * height / side;
            let columns = x * width / side..(x + 1) * width / side;
            let count = (rows.len() * columns.len()) as u32;
            let mut sum = [0u32; 3];
            for row in rows {
                for pixel in &image.pixels[row * width..][columns.clone()] {
                    let color = [pixel.r(), pixel.g(), pixel.b()];
                    sum.iter_mut()
                        .zip(color)
                        .for_each(|(sum, c)| *sum += u32::from(c));
                }
            }
            let [r, g, b] = sum.map(|sum| (sum / count) as u8);
            small.pixels[y * side + x] = Color32::from_rgb(r, g, b);
        }
    }
    small
}

/// Malt Dreiecke, wie es sonst die Grafikkarte macht.
fn fill(image: &mut ColorImage, mesh: &Mesh, texture: &ColorImage, clip: Rect, scale: f32) {
    let [width, height] = image.size;
    for corners in mesh.indices.as_chunks::<3>().0 {
        let mut points = corners.map(|index| mesh.vertices[index as usize]);
        points.iter_mut().for_each(|point| point.pos *= scale);
        // Doppelte Fläche zwischen einer Kante und einem Punkt, das Vorzeichen sagt die Seite.
        let side = |a: egui::Pos2, b: egui::Pos2, p: egui::Pos2| {
            (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
        };
        let mut area = side(points[0].pos, points[1].pos, points[2].pos);
        if area < 0.0 {
            points.swap(1, 2);
            area = -area;
        }
        if area < 1e-6 {
            continue;
        }
        let all = points.map(|point| point.pos);
        let bounds = Rect::from_points(&all).intersect(clip);
        if bounds.is_negative() {
            continue;
        }
        let columns = bounds.left().max(0.0) as usize..(bounds.right().ceil() as usize).min(width);
        for y in bounds.top().max(0.0) as usize..(bounds.bottom().ceil() as usize).min(height) {
            for x in columns.clone() {
                let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
                let mut share = [0.0; 3];
                let inside = (0..3).all(|index| {
                    let (a, b) = (all[(index + 1) % 3], all[(index + 2) % 3]);
                    share[index] = side(a, b, at) / area;
                    // Eine gemeinsame Kante gehört nur einem der beiden Dreiecke.
                    let owns = b.y < a.y || (b.y == a.y && b.x > a.x);
                    share[index] > 0.0 || (share[index] == 0.0 && owns)
                });
                if !inside || !clip.contains(at) {
                    continue;
                }
                let mix = |value: fn(&egui::epaint::Vertex) -> f32| -> f32 {
                    points
                        .iter()
                        .zip(share)
                        .map(|(point, share)| value(point) * share)
                        .sum()
                };
                let color = [
                    mix(|p| p.color.r().into()),
                    mix(|p| p.color.g().into()),
                    mix(|p| p.color.b().into()),
                    mix(|p| p.color.a().into()),
                ];
                let sample = sample(texture, mix(|p| p.uv.x), mix(|p| p.uv.y));
                let pixel = &mut image.pixels[y * width + x];
                let below = pixel.to_array();
                let alpha = color[3] * sample[3] / 255.0;
                let new = std::array::from_fn(|channel| {
                    let above = color[channel] * sample[channel] / 255.0;
                    let rest = f32::from(below[channel]) * (1.0 - alpha / 255.0);
                    (above + rest).round().clamp(0.0, 255.0) as u8
                });
                let [r, g, b, a] = new;
                *pixel = Color32::from_rgba_premultiplied(r, g, b, a);
            }
        }
    }
}

/// Farbe an einer Stelle (0 bis 1), weich zwischen den vier nächsten Bildpunkten
fn sample(texture: &ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = texture.size;
    let axis = |place: f32, size: usize| {
        let place = (place * size as f32 - 0.5).clamp(0.0, size as f32 - 1.0);
        let first = place as usize;
        (first, (first + 1).min(size - 1), place.fract())
    };
    let (left, right, x) = axis(u, width);
    let (top, bottom, y) = axis(v, height);
    let at = |x: usize, y: usize| texture.pixels[y * width + x].to_array().map(f32::from);
    let (a, b, c, d) = (
        at(left, top),
        at(right, top),
        at(left, bottom),
        at(right, bottom),
    );
    std::array::from_fn(|i| {
        let upper = a[i] * (1.0 - x) + b[i] * x;
        let lower = c[i] * (1.0 - x) + d[i] * x;
        upper * (1.0 - y) + lower * y
    })
}

// ---------- Fenster ----------

fn is_in_front() -> bool {
    let front = unsafe { GetForegroundWindow() };
    desktop::window().is_some_and(|window| window == front)
}

/// Linke obere Ecke der Einblendung und die Vergrößerung auf dem Bildschirm, der gerade
/// benutzt wird
fn place(corner: Corner) -> Option<(POINT, f32)> {
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok().ok()?;
        let (mut dpi, mut other) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut other);
        let scale = dpi as f32 / 96.0;
        let area = info.rcWork;
        let [width, height] = [SIZE_POINTS.x, SIZE_POINTS.y].map(|side| (side * scale) as i32);
        let margin = (MARGIN * scale) as i32;
        let (left, top) = (area.left + margin, area.top + margin);
        let (right, bottom) = (area.right - margin - width, area.bottom - margin - height);
        let (x, y) = match corner {
            Corner::TopLeft => (left, top),
            Corner::TopRight => (right, top),
            Corner::BottomLeft => (left, bottom),
            Corner::BottomRight => (right, bottom),
        };
        Some((POINT { x, y }, scale))
    }
}

fn create_window() -> Option<HWND> {
    unsafe extern "system" fn answer(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }
    let class = WNDCLASSW {
        lpfnWndProc: Some(answer),
        lpszClassName: w!("RustifyEinblendung"),
        ..Default::default()
    };
    unsafe {
        // Gibt es die Klasse schon, reicht das auch.
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("RustifyEinblendung"),
            w!("Rustify"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
    }
    .inspect_err(|error| log::warn!("Keine Einblendung: {error}"))
    .ok()
}

fn blend(alpha: f32) -> BLENDFUNCTION {
    BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: (alpha * 255.0).round() as u8,
        AlphaFormat: AC_SRC_ALPHA as u8,
    }
}

fn present(window: HWND, image: &ColorImage, corner: POINT, alpha: f32) {
    let [width, height] = image.size;
    let format = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negativ: Die oberste Zeile kommt zuerst.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let size = SIZE {
        cx: width as i32,
        cy: height as i32,
    };
    let blend = blend(alpha);
    unsafe {
        let memory = CreateCompatibleDC(None);
        let mut data = std::ptr::null_mut();
        if let Ok(bitmap) =
            CreateDIBSection(Some(memory), &format, DIB_RGB_COLORS, &mut data, None, 0)
        {
            if !data.is_null() {
                let target = std::slice::from_raw_parts_mut(data.cast::<[u8; 4]>(), width * height);
                for (to, from) in target.iter_mut().zip(&image.pixels) {
                    let [r, g, b, a] = from.to_array();
                    *to = [b, g, r, a];
                }
                let before = SelectObject(memory, bitmap.into());
                let _ = UpdateLayeredWindow(
                    window,
                    None,
                    Some(&corner),
                    Some(&size),
                    Some(memory),
                    Some(&POINT::default()),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(memory, before);
            }
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(memory);
        // Spiele setzen sich gern selbst nach ganz vorn, darum jedes Mal neu.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Named;

    fn player(id: &str, paused: bool) -> PlayerState {
        let track: Track = serde_json::from_value(serde_json::json!({
            "id": id, "name": "Song", "artists": [], "album": { "id": "a", "name": "Album" },
            "duration_ms": 1000, "cover_small": null, "cover": null
        }))
        .unwrap();
        PlayerState {
            track: Some(Arc::new(track)),
            paused,
            ..Default::default()
        }
    }

    #[test]
    fn appears_only_when_wanted() {
        let now = Instant::now();
        let mut state = State::default();
        // Das Lied vom letzten Mal, dann ein neues
        assert_eq!(state.player(&player("a", false), Popup::Songs, now), None);
        let next = state.player(&player("b", false), Popup::Songs, now);
        assert_eq!(next, Some(Icon::Levels));
        assert_eq!(state.player(&player("b", false), Popup::Songs, now), None);
        // Nur nach einer Taste
        assert_eq!(state.player(&player("c", false), Popup::Keys, now), None);
        state.pressed = Some((Task::Next, now));
        let next = state.player(&player("d", false), Popup::Keys, now);
        assert_eq!(next, Some(Icon::Levels));
        assert_eq!(state.player(&player("e", false), Popup::Keys, now), None);
        state.pressed = Some((Task::Toggle, now));
        let paused = state.player(&player("e", true), Popup::Keys, now);
        assert_eq!(paused, Some(Icon::Pause));
        // Ganz aus, auch nach einer Taste
        state.pressed = Some((Task::Next, now));
        assert_eq!(state.player(&player("f", false), Popup::Off, now), None);
    }

    #[test]
    fn fades_in_and_out() {
        let shown = Instant::now();
        let until = shown + STAY;
        assert_eq!(visibility(shown, shown, until), 0.0);
        assert!((visibility(shown + APPEAR / 2, shown, until) - 0.5).abs() < 0.01);
        assert_eq!(visibility(until, shown, until), 1.0);
        assert_eq!(visibility(until + VANISH, shown, until), 0.0);
    }

    #[test]
    fn paints_like_a_graphics_card() {
        // Zwei Dreiecke ergeben ein halb durchsichtiges Viereck, ohne Naht in der Mitte.
        let mut mesh = Mesh::default();
        let area = Rect::from_min_max(pos2(1.0, 1.0), pos2(5.0, 5.0));
        mesh.add_colored_rect(area, Color32::from_rgba_premultiplied(100, 0, 0, 128));
        let white = ColorImage::filled([1, 1], Color32::WHITE);
        let mut image = ColorImage::filled([6, 6], Color32::from_rgb(0, 0, 200));
        let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(6.0, 6.0));
        fill(&mut image, &mesh, &white, all, 1.0);
        for y in 0..6 {
            for x in 0..6 {
                let inside = (1..5).contains(&x) && (1..5).contains(&y);
                let wanted = if inside {
                    [100, 0, 100, 255]
                } else {
                    [0, 0, 200, 255]
                };
                assert_eq!(image.pixels[y * 6 + x].to_array(), wanted, "{x} {y}");
            }
        }
    }

    /// Speichert Beispiele zum Anschauen: `RUSTIFY_SHEET=<Bild.png>`
    #[test]
    #[ignore = "schreibt ein Bild"]
    fn overlay_sheet() {
        let Ok(path) = std::env::var("RUSTIFY_SHEET") else {
            return;
        };
        let cover = std::env::var("RUSTIFY_COVER").ok().map(|cover| {
            let bytes = std::fs::read(cover).unwrap();
            let image = image::load_from_memory(&bytes).unwrap().to_rgba8();
            let size = [image.width() as usize, image.height() as usize];
            ColorImage::from_rgba_unmultiplied(size, &image)
        });
        let named = |name: &str| Named {
            id: "x".into(),
            name: name.into(),
        };
        let mut track = (*player("a", false).track.unwrap()).clone();
        track.name = "Matt Hardy 999".into();
        track.artists = vec![named("Trippie Redd"), named("Juice WRLD")];
        let mut volume = song(&track, Icon::Quiet);
        volume.volume = Some(45);
        let mut liked = song(&track, Icon::Heart);
        liked.second = "Added to Liked Songs".into();
        track.name = "夜に駆ける – ein wirklich sehr langer Titel, der nicht passt".into();
        let all = [
            song(&track, Icon::Levels),
            volume,
            liked,
            song(&track, Icon::Pause),
        ];
        let mut canvas = Canvas::new();
        let mut sheet = image::RgbaImage::from_pixel(860, 480, image::Rgba([96, 120, 90, 255]));
        for (column, scale) in [1.0, 1.5].into_iter().enumerate() {
            for (row, content) in all.iter().enumerate() {
                let cover = cover.as_ref().filter(|_| row != 2);
                let picture = canvas.paint(content, cover, scale);
                for (index, pixel) in picture.pixels.iter().enumerate() {
                    let x = 10 + column * 345 + index % picture.size[0];
                    let y = 5 + row * 118 + index / picture.size[0];
                    let below = sheet.get_pixel_mut(x as u32, y as u32);
                    let [r, g, b, a] = pixel.to_array().map(f32::from);
                    for (to, from) in below.0.iter_mut().zip([r, g, b]) {
                        *to = (from + f32::from(*to) * (1.0 - a / 255.0)).min(255.0) as u8;
                    }
                }
            }
        }
        sheet.save(path).unwrap();
    }
}
