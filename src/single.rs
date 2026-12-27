//! Sorgt dafür, dass Rustify nur einmal läuft. Ein zweiter Start holt das offene Fenster nach vorne.

use std::{
    fs::{self, File, TryLockError},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

use eframe::egui;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

use crate::{desktop, settings, worker::Command};

/// Bitte an das laufende Rustify, sich zu beenden (z. B. für ein Update)
const CLOSE: &[u8] = b"ende";

pub struct Single {
    /// Solange die Datei gesperrt ist, läuft Rustify.
    _lock: Option<File>,
    listener: Option<TcpListener>,
}

/// `None`: Rustify läuft schon.
pub fn claim() -> Option<Single> {
    claim_at(&settings::lock_file())
}

fn claim_at(path: &Path) -> Option<Single> {
    let port_file = path.with_extension("port");
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    // Geht beim Sperren etwas schief, startet Rustify trotzdem.
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok();
    let locked = lock.as_ref().map(File::try_lock);
    if matches!(locked, Some(Err(TryLockError::WouldBlock))) {
        // Schon die Verbindung genügt als Zeichen. Nur mit Erlaubnis darf das andere nach vorne.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        let _ = call(path);
        return None;
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok();
    if let Some(address) = listener
        .as_ref()
        .and_then(|listener| listener.local_addr().ok())
    {
        let _ = fs::write(port_file, address.port().to_string());
    }
    Some(Single {
        _lock: lock,
        listener,
    })
}

fn call(path: &Path) -> Option<TcpStream> {
    let port = fs::read_to_string(path.with_extension("port"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1)).ok()
}

/// Beendet ein laufendes Rustify. Liefert `false`, wenn es trotzdem weiterläuft.
pub fn close_running() -> bool {
    let path = settings::lock_file();
    let is_free = || match File::options().read(true).write(true).open(&path) {
        Ok(file) => !matches!(file.try_lock(), Err(TryLockError::WouldBlock)),
        Err(_) => true,
    };
    if is_free() {
        return true;
    }
    if let Some(mut stream) = call(&path) {
        let _ = stream.write_all(CLOSE);
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(100));
        if is_free() {
            return true;
        }
    }
    false
}

impl Single {
    /// Kommt nach vorne, sobald Rustify ein zweites Mal gestartet wird.
    pub fn watch(&mut self, ctx: egui::Context, commands: UnboundedSender<Command>) {
        let Some(listener) = self.listener.take() else {
            return;
        };
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
                let mut message = [0; CLOSE.len()];
                if stream.read_exact(&mut message).is_ok() && message == *CLOSE {
                    desktop::quit(&commands);
                }
                desktop::show_window(&ctx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_at_a_time() {
        let dir = std::env::temp_dir().join(format!("rustify-einmal-{}", std::process::id()));
        let path = dir.join("laeuft.lock");
        let first = claim_at(&path).expect("der erste Start muss klappen");
        assert!(claim_at(&path).is_none());
        // Der zweite Start hat sich beim ersten gemeldet.
        assert!(first.listener.as_ref().unwrap().accept().is_ok());
        drop(first);
        assert!(claim_at(&path).is_some());
        let _ = fs::remove_dir_all(dir);
    }
}
