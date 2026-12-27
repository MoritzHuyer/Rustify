<p align="center">
  <img src="symbol/rustify.png" width="112" alt="Rustify logo">
</p>

<h1 align="center">Rustify</h1>

<p align="center">A lean desktop music player for Windows, written in Rust.</p>

Rustify plays your Spotify library in a small native window. There is no built-in browser: the
interface is drawn directly by the graphics card, so it opens quickly and uses no processor time
while it sits idle.

> Rustify is an independent project. It isn't affiliated with, endorsed by or sponsored by Spotify.

## Features

- **Home that changes** with the time of day, your recent music, daily mixes and new releases from your artists
- **A logo that listens**: its bars are an equalizer for the song that is playing
- **Song panel** with cover, synced lyrics, queue and similar artists
- **Full screen** with a large cover and lyrics, and a **mini player** that stays on top
- **Like songs** with the heart button, straight into your Liked Songs on Spotify
- **Local playlists**, sorting and searching inside playlists, blocking songs and artists
- **Endless music**, sleep timer and picking up where you left off
- **Listening recap** that is stored only on your PC
- Media keys, tray icon and an offline view

## What you need

- Windows 10 or 11
- Spotify Premium
- A Soloist key from Spotify. Rustify walks you through the setup on first start and downloads
  Spotify's own player from Spotify. It isn't part of this repository.

## Build it yourself

Install [Rust](https://rustup.rs), then run:

```
cargo build --release
```

The finished program is `target/release/rustify.exe`. A copy named `Rustify-Setup.exe` opens the
installer instead.

## Shortcuts

| Keys | What they do |
| --- | --- |
| F11 | Full screen with lyrics |
| Ctrl + L | Like the current song |
| Ctrl + M | Mini player |
| Ctrl + , | Settings |

The complete list is in the settings.

## How it is built

| Part | Files |
| --- | --- |
| Window, title bar, icons and logo | `src/main.rs`, `src/titlebar.rs`, `src/icons.rs`, `src/brand.rs`, `src/meter.rs` |
| Pages, song panel, player bar | `src/ui.rs`, `src/song.rs`, `src/panel.rs` |
| Looking up music (via [librespot](https://github.com/librespot-org/librespot)) | `src/catalog.rs` |
| Playback | `src/playback.rs`, `src/soloist.rs`, `src/worker.rs` |

`vendor/eframe` is [eframe](https://github.com/emilk/egui) 0.32.3 (MIT or Apache-2.0) with a small
fix for hidden windows. Comments in the code are in German.
