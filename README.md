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
- **Discover**: 40 new songs a day that fit your taste. It learns from your likes, from what you
  finish and what you skip, tells you why it picked a song, and all of that is worked out on your PC
- **Autopilot** (off by default): the music gets quieter when someone talks on Discord, pauses for videos, and every game can have its own playlist and volume. Rustify only checks which apps are open and how loud they are. It never listens in or records.
- **Shortcuts that work in games** and a small card in the corner with the current song (both off by default)
- **Equalizer** with a curve you can drag, ten bands and presets (off by default), only for the music in Rustify
- **Follow artists** and find them all on one page
- **Real stream counts** on artist and album pages, and song details with a right-click on any cover
- **Updates itself**: looks for new versions every hour, checks the download and installs it at the next start
- **A logo that listens**: its bars are an equalizer for the song that is playing
- **Song panel** with cover, synced lyrics, queue and similar artists
- **Full screen** with a large cover and lyrics, and a **mini player** that stays on top
- **Like songs** with the heart button, straight into your Liked Songs on Spotify
- **Discord status** (off by default): friends see your current song in your profile, no setup needed
- **Smart playlists** that fill themselves, like “Liked Songs I haven't played for 3 months”
- **Clean up** any playlist: finds duplicates and songs you keep skipping, you decide what goes
- **Local playlists**, sorting and searching inside playlists, blocking songs and artists
- **Endless music**, sleep timer and picking up where you left off
- **Local files**: drop your own music (MP3, M4A, FLAC, WAV, OGG, AIFF) into the window and mix it with songs from
  Spotify in playlists and the queue. Folders are watched for new songs, and `.lrc` lyrics next to a file show up too.
  Rustify never changes or deletes your files.
- **Listening recap**, also as an image to share, with your top songs, artists and albums, how they moved, when you listen, streaks and what you
  played last. It is stored only on your PC, and you can import your older history from Spotify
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
| Discover and what it learns | `src/discover.rs`, `src/taste.rs` |
| Setup and updates (`release.ps1` makes a new version) | `src/install.rs`, `src/update.rs` |
| Window, title bar, icons and logo | `src/main.rs`, `src/titlebar.rs`, `src/icons.rs`, `src/brand.rs`, `src/meter.rs` |
| Pages, song panel, player bar | `src/ui.rs`, `src/song.rs`, `src/panel.rs` |
| Looking up music (via [librespot](https://github.com/librespot-org/librespot)) | `src/catalog.rs` |
| Recap and listening history | `src/history.rs`, `src/import.rs`, `src/charts.rs`, `src/poster.rs` |
| Smart playlists and cleaning up | `src/smart.rs`, `src/cleanup.rs` |
| Discord status | `src/discord.rs` |
| Playback | `src/playback.rs`, `src/soloist.rs`, `src/worker.rs` |
| Your own music files | `src/local.rs`, `src/local_player.rs` |

`vendor/eframe` is [eframe](https://github.com/emilk/egui) 0.32.3 (MIT or Apache-2.0) with a small
fix for hidden windows. Comments in the code are in German.

## License

You can read, use, change and share Rustify for free, as long as it isn't for commercial purposes:
[PolyForm Noncommercial 1.0.0](LICENSE.md). To use it commercially, ask first.

The libraries Rustify uses, including `vendor/eframe`, keep their own licenses.
