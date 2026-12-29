//! Entscheidet, was als Nächstes gespielt wird. Soloist spielt einzelne Titel,
//! die Reihenfolge (Zufall, Wiederholen, Weiter) bestimmt Rustify hier selbst.
//! Eigene Dateien spielt `local_player.rs`, beides steht in derselben Warteschlange.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{
    local,
    local_player::{News, Order, Report},
    queue::Queue,
    soloist::{Item, command, command_with},
};

/// So kurz vor Schluss wird der nächste Titel gestartet. Sonst würde Spotify
/// von sich aus etwas anderes abspielen.
const SWITCH_BEFORE_END: Duration = Duration::from_millis(150);
/// Bleibt weniger übrig, gilt ein Titel als zu Ende gehört.
const NEARLY_OVER_MS: u32 = 3000;
/// So lange darf Soloist brauchen, um einen Titel zu starten.
const LOAD_TIMEOUT: Duration = Duration::from_secs(12);
/// So viele Titel hintereinander dürfen nicht starten, bevor Rustify anhält.
const MAX_FAILURES: u8 = 3;
/// So lange nach dem Wechsel zu einer eigenen Datei kann Soloist noch einmal loslegen.
const SETTLE: Duration = Duration::from_secs(3);

pub const NO_TRACKS: &str = "There's nothing to play here.";

#[derive(Debug, PartialEq)]
enum Phase {
    Idle,
    /// Titel ist angefordert, Soloist meldet eventuell noch den vorigen
    Loading {
        since: Instant,
        previous: Option<String>,
    },
    Running,
    /// Vom letzten Mal geladen, wartet auf "Abspielen"
    Restored,
}

pub struct Playback {
    pub queue: Queue,
    phase: Phase,
    /// Zuletzt von Soloist gemeldeter Titel
    item: Option<Item>,
    /// Abgespielt wird etwas, das in einer anderen Spotify-App gestartet wurde
    external: bool,
    /// Ist Soloist aktiv und sind Zufall und Wiederholen dort ausgeschaltet?
    prepared: bool,
    pub paused: bool,
    /// Nach dem laufenden Titel anhalten (Einschlaf-Timer)
    pub stop_after: bool,
    /// Zählt mit, wie viele Titel gestartet wurden
    pub starts: u32,
    /// Nach dem Start des Titels hierhin springen (beim Weiterhören)
    seek_to: Option<u32>,
    /// So viele Titel hintereinander ließen sich nicht starten
    failures: u8,
    position_ms: u32,
    since: Instant,
    duration_ms: u32,
    /// Befehle, die noch an Soloist geschickt werden müssen
    outbox: Vec<Value>,
    /// Seit wann eine eigene Datei dran ist. Soloist hat dann Pause.
    local_since: Option<Instant>,
    /// Was Soloist zuletzt gemeldet hat, während eine eigene Datei dran ist
    waiting_item: Option<Item>,
    /// Aufträge für eigene Dateien
    orders: Vec<Order>,
    error: Option<String>,
}

impl Playback {
    pub fn new(now: Instant) -> Self {
        Self {
            queue: Queue::default(),
            phase: Phase::Idle,
            item: None,
            external: false,
            prepared: false,
            paused: false,
            stop_after: false,
            starts: 0,
            seek_to: None,
            failures: 0,
            position_ms: 0,
            since: now,
            duration_ms: 0,
            outbox: Vec::new(),
            local_since: None,
            waiting_item: None,
            orders: Vec::new(),
            error: None,
        }
    }

    /// Stand fürs Weiterhören. `None`: Es läuft nichts aus der eigenen Warteschlange.
    pub fn save(&self, now: Instant) -> Option<Value> {
        self.current_id()?;
        let position_ms = self.seek_to.unwrap_or(self.position(now));
        Some(json!({ "warteschlange": self.queue.save(), "position_ms": position_ms }))
    }

    pub fn restore(&mut self, saved: &Value, now: Instant) {
        if self.phase != Phase::Idle {
            return;
        }
        if let Some(queue) = Queue::restore(&saved["warteschlange"]) {
            let old = std::mem::replace(&mut self.queue, queue);
            self.queue.blocked = old.blocked;
            self.queue.heard = old.heard;
            self.phase = Phase::Restored;
            self.paused = true;
            self.set_position(saved["position_ms"].as_u64().unwrap_or(0) as u32, now);
        }
    }

    pub fn take_commands(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.outbox)
    }

    pub fn take_orders(&mut self) -> Vec<Order> {
        std::mem::take(&mut self.orders)
    }

    /// Ist gerade eine eigene Datei dran?
    pub fn is_local(&self) -> bool {
        self.local_since.is_some()
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    /// Nummer des laufenden Titels aus der eigenen Warteschlange.
    pub fn current_id(&self) -> Option<&str> {
        if self.phase == Phase::Idle || self.external {
            None
        } else {
            self.queue.current()
        }
    }

    /// Was Soloist zuletzt gemeldet hat, wenn es der laufende Titel ist.
    pub fn running_item(&self) -> Option<&Item> {
        self.item.as_ref().filter(|_| self.phase == Phase::Running)
    }

    /// Titel, der in einer anderen Spotify-App gestartet wurde.
    pub fn external_item(&self) -> Option<&Item> {
        self.item
            .as_ref()
            .filter(|_| self.external && self.phase != Phase::Idle)
    }

    pub fn position(&self, now: Instant) -> u32 {
        if self.paused || matches!(self.phase, Phase::Loading { .. }) {
            return self.position_ms;
        }
        let running = now.saturating_duration_since(self.since).as_millis() as u32;
        let position = self.position_ms.saturating_add(running);
        if self.duration_ms > 0 {
            position.min(self.duration_ms)
        } else {
            position
        }
    }

    // ---------- Vom Nutzer ----------

    pub fn start(&mut self, tracks: Vec<String>, start: Option<usize>, now: Instant) {
        if tracks.is_empty() {
            self.error = Some(NO_TRACKS.into());
            return;
        }
        self.failures = 0;
        self.queue.start(tracks, start);
        self.play_queue(now);
    }

    /// Spielt den Titel, bei dem die Warteschlange gerade steht.
    pub fn play_queue(&mut self, now: Instant) {
        if self.queue.current().is_none() {
            self.error = Some(NO_TRACKS.into());
            return;
        }
        self.play_current(now);
    }

    /// Titel einreihen. Läuft gerade nichts, geht es gleich los.
    pub fn enqueue(&mut self, tracks: Vec<String>, next: bool, now: Instant) {
        if self.phase == Phase::Idle {
            self.start(tracks, Some(0), now);
        } else if self.external {
            if tracks.iter().any(|id| local::is_local(id)) {
                let message = "Your own files can't be queued while another Spotify app plays.";
                self.error = Some(message.into());
            }
            for id in tracks.iter().filter(|id| !local::is_local(id)) {
                let uri = format!("spotify:track:{id}");
                self.outbox.push(command_with("add_to_queue", "uri", uri));
            }
        } else {
            self.queue.add(tracks, next);
        }
    }

    /// Einen der nächsten Titel sofort spielen.
    pub fn jump(&mut self, index: usize, id: &str, now: Instant) {
        if self.queue.jump(index, id) {
            self.play_current(now);
        }
    }

    pub fn toggle_pause(&mut self, now: Instant) {
        // Lief die Musik inzwischen auf einem anderen Gerät, muss der Titel neu gestartet werden.
        let taken_away = self.paused && !self.external && !self.prepared && !self.is_local();
        match self.phase {
            Phase::Idle => return,
            Phase::Running if !taken_away => {}
            Phase::Restored | Phase::Running => {
                let position_ms = self.position_ms;
                self.play_current(now);
                self.set_position(position_ms, now);
                if let Some(Order::Play {
                    position_ms: from, ..
                }) = self
                    .orders
                    .last_mut()
                    .filter(|_| self.local_since.is_some())
                {
                    *from = position_ms;
                } else {
                    self.seek_to = Some(position_ms).filter(|ms| *ms > 0);
                }
                return;
            }
            Phase::Loading { .. } => {}
        }
        if !self.paused {
            self.send_pause();
        } else if self.is_local() {
            self.orders.push(Order::Resume);
        } else {
            self.outbox.push(command("play"));
        }
        self.set_paused(!self.paused, now);
    }

    pub fn next(&mut self, now: Instant) {
        if self.external {
            self.outbox.push(command("skip_next"));
        } else if self.phase != Phase::Idle && self.queue.advance(false) {
            self.play_current(now);
        }
    }

    /// Erst an den Anfang des Titels, beim zweiten Klick einen Titel zurück.
    pub fn previous(&mut self, now: Instant) {
        if self.external {
            self.outbox.push(command("skip_prev"));
        } else if self.phase != Phase::Idle {
            if self.position(now) < NEARLY_OVER_MS {
                self.queue.go_back();
            }
            self.play_current(now);
        }
    }

    pub fn seek(&mut self, position_ms: u32, now: Instant) {
        if self.phase == Phase::Running {
            if self.is_local() {
                self.orders.push(Order::Seek(position_ms));
            } else {
                self.outbox
                    .push(command_with("seek", "position_ms", position_ms));
            }
            self.set_position(position_ms, now);
        } else if self.phase == Phase::Restored {
            self.set_position(position_ms, now);
        }
    }

    pub fn stop(&mut self) {
        self.leave_local();
        self.phase = Phase::Idle;
        self.external = false;
        self.stop_after = false;
        self.queue.clear();
        self.paused = false;
        self.position_ms = 0;
    }

    // ---------- Von Soloist ----------

    pub fn on_item(&mut self, item: Item, now: Instant) {
        if self.is_local() {
            self.waiting_item = Some(item);
            return;
        }
        let uri = item.uri.clone();
        let before = self.item.replace(item);
        match &self.phase {
            Phase::Loading { previous, .. } => {
                // Spotify ersetzt manche Titel durch eine gleiche andere Fassung,
                // darum zählt jeder neue Titel als der angeforderte.
                if self.requested_uri().as_deref() == Some(&uri) || previous.as_ref() != Some(&uri)
                {
                    self.confirm(now);
                }
            }
            Phase::Running if before.is_some_and(|before| before.uri == uri) => {
                self.update_duration();
            }
            // Beim schnellen Weiterklicken meldet sich erst noch ein übersprungener Titel.
            Phase::Running if !self.external && self.requested_uri().as_ref() == Some(&uri) => {
                self.confirm(now);
            }
            Phase::Running if !self.external && self.nearly_over(now) => self.finished(now),
            Phase::Running if self.external && self.stop_after => {
                self.stop_after = false;
                self.outbox.push(command("pause"));
                self.update_duration();
                self.set_position(0, now);
                self.set_paused(true, now);
            }
            Phase::Running => self.adopt_external(now),
            Phase::Idle | Phase::Restored => {}
        }
    }

    pub fn on_playing(&mut self, playing: Option<bool>, now: Instant) {
        if let Some(since) = self.local_since {
            if playing != Some(true) {
                return;
            }
            if now.saturating_duration_since(since) < SETTLE {
                // Soloist hat die Pause verpasst, weil es gerade noch einen Titel geladen hat.
                self.outbox.push(command("pause"));
            } else if self.waiting_item.is_some() {
                // Jemand hat in einer anderen Spotify-App Musik gestartet.
                self.leave_local();
                self.adopt_external(now);
            }
            return;
        }
        let requested = self.requested_uri();
        let is_ours = self.item.as_ref().map(|item| &item.uri) == requested.as_ref();
        match (&self.phase, playing) {
            (Phase::Loading { .. }, _) => {}
            // Unser Titel ist doch noch gestartet, nur viel später.
            (Phase::Restored, Some(true)) if is_ours && self.item.is_some() => {
                self.paused = false;
                self.confirm(now);
            }
            (Phase::Idle | Phase::Restored, Some(true)) if self.item.is_some() => {
                self.adopt_external(now)
            }
            (Phase::Idle | Phase::Restored, _) => {}
            (Phase::Running, Some(playing)) => self.set_paused(!playing, now),
            (Phase::Running, None) if !self.external && self.nearly_over(now) => self.finished(now),
            (Phase::Running, None) => self.suspend(now),
        }
    }

    pub fn on_position(&mut self, ms: u32, now: Instant) {
        if self.is_local() {
            return;
        }
        if let Phase::Loading { .. } = self.phase {
            // Derselbe Titel noch einmal: Hier meldet Soloist nur die neue Position.
            let same = self.item.as_ref().map(|item| &item.uri) == self.requested_uri().as_ref();
            if !same || ms > 5000 {
                return;
            }
            let resuming = self.seek_to.is_some();
            self.confirm(now);
            if resuming {
                return;
            }
        }
        if self.phase == Phase::Running {
            self.set_position(ms, now);
        }
    }

    pub fn on_active(&mut self, active: bool) {
        if !active {
            // Musik wurde auf ein anderes Gerät geholt.
            self.prepared = false;
        }
    }

    /// Verbindung zu Soloist neu aufgebaut oder verloren.
    pub fn on_disconnected(&mut self, now: Instant) {
        // Die eigene Warteschlange bleibt, damit es danach weitergehen kann.
        self.item = None;
        self.outbox.clear();
        if self.is_local() {
            // Eigene Dateien brauchen Soloist nicht.
            self.waiting_item = None;
            self.prepared = false;
            return;
        }
        self.suspend(now);
    }

    // ---------- Von eigenen Dateien ----------

    pub fn on_report(&mut self, report: Report, now: Instant) {
        // Verspätete Meldungen zu einem Titel, der gar nicht mehr dran ist
        if !self.is_local() || report.start != self.starts {
            return;
        }
        match (&self.phase, report.news) {
            (Phase::Loading { .. }, News::Started { duration_ms }) => {
                self.phase = Phase::Running;
                self.failures = 0;
                self.duration_ms = duration_ms;
                self.set_position(self.position_ms, now);
            }
            (Phase::Running, News::Position(ms)) => self.set_position(ms, now),
            (Phase::Running, News::Ended) => self.finished(now),
            (Phase::Loading { .. } | Phase::Running, News::Failed(message)) => {
                self.skip_broken(Some(message), now);
            }
            (Phase::Loading { .. } | Phase::Running, News::NoSound(message)) => {
                self.error = Some(message);
                self.suspend(now);
            }
            _ => {}
        }
    }

    /// Dieser Titel ging nicht, also der nächste. Nach mehreren Fehlern ist Pause.
    fn skip_broken(&mut self, message: Option<String>, now: Instant) {
        self.failures += 1;
        if self.failures < MAX_FAILURES && self.queue.advance(false) {
            self.error = Some(match message {
                Some(message) => format!("{message} It was skipped."),
                None => "A song couldn't start and was skipped.".into(),
            });
            self.play_current(now);
        } else {
            self.failures = 0;
            self.error = Some(message.unwrap_or_else(|| {
                "Music can't start right now. Check your internet connection.".into()
            }));
            if !self.is_local() {
                self.outbox.push(command("pause"));
            }
            self.suspend(now);
        }
    }

    /// Ab jetzt kommt die Musik wieder von Soloist (oder gar nicht).
    fn leave_local(&mut self) {
        if self.local_since.take().is_some() {
            self.orders.push(Order::Stop);
            self.item = self.waiting_item.take();
        }
    }

    fn send_pause(&mut self) {
        if self.is_local() {
            self.orders.push(Order::Pause);
        } else {
            self.outbox.push(command("pause"));
        }
    }

    /// Anhalten, aber die eigene Warteschlange behalten.
    fn suspend(&mut self, now: Instant) {
        let position_ms = self.seek_to.take().unwrap_or(self.position(now));
        self.leave_local();
        self.prepared = false;
        if self.current_id().is_some() {
            self.phase = Phase::Restored;
            self.paused = true;
            self.set_position(position_ms, now);
        } else {
            self.stop();
        }
    }

    // ---------- Zeit ----------

    /// Wann `on_deadline` aufgerufen werden muss.
    pub fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Loading { since, .. } => Some(since + LOAD_TIMEOUT),
            // Eigene Dateien melden selbst, wenn sie zu Ende sind.
            Phase::Running if self.is_local() => None,
            Phase::Running if !self.paused && !self.external && self.duration_ms > 0 => {
                let left = self.duration_ms.saturating_sub(self.position_ms);
                let left = Duration::from_millis(left.into()).saturating_sub(SWITCH_BEFORE_END);
                Some(self.since + left)
            }
            _ => None,
        }
    }

    pub fn on_deadline(&mut self, now: Instant) {
        if self.deadline().is_none_or(|deadline| deadline > now) {
            return;
        }
        if let Phase::Loading { .. } = self.phase {
            let message = self
                .is_local()
                .then(|| "This file takes too long.".to_string());
            self.skip_broken(message, now);
        } else {
            self.finished(now);
        }
    }

    // ---------- Intern ----------

    fn requested_uri(&self) -> Option<String> {
        self.queue.current().map(|id| format!("spotify:track:{id}"))
    }

    fn play_current(&mut self, now: Instant) {
        let Some(id) = self.queue.current().map(String::from) else {
            return;
        };
        if local::is_local(&id) {
            return self.play_file(id, now);
        }
        self.leave_local();
        let uri = format!("spotify:track:{id}");
        if !self.prepared {
            self.outbox.push(command("activate"));
            for option in ["set_shuffle", "set_repeat_track", "set_repeat_context"] {
                self.outbox.push(command_with(option, "enabled", false));
            }
            self.prepared = true;
        }
        self.outbox.push(command_with("play", "uri", uri));
        self.starts += 1;
        self.seek_to = None;
        let previous = self.item.as_ref().map(|item| item.uri.clone());
        self.phase = Phase::Loading {
            since: now,
            previous,
        };
        self.external = false;
        self.paused = false;
        self.duration_ms = 0;
        self.set_position(0, now);
    }

    fn play_file(&mut self, id: String, now: Instant) {
        if !self.is_local() {
            let audible = matches!(self.phase, Phase::Running | Phase::Loading { .. });
            if audible && !self.paused {
                self.outbox.push(command("pause"));
            }
            self.waiting_item = self.item.take();
            self.local_since = Some(now);
        }
        self.starts += 1;
        self.seek_to = None;
        self.orders.push(Order::Play {
            id,
            start: self.starts,
            position_ms: 0,
        });
        self.phase = Phase::Loading {
            since: now,
            previous: None,
        };
        self.external = false;
        self.paused = false;
        self.duration_ms = 0;
        self.set_position(0, now);
    }

    fn confirm(&mut self, now: Instant) {
        self.phase = Phase::Running;
        self.failures = 0;
        self.duration_ms = 0;
        self.update_duration();
        let position_ms = self.seek_to.take().unwrap_or(0);
        if position_ms > 0 {
            self.outbox
                .push(command_with("seek", "position_ms", position_ms));
        }
        self.set_position(position_ms, now);
    }

    fn update_duration(&mut self) {
        if let Some(duration) = self.item.as_ref().and_then(|item| item.duration_ms) {
            self.duration_ms = duration;
        }
    }

    fn adopt_external(&mut self, now: Instant) {
        self.phase = Phase::Running;
        self.external = true;
        self.starts += 1;
        self.prepared = false;
        self.queue.clear();
        self.paused = false;
        self.duration_ms = 0;
        self.update_duration();
        self.set_position(0, now);
    }

    fn finished(&mut self, now: Instant) {
        if std::mem::take(&mut self.stop_after) {
            // Beim nächsten "Abspielen" geht es dann mit dem folgenden Titel weiter.
            self.send_pause();
            self.set_paused(true, now);
        } else if self.queue.advance(true) {
            self.play_current(now);
        } else {
            if !self.is_local() {
                self.outbox.push(command("pause"));
            }
            self.stop();
        }
    }

    fn nearly_over(&self, now: Instant) -> bool {
        self.duration_ms > 0 && self.position(now) + NEARLY_OVER_MS >= self.duration_ms
    }

    fn set_paused(&mut self, paused: bool, now: Instant) {
        if self.paused != paused {
            let position = self.position(now);
            self.paused = paused;
            self.set_position(position, now);
        }
    }

    fn set_position(&mut self, position_ms: u32, now: Instant) {
        self.position_ms = position_ms;
        self.since = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item {
            uri: format!("spotify:track:{id}"),
            duration_ms: Some(60_000),
            ..Default::default()
        }
    }

    /// Welche Titel wurden angefordert?
    fn played(playback: &mut Playback) -> Vec<String> {
        playback
            .take_commands()
            .iter()
            .filter(|c| c["command"] == "play")
            .filter_map(|c| c["uri"].as_str()?.rsplit(':').next().map(String::from))
            .collect()
    }

    fn started(tracks: &[&str]) -> (Playback, Instant) {
        let now = Instant::now();
        let mut playback = Playback::new(now);
        playback.start(tracks.iter().map(|t| t.to_string()).collect(), Some(0), now);
        assert_eq!(played(&mut playback), [tracks[0]]);
        playback.on_item(item(tracks[0]), now);
        (playback, now)
    }

    #[test]
    fn plays_the_next_track_just_before_the_end() {
        let (mut p, now) = started(&["a", "b"]);
        let deadline = p.deadline().unwrap();
        assert_eq!(deadline - now, Duration::from_millis(59_850));
        p.on_deadline(now + Duration::from_secs(30)); // zu früh: nichts passiert
        assert!(played(&mut p).is_empty());
        p.on_deadline(deadline);
        assert_eq!(played(&mut p), ["b"]);
        // Verspätete Meldungen zum alten Titel dürfen nichts durcheinanderbringen
        p.on_position(59_900, deadline);
        p.on_item(item("a"), deadline);
        assert_eq!(p.position(deadline), 0);
        p.on_item(item("b"), deadline);
        assert_eq!(p.current_id(), Some("b"));
        // Am Ende der Liste ist Schluss
        p.on_deadline(p.deadline().unwrap());
        assert_eq!(p.take_commands(), [command("pause")]);
        assert_eq!(p.current_id(), None);
    }

    #[test]
    fn pausing_stops_the_clock() {
        let (mut p, now) = started(&["a", "b"]);
        let later = now + Duration::from_secs(10);
        p.toggle_pause(later);
        assert_eq!(p.take_commands().last(), Some(&command("pause")));
        assert_eq!(p.deadline(), None);
        assert_eq!(p.position(later + Duration::from_secs(99)), 10_000);
        p.toggle_pause(later + Duration::from_secs(99));
        assert_eq!(p.take_commands(), [command("play")]);
        assert!(p.deadline().is_some());
    }

    #[test]
    fn continues_where_it_stopped_last_time() {
        let (mut p, now) = started(&["a", "b", "c"]);
        p.next(now);
        p.on_item(item("b"), now);
        let saved = p.save(now + Duration::from_secs(20)).unwrap();

        let mut p = Playback::new(now);
        p.restore(&saved, now);
        assert_eq!(
            (p.current_id(), p.paused, p.position(now)),
            (Some("b"), true, 20_000)
        );
        assert!(p.take_commands().is_empty()); // startet nicht von selbst
        assert_eq!(p.deadline(), None);
        p.on_playing(None, now);
        p.on_position(0, now);
        p.seek(25_000, now);
        p.toggle_pause(now);
        assert_eq!(played(&mut p), ["b"]);
        assert_eq!(p.position(now), 25_000);
        p.on_item(item("b"), now);
        assert_eq!(
            p.take_commands(),
            [command_with("seek", "position_ms", 25_000)]
        );
        assert_eq!(p.position(now), 25_000);
        p.next(now);
        assert_eq!(played(&mut p), ["c"]);
        p.on_item(item("c"), now);
        assert_eq!(p.position(now), 0);
    }

    #[test]
    fn keeps_the_queue_when_soloist_restarts() {
        let (mut p, now) = started(&["a", "b"]);
        let later = now + Duration::from_secs(7);
        p.on_disconnected(later);
        assert_eq!(
            (p.current_id(), p.paused, p.position(later)),
            (Some("a"), true, 7000)
        );
        p.toggle_pause(later);
        assert_eq!(p.take_commands()[0], command("activate"));
    }

    #[test]
    fn sleep_timer_stops_after_the_track() {
        let (mut p, _) = started(&["a", "b"]);
        p.stop_after = true;
        let end = p.deadline().unwrap();
        p.on_deadline(end);
        assert_eq!(p.take_commands(), [command("pause")]);
        assert!(p.paused);
        assert_eq!(p.deadline(), None);
        p.toggle_pause(end + Duration::from_secs(9));
        p.take_commands();
        p.on_deadline(end + Duration::from_secs(10));
        assert_eq!(played(&mut p), ["b"]);
    }

    #[test]
    fn enqueue_starts_when_nothing_plays() {
        let now = Instant::now();
        let mut p = Playback::new(now);
        p.enqueue(vec!["a".into()], false, now);
        assert_eq!(played(&mut p), ["a"]);
        p.enqueue(vec!["b".into()], false, now);
        assert!(p.take_commands().is_empty());
        p.jump(0, "b", now);
        assert_eq!(played(&mut p), ["b"]);
    }

    #[test]
    fn repeats_the_same_track() {
        let (mut p, now) = started(&["a"]);
        p.queue.repeat = crate::model::Repeat::One;
        let end = p.deadline().unwrap();
        p.on_deadline(end);
        assert_eq!(played(&mut p), ["a"]);
        p.on_position(59_950, end); // noch die alte Position
        assert_eq!(p.position(end), 0);
        p.on_position(100, end);
        assert_eq!(p.position(end), 100);
        assert!(p.deadline().unwrap() > now + Duration::from_secs(110));
    }

    #[test]
    fn accepts_a_replacement_version_of_the_track() {
        let (mut p, now) = started(&["a", "b"]);
        p.next(now);
        p.on_item(item("b-andere-fassung"), now);
        assert_eq!(p.current_id(), Some("b"));
        assert!(p.deadline().is_some());
    }

    #[test]
    fn follows_music_started_in_another_spotify_app() {
        let (mut p, now) = started(&["a", "b"]);
        p.take_commands();
        p.on_item(item("handy"), now + Duration::from_secs(5));
        assert_eq!(p.current_id(), None);
        assert_eq!(p.external_item().unwrap().uri, "spotify:track:handy");
        assert_eq!(p.deadline(), None);
        p.next(now);
        assert_eq!(p.take_commands(), [command("skip_next")]);
    }

    #[test]
    fn autoplay_at_the_end_is_replaced_by_our_queue() {
        let (mut p, now) = started(&["a", "b"]);
        p.on_item(item("vorschlag"), now + Duration::from_millis(59_000));
        assert_eq!(played(&mut p), ["b"]);
    }

    #[test]
    fn skips_a_broken_track_and_keeps_the_queue() {
        let mut now = Instant::now();
        let mut p = Playback::new(now);
        p.start(["a", "b", "c", "d"].map(String::from).into(), None, now);
        for expected in ["a", "b", "c"] {
            assert_eq!(played(&mut p), [expected]);
            now += LOAD_TIMEOUT;
            p.on_deadline(now);
            assert!(p.take_error().is_some());
        }
        // Nach drei Fehlern ist Pause, aber die Liste ist noch da.
        assert!(played(&mut p).is_empty());
        assert_eq!((p.current_id(), p.paused), (Some("c"), true));
        // Startet der Titel doch noch, läuft die eigene Liste weiter.
        p.on_item(item("c"), now);
        p.on_playing(Some(true), now);
        assert_eq!((p.current_id(), p.paused), (Some("c"), false));
        p.next(now);
        assert_eq!(played(&mut p), ["d"]);
    }

    #[test]
    fn quick_skipping_keeps_the_queue() {
        let (mut p, now) = started(&["a", "b", "c", "d"]);
        p.next(now);
        p.next(now);
        assert_eq!(played(&mut p), ["b", "c"]);
        p.on_item(item("b"), now); // kommt zu spät
        p.on_item(item("c"), now + Duration::from_secs(1));
        assert_eq!(p.current_id(), Some("c"));
        assert!(p.external_item().is_none());
        p.next(now);
        assert_eq!(played(&mut p), ["d"]);
    }

    #[test]
    fn an_empty_list_changes_nothing() {
        let (mut p, now) = started(&["a", "b"]);
        p.start(Vec::new(), None, now);
        assert!(p.take_error().is_some());
        assert_eq!(p.current_id(), Some("a"));
    }

    #[test]
    fn restarts_the_track_after_another_device_played() {
        let (mut p, now) = started(&["a", "b"]);
        let later = now + Duration::from_secs(20);
        p.toggle_pause(later);
        p.on_active(false);
        p.take_commands();
        p.toggle_pause(later);
        assert_eq!(p.take_commands()[0], command("activate"));
        assert_eq!(p.position(later), 20_000);
    }

    const FILE: &str = "local-0011223344556677";
    const OTHER: &str = "local-8899aabbccddeeff";

    fn news(p: &Playback, news: News) -> Report {
        Report {
            start: p.starts,
            news,
        }
    }

    fn files(p: &mut Playback) -> Vec<(String, u32)> {
        let orders = p.take_orders().into_iter();
        orders
            .filter_map(|order| match order {
                Order::Play {
                    id, position_ms, ..
                } => Some((id, position_ms)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn mixes_own_files_and_spotify() {
        let (mut p, now) = started(&["a", FILE, "b"]);
        p.on_deadline(p.deadline().unwrap());
        // Soloist macht Pause, die eigene Datei ist dran.
        assert_eq!(p.take_commands(), [command("pause")]);
        assert_eq!(files(&mut p), [(FILE.to_string(), 0)]);
        p.on_report(news(&p, News::Started { duration_ms: 9000 }), now);
        assert_eq!(p.deadline(), None);
        // Was Soloist jetzt noch meldet, ändert nichts.
        p.on_playing(Some(false), now);
        p.on_position(59_950, now);
        assert_eq!((p.current_id(), p.paused), (Some(FILE), false));
        assert_eq!(p.position(now + Duration::from_secs(4)), 4000);
        // Legt es doch noch los, bekommt es noch einmal gesagt, dass Pause ist.
        p.on_playing(Some(true), now + Duration::from_secs(1));
        assert_eq!(p.take_commands(), [command("pause")]);

        p.on_report(news(&p, News::Ended), now);
        assert_eq!(p.take_orders(), [Order::Stop]);
        assert_eq!(played(&mut p), ["b"]);
        // Eine verspätete Meldung der Datei zählt nicht mehr.
        p.on_report(news(&p, News::Ended), now);
        p.on_item(item("b"), now);
        assert_eq!((p.current_id(), p.is_local()), (Some("b"), false));
    }

    #[test]
    fn controls_own_files() {
        let now = Instant::now();
        let mut p = Playback::new(now);
        p.start(vec![FILE.into(), OTHER.into()], Some(0), now);
        // Soloist wird dafür gar nicht gebraucht.
        assert!(p.take_commands().is_empty());
        assert_eq!(files(&mut p).len(), 1);
        p.on_report(news(&p, News::Started { duration_ms: 9000 }), now);
        p.toggle_pause(now);
        p.seek(5000, now);
        p.toggle_pause(now);
        assert_eq!(
            p.take_orders(),
            [Order::Pause, Order::Seek(5000), Order::Resume]
        );
        p.on_disconnected(now);
        assert_eq!((p.current_id(), p.paused), (Some(FILE), false));
        // Kaputte Dateien werden übersprungen, die letzte hält an.
        p.on_report(news(&p, News::Failed("Broken.".into())), now);
        assert_eq!(p.take_error().unwrap(), "Broken. It was skipped.");
        assert_eq!(files(&mut p), [(OTHER.to_string(), 0)]);
        p.on_report(news(&p, News::Failed("Broken.".into())), now);
        assert_eq!((p.current_id(), p.paused), (Some(OTHER), true));
        assert!(p.take_commands().is_empty());
    }

    #[test]
    fn continues_own_files_where_they_stopped() {
        let now = Instant::now();
        let mut p = Playback::new(now);
        p.start(vec![FILE.into()], None, now);
        p.on_report(
            news(
                &p,
                News::Started {
                    duration_ms: 90_000,
                },
            ),
            now,
        );
        let saved = p.save(now + Duration::from_secs(20)).unwrap();
        let mut p = Playback::new(now);
        p.restore(&saved, now);
        assert!(p.take_orders().is_empty());
        p.toggle_pause(now);
        assert_eq!(files(&mut p), [(FILE.to_string(), 20_000)]);
        p.on_report(
            news(
                &p,
                News::Started {
                    duration_ms: 90_000,
                },
            ),
            now,
        );
        assert_eq!(p.position(now), 20_000);
        assert!(p.take_commands().is_empty());
        // Der Einschlaf-Timer hält am Ende an, danach geht es mit dem Nächsten weiter.
        p.enqueue(vec!["a".into()], false, now);
        p.stop_after = true;
        p.on_report(news(&p, News::Ended), now);
        assert_eq!((p.take_orders(), p.paused), (vec![Order::Pause], true));
        p.toggle_pause(now);
        p.on_report(news(&p, News::Ended), now);
        assert_eq!(played(&mut p), ["a"]);
    }

    #[test]
    fn another_app_takes_over_from_own_files() {
        let (mut p, now) = started(&["a", FILE]);
        p.next(now);
        p.on_report(news(&p, News::Started { duration_ms: 9000 }), now);
        p.take_orders();
        let later = now + Duration::from_secs(8);
        p.on_item(item("handy"), later);
        assert_eq!(p.current_id(), Some(FILE));
        p.on_playing(Some(true), later);
        assert_eq!(p.take_orders(), [Order::Stop]);
        assert_eq!(p.external_item().unwrap().uri, "spotify:track:handy");
    }

    #[test]
    fn sleep_timer_also_stops_music_from_another_app() {
        let (mut p, now) = started(&["a"]);
        p.on_item(item("handy"), now + Duration::from_secs(5));
        p.stop_after = true;
        p.take_commands();
        p.on_item(item("handy2"), now + Duration::from_secs(60));
        assert_eq!(p.take_commands(), [command("pause")]);
        assert!(p.paused);
    }
}
