//! Sucht nach neuen Versionen, lädt sie und legt sie geprüft bereit.
//! Eingespielt werden sie von der neuen Fassung selbst (siehe `install.rs`).
//!
//! Eine Quelle besteht aus zwei Dateien: `latest.json` (Version, Größe, Prüfsumme) und dem Setup.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::settings;

const WEB: &str = "https://raw.githubusercontent.com/MoritzHuyer/Rustify-Updates/main";
const INFO: &str = "latest.json";
const SETUP: &str = "Rustify-Setup.exe";
/// Größer wird Rustify nicht, dann stimmt etwas nicht.
const MAX_SIZE: u64 = 100 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// Diese Version wird gerade geladen.
    Downloading(String),
    /// Diese Version liegt bereit.
    Ready(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Release {
    version: String,
    size: u64,
    sha256: String,
}

enum Source {
    Web(String),
    Folder(PathBuf),
}

impl Source {
    /// Normalerweise das Internet. Steht in `update-quelle.txt` ein Ordner, gilt der.
    fn find() -> Self {
        #[cfg(debug_assertions)]
        if let Ok(address) = std::env::var("RUSTIFY_UPDATES") {
            return Self::Web(address);
        }
        let text = fs::read_to_string(settings::data_dir().join("update-quelle.txt"));
        let folder = text.map(|text| PathBuf::from(text.trim_start_matches('\u{feff}').trim()));
        match folder {
            Ok(folder) if folder.is_absolute() => Self::Folder(folder),
            _ => Self::Web(WEB.into()),
        }
    }

    async fn read(
        &self,
        http: &reqwest::Client,
        file: &str,
        limit: u64,
    ) -> Result<Vec<u8>, String> {
        match self {
            Self::Folder(folder) => {
                let path = folder.join(file);
                let size = tokio::fs::metadata(&path).await.map(|info| info.len());
                if size.is_ok_and(|size| size > limit) {
                    return Err("The update is too big.".into());
                }
                tokio::fs::read(&path)
                    .await
                    .map_err(|_| "Couldn't open the update folder.".into())
            }
            Self::Web(address) => {
                let offline = |_| "Couldn't reach the update server.".to_string();
                let request = http.get(format!("{address}/{file}")).send();
                let mut response = request.await.map_err(offline)?;
                if response.status() == reqwest::StatusCode::NOT_FOUND {
                    return Err("There are no updates online yet.".into());
                }
                if !response.status().is_success() {
                    return Err(format!("The update server says {}.", response.status()));
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(offline)? {
                    if (bytes.len() + chunk.len()) as u64 > limit {
                        return Err("The update is too big.".into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(bytes)
            }
        }
    }
}

impl Release {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|release| numbers(&release.version).is_some() && release.size <= MAX_SIZE)
            .ok_or_else(|| "The update info can't be read.".into())
    }

    fn is_newer_than(&self, version: &str) -> bool {
        numbers(&self.version) > numbers(version)
    }

    /// Ist das genau die angekündigte Datei?
    fn fits(&self, bytes: &[u8]) -> bool {
        let sum = Sha256::digest(bytes);
        let sum: String = sum.iter().map(|byte| format!("{byte:02x}")).collect();
        bytes.len() as u64 == self.size && sum.eq_ignore_ascii_case(&self.sha256)
    }

    fn program(&self) -> PathBuf {
        folder().join(format!("Rustify-{}.exe", self.version))
    }

    fn is_here(&self) -> bool {
        fs::read(self.program()).is_ok_and(|bytes| self.fits(&bytes))
    }
}

/// Nur Versionen wie "1.5.0". So kann auch kein Pfad daraus werden.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| {
        let is_number = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        is_number.then(|| part.parse().ok()).flatten()
    });
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

fn folder() -> PathBuf {
    settings::data_dir().join("update")
}

/// Welche Version fertig geladen ist
fn ready_file() -> PathBuf {
    folder().join("bereit.json")
}

fn result_file() -> PathBuf {
    folder().join("ergebnis.txt")
}

/// Sucht eine neue Version und lädt sie. `report` erfährt, sobald das Laden beginnt.
pub async fn check(http: &reqwest::Client, report: impl Fn(State)) -> State {
    match search(http, report).await {
        Ok(Some(version)) => State::Ready(version),
        Ok(None) => State::UpToDate,
        Err(message) => State::Failed(message),
    }
}

async fn search(http: &reqwest::Client, report: impl Fn(State)) -> Result<Option<String>, String> {
    let source = Source::find();
    let release = Release::parse(&source.read(http, INFO, 10_000).await?)?;
    if !release.is_newer_than(env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let known = release.clone();
    let is_here = tokio::task::spawn_blocking(move || known.is_here()).await;
    let bytes = if is_here.unwrap_or(false) {
        None
    } else {
        report(State::Downloading(release.version.clone()));
        Some(source.read(http, SETUP, release.size).await?)
    };
    tokio::task::spawn_blocking(move || keep(&release, bytes))
        .await
        .map_err(|e| e.to_string())?
        .map(Some)
}

fn keep(release: &Release, bytes: Option<Vec<u8>>) -> Result<String, String> {
    let error = |e: std::io::Error| format!("Couldn't save the update: {e}");
    if let Some(bytes) = bytes {
        if !release.fits(&bytes) {
            return Err("The update arrived damaged. Try again in a few minutes.".into());
        }
        settings::replace_file(&release.program(), &bytes).map_err(error)?;
    }
    let info = serde_json::to_vec(release).map_err(|e| e.to_string())?;
    settings::replace_file(&ready_file(), &info).map_err(error)?;
    Ok(release.version.clone())
}

/// Das geprüfte neue Programm, falls eins bereitliegt. Es gibt nur einen Versuch, damit
/// Rustify bei einem Fehler nicht bei jedem Start wieder hängen bleibt.
pub fn take_ready() -> Option<PathBuf> {
    let bytes = fs::read(ready_file()).ok()?;
    fs::remove_file(ready_file()).ok()?;
    let release = Release::parse(&bytes).ok()?;
    (release.is_newer_than(env!("CARGO_PKG_VERSION")) && release.is_here())
        .then(|| release.program())
}

/// Die neue Fassung hinterlässt, ob das Einspielen geklappt hat.
pub fn save_result(result: &Result<(), String>) {
    let text = match result {
        Ok(()) => String::new(),
        Err(message) => message.clone(),
    };
    let _ = settings::replace_file(&result_file(), text.as_bytes());
}

/// Wurde Rustify gerade aktualisiert? Das wird nur einmal gemeldet.
pub fn take_result() -> Option<Result<(), String>> {
    let text = fs::read_to_string(result_file()).ok()?;
    let _ = fs::remove_file(result_file());
    Some(if text.is_empty() { Ok(()) } else { Err(text) })
}

/// Löscht eingespielte und alte Programme. Was noch läuft, ist beim nächsten Start dran.
pub fn tidy() {
    let ready = fs::read(ready_file()).ok();
    let ready = ready.and_then(|bytes| Release::parse(&bytes).ok());
    let keep: Option<PathBuf> = ready
        .filter(|release| release.is_newer_than(env!("CARGO_PKG_VERSION")))
        .map(|release| release.program());
    for file in fs::read_dir(folder()).into_iter().flatten().flatten() {
        let path = file.path();
        let is_program = |path: &Path| path.extension().is_some_and(|end| end == "exe");
        if is_program(&path) && Some(&path) != keep.as_ref() {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> Release {
        Release {
            version: version.into(),
            size: 3,
            sha256: "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD".into(),
        }
    }

    #[test]
    fn only_newer_versions_count() {
        assert!(release("1.10.0").is_newer_than("1.9.9"));
        assert!(!release("1.4.0").is_newer_than("1.4.0"));
        assert!(!release("1.3.9").is_newer_than("1.4.0"));
        for wrong in ["1.4", "1.4.0.1", "1.4.x", "1..0", "../1.4.0", "+1.4.0", ""] {
            assert_eq!(numbers(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn notices_damaged_files() {
        assert!(release("1.0.0").fits(b"abc"));
        assert!(!release("1.0.0").fits(b"abd"));
        assert!(!release("1.0.0").fits(b"abcd"));
    }

    #[test]
    fn reads_the_info_file() {
        let text = "\u{feff}{\"version\":\"1.5.0\",\"size\":3,\"sha256\":\"00\"}";
        assert_eq!(Release::parse(text.as_bytes()).unwrap().version, "1.5.0");
        assert!(Release::parse(br#"{"version":"..\\1.5.0","size":3,"sha256":"00"}"#).is_err());
        assert!(Release::parse(b"<html>").is_err());
    }
}
