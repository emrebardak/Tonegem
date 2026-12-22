<img src="assets/icon.png" width="96" alt="">

# Tonegem

A light music player for Windows, for Spotify Premium. Written in Rust, with no browser engine inside: about 100–150 MB of memory and 1–2% of one CPU core while playing, plus about 90 MB for Spotify's player.

> **Unofficial.** Tonegem is a personal, non-commercial project. It is not made, endorsed or supported by Spotify. Music, covers and song data come from Spotify.

The interface uses [egui](https://github.com/emilk/egui). The audio is played by [Spotify Soloist](https://developer.spotify.com/documentation/soloist), Spotify's own player for developers, which Tonegem runs hidden in the background.

## Features

- Search songs, albums and playlists
- Liked Songs, and your playlists as cover blocks: drag to arrange, right-click to hide
- Your top songs (4 weeks, 6 months, all time) and recently played
- Sort and filter every list
- Right-click a song: add to queue, like, add to playlist, open in Spotify
- Shuffle, repeat, "Up next", sleep timer
- Media keys, and previous / play / next under the taskbar preview
- Your own accent color and interface size

## Set up

You need Windows 10 or 11, Spotify Premium, and your own free Spotify developer access. Tonegem includes no keys.

### 1. Build it

Install [Rust](https://rustup.rs) and the Visual Studio C++ Build Tools, then:

```powershell
git clone https://github.com/emrebardak/Tonegem
cd Tonegem
cargo build --release
```

The app is `target\release\tonegem.exe`.

### 2. Client ID (search and library)

1. Create an app at https://developer.spotify.com/dashboard.
2. Add the redirect URI `http://127.0.0.1:8888/login`, tick **Web API**, save.
3. Copy the **Client ID**, paste it in Tonegem and click **Log in with Spotify**.

### 3. Soloist (audio)

Spotify doesn't allow apps to include Soloist, so you download it yourself.

1. Get the **Windows x86_64** zip from the [Soloist downloads page](https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates) and unzip it. Next to `tonegem.exe` or in `%LOCALAPPDATA%\soloist\`, Tonegem finds it by itself.
2. Create a key at https://developer.spotify.com/dashboard/soloist. Keep it private.
3. In Tonegem's setup window, choose `soloist.exe`, paste the key and click **Save & start Soloist**.
4. First time only: open Spotify on this PC, or on your phone on the same Wi-Fi, pick the device **Tonegem** and play anything.

Each Soloist version stops working after 90 days. Tonegem tells you when; download the new one and replace `soloist.exe`.

## Keyboard shortcuts

| Key | Action |
|---|---|
| Space | Play / pause |
| Left / Right | Back / forward 5 seconds |
| Ctrl+Left / Ctrl+Right | Previous / next song |
| Up / Down | Volume |
| Ctrl+F | Filter the open list |
| Ctrl+K | Search |
| Ctrl + / Ctrl − | Interface size |

## Change it

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): how it works and what each file does
- [docs/EXTENDING.md](docs/EXTENDING.md): step-by-step recipes for new features
- [CHANGELOG.md](CHANGELOG.md): what changed

Run the tests with `cargo test`. For logs, use `$env:RUST_LOG="info"; cargo run`.

## Privacy, terms, license

Everything stays on your PC; see [PRIVACY.md](PRIVACY.md). Using the app: [TERMS.md](TERMS.md). The code is under the [MIT License](LICENSE).

Spotify is a trademark of Spotify AB.
