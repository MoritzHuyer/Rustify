//! Merkt sich Startseite, Playlists und Cover auf der Festplatte. So ist beim nächsten Start
//! sofort etwas zu sehen, während Rustify sich im Hintergrund noch verbindet.

use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    time::SystemTime,
};

use serde::{Deserialize, Serialize};

use crate::{
    model::{Card, Page},
    settings,
};

/// Mehr Platz sollen die Cover nicht brauchen.
const MAX_COVER_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Start {
    pub home: Option<Page>,
    pub playlists: Option<Vec<Card>>,
}

fn start_file() -> PathBuf {
    settings::data_dir().join("startseite.json")
}

fn cover_dir() -> PathBuf {
    settings::data_dir().join("cover")
}

impl Start {
    /// Passt die Datei nicht (z. B. nach einem Update), beginnt Rustify eben ohne sie.
    pub fn load() -> Self {
        fs::read(start_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(text) = serde_json::to_vec(self) {
            let _ = settings::replace_file(&start_file(), &text);
        }
    }
}

/// Nach dem Abmelden soll nichts vom alten Konto übrig sein.
pub fn forget() {
    let _ = fs::remove_file(start_file());
    let _ = fs::remove_file(settings::picks_file());
    let _ = fs::remove_dir_all(cover_dir());
}

fn cover_file(url: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    cover_dir().join(format!("{:016x}", hasher.finish()))
}

pub fn load_cover(url: &str) -> Option<Vec<u8>> {
    fs::read(cover_file(url)).ok()
}

pub fn save_cover(url: &str, bytes: &[u8]) {
    let _ = settings::replace_file(&cover_file(url), bytes);
}

/// Wirft die ältesten Cover weg, wenn es zu viele werden.
pub fn tidy_covers() {
    let Ok(files) = fs::read_dir(cover_dir()) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = files
        .flatten()
        .filter_map(|file| {
            let info = file.metadata().ok()?;
            Some((info.modified().ok()?, info.len(), file.path()))
        })
        .collect();
    for path in too_much(&mut files, MAX_COVER_BYTES) {
        let _ = fs::remove_file(path);
    }
}

/// Die ältesten Dateien, bis der Rest höchstens drei Viertel vom Erlaubten belegt.
fn too_much(files: &mut [(SystemTime, u64, PathBuf)], limit: u64) -> Vec<PathBuf> {
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    if total <= limit {
        return Vec::new();
    }
    files.sort();
    let mut old = Vec::new();
    for (_, size, path) in files {
        if total <= limit / 4 * 3 {
            break;
        }
        total -= *size;
        old.push(path.clone());
    }
    old
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Mix, Route, Section};
    use std::time::Duration;

    #[test]
    fn start_page_survives_saving() {
        let card = Card {
            route: Route::Mix(Mix::Gems),
            title: "Title “Ä”".into(),
            subtitle: String::new(),
            image: Some("https://example.com/a".into()),
            round: true,
        };
        let mut home = Page::new(Route::Home, "", "Welcome");
        home.after = vec![Section {
            title: "Section".into(),
            cards: vec![card.clone()],
            max_rows: usize::MAX,
        }];
        let start = Start {
            home: Some(home),
            playlists: Some(vec![card]),
        };
        let text = serde_json::to_vec(&start).unwrap();
        let loaded: Start = serde_json::from_slice(&text).unwrap();
        let home = loaded.home.unwrap();
        assert_eq!(home.route, Route::Home);
        assert_eq!(home.after[0].cards[0].route, Route::Mix(Mix::Gems));
        assert_eq!(home.after[0].max_rows, usize::MAX);
        assert_eq!(loaded.playlists.unwrap()[0].title, "Title “Ä”");
    }

    #[test]
    fn removes_the_oldest_covers_first() {
        let file = |age: u64, size: u64| {
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(100 - age);
            (time, size, PathBuf::from(age.to_string()))
        };
        let mut files = vec![file(1, 40), file(9, 40), file(5, 40)];
        assert!(too_much(&mut files, 120).is_empty());
        assert_eq!(too_much(&mut files, 110), [PathBuf::from("9")]);
    }
}
