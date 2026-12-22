# Architecture

## Big picture

```
        ┌──────────── GUI thread (egui, src/app.rs) ──────────────┐
        │ sidebar │ main view (search / tracks) │ up next │
        │ player bar                                               │
        └──┬──────────────────────┬─────────────────────▲─────────┘
       Cmd │ (mpsc)     spawn(api)│                  Msg│ (mpsc)
           ▼                      ▼                     │
  soloist thread (src/soloist.rs)  worker threads ─ api.rs ─> api.spotify.com
   WebSocket ws://127.0.0.1:<port>                       (search, library,
           │  ▲ events -> Status (Arc<Mutex>)             "play on device")
           ▼  │                                                │
     soloist.exe (hidden child process) <── Spotify Connect ───┘
       plays audio
  media keys (src/media.rs, Windows SMTC) send Cmd straight to the soloist thread
```

How playing a song works:
1. You click a track. `App::play` sends `Cmd::Activate` to Soloist, then on a worker thread calls
   `Api::play_on_device("Tonegem", uris, offset)`: it finds the device in `GET /me/player/devices` and calls
   `PUT /me/player/play?device_id=…` with up to 500 track URIs around the clicked one.
2. If Spotify doesn't list the device, the fallback (`Msg::PlayFallback`) tells Soloist directly:
   play the clicked track, then `add_to_queue` the next 30.
3. Soloist pushes `playback_state` / `position_sync` / `queue_changed` events, which become `Status`.
   The player bar and the up-next panel read `Status` every frame.

Rules:
- The GUI thread never blocks. Network calls run in `App::spawn`; results come back as a `Msg`.
- Only `soloist.rs` talks to Soloist. Everything else uses `Cmd` and reads `Status`.
- egui redraws only on input, `request_repaint()` (Soloist events, finished API calls), and every 500 ms while playing (seek bar). Idle CPU is about 0.

## Files

| File | What it does | Touch it when |
|---|---|---|
| `src/main.rs` | Window setup (size, title), module list, single-instance check (`already_running`). Hides the console in release. | Window size/title, new module |
| `src/app.rs` | All GUI: `App` state, `Msg` (background results), `View` (center screen), `Sort`, sidebar (incl. UI size), Soloist setup box, search, track lists, up-next panel, player bar, reusable row widgets at the bottom. | Add a screen, button, list |
| `src/api.rs` | Web API client + models (`Track`, `Album`, `Playlist`). Auto-refreshes the token. `get` = one request, `get_all` = follows paging. `play_on_device` starts playback on Soloist. | Add a Spotify endpoint |
| `src/soloist.rs` | Starts `soloist.exe` hidden, connects to its WebSocket, `Cmd` → JSON commands, events → `Status`. `setup_api_key` saves the Soloist key. Kills the process when Tonegem closes. | New playback command/info |
| `src/auth.rs` | Web API login: OAuth code + PKCE, local callback on port 8888, token refresh. `SCOPES` lists permissions. | Need a new permission |
| `src/config.rs` | `Config` (`config.json`) and token (`token.json`) in `%APPDATA%\tonegem\`. | Persist a new setting |
| `src/media.rs` | Windows media keys/overlay via `souvlaki`. `sync()` pushes title/artist/cover and play state. | Media overlay changes |
| `src/theme.rs` | Colors, sizes, and icons (`icon::NAME`, Phosphor subset: only listed icons are embedded). | Restyle, new icon |
| `src/cache.rs` | `load`/`save`/`clear` JSON in `%LOCALAPPDATA%\tonegem\cache\`. | Cache new data |
| `src/taskbar.rs` | Buttons under the taskbar preview (`ITaskbarList3`, window subclass). Icons are drawn in code. | More taskbar buttons (max 7) |
| `src/widgets.rs` | Custom-drawn widgets: sidebar entry, cover block, icon buttons, round play button, thin slider. | New look of a control |
| `build.rs` + `assets/icon.ico` | Exe icon (winresource). Window icon: `assets/icon.png` in `main.rs::icon()`. | New icon: replace both files |

## Key types

- `api::Track { id, name, artists, album, duration_ms }`. `id` is the base62 Spotify ID, and `uri()` gives `spotify:track:<id>`. Local files, podcast episodes and nulls are filtered out by `parse_tracks`.
- `app::Msg`: one variant per kind of background result. `Msg::Tracks(title, tracks)` shows any track list (reuse it for new lists).
- `app::View`: `Search`, `Tracks` (any track list, title in `App::title`). Albums open from search only.
- "Your top songs" = `TOP_LISTS` in app.rs (picked in the list header): `api.top_tracks(range)` (falls back to limit 20 when Spotify answers 502) and `api.recently_played()`. Spotify's own Made For You playlists return 403 to apps.
- Engine: `engine_status` (sidebar line) and `engine_window` (setup form in an `egui::Window`, opens by itself at start when soloist.exe isn't found). When Soloist stops, its whole `Status` is reset, so "Set up" shows again.
- `App::logic` runs before each `ui` and also while minimized: background messages, media overlay sync, and Soloist command errors (moved to `App::error`). `App::ui` only draws.
- Single instance: `main.rs::already_running` creates the named mutex `Local\Tonegem-single-instance`. If it already exists, the open window is brought to the front and the new process exits. The window is found by its title, so change it there too if you rename the window.
- `App::logout` stops Soloist, deletes the token and the cache, and swaps the message channel so late replies for the old account are dropped.
- Song menu: `song_menu` (right-click in `track_row` and on the player bar's current song) sets `Rows::action`; `App::act` runs it. `Rows` holds everything a row needs besides the song.
- Liked state of the current song: `App::liked`, checked in `logic` on each song change (`Msg::Liked`). Changes come back as `Msg::LikeChanged`.
- Editable playlists: `Playlist::editable(me)` (you own it, or it's collaborative). `App::me` = your user id, cached as `me`.
- Permissions: `auth::SCOPES`. A login from before 0.5 lacks the edit scopes (`Token::can_edit`), so `api::edit_bearer` returns `NEEDS_LOGIN` and `App::needs_login` shows "Log in again". That login keeps the music playing.
- Library endpoints (since Spotify's February 2026 change): `PUT`/`DELETE me/library?uris=`, `GET me/library/contains?uris=`, `POST playlists/{id}/items`.
- Filter: `App::update_shown` = `filtered(sorted(tracks))`. Playing a filtered song plays the whole sorted list from that song.
- Keyboard: `App::shortcuts`. Sleep timer: `App::sleep_at`, checked in `logic`. It works while minimized; the keys do not.
- Accent color: `Config::accent`, applied by `theme::set_accent`, read with `theme::accent(ui)`.
- Last list: `Config::last_list` (key, title), reopened by `App::open_by_key`. A new kind of list must be added there.
- Shuffle/repeat: Spotify resets both whenever a new song list starts. `App::play` sends `Cmd::KeepModes` first; `soloist::Keep` remembers the modes and restores them once when the reset shows up.
- Soloist runs in a Windows job object (`die_with_app`), so it is killed whenever Tonegem exits, even after a crash. This prevents a leftover second "Tonegem" device.
- `app::App::{tracks, shown}`: `tracks` is the list in its loaded order, and `shown` is the same list sorted (`sorted()`, using `cfg.track_sort`). Clicks play `shown`.
- `app::Sort` (`Added` is the default and means newest first) and `app::PlaylistSort` are saved in `Config`.
- `PlaylistSort::Custom` follows `Config::playlist_order` (playlist ids). Playlists not in it (new ones) go first. In the sidebar every row is a drag source (payload: row index) and a drop target. A drop rewrites `playlist_order` from the shown list and switches to `Custom`.
- `soloist::exit_message` reads the end of `soloist.log` so a missing API key shows a clear message.
- `api::Track::added_at` is copied from the wrapper object of playlist and liked items (`with_added_at`). Search and album tracks have none.
- `App::open_tracks(key, title, snapshot, fetch)` is the one way to open a track list. It shows `cache::load(key)` at once. Then, in the background, it calls `snapshot(api)` for the current version (playlists: `api.playlist_snapshot`; albums: always "album"; others: `None`). If the cache has that version, it stops there. Otherwise it downloads, saves to the cache, and sends `Msg::Tracks(key, ..)`, which is applied only if `open_key` still equals `key`.
- Soloist rejects commands until it has sent `auth_state` with `logged_in: true`, so `soloist::run` asks for the queue (`get_queue`) only then. Do the same for any new command sent at startup.
- Volume and seek show at once: `Soloist::send` calls `Status::expect`, and older values from Soloist are ignored until it confirms the change (at most `HOLD`, 1.5 s).
- `soloist::Status`: `connected`, `logged_in` (paired), `state`, `track: NowPlaying`, position, volume, shuffle, repeat, `upcoming`, `error`. `position_ms()` extrapolates the live position.
- `soloist::Cmd`: `Play(Option<uri>)`, `Pause`, `Next`, `Prev`, `SeekMs`, `Volume(0-100)`, `Shuffle`, `Repeat("off"|"context"|"track")`, `AddToQueue`, `Activate`.

## Layout

- `App::sidebar` = navigation (`widgets::nav_item`), then `playlist_grid`. `App::settings_button` is the fixed row at the bottom; `App::settings` takes the place of the playlists while open (`show_settings`).
- `App::playlist_grid`: cover blocks with click, drag and a right-click menu. Hidden ones are in `Config::hidden_playlists`; `App::hidden_playlists` lists them in the settings. They still show in "Add to playlist".
- `App::list_header`: cover, title, `count_text`, play button (`playing_key` = the list played last), `filter_and_sort`.
- `App::player_bar`: three fixed parts. The five buttons are placed around the exact middle (`place(x)`), so play is always centered; put a new one at its own x.
- Playlist covers: `cache::update_covers` downloads missing ones after each playlist refresh into `cache\covers`, then `Msg::Covers` fills `App::covers` (`file:///` addresses; Windows needs three slashes).
- Fonts: `theme::fonts` loads Segoe UI from Windows (`theme::bold()` for titles), with egui's own font as fallback. Filled icons: `icon::filled(..)`.

## Soloist facts (from Spotify's docs)

- Started as `soloist.exe -n Tonegem --ws 127.0.0.1:0`. Port 0 means Soloist picks a free port and writes it to `%LOCALAPPDATA%\soloist\data\ws.port`, which Tonegem waits for.
- The key is saved by `soloist.exe setup-api-key` (read from stdin) into Soloist's data dir. Pairing is also stored there.
- Exit code 10 means the build expired (builds last 90 days). Tonegem shows a message.
- The WebSocket has no authentication, which is why it is bound to 127.0.0.1 only.
- Docs: https://developer.spotify.com/documentation/soloist/reference/websocket-api

## Cache

Spotify only allows temporary copies of its data. `cache::MAX_AGE` (24 hours): older files are ignored, and `cache::delete_old` removes them at start.

| Key | Contents | When refreshed |
|---|---|---|
| `playlists` | sidebar playlist list | every start (background) |
| `top_short`, `top_medium`, `top_long`, `recent` | "Your top songs" lists | each time they are opened |
| `me` | your Spotify user id | every start |
| `liked` | Liked Songs | each time it is opened (cached copy shown first) |
| `playlist_<id>` | playlist tracks + `snapshot_id` | when Spotify's `snapshot_id` changed (checked at each open) |
| `album_<id>` | album tracks | only when older than `MAX_AGE` |

## Dependencies

| Crate | Why |
|---|---|
| `eframe` / `egui` 0.38: glow (OpenGL) renderer only. `default-features = false` drops wgpu (set in Cargo.toml and `main.rs`) | GUI. 0.38 API: `App::ui(&mut self, ui, frame)`, `egui::Panel::left/right/bottom(..).show(ui, ..)` |
| `egui_extras` (`http`, `image`) + `image` (jpeg, png) | Album art straight from URL, cached (`egui::Image::new(url)`) |
| `ureq` (json) | Web API + OAuth HTTP |
| `tungstenite` | Soloist WebSocket (sync, no TLS) |
| `sha2`, `base64`, `getrandom` | OAuth PKCE |
| `egui-phosphor` (`subset`) | Icons. Only the icons named in `theme.rs` end up in the exe |
| `souvlaki` + `raw-window-handle` | Media keys / SMTC (needs the window HWND) |
| `serde`, `serde_json`, `urlencoding`, `open`, `log`, `env_logger` | Plumbing |

## Resource use (measured 2026-12-21, release build)

Measured 2026-12-21 on a laptop with AMD Radeon + RTX 4060:

| | wgpu (eframe default, before 0.4.1) | glow (now) |
|---|---|---|
| Private memory | 436 MB | 135 MB at start, ~90 MB with a list and art |
| Working set | 230 MB | 164 MB at start, ~107 MB later |
| GPU driver DLLs loaded | 14 (AMD + NVIDIA, DX12 + Vulkan + GL) | 3 |
| Exe size | 19.2 MB | 13.1 MB |
| Idle CPU | 0% | 0% |

wgpu with DX12 only (`WGPU_BACKEND=dx12`) was still 388 MB private. Windows' GPU preference setting made no difference.

- Tonegem while playing: ~1.4% of one core on average, peak ~5% (the seek bar repaints every 500 ms).
- Soloist while playing: ~90 MB working set, ~3.5% of one core on average, peak ~6% (audio decoding). Idle and waiting to pair: about 21 MB. Plus a tiny crash-handler process.

## Spotify's rules to keep

From the [Developer Policy](https://developer.spotify.com/policy), [Terms](https://developer.spotify.com/terms) and [design guidelines](https://developer.spotify.com/documentation/design):

- No lasting copies of Spotify data, and no usage statistics made from it.
- Artwork: no cropping and nothing drawn over it. Frames go outside (`widgets::cover_tile`).
- Songs and lists link back to Spotify (`song_link`, `list_link`).
- Don't look like a Spotify product: no Spotify logo, no Spotify green as the default, no similar name.
- Never add `soloist.exe`, keys or tokens to the repository.

## Limits (known, on purpose)

- Search returns 10 per type (Spotify dev-mode limit).
- Long lists load all pages before showing. Rendering is virtualized, so scrolling stays fast.
- Play sends at most 500 tracks around the clicked one (`PLAY_WINDOW`).
- The fallback path (device not listed) queues only the next 30 tracks.
- Up-next is read-only (Soloist reports at most 10 upcoming).
