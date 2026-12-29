//! Merkt sich Anmeldung, Soloist-Schlüssel und Lautstärke unter %APPDATA%\rustify.
//! Das Spotify-Passwort wird nie gespeichert, nur der "Refresh-Token".
//! Die Dateien sind wie Passwörter zu behandeln und nicht weiterzugeben.

use std::{fs, path::PathBuf};

use serde_json::{Value, json};

const LOGIN: &str = "anmeldung.txt";
const VOLUME: &str = "lautstaerke.txt";
const SOLOIST_KEY: &str = "soloist-schluessel.txt";

fn path(name: &str) -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("rustify").join(name))
}

fn read(name: &str) -> Option<String> {
    let text = fs::read_to_string(path(name)?).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn write(name: &str, text: &str) {
    if let Some(path) = path(name) {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(path, text);
    }
}

pub fn load_login() -> Option<String> {
    // Nur zum Testen: Anmelde-Seite zeigen, ohne sich wirklich abzumelden
    #[cfg(debug_assertions)]
    if std::env::var_os("RUSTIFY_LOGGED_OUT").is_some() {
        return None;
    }
    read(LOGIN)
}

pub fn save_login(token: &str) {
    if !token.is_empty() {
        write(LOGIN, token);
    }
}

pub fn forget_login() {
    if let Some(path) = path(LOGIN) {
        let _ = fs::remove_file(path);
    }
}

pub fn load_soloist_key() -> Option<String> {
    read(SOLOIST_KEY)
}

pub fn save_soloist_key(key: &str) {
    write(SOLOIST_KEY, key);
}

/// Testversion mit eigenem Datenordner?
pub fn is_test() -> bool {
    cfg!(debug_assertions) && std::env::var_os("RUSTIFY_DATA_DIR").is_some()
}

/// Alles, was Rustify auf diesem PC gespeichert hat. Beim Testen nur der Testordner.
pub fn all_folders() -> Vec<PathBuf> {
    let mut folders = vec![data_dir()];
    if !is_test() {
        folders.extend(dirs::config_dir().map(|dir| dir.join("rustify")));
    }
    folders
}

pub fn data_dir() -> PathBuf {
    // Nur zum Testen: anderer Ordner mit einem nachgemachten Soloist
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("RUSTIFY_DATA_DIR") {
        return dir.into();
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("rustify")
}

/// Hier liegen Soloist und seine Daten.
pub fn soloist_dir() -> PathBuf {
    data_dir().join("soloist")
}

/// Zeigt an, dass Rustify schon läuft.
pub fn lock_file() -> PathBuf {
    data_dir().join("laeuft.lock")
}

/// Stand fürs Weiterhören nach einem Neustart
fn session_file() -> PathBuf {
    data_dir().join("zuletzt.json")
}

pub fn load_session() -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(session_file()).ok()?).ok()
}

/// Erst daneben schreiben, dann tauschen: So ist die Datei nie halb fertig.
pub fn replace_file(path: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let new = path.with_extension("neu");
    fs::write(&new, content)?;
    fs::rename(new, path)
}

/// `None` löscht den gespeicherten Stand.
pub fn save_session(session: Option<Value>) {
    let _ = match session {
        Some(session) => replace_file(&session_file(), session.to_string().as_bytes()),
        None => fs::remove_file(session_file()),
    };
}

/// Was auf diesem PC gehört wurde.
pub fn history_file() -> PathBuf {
    data_dir().join("verlauf.txt")
}

/// Der ältere Verlauf aus der Datei von Spotify (siehe `import.rs`)
pub fn imported_file() -> PathBuf {
    data_dir().join("spotify-verlauf.txt")
}

/// Was gefallen hat und was übersprungen wurde
pub fn taste_file() -> PathBuf {
    data_dir().join("geschmack.txt")
}

/// Die heutigen Vorschläge
pub fn picks_file() -> PathBuf {
    data_dir().join("entdecken.json")
}

/// Eigene Listen und Gesperrtes
pub fn library_file() -> PathBuf {
    data_dir().join("sammlung.json")
}

/// Stufen für "Lautstärke angleichen", wie Soloist sie kennt
pub const LOUDNESS: [(&str, &str); 4] = [
    ("off", "Off"),
    ("quiet", "Quiet"),
    ("normal", "Normal"),
    ("loud", "Loud"),
];

/// Was auf der Einstellungsseite steht
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub color: String,
    pub zoom: f32,
    pub loudness: String,
    /// Nach dem Neustart dort weitermachen, wo man war
    pub resume: bool,
    /// Am Ende einer Liste mit ähnlichen Titeln weitermachen
    pub endless: bool,
    /// Freunde sehen auf Discord, was gerade läuft
    pub discord: bool,
    pub history: bool,
    /// Von selbst nach neuen Versionen suchen und sie beim nächsten Start einspielen
    pub updates: bool,
    /// Beim Schließen neben der Uhr weiterlaufen
    pub background: bool,
    /// Größe des Fensters beim letzten Mal
    pub size: Option<[f32; 2]>,
    pub maximized: bool,
    /// Bewegte Balken und weiche Übergänge
    pub motion: bool,
    /// Welches Fach rechts offen ist, leer = keins
    pub panel: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            color: "Rust".into(),
            zoom: 1.0,
            loudness: "normal".into(),
            resume: true,
            endless: true,
            discord: false,
            history: true,
            updates: true,
            background: false,
            size: None,
            maximized: false,
            motion: true,
            panel: "song".into(),
        }
    }
}

/// Bis Version 1.0 hatten die Farben deutsche Namen.
fn english_color(name: &str) -> String {
    match name {
        "Rost" => "Rust",
        "Rot" => "Red",
        "Türkis" => "Teal",
        "Blau" => "Blue",
        "Lila" => "Purple",
        name => name,
    }
    .into()
}

impl Prefs {
    pub fn load() -> Self {
        let text = fs::read_to_string(prefs_file()).unwrap_or_default();
        Self::from_json(&serde_json::from_str(&text).unwrap_or_default())
    }

    /// Fehlt etwas oder ist es unsinnig, gilt der normale Wert.
    fn from_json(value: &Value) -> Self {
        let normal = Self::default();
        let yes = |name: &str, normal: bool| value[name].as_bool().unwrap_or(normal);
        let number = |value: &Value| value.as_f64().map(|number| number as f32);
        Self {
            color: value["farbe"].as_str().map_or(normal.color, english_color),
            zoom: number(&value["groesse"]).map_or(normal.zoom, |zoom| zoom.clamp(0.8, 1.6)),
            loudness: value["angleichen"]
                .as_str()
                .filter(|level| LOUDNESS.iter().any(|(known, _)| known == level))
                .map_or(normal.loudness, String::from),
            resume: yes("weiterhoeren", normal.resume),
            endless: yes("endlos", normal.endless),
            discord: yes("discord", normal.discord),
            history: yes("verlauf", normal.history),
            updates: yes("updates", normal.updates),
            background: yes("hintergrund", normal.background),
            size: match (number(&value["breite"]), number(&value["hoehe"])) {
                (Some(width), Some(height)) if width >= 300.0 && height >= 200.0 => {
                    Some([width, height])
                }
                _ => None,
            },
            maximized: yes("maximiert", normal.maximized),
            motion: yes("bewegung", normal.motion),
            panel: value["fach"].as_str().map_or(normal.panel, String::from),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "farbe": self.color,
            "groesse": self.zoom,
            "angleichen": self.loudness,
            "weiterhoeren": self.resume,
            "endlos": self.endless,
            "discord": self.discord,
            "verlauf": self.history,
            "updates": self.updates,
            "hintergrund": self.background,
            "breite": self.size.map(|size| size[0]),
            "hoehe": self.size.map(|size| size[1]),
            "maximiert": self.maximized,
            "bewegung": self.motion,
            "fach": self.panel,
        })
    }

    pub fn save(&self) -> std::io::Result<()> {
        replace_file(&prefs_file(), self.to_json().to_string().as_bytes())
    }
}

fn prefs_file() -> PathBuf {
    data_dir().join("einstellungen.json")
}

/// Lautstärke von 0.0 bis 1.0
pub fn load_volume() -> f32 {
    read(VOLUME)
        .and_then(|text| text.parse().ok())
        .map_or(0.7, |v: f32| v.clamp(0.0, 1.0))
}

pub fn save_volume(volume: f32) {
    // Die Lautstärke liegt nicht im Testordner, darum bleibt sie beim Testen, wie sie ist.
    if is_test() {
        return;
    }
    write(VOLUME, &format!("{volume:.2}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_settings_and_ignores_nonsense() {
        assert_eq!(Prefs::from_json(&Value::Null), Prefs::default());
        let prefs = Prefs {
            color: "Blue".into(),
            zoom: 1.25,
            loudness: "off".into(),
            resume: false,
            discord: true,
            endless: false,
            history: false,
            updates: false,
            background: true,
            size: Some([900.0, 600.0]),
            maximized: true,
            motion: false,
            panel: "queue".into(),
        };
        assert_eq!(Prefs::from_json(&prefs.to_json()), prefs);
        let old = json!({ "farbe": "Rot" });
        assert_eq!(Prefs::from_json(&old).color, "Red");
        let broken = json!({ "groesse": 50, "angleichen": "--data-dir", "breite": 1, "hoehe": 2 });
        let prefs = Prefs::from_json(&broken);
        assert_eq!(
            (prefs.zoom, prefs.loudness.as_str(), prefs.size),
            (1.6, "normal", None)
        );
    }
}
