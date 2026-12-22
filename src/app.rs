//! The GUI. Layout: sidebar (left), main view (center), queue (right, toggle),
//! player bar (bottom). Network work runs on threads and comes back as `Msg`.
//! Audio is played by Soloist (soloist.rs). See docs/EXTENDING.md to add views.

use crate::{
    api::{self, Album, Api, Playlist, SearchResults, Track},
    auth::{self, Token},
    cache,
    config::{self, Config},
    media::Media,
    soloist::{self, Cmd, NowPlaying, Soloist, Status},
    taskbar::Taskbar,
    theme::{self, icon},
    widgets,
};
use serde::{Deserialize, Serialize};
use eframe::egui::{self, Align, Layout, RichText, Sense, UiBuilder, Vec2};
use std::{
    collections::HashMap,
    ffi::c_void,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};

/// Results from background threads.
enum Msg {
    LoggedIn(Token),
    LoginFailed(String),
    Error(String),
    Done,
    Playlists(Vec<Playlist>),
    /// (cache key of the list, tracks). Ignored if the user opened another list meanwhile.
    Tracks(String, Vec<Track>),
    /// (query, results). Ignored if a newer search was started meanwhile.
    Search(String, SearchResults),
    /// Web API couldn't see the Soloist device: play through Soloist directly.
    PlayFallback(Vec<String>, usize),
    /// Your Spotify user id (tells which playlists you can edit).
    Me(String),
    /// (track uri, is in Liked Songs): answer to a check.
    Liked(String, bool),
    /// Same, after the user changed it.
    LikeChanged(String, bool),
    /// The playlists' covers are on disk now.
    Covers,
    /// Song added to this playlist.
    Added(Playlist),
}

/// What the user picked in a song's right-click menu.
enum Action {
    Queue(String),
    Like(String, bool),
    AddTo(String, Playlist),
    CopyLink(String),
}

/// Everything a song row needs besides the song.
struct Rows<'a> {
    /// URI of the current song (highlighted).
    current: Option<&'a str>,
    playlists: &'a [Playlist],
    /// Your user id.
    me: &'a str,
    /// Showing Liked Songs: the menu offers "Remove".
    liked: bool,
    action: Option<Action>,
}

/// What the center panel shows.
#[derive(PartialEq)]
enum View {
    Search,
    /// A track list: liked songs, a playlist or an album (title in `App::title`).
    Tracks,
}

/// Track list sort order (saved in config).
#[derive(PartialEq, Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub enum Sort {
    /// Newest added first.
    #[default]
    Added,
    Default,
    Title,
    Artist,
    Album,
    Duration,
}
const SORTS: [(Sort, &str); 6] = [
    (Sort::Added, "Recently added"),
    (Sort::Default, "Playlist order"),
    (Sort::Title, "Title"),
    (Sort::Artist, "Artist"),
    (Sort::Album, "Album"),
    (Sort::Duration, "Duration"),
];

fn sorted(tracks: &[Track], sort: Sort, desc: bool) -> Vec<Track> {
    let mut v = tracks.to_vec();
    match sort {
        Sort::Default => {}
        // ISO dates sort as text; newest first. Tracks without a date go last.
        Sort::Added => v.sort_by(|a, b| b.added_at.cmp(&a.added_at)),
        Sort::Title => v.sort_by_cached_key(|t| t.name.to_lowercase()),
        Sort::Artist => v.sort_by_cached_key(|t| t.artists().to_lowercase()),
        Sort::Album => v.sort_by_cached_key(|t| t.album.as_ref().map(|a| a.name.to_lowercase())),
        Sort::Duration => v.sort_by_key(|t| t.duration_ms),
    }
    if desc {
        v.reverse();
    }
    v
}

/// Songs whose title, artist or album contains `filter`.
fn filtered(mut tracks: Vec<Track>, filter: &str) -> Vec<Track> {
    let f = filter.trim().to_lowercase();
    if !f.is_empty() {
        tracks.retain(|t| {
            t.name.to_lowercase().contains(&f)
                || t.artists().to_lowercase().contains(&f)
                || t.album.as_ref().is_some_and(|a| a.name.to_lowercase().contains(&f))
        });
    }
    tracks
}

/// "Your top songs" lists: (cache key, title, top-tracks time range or "recent", short name).
type TopList = (&'static str, &'static str, &'static str, &'static str);
const TOP_LISTS: [TopList; 4] = [
    ("top_short", "Your top songs", "short_term", "4 weeks"),
    ("top_medium", "Your top songs", "medium_term", "6 months"),
    ("top_long", "Your top songs", "long_term", "All time"),
    ("recent", "Recently played", "recent", "Recent"),
];

/// Sidebar playlist order (saved in config).
#[derive(PartialEq, Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub enum PlaylistSort {
    /// Spotify's order (your library order).
    #[default]
    Default,
    /// Your own order: drag playlists in the sidebar (saved as `Config::playlist_order`).
    Custom,
    NameAsc,
    NameDesc,
}

impl PlaylistSort {
    fn next(self) -> Self {
        match self {
            Self::Default => Self::Custom,
            Self::Custom => Self::NameAsc,
            Self::NameAsc => Self::NameDesc,
            Self::NameDesc => Self::Default,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Default => "Library order",
            Self::Custom => "My order (drag to arrange)",
            Self::NameAsc => "Name A–Z",
            Self::NameDesc => "Name Z–A",
        }
    }
    /// `order` = playlist ids in your own order. Playlists not in it (new ones) go
    /// first, in library order, like Spotify shows new playlists.
    fn apply(self, list: &[Playlist], order: &[String]) -> Vec<Playlist> {
        let mut v = list.to_vec();
        match self {
            Self::Default => {}
            Self::Custom => v.sort_by_key(|p| order.iter().position(|id| *id == p.id).map_or(0, |i| i + 1)),
            Self::NameAsc | Self::NameDesc => v.sort_by_cached_key(|p| p.name.to_lowercase()),
        }
        if self == Self::NameDesc {
            v.reverse();
        }
        v
    }
}

/// A cached track list. `snapshot` = playlist snapshot_id (or "album"): if Spotify
/// still reports the same one, the cache is current and nothing is downloaded.
#[derive(Serialize, Deserialize)]
struct CachedTracks {
    snapshot: Option<String>,
    tracks: Vec<Track>,
}

/// Max tracks sent in one play request (Spotify rejects huge bodies).
const PLAY_WINDOW: usize = 500;

/// Text box ids, for the keyboard shortcuts.
const SEARCH_BOX: &str = "search_box";
const FILTER_BOX: &str = "filter_box";

pub struct App {
    cfg: Config,
    client_id_input: String,
    soloist_path_input: String,
    soloist_key_input: String,
    logging_in: bool,
    /// Background requests still running (spinner while > 0).
    loading: usize,
    error: Option<String>,

    api: Option<Arc<Api>>,
    soloist: Option<Soloist>,
    media: Option<Media>,
    taskbar: Option<&'static Taskbar>,
    hwnd: Option<*mut c_void>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,

    view: View,
    query: String,
    /// The query last sent (`query` is what's in the box).
    searched: String,
    search: Option<SearchResults>,
    title: String,
    /// Cache key of the open track list (see cache.rs).
    open_key: String,
    /// Track list as loaded (default order).
    tracks: Vec<Track>,
    /// Text in the filter box above the list.
    filter: String,
    /// `tracks` in the chosen sort order, filtered (what is shown).
    shown: Vec<Track>,
    playlists: Vec<Playlist>,
    /// Your Spotify user id ("" until known).
    me: String,
    /// Current song's (uri, is liked). `None` for the answer while it isn't known.
    liked: (String, Option<bool>),
    /// Short success message and when it disappears.
    notice: Option<(String, Instant)>,
    /// The login lacks a permission: offer to log in again.
    needs_login: bool,
    /// Sleep timer: pause at this time.
    sleep_at: Option<Instant>,
    /// Accent color changed but not saved yet (still dragging in the picker).
    accent_dirty: bool,
    /// Playlist id -> cover on disk, as "file://" address.
    covers: HashMap<String, String>,
    /// Cover of the open list, if it isn't in `covers` (album, playlist from search).
    cover: Option<String>,
    /// `open_key` of the list that was played last.
    playing_key: String,
    /// Settings at the bottom of the sidebar are open.
    show_settings: bool,
    /// Audio engine setup window open.
    show_engine: bool,

    show_queue: bool,
    /// Slider values while the user drags them.
    seek: Option<f32>,
    volume: Option<f32>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cache::delete_old();
        let mut cfg = Config::load();
        theme::apply(&cc.egui_ctx, cfg.accent);
        egui_extras::install_image_loaders(&cc.egui_ctx);

        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let hwnd = cc.window_handle().ok().and_then(|h| match h.as_raw() {
            RawWindowHandle::Win32(w) => Some(w.hwnd.get() as *mut c_void),
            _ => None,
        });

        if cfg.soloist_path.is_empty() {
            cfg.soloist_path = find_soloist().map(|p| p.display().to_string()).unwrap_or_default();
        }
        cc.egui_ctx.set_zoom_factor(cfg.ui_scale);
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            client_id_input: cfg.client_id.clone(),
            soloist_path_input: cfg.soloist_path.clone(),
            soloist_key_input: String::new(),
            cfg,
            logging_in: false,
            loading: 0,
            error: None,
            api: None,
            soloist: None,
            media: None,
            taskbar: hwnd.and_then(Taskbar::new),
            hwnd,
            tx,
            rx,
            view: View::Search,
            query: String::new(),
            searched: String::new(),
            search: None,
            title: String::new(),
            open_key: String::new(),
            tracks: Vec::new(),
            filter: String::new(),
            shown: Vec::new(),
            playlists: cache::load("playlists").unwrap_or_default(),
            me: cache::load("me").unwrap_or_default(),
            liked: (String::new(), None),
            notice: None,
            needs_login: false,
            sleep_at: None,
            accent_dirty: false,
            covers: HashMap::new(),
            cover: None,
            playing_key: String::new(),
            show_settings: false,
            show_engine: false,
            show_queue: false,
            seek: None,
            volume: None,
        };
        app.find_covers();
        if let Some(token) = config::load_token().filter(|_| !app.cfg.client_id.is_empty()) {
            app.start(&cc.egui_ctx, token);
            if let Some((key, title)) = app.cfg.last_list.clone() {
                app.open_by_key(&cc.egui_ctx, key, title);
            }
        }
        app
    }

    /// After login: API client, playlists, and Soloist (if its path is known).
    fn start(&mut self, ctx: &egui::Context, token: Token) {
        self.api = Some(Arc::new(Api::new(&self.cfg.client_id, token)));
        // Cached playlists are already shown; refresh them in the background.
        self.spawn(ctx, |api| {
            let p = api.playlists()?;
            cache::save("playlists", &p);
            Ok(Msg::Playlists(p))
        });
        self.spawn(ctx, |api| {
            let me = api.me()?;
            cache::save("me", &me);
            Ok(Msg::Me(me))
        });
        if self.soloist.is_some() {
            return; // only logged in again: keep the music playing
        }
        if PathBuf::from(&self.cfg.soloist_path).is_file() {
            self.start_soloist(ctx);
        } else {
            self.show_engine = true; // first run, or soloist.exe was moved
        }
    }

    /// Log in with `cfg.client_id` in the browser (also to get new permissions).
    fn login(&mut self, ctx: &egui::Context) {
        self.logging_in = true;
        self.error = None;
        let (id, tx, ctx) = (self.cfg.client_id.clone(), self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(match auth::login(&id) {
                Ok(t) => Msg::LoggedIn(t),
                Err(e) => Msg::LoginFailed(e),
            });
            ctx.request_repaint();
        });
    }

    fn start_soloist(&mut self, ctx: &egui::Context) {
        self.media = None;
        self.soloist = None; // drop = kill old process
        let s = Soloist::start(PathBuf::from(&self.cfg.soloist_path), ctx.clone());
        self.media = Media::new(self.hwnd, s.sender(), ctx.clone());
        if let Some(t) = self.taskbar {
            t.set_player(Some(s.sender()));
        }
        self.soloist = Some(s);
    }

    fn logout(&mut self) {
        self.api = None;
        config::save_token(None);
        // Stop the music (no controls on the login screen) and forget this account's data.
        self.media = None;
        if let Some(t) = self.taskbar {
            t.set_player(None);
            t.sync(false, false);
        }
        self.soloist = None;
        cache::clear();
        self.playlists.clear();
        self.covers.clear();
        self.playing_key.clear();
        self.me.clear();
        self.liked = (String::new(), None);
        self.notice = None;
        self.needs_login = false;
        self.logging_in = false;
        self.sleep_at = None;
        self.cfg.playlist_order.clear();
        self.cfg.hidden_playlists.clear();
        self.cfg.save();
        self.set_last_list(None);
        self.set_tracks(Vec::new());
        self.open_key.clear();
        self.search = None;
        self.view = View::Search;
        self.error = None;
        // New channel: late replies for this account go nowhere.
        (self.tx, self.rx) = mpsc::channel();
        self.loading = 0;
    }

    /// Run `f` on a thread with the API client; result arrives in `logic`.
    fn spawn(&mut self, ctx: &egui::Context, f: impl FnOnce(&Api) -> Result<Msg, String> + Send + 'static) {
        let Some(api) = self.api.clone() else { return };
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        self.loading += 1;
        thread::spawn(move || {
            let _ = tx.send(f(&api).unwrap_or_else(Msg::Error));
            ctx.request_repaint();
        });
    }

    fn handle(&mut self, msg: Msg, ctx: &egui::Context) {
        self.loading = self.loading.saturating_sub(1);
        match msg {
            Msg::LoggedIn(token) => {
                config::save_token(Some(&token));
                self.cfg.save();
                self.logging_in = false;
                self.needs_login = false;
                self.error = None;
                self.start(ctx, token);
            }
            Msg::LoginFailed(e) => {
                self.logging_in = false;
                self.error = Some(e);
            }
            Msg::Error(e) if e == api::NEEDS_LOGIN => self.needs_login = true,
            Msg::Error(e) => self.error = Some(e),
            Msg::Done => {}
            Msg::Playlists(p) => {
                self.playlists = p;
                let urls: Vec<String> = self.playlists.iter().filter_map(|p| api::medium(&p.images)).map(String::from).collect();
                self.spawn(ctx, move |api| {
                    cache::update_covers(&urls, |url| api.image(url));
                    Ok(Msg::Covers)
                });
            }
            Msg::Covers => self.find_covers(),
            Msg::Tracks(key, tracks) => {
                if key == self.open_key {
                    self.set_tracks(tracks);
                }
            }
            Msg::Search(q, r) => {
                if q == self.searched {
                    self.search = Some(r);
                }
            }
            Msg::Me(id) => self.me = id,
            Msg::Liked(uri, on) => {
                if uri == self.liked.0 {
                    self.liked.1 = Some(on);
                }
            }
            Msg::LikeChanged(uri, on) => {
                self.notify(if on { "Saved to Liked Songs" } else { "Removed from Liked Songs" });
                if uri == self.liked.0 {
                    self.liked.1 = Some(on);
                }
                if self.view == View::Tracks && self.open_key == "liked" {
                    self.open_liked(ctx);
                }
            }
            Msg::Added(pl) => {
                self.notify(format!("Added to {}", pl.name));
                if self.view == View::Tracks && self.open_key == format!("playlist_{}", pl.id) {
                    self.open_playlist(ctx, pl);
                }
            }
            Msg::PlayFallback(uris, offset) => {
                if let Some(s) = &self.soloist {
                    s.send(Cmd::Play(Some(uris[offset].clone())));
                    for uri in uris.iter().skip(offset + 1).take(30) {
                        s.send(Cmd::AddToQueue(uri.clone()));
                    }
                }
            }
        }
    }

    /// Look up which playlist covers are on disk (see `cache::update_covers`).
    fn find_covers(&mut self) {
        self.covers = self
            .playlists
            .iter()
            .filter_map(|p| Some((p.id.clone(), cache::cover_path(api::medium(&p.images)?))))
            .filter(|(_, path)| path.is_file())
            .map(|(id, path)| (id, format!("file:///{}", path.display())))
            .collect();
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now() + Duration::from_secs(4)));
    }

    fn set_last_list(&mut self, list: Option<(String, String)>) {
        if self.cfg.last_list != list {
            self.cfg.last_list = list;
            self.cfg.save();
        }
    }

    /// Run what was picked in a song menu.
    fn act(&mut self, ctx: &egui::Context, action: Option<Action>) {
        match action {
            None => {}
            Some(Action::Queue(uri)) => match &self.soloist {
                Some(s) => {
                    s.send(Cmd::AddToQueue(uri));
                    self.notify("Added to queue");
                }
                None => self.error = Some("Set up the audio engine first (bottom left).".into()),
            },
            Some(Action::Like(uri, on)) => {
                self.spawn(ctx, move |api| api.set_liked(&uri, on).map(|()| Msg::LikeChanged(uri, on)));
            }
            Some(Action::AddTo(uri, pl)) => {
                self.spawn(ctx, move |api| api.add_to_playlist(&pl.id, &uri).map(|()| Msg::Added(pl)));
            }
            Some(Action::CopyLink(uri)) => {
                ctx.copy_text(song_link(&uri));
                self.notify("Link copied");
            }
        }
    }

    /// Play `tracks` from `index` on the Soloist device.
    fn play(&mut self, ctx: &egui::Context, tracks: &[Track], index: usize) {
        let Some(s) = &self.soloist else {
            self.error = Some("Set up the audio engine first (bottom left).".into());
            return;
        };
        s.send(Cmd::KeepModes);
        s.send(Cmd::Activate);
        let start = index.saturating_sub(PLAY_WINDOW / 5);
        let uris: Vec<String> = tracks.iter().skip(start).take(PLAY_WINDOW).map(Track::uri).collect();
        let offset = index - start;
        self.spawn(ctx, move |api| match api.play_on_device(soloist::DEVICE_NAME, &uris, offset) {
            Ok(()) => Ok(Msg::Done),
            Err(e) if e == api::DEVICE_MISSING => Ok(Msg::PlayFallback(uris, offset)),
            Err(e) => Err(e),
        });
    }

    fn set_tracks(&mut self, tracks: Vec<Track>) {
        self.tracks = tracks;
        self.update_shown();
    }

    /// Apply sort and filter. Call after changing `tracks`, the sort or the filter.
    fn update_shown(&mut self) {
        self.shown = filtered(sorted(&self.tracks, self.cfg.track_sort, self.cfg.track_sort_desc), &self.filter);
    }

    /// Show the list `key`: remembered for the next start, filter emptied if it's another list.
    fn show_list(&mut self, key: &str, title: &str) {
        if self.open_key != key {
            self.filter.clear();
        }
        self.cover = None;
        self.open_key = key.into();
        self.title = title.into();
        self.view = View::Tracks;
        self.set_last_list(Some((key.into(), title.into())));
    }

    fn open_top_list(&mut self, ctx: &egui::Context, (key, title, range, _): TopList) {
        self.open_tracks(ctx, key.into(), title.into(), |_| Ok(None), move |api| match range {
            "recent" => api.recently_played(),
            r => api.top_tracks(r),
        });
    }

    /// Reopen a list from its saved key (at start).
    fn open_by_key(&mut self, ctx: &egui::Context, key: String, title: String) {
        if key == "liked" {
            self.open_liked(ctx);
        } else if let Some(list) = TOP_LISTS.into_iter().find(|l| l.0 == key) {
            self.open_top_list(ctx, list);
        } else if let Some(id) = key.strip_prefix("playlist_") {
            let known = self.playlists.iter().find(|p| p.id == id).cloned();
            self.open_playlist(ctx, known.unwrap_or(Playlist { id: id.into(), name: title, images: vec![], snapshot_id: None, owner: None, collaborative: None }));
        } else if let Some(id) = key.strip_prefix("album_") {
            self.open_album(ctx, Album { id: id.into(), name: title, images: vec![], artists: vec![] });
        }
    }

    /// Open a track list: show the cached copy at once. Then, in the background, ask for
    /// its current version id (`snapshot`) and download it unless the cache has that one.
    fn open_tracks(
        &mut self,
        ctx: &egui::Context,
        key: String,
        title: String,
        snapshot: impl FnOnce(&Api) -> Result<Option<String>, String> + Send + 'static,
        fetch: impl FnOnce(&Api) -> Result<Vec<Track>, String> + Send + 'static,
    ) {
        self.show_list(&key, &title);
        let cached: Option<CachedTracks> = cache::load(&key);
        let have = cached.as_ref().and_then(|c| c.snapshot.clone());
        self.set_tracks(cached.map(|c| c.tracks).unwrap_or_default());
        self.spawn(ctx, move |api| {
            let snapshot = snapshot(api)?;
            if snapshot.is_some() && snapshot == have {
                return Ok(Msg::Done);
            }
            let tracks = fetch(api)?;
            cache::save(&key, &CachedTracks { snapshot, tracks: tracks.clone() });
            Ok(Msg::Tracks(key, tracks))
        });
    }

    fn open_liked(&mut self, ctx: &egui::Context) {
        self.open_tracks(ctx, "liked".into(), "Liked Songs".into(), |_| Ok(None), |api| api.saved_tracks());
    }

    fn open_album(&mut self, ctx: &egui::Context, album: Album) {
        let key = format!("album_{}", album.id);
        let cover = api::medium(&album.images).map(String::from);
        // Albums don't change: cache once, never re-download.
        self.open_tracks(ctx, key, album.name.clone(), |_| Ok(Some("album".into())), move |api| api.album_tracks(&album));
        self.cover = cover;
    }

    fn open_playlist(&mut self, ctx: &egui::Context, pl: Playlist) {
        let key = format!("playlist_{}", pl.id);
        let (id, id2) = (pl.id.clone(), pl.id);
        let cover = api::medium(&pl.images).map(String::from);
        // Ask Spotify each time: `pl.snapshot_id` is only as new as the last start.
        self.open_tracks(ctx, key, pl.name, move |api| api.playlist_snapshot(&id), move |api| api.playlist_tracks(&id2));
        self.cover = cover;
    }

    /// Keyboard shortcuts (listed in README.md). Off while a text box or button has focus.
    fn shortcuts(&mut self, ctx: &egui::Context, status: &Status) {
        use egui::{Key, Modifiers};
        let ctrl = |key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        if ctrl(Key::K) {
            self.view = View::Search;
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique(SEARCH_BOX)));
        }
        if ctrl(Key::F) {
            let id = if self.view == View::Search { SEARCH_BOX } else { FILTER_BOX };
            ctx.memory_mut(|m| m.request_focus(egui::Id::unique(id)));
        }
        if ctx.memory(|m| m.focused()).is_some() {
            return;
        }
        let Some(s) = &self.soloist else { return };
        if ctrl(Key::ArrowRight) {
            s.send(Cmd::Next);
        }
        if ctrl(Key::ArrowLeft) {
            s.send(Cmd::Prev);
        }
        let key = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        // Not `consume_key`: holding Space must not toggle again and again.
        let space = ctx.input(|i| {
            i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Space, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none()))
        });
        if space {
            s.send(if status.active() { Cmd::Pause } else { Cmd::Play(None) });
        }
        if status.track.is_some() {
            if key(Key::ArrowRight) {
                s.send(Cmd::SeekMs(status.position_ms() + 5000));
            }
            if key(Key::ArrowLeft) {
                s.send(Cmd::SeekMs(status.position_ms().saturating_sub(5000)));
            }
        }
        if key(Key::ArrowUp) {
            s.send(Cmd::Volume((status.volume + 5).min(100)));
        }
        if key(Key::ArrowDown) {
            s.send(Cmd::Volume(status.volume.saturating_sub(5)));
        }
    }

    // ---------- screens ----------

    fn login_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(60.0);
                ui.heading(RichText::new("Tonegem").size(32.0).color(theme::accent(ui)));
                ui.add_space(16.0);
                ui.label("Spotify Premium required. Paste your Spotify Developer Client ID:");
                ui.hyperlink_to("Open Spotify Developer Dashboard", "https://developer.spotify.com/dashboard");
                ui.label(
                    RichText::new("Redirect URI: http://127.0.0.1:8888/login · enable Web API").color(theme::TEXT_DIM),
                );
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.client_id_input).hint_text("Client ID").desired_width(320.0));
                ui.add_space(8.0);
                ui.label(RichText::new("Unofficial app, not made or endorsed by Spotify. By logging in you accept the terms below.").small().color(theme::TEXT_DIM));
                ui.allocate_ui(Vec2::new(90.0, 18.0), legal_links);
                ui.add_space(4.0);
                let id = self.client_id_input.trim().to_string();
                if ui.add_enabled(!self.logging_in && !id.is_empty(), egui::Button::new("Log in with Spotify").fill(theme::RAISED)).clicked() {
                    self.cfg.client_id = id;
                    self.login(ctx);
                }
                if self.logging_in {
                    ui.spinner();
                    ui.label("Finish login in your browser…");
                }
                if let Some(e) = &self.error {
                    ui.colored_label(egui::Color32::LIGHT_RED, e);
                }
            });
        });
    }

    /// One status line in the sidebar; "Set up" opens the engine window.
    fn engine_status(&mut self, ui: &mut egui::Ui, status: &Status) {
        let pair_hint = format!(
            "Open Spotify on this PC (or your phone, same Wi‑Fi), pick the device \"{}\" and \
             play anything once. This pairs it for good.",
            soloist::DEVICE_NAME
        );
        ui.horizontal(|ui| {
            let (color, text) = if status.connected && status.logged_in {
                (theme::accent(ui), "Engine ready".to_string())
            } else if self.soloist.is_some() && status.connected {
                (egui::Color32::YELLOW, format!("Pair: pick \"{}\" in Spotify", soloist::DEVICE_NAME))
            } else if self.soloist.is_some() && status.error.is_none() {
                (theme::TEXT_DIM, "Engine starting…".to_string())
            } else {
                (egui::Color32::LIGHT_RED, "Engine off".to_string())
            };
            let r = ui.label(RichText::new(format!("● {text}")).small().color(color));
            if color == egui::Color32::YELLOW {
                r.on_hover_text(&pair_hint);
            }
            if !status.logged_in && ui.add(egui::Button::new("Set up").small().fill(theme::RAISED)).clicked() {
                self.show_engine = true;
            }
        });
    }

    /// Soloist setup form, shown in its own small window.
    fn engine_window(&mut self, ctx: &egui::Context, status: &Status) {
        let mut open = self.show_engine;
        egui::Window::new("Audio engine: Spotify Soloist")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| self.engine_form(ui, ctx, status));
        self.show_engine = open && self.show_engine;
    }

    fn engine_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, status: &Status) {
        if let Some(e) = &status.error {
            ui.colored_label(egui::Color32::LIGHT_RED, e);
        }
        ui.horizontal(|ui| {
            ui.label("1.");
            ui.hyperlink_to("Download Soloist (Windows x86_64)", "https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates");
            ui.label("and unzip it.");
        });
        ui.horizontal(|ui| {
            ui.label("2. Path to soloist.exe:");
            ui.add(egui::TextEdit::singleline(&mut self.soloist_path_input).desired_width(360.0));
        });
        ui.horizontal(|ui| {
            ui.label("3.");
            ui.hyperlink_to("Create a Soloist key", "https://developer.spotify.com/dashboard/soloist");
            ui.label("and paste it (only needed once):");
            ui.add(egui::TextEdit::singleline(&mut self.soloist_key_input).password(true).desired_width(220.0));
        });
        if ui.add(egui::Button::new("Save & start Soloist").fill(theme::RAISED)).clicked() {
            let path = self.soloist_path_input.trim().trim_matches('"').to_string();
            if !PathBuf::from(&path).is_file() {
                self.error = Some(format!("soloist.exe not found at: {path}"));
                return;
            }
            if !self.soloist_key_input.trim().is_empty() {
                if let Err(e) = soloist::setup_api_key(path.as_ref(), &self.soloist_key_input) {
                    self.error = Some(e);
                    return;
                }
                self.soloist_key_input.clear();
            }
            self.cfg.soloist_path = path;
            self.cfg.save();
            self.error = None;
            self.show_engine = false;
            self.start_soloist(ctx);
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, status: &Status) {
        egui::Panel::bottom("settings_button")
            .exact_size(34.0)
            .show_separator_line(false)
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.settings_button(ui, status));
        if self.accent_dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.accent_dirty = false;
            self.cfg.save();
        }

        ui.spacing_mut().item_spacing.y = 2.0;
        let list = |key: &str| self.view == View::Tracks && self.open_key == key;
        let (liked, made) = (list("liked"), TOP_LISTS.iter().any(|l| list(l.0)));
        if widgets::nav_item(ui, icon::MAGNIFYING_GLASS, "Search", self.view == View::Search).on_hover_text("Ctrl+K").clicked() {
            self.view = View::Search;
            self.set_last_list(None);
        }
        if widgets::nav_item(ui, icon::HEART, "Liked Songs", liked).clicked() {
            self.open_liked(ctx);
        }
        // Spotify doesn't let apps read its own "Made For You" mixes (403), so these are
        // built from your listening history instead.
        if widgets::nav_item(ui, icon::CHART_BAR, "Your top songs", made).clicked() && !made {
            self.open_top_list(ctx, TOP_LISTS[0]);
        }
        if self.show_settings {
            // In place of the playlists: small windows don't fit both.
            ui.add_space(10.0);
            egui::ScrollArea::vertical().id_salt("settings").show(ui, |ui| self.settings(ui, ctx));
            return;
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("Playlists").color(theme::TEXT_DIM));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ps = self.cfg.playlist_sort;
                let icon = RichText::new(icon::ARROWS_DOWN_UP).color(theme::TEXT_DIM);
                if ui.button(icon).on_hover_text(format!("Sort playlists: {}", ps.label())).clicked() {
                    self.cfg.playlist_sort = ps.next();
                    self.cfg.save();
                }
            });
        });
        ui.add_space(4.0);
        self.playlist_grid(ui, ctx);
    }

    /// The playlists as cover blocks.
    fn playlist_grid(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        const GAP: f32 = 8.0;
        let mut playlists = self.cfg.playlist_sort.apply(&self.playlists, &self.cfg.playlist_order);
        playlists.retain(|p| !self.cfg.hidden_playlists.contains(&p.id));
        let (mut open, mut hide) = (None, None);
        // Drag a playlist onto another to move it there. A drop switches to "My order".
        let mut moved: Option<(usize, usize)> = None;
        egui::ScrollArea::vertical().auto_shrink(false).min_scrolled_height(40.0).show(ui, |ui| {
            // 2 points on each side for the frame of the open one, more on the right for the scroll bar.
            let (columns, size) = widgets::grid(ui.available_width() - 10.0, GAP);
            let height = playlists.len().div_ceil(columns) as f32 * (size + GAP);
            let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height + 2.0), Sense::hover());
            for (i, pl) in playlists.iter().enumerate() {
                let rect = widgets::cell(area.min + Vec2::splat(2.0), i, columns, size, GAP);
                let active = self.view == View::Tracks && self.open_key.strip_prefix("playlist_") == Some(&pl.id);
                let cover = self.covers.get(&pl.id).map(String::as_str);
                let r = widgets::cover_tile(ui, rect, ui.scope_id().with(&pl.id), cover, &pl.name, active);
                if r.clicked() {
                    open = Some(pl.clone());
                }
                r.dnd_set_drag_payload(i);
                if let Some(from) = r.dnd_hover_payload::<usize>().filter(|from| **from != i) {
                    // Line where it will land: before when moving up, after when moving down.
                    let x = if *from > i { rect.left() - GAP / 2.0 } else { rect.right() + GAP / 2.0 };
                    ui.painter().vline(x, rect.y_range(), egui::Stroke::new(3.0, theme::accent(ui)));
                }
                if let Some(from) = r.dnd_release_payload::<usize>() {
                    // The list may have been refreshed (and shortened) during the drag.
                    moved = (*from < playlists.len() && *from != i).then_some((*from, i));
                }
                r.context_menu(|ui| {
                    ui.label(RichText::new(&pl.name).family(theme::bold()));
                    if ui.button(format!("{}  Hide playlist", icon::EYE_SLASH)).clicked() {
                        hide = Some(pl.id.clone());
                    }
                });
            }
        });
        if let Some(pl) = open {
            self.open_playlist(ctx, pl);
        }
        if let Some(id) = hide {
            self.cfg.hidden_playlists.push(id);
            self.cfg.save();
            self.notify("Playlist hidden. Show it again from the settings button.");
        }
        if let Some((from, to)) = moved {
            let mut ids: Vec<String> = playlists.iter().map(|p| p.id.clone()).collect();
            let id = ids.remove(from);
            ids.insert(to, id);
            ids.extend(self.cfg.hidden_playlists.iter().cloned()); // last, once shown again
            self.cfg.playlist_order = ids;
            self.cfg.playlist_sort = PlaylistSort::Custom;
            self.cfg.save();
        }
    }

    /// The settings box.
    fn settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Frame::new().fill(theme::RAISED).corner_radius(8.0).inner_margin(10.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let row = |ui: &mut egui::Ui, label: &str, add: &mut dyn FnMut(&mut egui::Ui)| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| add(ui));
                });
            };
            // UI size. Ctrl +/- also works; the value is saved either way (see `ui`).
            row(ui, "Size", &mut |ui| {
                let z = ctx.zoom_factor();
                if ui.button(icon::PLUS).clicked() {
                    ctx.set_zoom_factor((z + 0.1).min(2.5));
                }
                ui.label(format!("{:.0}%", z * 100.0));
                if ui.button(icon::MINUS).clicked() {
                    ctx.set_zoom_factor((z - 0.1).max(0.6));
                }
            });
            row(ui, "Color", &mut |ui| {
                let r = ui.color_edit_button_srgb(&mut self.cfg.accent).on_hover_text("Right-click: back to blue");
                let reset = r.secondary_clicked();
                if reset {
                    self.cfg.accent = theme::DEFAULT_ACCENT;
                }
                if r.changed() || reset {
                    theme::set_accent(ctx, self.cfg.accent);
                    self.accent_dirty = true;
                }
            });
            ui.spacing_mut().button_padding.x = 0.0; // in line with the labels above
            self.hidden_playlists(ui);
            if ui.button("Audio engine setup").clicked() {
                self.show_engine = true;
            }
            if ui.button("Log out").clicked() {
                self.logout();
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Music, covers and song data from Spotify. Not made or endorsed by Spotify.").small().color(theme::TEXT_DIM));
            legal_links(ui);
        });
    }

    /// Bottom of the sidebar: opens the settings, and shows the engine's state until it's ready.
    fn settings_button(&mut self, ui: &mut egui::Ui, status: &Status) {
        ui.horizontal(|ui| {
            if widgets::icon_button(ui, icon::SLIDERS_HORIZONTAL, self.show_settings, "Settings").clicked() {
                self.show_settings = !self.show_settings;
            }
            if self.show_settings || !(status.connected && status.logged_in) {
                self.engine_status(ui, status);
            }
        });
    }

    /// Hidden playlists, click to show again. Nothing when none is hidden.
    fn hidden_playlists(&mut self, ui: &mut egui::Ui) {
        let hidden: Vec<&Playlist> = self.playlists.iter().filter(|p| self.cfg.hidden_playlists.contains(&p.id)).collect();
        if hidden.is_empty() {
            return;
        }
        let mut show = None;
        ui.label(RichText::new("Hidden playlists (click to show)").small().color(theme::TEXT_DIM));
        for pl in hidden {
            if ui.add(egui::Button::new(format!("{}  {}", icon::EYE, pl.name)).truncate()).clicked() {
                show = Some(pl.id.clone());
            }
        }
        if let Some(id) = show {
            self.cfg.hidden_playlists.retain(|h| *h != id);
            self.cfg.save();
        }
    }

    fn main_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, status: &Status) {
        self.engine_window(ctx, status);
        if let Some(e) = self.error.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(egui::Color32::LIGHT_RED, e);
                if ui.small_button(icon::X).clicked() {
                    self.error = None;
                }
            });
        }
        if self.needs_login {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(egui::Color32::YELLOW, "Spotify needs your OK once before Tonegem can save songs and edit playlists.");
                if self.logging_in {
                    ui.spinner();
                    ui.label("Finish login in your browser…");
                } else {
                    if ui.add(egui::Button::new("Log in again").fill(theme::RAISED)).clicked() {
                        self.login(ctx);
                    }
                    if ui.small_button(icon::X).clicked() {
                        self.needs_login = false;
                    }
                }
            });
        }
        if let Some((text, until)) = &self.notice {
            let left = until.saturating_duration_since(Instant::now());
            // Floating, so the list doesn't jump.
            egui::Area::new(egui::Id::unique("notice"))
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -theme::BAR_ART - 36.0])
                .interactable(false)
                .show(ctx, |ui| egui::Frame::popup(ui.style()).show(ui, |ui| ui.colored_label(theme::accent(ui), text)));
            ctx.request_repaint_after(left);
            if left.is_zero() {
                self.notice = None;
            }
        }
        let current = status.track.as_ref().map(|t| t.uri.as_str());
        match self.view {
            View::Search => self.search_view(ui, ctx, current),
            View::Tracks => {
                self.list_header(ui, ctx, status);
                ui.add_space(10.0);
                let shown = std::mem::take(&mut self.shown);
                let mut rows = Rows {
                    current,
                    playlists: &self.playlists,
                    me: &self.me,
                    liked: self.open_key == "liked",
                    action: None,
                };
                let clicked = track_list(ui, "tracks", &shown, &mut rows);
                let action = rows.action;
                if let Some(i) = clicked {
                    self.playing_key = self.open_key.clone();
                    if self.filter.trim().is_empty() {
                        self.play(ctx, &shown, i);
                    } else {
                        // Found with the filter: go on with the whole list after this song.
                        let all = sorted(&self.tracks, self.cfg.track_sort, self.cfg.track_sort_desc);
                        let at = all.iter().position(|t| t.id == shown[i].id).unwrap_or(0);
                        self.play(ctx, &all, at);
                    }
                }
                self.shown = shown;
                self.act(ctx, action);
            }
        }
    }

    /// Cover, title, song count, play button, filter and sort of the open list.
    fn list_header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, status: &Status) {
        let size = (ui.available_height() * 0.3).clamp(84.0, 168.0);
        let cover = match self.open_key.strip_prefix("playlist_").and_then(|id| self.covers.get(id)) {
            Some(uri) => Some(uri.clone()),
            // An album reopened at start: take the cover from its songs.
            None if self.open_key.starts_with("album_") => self
                .cover
                .clone()
                .or_else(|| api::medium(&self.tracks.first()?.album.as_ref()?.images).map(String::from)),
            None => self.cover.clone(),
        };
        let mut play = false;
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            let made = TOP_LISTS.iter().any(|l| l.0 == self.open_key);
            let icon = match self.open_key.as_str() {
                "liked" => Some(icon::HEART),
                _ => made.then_some(icon::CHART_BAR),
            };
            match icon {
                Some(icon) => {
                    ui.painter().rect_filled(rect, 8.0, theme::RAISED);
                    let font = egui::FontId::proportional(size * 0.5);
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, font, theme::accent(ui));
                }
                None => widgets::cover(ui, rect, cover.as_deref(), &self.title, 8.0),
            }
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let title = (size * 0.27).clamp(22.0, 46.0);
                // Everything sits at the bottom edge of the cover.
                ui.add_space((size - title * 1.35 - 20.0 - 40.0 - 12.0).max(0.0));
                ui.add(egui::Label::new(RichText::new(&self.title).size(title).family(theme::bold())).truncate());
                // Wrapped: a row wider than the window would push the song lengths out of view.
                ui.horizontal_wrapped(|ui| {
                    if !made {
                        ui.label(RichText::new(self.count_text()).color(theme::TEXT_DIM));
                    }
                    if let Some(url) = list_link(&self.open_key) {
                        ui.hyperlink_to("Open in Spotify", url);
                    }
                    if made {
                        for list in TOP_LISTS {
                            if ui.selectable_label(self.open_key == list.0, list.3).clicked() {
                                self.open_top_list(ctx, list);
                            }
                        }
                    }
                    if self.loading > 0 {
                        ui.add(egui::Spinner::new().size(14.0));
                    }
                });
                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 40.0), Layout::left_to_right(Align::Center), |ui| {
                    let here = self.playing_key == self.open_key;
                    let fill = theme::accent(ui);
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::hover());
                    play = widgets::play_button(ui, rect, "play_list", fill, here && status.active()).clicked();
                    ui.add_space(4.0);
                    self.filter_and_sort(ui);
                });
            });
        });
        if play {
            match &self.soloist {
                // This list is already on: pause or go on.
                Some(s) if self.playing_key == self.open_key && status.track.is_some() => {
                    s.send(if status.active() { Cmd::Pause } else { Cmd::Play(None) });
                }
                _ if !self.shown.is_empty() => {
                    self.playing_key = self.open_key.clone();
                    let shown = self.shown.clone();
                    self.play(ctx, &shown, 0);
                }
                _ => {}
            }
        }
    }

    /// "244 songs, 15 hr 6 min", or how many match the filter.
    fn count_text(&self) -> String {
        let n = self.tracks.len();
        if !self.filter.trim().is_empty() {
            return format!("{} of {n} songs", self.shown.len());
        }
        let minutes = self.tracks.iter().map(|t| t.duration_ms).sum::<u64>() / 60_000;
        let songs = if n == 1 { "1 song".into() } else { format!("{n} songs") };
        match (n, minutes / 60) {
            (0, _) => songs,
            (_, 0) => format!("{songs}, {minutes} min"),
            (_, hours) => format!("{songs}, {hours} hr {} min", minutes % 60),
        }
    }

    fn filter_and_sort(&mut self, ui: &mut egui::Ui) {
        // Leave room for the two buttons, or the whole list gets too wide.
        let width = (ui.available_width() - 90.0).clamp(40.0, 220.0);
        let r = ui.add(
            egui::TextEdit::singleline(&mut self.filter)
                .id(egui::Id::unique(FILTER_BOX))
                .hint_text("Filter (Ctrl+F)")
                .margin(egui::Margin::symmetric(10, 6))
                .desired_width(width),
        );
        let clear = !self.filter.is_empty() && widgets::icon_button(ui, icon::X, false, "Clear filter").clicked();
        if clear {
            self.filter.clear();
        }
        if r.changed() || clear {
            self.update_shown();
        }

        let before = (self.cfg.track_sort, self.cfg.track_sort_desc);
        let name = |sort| SORTS.iter().find(|s| s.0 == sort).unwrap().1;
        let arrow = if before.1 { icon::SORT_DESCENDING } else { icon::SORT_ASCENDING };
        let tip = format!("Sort: {}", name(before.0));
        ui.menu_button(RichText::new(arrow).size(18.0), |ui| {
            for (sort, _) in SORTS {
                ui.selectable_value(&mut self.cfg.track_sort, sort, name(sort));
            }
            ui.separator();
            ui.checkbox(&mut self.cfg.track_sort_desc, "Reverse order");
        })
        .response
        .on_hover_text(tip);
        if before != (self.cfg.track_sort, self.cfg.track_sort_desc) {
            self.update_shown();
            self.cfg.save();
            ui.ctx().request_repaint(); // redraw with the new order
        }
    }

    fn search_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, current: Option<&str>) {
        ui.horizontal(|ui| {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(egui::Id::unique(SEARCH_BOX))
                    .hint_text("Search songs, albums and playlists, then press Enter")
                    .margin(egui::Margin::symmetric(12, 8))
                    .desired_width(420.0),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.query.trim().is_empty() {
                let q = self.query.trim().to_string();
                self.searched = q.clone();
                self.spawn(ctx, move |api| api.search(&q).map(|r| Msg::Search(q, r)));
            }
            if self.loading > 0 {
                ui.spinner();
            }
        });
        ui.add_space(6.0);
        let Some(r) = self.search.take() else { return };
        let (mut play, mut album, mut playlist) = (None, None, None);
        let mut rows = Rows { current, playlists: &self.playlists, me: &self.me, liked: false, action: None };
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            section(ui, "Songs", r.tracks.is_empty());
            for (i, t) in r.tracks.iter().enumerate() {
                if track_row(ui, t, &mut rows).clicked() {
                    play = Some(i);
                    self.playing_key.clear();
                }
            }
            section(ui, "Albums", r.albums.is_empty());
            for a in &r.albums {
                if item_row(ui, a.images.last().map(|i| i.url.as_str()), &a.name, &a.artists(), None, false).clicked() {
                    album = Some(a.clone());
                }
            }
            section(ui, "Playlists", r.playlists.is_empty());
            for p in &r.playlists {
                if item_row(ui, p.images.last().map(|i| i.url.as_str()), &p.name, "Playlist", None, false).clicked() {
                    playlist = Some(p.clone());
                }
            }
        });
        let action = rows.action;
        if let Some(i) = play {
            self.play(ctx, &r.tracks, i);
        }
        self.search = Some(r);
        self.act(ctx, action);
        if let Some(a) = album {
            self.open_album(ctx, a);
        }
        if let Some(p) = playlist {
            self.open_playlist(ctx, p);
        }
    }

    fn queue_ui(&mut self, ui: &mut egui::Ui, status: &Status) {
        ui.label(RichText::new("Up next").size(20.0).family(theme::bold()));
        ui.add_space(6.0);
        let up: &[NowPlaying] = &status.upcoming;
        virtual_rows(ui, "queue", up.len(), |ui, i| {
            let t = &up[i];
            item_row(ui, t.cover.as_deref(), &t.name, &t.artists, None, false);
        });
    }

    fn player_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, status: &Status) {
        let Some(s) = &self.soloist else { return };
        let track = status.track.as_ref();
        let mut rows = Rows {
            current: None,
            playlists: &self.playlists,
            me: &self.me,
            liked: self.liked.1 == Some(true),
            action: None,
        };
        // Three parts, so the controls stay in the middle of the window.
        let full = ui.max_rect();
        let middle_width = (full.width() * 0.42).max(230.0);
        let side = (full.width() - middle_width) / 2.0 - 10.0;
        let part = |x: f32, width: f32| egui::Rect::from_min_size(egui::pos2(x, full.top()), Vec2::new(width, full.height()));

        // Left: now playing.
        let left = UiBuilder::new().max_rect(part(full.left(), side)).layout(Layout::left_to_right(Align::Center));
        ui.scope_builder(left, |ui| {
            art(ui, track.and_then(|t| t.cover.as_deref()), theme::BAR_ART);
            let width = (ui.available_width() - 40.0).max(20.0);
            let r = ui.allocate_ui_with_layout(Vec2::new(width, 36.0), Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                if let Some(t) = track {
                    ui.add(egui::Label::new(RichText::new(&t.name).family(theme::bold())).truncate());
                    ui.add(egui::Label::new(RichText::new(&t.artists).size(12.0).color(theme::TEXT_DIM)).truncate());
                }
            });
            if let (Some(t), Some(on)) = (track, self.liked.1) {
                let r = if on {
                    widgets::filled_icon_button(ui, icon::HEART, true, "Remove from Liked Songs")
                } else {
                    widgets::icon_button(ui, icon::HEART, false, "Save to Liked Songs")
                };
                if r.clicked() {
                    rows.action = Some(Action::Like(t.uri.clone(), !on));
                }
            }
            if let Some(t) = track.filter(|t| is_song(&t.uri)) {
                ui.interact(r.response.rect, ui.scope_id().with("now_playing"), Sense::click())
                    .context_menu(|ui| song_menu(ui, &t.uri, &mut rows));
            }
        });

        // Middle: buttons above, time below.
        let middle = UiBuilder::new().max_rect(part(full.center().x - middle_width / 2.0, middle_width)).layout(Layout::top_down(Align::Center));
        ui.scope_builder(middle, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(1.0);
            // Each button gets its own place around the middle: play is exactly in the center,
            // whatever the size of the others.
            let (row, _) = ui.allocate_exact_size(Vec2::new(middle_width, 34.0), Sense::hover());
            let place = |x: f32| egui::Rect::from_center_size(row.center() + Vec2::new(x, 0.0), Vec2::splat(34.0));
            if widgets::play_button(ui, place(0.0), "play_pause", theme::TEXT, status.active()).clicked() {
                s.send(if status.active() { Cmd::Pause } else { Cmd::Play(None) });
            }
            let button = |ui: &mut egui::Ui, x: f32, add: &dyn Fn(&mut egui::Ui) -> egui::Response| {
                let layout = Layout::centered_and_justified(egui::Direction::LeftToRight);
                ui.scope_builder(UiBuilder::new().max_rect(place(x)).layout(layout), |ui| add(ui)).inner.clicked()
            };
            if button(ui, -84.0, &|ui| widgets::icon_button(ui, icon::SHUFFLE, status.shuffle, "Shuffle")) {
                s.send(Cmd::Shuffle(!status.shuffle));
            }
            if button(ui, -44.0, &|ui| widgets::filled_icon_button(ui, icon::SKIP_BACK, false, "Previous (Ctrl+Left)")) {
                s.send(Cmd::Prev);
            }
            if button(ui, 44.0, &|ui| widgets::filled_icon_button(ui, icon::SKIP_FORWARD, false, "Next (Ctrl+Right)")) {
                s.send(Cmd::Next);
            }
            let (icon, on, tip, next) = match status.repeat.as_str() {
                "context" => (icon::REPEAT, true, "Repeat: all", "track"),
                "track" => (icon::REPEAT_ONCE, true, "Repeat: one", "off"),
                _ => (icon::REPEAT, false, "Repeat: off", "context"),
            };
            if button(ui, 84.0, &|ui| widgets::icon_button(ui, icon, on, tip)) {
                s.send(Cmd::Repeat(next));
            }
            ui.horizontal(|ui| {
                let dur = track.map_or(1.0, |t| t.duration_ms as f32 / 1000.0).max(1.0);
                let mut pos = self.seek.unwrap_or(status.position_ms() as f32 / 1000.0).min(dur);
                // Fixed width: the slider must not move when the text gets wider.
                let time = |ui: &mut egui::Ui, t| {
                    ui.add_sized([36.0, 16.0], egui::Label::new(RichText::new(fmt_time(t)).size(12.0).color(theme::TEXT_DIM)))
                };
                time(ui, pos);
                let width = (ui.available_width() - 44.0).max(50.0);
                let r = widgets::slider(ui, &mut pos, 0.0..=dur, width);
                if r.changed() {
                    self.seek = Some(pos);
                }
                if !r.dragged() {
                    if let Some(p) = self.seek.take() {
                        s.send(Cmd::SeekMs((p * 1000.0) as u64));
                    }
                }
                // Only when it takes a while: a short one after each seek would flicker.
                let buffering = status.state == "buffering";
                if ctx.animate_bool_with_time(egui::Id::unique("buffering"), buffering, 1.5) == 1.0 {
                    ui.add_sized([36.0, 14.0], egui::Spinner::new().size(14.0));
                } else {
                    time(ui, dur);
                }
            });
        });

        // Right (laid out right-to-left): volume, queue, sleep timer.
        let right = UiBuilder::new().max_rect(part(full.right() - side, side)).layout(Layout::right_to_left(Align::Center));
        ui.scope_builder(right, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let mut vol = self.volume.unwrap_or(status.volume as f32);
            let r = widgets::slider(ui, &mut vol, 0.0..=100.0, (side - 110.0).clamp(40.0, 90.0));
            if r.changed() {
                self.volume = Some(vol);
            }
            if !r.dragged() {
                if let Some(v) = self.volume.take() {
                    s.send(Cmd::Volume(v.round() as u8));
                }
            }
            ui.label(RichText::new(icon::SPEAKER_HIGH).size(18.0).color(theme::TEXT_DIM));
            if widgets::icon_button(ui, icon::QUEUE, self.show_queue, "Up next").clicked() {
                self.show_queue = !self.show_queue;
            }
            let left = self.sleep_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs() / 60 + 1);
            let color = if left.is_some() { theme::accent(ui) } else { theme::TEXT };
            let tip = left.map_or("Sleep timer".into(), |m| format!("Sleep timer: pauses in {m} min"));
            ui.menu_button(RichText::new(icon::MOON).size(18.0).color(color), |ui| {
                for min in [15, 30, 60] {
                    if ui.button(format!("Pause in {min} minutes")).clicked() {
                        self.sleep_at = Some(Instant::now() + Duration::from_secs(min * 60));
                    }
                }
                if ui.add_enabled(left.is_some(), egui::Button::new("Turn off")).clicked() {
                    self.sleep_at = None;
                }
            })
            .response
            .on_hover_text(tip);
        });
        let action = rows.action;
        self.act(ctx, action);
    }
}

impl eframe::App for App {
    /// Runs before every `ui`, and also while minimized (when `ui` is skipped).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg, ctx);
        }
        if let Some(s) = &self.soloist {
            let mut status = s.status.lock().unwrap();
            // A rejected command (startup problems stay in the engine window instead).
            if status.connected && status.error.is_some() {
                self.error = status.error.take();
            }
            if let Some(m) = &mut self.media {
                m.sync(&status);
            }
            if let Some(t) = self.taskbar {
                t.sync(status.connected && status.logged_in, status.active());
            }
            let now = Instant::now();
            let current = status.track.as_ref().map(|t| t.uri.clone()).unwrap_or_default();
            let playing = status.playing();
            drop(status);

            if self.sleep_at.is_some_and(|t| now >= t) {
                self.sleep_at = None;
                if playing {
                    s.send(Cmd::Pause);
                }
            } else if let Some(t) = self.sleep_at {
                ctx.request_repaint_after(t - now); // also wakes a minimized window
            }
            if current != self.liked.0 {
                self.liked = (current.clone(), None);
                if is_song(&current) {
                    // No error message: the heart just stays hidden (e.g. offline).
                    self.spawn(ctx, move |api| Ok(api.is_liked(&current).map_or(Msg::Done, |on| Msg::Liked(current, on))));
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        // Save UI size whenever it changes (buttons or Ctrl +/-).
        if (ctx.zoom_factor() - self.cfg.ui_scale).abs() > 0.001 {
            self.cfg.ui_scale = ctx.zoom_factor();
            self.cfg.save();
        }
        if self.api.is_none() {
            self.login_ui(ui, ctx);
            return;
        }

        let status = self.soloist.as_ref().map(|s| s.status.lock().unwrap().clone()).unwrap_or_default();
        if status.playing() {
            ctx.request_repaint_after(Duration::from_millis(500)); // move the seek bar
        }

        self.shortcuts(ctx, &status);

        let frame = |fill, x, y| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(x, y));
        egui::Panel::bottom("player")
            .exact_size(theme::BAR_ART + 22.0)
            .show_separator_line(false)
            .frame(frame(theme::BG, 14, 8))
            .show(ui, |ui| self.player_bar(ui, ctx, &status));
        egui::Panel::left("nav")
            .default_size(224.0)
            .size_range(160.0..=420.0)
            .show_separator_line(false)
            .frame(frame(theme::BG, 10, 10))
            .show(ui, |ui| self.sidebar(ui, ctx, &status));
        if self.show_queue {
            egui::Panel::right("queue")
                .default_size(260.0)
                .show_separator_line(false)
                .frame(frame(theme::BG, 12, 12))
                .show(ui, |ui| self.queue_ui(ui, &status));
        }
        egui::CentralPanel::default().frame(frame(theme::PANEL, 18, 16)).show(ui, |ui| self.main_view(ui, ctx, &status));
    }
}

/// Look for soloist.exe next to tonegem.exe or in `%LOCALAPPDATA%\soloist`.
fn find_soloist() -> Option<PathBuf> {
    let mut dirs = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)) {
        dirs.push(d);
    }
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        dirs.push(PathBuf::from(l).join("soloist"));
    }
    dirs.into_iter().map(|d| d.join("soloist.exe")).find(|p| p.is_file())
}

// ---------- reusable widgets ----------

fn fmt_time(secs: f32) -> String {
    let s = secs as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn legal_links(ui: &mut egui::Ui) {
    const FILES: &str = "https://github.com/emrebardak/Tonegem/blob/main/";
    ui.horizontal(|ui| {
        ui.hyperlink_to(RichText::new("Privacy").small(), format!("{FILES}PRIVACY.md"));
        ui.hyperlink_to(RichText::new("Terms").small(), format!("{FILES}TERMS.md"));
    });
}

fn is_song(uri: &str) -> bool {
    uri.starts_with("spotify:track:")
}

/// The open list on Spotify's own site.
fn list_link(key: &str) -> Option<String> {
    let page = match key.split_once('_') {
        Some(("playlist", id)) => format!("playlist/{id}"),
        Some(("album", id)) => format!("album/{id}"),
        _ if key == "liked" => "collection/tracks".into(),
        _ => return None,
    };
    Some(format!("https://open.spotify.com/{page}"))
}

/// "spotify:track:ID" as a link that opens in any browser.
fn song_link(uri: &str) -> String {
    format!("https://open.spotify.com/track/{}", uri.rsplit(':').next().unwrap_or_default())
}

fn section(ui: &mut egui::Ui, title: &str, empty: bool) {
    if !empty {
        ui.add_space(8.0);
        ui.label(RichText::new(title).size(20.0).family(theme::bold()));
    }
}

/// Cover image, or a dark square when there is none.
fn art(ui: &mut egui::Ui, url: Option<&str>, size: f32) {
    match url {
        Some(u) => {
            ui.add(egui::Image::new(u).fit_to_exact_size(Vec2::splat(size)).corner_radius(4.0));
        }
        None => {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
            ui.painter().rect_filled(r, 4.0, theme::RAISED);
        }
    }
}

/// One clickable row: art, title, subtitle, optional right text.
fn item_row(
    ui: &mut egui::Ui,
    image: Option<&str>,
    title: &str,
    subtitle: &str,
    right: Option<String>,
    active: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), theme::ROW_HEIGHT), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, theme::RAISED);
    }
    let mut row = ui.new_child(
        UiBuilder::new().max_rect(rect.shrink2(Vec2::new(6.0, 2.0))).layout(Layout::left_to_right(Align::Center)),
    );
    art(&mut row, image, theme::ROW_ART);
    if let Some(r) = right {
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(r).color(theme::TEXT_DIM));
            text_block(ui, title, subtitle, active);
        });
    } else {
        text_block(&mut row, title, subtitle, active);
    }
    resp
}

fn text_block(ui: &mut egui::Ui, title: &str, subtitle: &str, active: bool) {
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add_space(3.0);
        let color = if active { theme::accent(ui) } else { theme::TEXT };
        ui.add(egui::Label::new(RichText::new(title).size(14.5).family(theme::bold()).color(color)).truncate());
        ui.add(egui::Label::new(RichText::new(subtitle).size(12.5).color(theme::TEXT_DIM)).truncate());
    });
}

/// Right-click menu of a song. The choice goes to `rows.action`.
fn song_menu(ui: &mut egui::Ui, uri: &str, rows: &mut Rows) {
    if ui.button(format!("{}  Add to queue", icon::QUEUE)).clicked() {
        rows.action = Some(Action::Queue(uri.into()));
    }
    let like = if rows.liked { "Remove from Liked Songs" } else { "Save to Liked Songs" };
    if ui.button(format!("{}  {like}", icon::HEART)).clicked() {
        rows.action = Some(Action::Like(uri.into(), !rows.liked));
    }
    ui.menu_button(format!("{}  Add to playlist", icon::PLAYLIST), |ui| {
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for pl in rows.playlists.iter().filter(|p| p.editable(rows.me)) {
                if ui.button(&pl.name).clicked() {
                    rows.action = Some(Action::AddTo(uri.into(), pl.clone()));
                }
            }
        });
    });
    if ui.button(format!("{}  Open in Spotify", icon::ARROW_SQUARE_OUT)).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(song_link(uri)));
        ui.close();
    }
    if ui.button(format!("{}  Copy link", icon::LINK)).clicked() {
        rows.action = Some(Action::CopyLink(uri.into()));
    }
    if rows.action.is_some() {
        ui.close();
    }
}

/// Track row. Click plays; right-click opens `song_menu`.
fn track_row(ui: &mut egui::Ui, t: &Track, rows: &mut Rows) -> egui::Response {
    let uri = t.uri();
    let right = fmt_time(t.duration_ms as f32 / 1000.0);
    let r = item_row(ui, t.image(), &t.name, &t.artists(), Some(right), rows.current == Some(uri.as_str()));
    r.context_menu(|ui| song_menu(ui, &uri, rows));
    r.on_hover_text_at_pointer("Click: play · Right-click: more")
}

/// Scroll list that only builds visible rows (fast for long lists).
fn virtual_rows(ui: &mut egui::Ui, salt: &str, n: usize, mut row: impl FnMut(&mut egui::Ui, usize)) {
    egui::ScrollArea::vertical().id_salt(salt).auto_shrink(false).show_rows(ui, theme::ROW_HEIGHT, n, |ui, range| {
        for i in range {
            row(ui, i);
        }
    });
}

/// Virtualized track list. Returns the clicked index.
fn track_list(
    ui: &mut egui::Ui,
    salt: &str,
    tracks: &[Track],
    rows: &mut Rows,
) -> Option<usize> {
    let mut clicked = None;
    virtual_rows(ui, salt, tracks.len(), |ui, i| {
        if track_row(ui, &tracks[i], rows).clicked() {
            clicked = Some(i);
        }
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(name: &str, ms: u64) -> Track {
        Track { id: name.into(), name: name.into(), artists: vec![], album: None, duration_ms: ms, added_at: Some(format!("2026-01-0{ms}")) }
    }

    #[test]
    fn sorting() {
        let list = vec![t("b", 3), t("A", 1), t("c", 2)];
        let names = |v: Vec<Track>| v.into_iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!(names(sorted(&list, Sort::Title, false)), ["A", "b", "c"]);
        assert_eq!(names(sorted(&list, Sort::Duration, true)), ["b", "c", "A"]);
        assert_eq!(names(sorted(&list, Sort::Default, false)), ["b", "A", "c"]);
        assert_eq!(names(sorted(&list, Sort::Added, false)), ["b", "c", "A"]); // newest first

        assert_eq!(names(filtered(list.clone(), " A ")), ["A"]);
        assert_eq!(filtered(list, "").len(), 3);
        assert_eq!(song_link("spotify:track:x1"), "https://open.spotify.com/track/x1");
        assert_eq!(list_link("playlist_p1").unwrap(), "https://open.spotify.com/playlist/p1");
        assert_eq!(list_link("top_short"), None);

        let pl = |id: &str| Playlist { id: id.into(), name: id.into(), images: vec![], snapshot_id: None, owner: None, collaborative: None };
        let lib = [pl("x"), pl("new"), pl("y")];
        let mine = PlaylistSort::Custom.apply(&lib, &["y".into(), "x".into()]);
        assert_eq!(mine.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["new", "y", "x"]);
    }
}
