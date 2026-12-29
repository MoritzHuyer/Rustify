//! Eigene Listen und gesperrte Titel oder Künstler. Beides liegt nur auf diesem PC,
//! am Spotify-Konto wird nichts geändert. Einzig die Herzen kommen von dort.

use std::{fs, io, path::Path};

use serde_json::{Value, json};

use crate::{
    liked::Liked,
    model::{Named, Track},
    settings,
    smart::Rule,
};

/// Eine Liste, die sich nach einer Regel selbst füllt
#[derive(Clone, Debug, PartialEq)]
pub struct SmartList {
    pub id: String,
    pub name: String,
    pub rule: Rule,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OwnList {
    pub id: String,
    pub name: String,
    pub tracks: Vec<String>,
}

/// Wird beim Abspielen übersprungen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blocked {
    pub tracks: Vec<String>,
    pub artists: Vec<Named>,
}

impl Blocked {
    pub fn has_track(&self, id: &str) -> bool {
        self.tracks.iter().any(|track| track == id)
    }

    pub fn has_artist(&self, id: &str) -> bool {
        self.artists.iter().any(|artist| artist.id == id)
    }

    /// Auch Titel, bei denen ein gesperrter Künstler nur mitmacht, zählen dazu.
    pub fn covers(&self, track: &Track) -> bool {
        self.has_track(&track.id)
            || track
                .artists
                .iter()
                .any(|artist| self.has_artist(&artist.id))
    }

    pub fn toggle_track(&mut self, id: &str) {
        if self.has_track(id) {
            self.tracks.retain(|track| track != id);
        } else {
            self.tracks.push(id.to_string());
        }
    }

    pub fn toggle_artist(&mut self, artist: &Named) {
        if self.has_artist(&artist.id) {
            self.artists.retain(|other| other.id != artist.id);
        } else {
            self.artists.push(artist.clone());
        }
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Library {
    pub lists: Vec<OwnList>,
    pub smart: Vec<SmartList>,
    pub blocked: Blocked,
    /// Wird nicht gespeichert, sondern bei jedem Start von Spotify geholt
    pub liked: Liked,
    /// Künstler, denen man folgt, genauso
    pub followed: Liked,
}

impl Library {
    pub fn load() -> Self {
        Self::load_from(&settings::library_file())
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&settings::library_file())
            .map_err(|e| format!("Couldn't save your playlists: {e}"))
    }

    fn load_from(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let library = serde_json::from_str(&text)
            .ok()
            .and_then(|value| Self::from_json(&value));
        library.unwrap_or_else(|| {
            // Nichts überschreiben, was vielleicht noch zu retten ist.
            let _ = fs::rename(path, path.with_extension("kaputt.json"));
            Self::default()
        })
    }

    /// Erst daneben schreiben, dann austauschen: So geht auch bei einem Absturz nichts verloren.
    fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("neu");
        fs::write(&new, self.to_json().to_string())?;
        fs::rename(new, path)
    }

    fn to_json(&self) -> Value {
        let lists: Vec<Value> = self
            .lists
            .iter()
            .map(|list| json!({ "nr": list.id, "name": list.name, "titel": list.tracks }))
            .collect();
        let artists: Vec<Value> = self
            .blocked
            .artists
            .iter()
            .map(|artist| json!({ "nr": artist.id, "name": artist.name }))
            .collect();
        let smart: Vec<Value> = self
            .smart
            .iter()
            .map(|list| json!({ "nr": list.id, "name": list.name, "regel": list.rule }))
            .collect();
        json!({
            "listen": lists,
            "schlaue_listen": smart,
            "gesperrte_titel": self.blocked.tracks,
            "gesperrte_kuenstler": artists,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let text = |value: &Value| value.as_str().map(String::from);
        let texts = |value: &Value| {
            value
                .as_array()?
                .iter()
                .map(text)
                .collect::<Option<Vec<_>>>()
        };
        Some(Self {
            liked: Liked::default(),
            followed: Liked::default(),
            lists: value["listen"]
                .as_array()?
                .iter()
                .map(|list| {
                    Some(OwnList {
                        id: text(&list["nr"])?,
                        name: text(&list["name"])?,
                        tracks: texts(&list["titel"])?,
                    })
                })
                .collect::<Option<_>>()?,
            // Gibt es erst seit Version 1.15
            smart: value["schlaue_listen"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|list| {
                    Some(SmartList {
                        id: text(&list["nr"])?,
                        name: text(&list["name"])?,
                        rule: serde_json::from_value(list["regel"].clone()).ok()?,
                    })
                })
                .collect(),
            blocked: Blocked {
                tracks: texts(&value["gesperrte_titel"])?,
                artists: value["gesperrte_kuenstler"]
                    .as_array()?
                    .iter()
                    .map(|artist| {
                        Some(Named {
                            id: text(&artist["nr"])?,
                            name: text(&artist["name"])?,
                        })
                    })
                    .collect::<Option<_>>()?,
            },
        })
    }

    // ---------- Eigene Listen ----------

    pub fn list(&self, id: &str) -> Option<&OwnList> {
        self.lists.iter().find(|list| list.id == id)
    }

    fn list_mut(&mut self, id: &str) -> Option<&mut OwnList> {
        self.lists.iter_mut().find(|list| list.id == id)
    }

    /// Liefert die Nummer der neuen Liste.
    pub fn create(&mut self, name: &str, tracks: Vec<String>) -> String {
        let id = format!("{:016x}", fastrand::u64(..));
        self.lists.insert(
            0,
            OwnList {
                id: id.clone(),
                name: name.into(),
                tracks: Vec::new(),
            },
        );
        self.add(&id, tracks);
        id
    }

    pub fn rename(&mut self, id: &str, name: &str) {
        if let Some(list) = self.list_mut(id) {
            list.name = name.into();
        }
    }

    pub fn delete(&mut self, id: &str) {
        self.lists.retain(|list| list.id != id);
        self.smart.retain(|list| list.id != id);
    }

    pub fn smart(&self, id: &str) -> Option<&SmartList> {
        self.smart.iter().find(|list| list.id == id)
    }

    /// Ändert eine schlaue Liste oder legt sie an (ohne `id`). Liefert ihre Nummer.
    pub fn save_smart(&mut self, id: Option<String>, name: &str, rule: Rule) -> String {
        let id = id.unwrap_or_else(|| format!("{:016x}", fastrand::u64(..)));
        let new = SmartList {
            id: id.clone(),
            name: name.into(),
            rule,
        };
        match self.smart.iter_mut().find(|list| list.id == id) {
            Some(list) => *list = new,
            None => self.smart.insert(0, new),
        }
        id
    }

    /// Liefert, wie viele Titel neu dazugekommen sind. Jeder Titel ist nur einmal drin.
    pub fn add(&mut self, id: &str, tracks: Vec<String>) -> usize {
        let Some(list) = self.list_mut(id) else {
            return 0;
        };
        let before = list.tracks.len();
        let mut known: std::collections::HashSet<String> = list.tracks.iter().cloned().collect();
        list.tracks.extend(
            tracks
                .into_iter()
                .filter(|track| known.insert(track.clone())),
        );
        list.tracks.len() - before
    }

    pub fn remove(&mut self, id: &str, track: &str) {
        if let Some(list) = self.list_mut(id) {
            list.tracks.retain(|other| other != track);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn keeps_lists_and_blocks_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("rustify-listen-{}", std::process::id()));
        let path = dir.join("sammlung.json");
        assert_eq!(Library::load_from(&path), Library::default());

        let mut library = Library::default();
        let id = library.create("Sport", ids(&["a", "b", "a"]));
        assert_eq!(library.add(&id, ids(&["b", "c"])), 1);
        library.remove(&id, "a");
        library.rename(&id, "Sport „laut“");
        library.blocked.toggle_track("x");
        library.blocked.toggle_artist(&Named {
            id: "k".into(),
            name: "Künstler".into(),
        });
        let smart = library.save_smart(None, "Vergessen", Rule::default());
        library.save_smart(None, "Weg", Rule::default());
        let rule = Rule {
            limit: 25,
            ..Rule::default()
        };
        library.save_smart(Some(smart.clone()), "Vergessenes", rule);
        library.delete(&library.smart[0].id.clone());
        library.save_to(&path).unwrap();
        library.save_to(&path).unwrap(); // auch über eine vorhandene Datei

        let loaded = Library::load_from(&path);
        assert_eq!(loaded, library);
        assert_eq!(loaded.list(&id).unwrap().tracks, ids(&["b", "c"]));
        assert_eq!(loaded.smart.len(), 1);
        assert_eq!(loaded.smart(&smart).unwrap().rule.limit, 25);

        // Aus Version 1.14: noch ohne schlaue Listen
        let old = r#"{"listen":[],"gesperrte_titel":["x"],"gesperrte_kuenstler":[]}"#;
        fs::write(&path, old).unwrap();
        assert_eq!(Library::load_from(&path).blocked.tracks, ["x"]);

        // Eine kaputte Datei wird beiseitegelegt, nicht überschrieben.
        fs::write(&path, "{ \"listen\": 5 }").unwrap();
        assert_eq!(Library::load_from(&path), Library::default());
        assert!(path.with_extension("kaputt.json").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn blocks_tracks_and_artists() {
        let artist = Named {
            id: "k".into(),
            name: "K".into(),
        };
        let track = Track {
            id: "t".into(),
            name: String::new(),
            artists: vec![Named::default(), artist.clone()],
            album: Named::default(),
            duration_ms: 0,
            cover_small: None,
            cover: None,
            cover_large: None,
        };
        let mut blocked = Blocked::default();
        assert!(!blocked.covers(&track));
        blocked.toggle_artist(&artist);
        assert!(blocked.covers(&track));
        blocked.toggle_artist(&artist);
        blocked.toggle_track("t");
        assert!(blocked.covers(&track));
        blocked.toggle_track("t");
        assert_eq!(blocked, Blocked::default());
    }
}
