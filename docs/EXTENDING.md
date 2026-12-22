# Extending Tonegem

Recipes for common changes. After any change: `cargo test`, `cargo run`, add a line to `CHANGELOG.md`, and update `docs/ARCHITECTURE.md` if you added a file or type.

## 1. Add a new track list (example: "Most Played")

Spotify endpoint: `GET v1/me/top/tracks?time_range=short_term|medium_term|long_term` (scope `user-top-read` is already in `auth.rs` `SCOPES`). If a new endpoint needs another scope, add it to `SCOPES`, then log out and back in.

**a) `src/api.rs`** — add a method inside `impl Api`:

```rust
pub fn top_tracks(&self) -> Result<Vec<Track>, String> {
    let items: Vec<Value> = self.get_all("me/top/tracks?time_range=short_term&limit=50")?;
    Ok(parse_tracks(items))
}
```

Pick the helper by response shape:
- items are tracks → `parse_tracks(items)` (as above)
- items wrap tracks like `{ "track": {...} }` → see `saved_tracks`
- not paged → `self.get::<YourStruct>(path)`

**b) `src/app.rs`** — add a sidebar button in `fn sidebar`, next to "Liked Songs":

```rust
if ui.selectable_label(self.view == View::Tracks && self.title == "Most Played", "📈 Most Played").clicked() {
    self.spawn(ctx, |api| api.top_tracks().map(|t| Msg::Tracks("Most Played".into(), t)));
}
```

Even better, with caching (shows instantly next time):

```rust
if widgets::nav_item(ui, icon::MUSIC_NOTES, "Most Played", self.open_key == "top").clicked() {
    self.open_tracks(ctx, "top".into(), "Most Played".into(), |_| Ok(None), |api| api.top_tracks());
}
```
(add `MUSIC_NOTES` to the icon list in `theme.rs` first, see recipe 6.)

Done: `open_tracks` + `View::Tracks` already show any track list with sorting and play-on-click.

## 2. Add a new kind of screen (not a track list)

Example: top artists.
1. `api.rs`: add a model struct (`#[derive(Deserialize, Clone)]`) and a method.
2. `app.rs`:
   - add a variant to `enum Msg` (e.g. `Artists(Vec<Artist>)`) and handle it in `fn handle` (store into a new `App` field, set `self.view`).
   - add a variant to `enum View`, and a branch in `fn main_view` that draws it. Use `virtual_rows` + `item_row` for long lists.
   - add a sidebar button that calls `self.spawn(...)`.
   - initialize the new field in `App::new`.

## 3. Add a player button

Soloist commands live in `soloist::Cmd` (`src/soloist.rs`). To add a new one, add a variant and its JSON in `Cmd::to_json` (see the [Soloist WebSocket API](https://developer.spotify.com/documentation/soloist/reference/websocket-api)).
In `fn player_bar` (`app.rs`): `if ui.button("…").clicked() { s.send(Cmd::...) }`.

Song menu items: add a variant to `enum Action`, a button in `song_menu`, and its work in `App::act`.

## 4. Show new playback info

`soloist.rs` → `handle_event` turns Soloist events into `Status`. Add a field to `Status`, set it in the matching event arm (`playback_state` holds everything), then read it in `app.rs` (`status` is passed to `player_bar`, `main_view`, `queue_ui`).

## 5. Persist a setting

1. `config.rs`: add `#[serde(default)] pub my_setting: T,` to `Config` and to `impl Default` (`#[serde(default)]` keeps old config files loading).
2. `app.rs`: read `self.cfg.my_setting`. When it changes, set it and call `self.cfg.save()`. Save on change, never every frame. See how `ui_scale` is saved in `App::ui`.

## 6. Change look

`src/theme.rs`: colors (`DEFAULT_ACCENT`, `BG`, `RAISED`, `PANEL`, `TEXT_DIM`) and sizes (`ROW_HEIGHT`, `ROW_ART`, `BAR_ART`). Window size: `src/main.rs`.

Icons: find a name at https://phosphoricons.com (for example "music-notes" becomes `MUSIC_NOTES`), add it to the `use regular::{...}` list in `theme.rs`, and use `icon::MUSIC_NOTES` in any text, e.g. `format!("{} Label", icon::MUSIC_NOTES)`. An unknown name is a compile error.

## Gotchas

- `tonegem.exe` runs once at a time. Debug builds have their own check, so `cargo run` works while the release version is open. Both use the same settings and the same Spotify account, so a song clicked in the debug one plays on your real device.
- Never call `api.*` on the GUI thread — always `self.spawn(ctx, ...)`.
- egui 0.38 API differs from older tutorials: `App::ui`, `egui::Panel` (not `SidePanel`/`TopBottomPanel`), `Panel::show(ui, ..)`.
- Spotify playlist items come as `item` (new) or `track` (old); `playlist_tracks` handles both.
- Adding a field to a cached model (`Track`, `Playlist`, ...) needs `#[serde(default)]`, or old cache files fail to load. They are then just ignored and re-downloaded, which is harmless.
- Search limit is 10 per type in dev mode.
- Playback goes through Soloist only. psst-core/librespot streaming was removed because Spotify refuses their audio keys (2026).
