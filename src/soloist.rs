//! Audio engine: Spotify Soloist (official headless player, `soloist.exe`).
//! Tonegem starts it as a hidden child process with a local WebSocket API
//! (`--ws 127.0.0.1:0`), sends commands (play/pause/seek/...) and turns the
//! events it pushes into `Status` for the GUI.
//! Protocol: https://developer.spotify.com/documentation/soloist/reference/websocket-api

use eframe::egui;
use serde_json::{json, Value};
use std::{
    fs::File,
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};

/// Name shown in Spotify Connect device lists.
pub const DEVICE_NAME: &str = "Tonegem";

/// A track as Soloist reports it.
#[derive(Clone, Default, Debug)]
pub struct NowPlaying {
    pub uri: String,
    pub name: String,
    pub artists: String,
    pub cover: Option<String>,
    pub duration_ms: u64,
}

#[derive(Clone, Default)]
pub struct Status {
    /// WebSocket connected to Soloist.
    pub connected: bool,
    /// Soloist has a Spotify session (paired).
    pub logged_in: bool,
    /// "idle" | "playing" | "paused" | "buffering"
    pub state: String,
    pub track: Option<NowPlaying>,
    pub position_ms: u64,
    /// Unix ms when `position_ms` was measured.
    pub timestamp_ms: u64,
    pub speed: f64,
    pub volume: u8,
    pub shuffle: bool,
    /// "off" | "context" | "track"
    pub repeat: String,
    pub upcoming: Vec<NowPlaying>,
    /// Last problem (startup failure, error event).
    pub error: Option<String>,
    /// Just changed here: until then, older values from Soloist are ignored (see `expect`).
    pub volume_hold: Option<Instant>,
    pub seek_hold: Option<Instant>,
}

/// How long to wait for Soloist to confirm a new volume or position.
const HOLD: Duration = Duration::from_millis(1500);

impl Status {
    pub fn playing(&self) -> bool {
        self.state == "playing"
    }
    /// Playing, or about to (Soloist reports "buffering" shortly after a seek).
    pub fn active(&self) -> bool {
        self.playing() || self.state == "buffering"
    }
    /// Show a volume or position change at once, before Soloist confirms it. Otherwise the
    /// slider jumps back to the old value for a moment.
    fn expect(&mut self, cmd: &Cmd) {
        let until = Some(Instant::now() + HOLD);
        match cmd {
            Cmd::Volume(v) => (self.volume, self.volume_hold) = (*v, until),
            Cmd::SeekMs(ms) => (self.position_ms, self.timestamp_ms, self.seek_hold) = (*ms, now_ms(), until),
            _ => {}
        }
    }
    /// Live position, extrapolated from the last sync while playing.
    pub fn position_ms(&self) -> u64 {
        if !self.playing() || self.timestamp_ms == 0 {
            return self.position_ms;
        }
        let elapsed = now_ms().saturating_sub(self.timestamp_ms) as f64 * self.speed;
        (self.position_ms + elapsed as u64).min(self.track.as_ref().map_or(u64::MAX, |t| t.duration_ms))
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// Commands, mapped 1:1 to Soloist WebSocket commands.
pub enum Cmd {
    /// Resume (None) or play a track/album/playlist URI.
    Play(Option<String>),
    Pause,
    Next,
    Prev,
    SeekMs(u64),
    /// 0-100
    Volume(u8),
    Shuffle(bool),
    /// "off" | "context" | "track"
    Repeat(&'static str),
    AddToQueue(String),
    Activate,
    /// Send before starting a new song list: Spotify then resets shuffle and repeat, and
    /// this restores them (see `Keep`). Handled here, not sent to Soloist.
    KeepModes,
}

/// Shuffle/repeat to restore after a new song list starts.
struct Keep {
    shuffle: bool,
    repeat: &'static str,
    /// Restored already (at most once per `KeepModes`, so commands can't loop).
    done: bool,
    until: Instant,
}

impl Keep {
    /// Remember the current modes. If another list was started moments ago, its modes are
    /// kept instead, because `s` may still show Spotify's reset.
    fn arm(old: Option<Keep>, s: &Status) -> Keep {
        let until = Instant::now() + Duration::from_secs(10);
        match old {
            Some(k) if k.until > Instant::now() => Keep { done: false, until, ..k },
            _ => Keep { shuffle: s.shuffle, repeat: repeat_mode(&s.repeat), done: false, until },
        }
    }

    /// Follow the user's own changes.
    fn note(&mut self, cmd: &Cmd) {
        match cmd {
            Cmd::Shuffle(on) => self.shuffle = *on,
            Cmd::Repeat(mode) => self.repeat = mode,
            _ => {}
        }
    }

    /// Commands that undo Spotify's reset, once `s` shows it.
    fn restore(&mut self, s: &Status) -> Vec<Cmd> {
        let mut cmds = vec![];
        if self.done || Instant::now() > self.until {
            return cmds;
        }
        if s.shuffle != self.shuffle {
            cmds.push(Cmd::Shuffle(self.shuffle));
        }
        if repeat_mode(&s.repeat) != self.repeat {
            cmds.push(Cmd::Repeat(self.repeat));
        }
        self.done = !cmds.is_empty();
        cmds
    }
}

fn repeat_mode(s: &str) -> &'static str {
    match s {
        "track" => "track",
        "context" => "context",
        _ => "off",
    }
}

impl Cmd {
    fn to_json(&self) -> Vec<Value> {
        let c = |name: &str| json!({"type": "command", "command": name});
        match self {
            Cmd::Play(None) => vec![c("play")],
            Cmd::Play(Some(uri)) => vec![json!({"type": "command", "command": "play", "uri": uri})],
            Cmd::Pause => vec![c("pause")],
            Cmd::Next => vec![c("skip_next")],
            Cmd::Prev => vec![c("skip_prev")],
            Cmd::SeekMs(ms) => vec![json!({"type": "command", "command": "seek", "position_ms": ms})],
            Cmd::Volume(v) => vec![json!({"type": "command", "command": "set_volume", "volume": v})],
            Cmd::Shuffle(on) => vec![json!({"type": "command", "command": "set_shuffle", "enabled": on})],
            Cmd::Repeat(mode) => {
                let r = |name: &str, on: bool| json!({"type": "command", "command": name, "enabled": on});
                match *mode {
                    "track" => vec![r("set_repeat_context", false), r("set_repeat_track", true)],
                    "context" => vec![r("set_repeat_track", false), r("set_repeat_context", true)],
                    _ => vec![r("set_repeat_track", false), r("set_repeat_context", false)],
                }
            }
            Cmd::AddToQueue(uri) => vec![json!({"type": "command", "command": "add_to_queue", "uri": uri})],
            Cmd::Activate => vec![c("activate")],
            Cmd::KeepModes => vec![],
        }
    }
}

/// Soloist's default data dir (holds key, session, ws.port).
fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
        .join("soloist")
        .join("data")
}

fn log_path() -> PathBuf {
    crate::config::config_dir().join("soloist.log")
}

/// Windows: don't flash a console window.
pub(crate) fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Save the Soloist API key (runs `soloist setup-api-key`, key via stdin).
pub fn setup_api_key(exe: &Path, key: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = hidden(Command::new(exe).arg("setup-api-key"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Can't run soloist.exe: {e}"))?;
    child.stdin.take().unwrap().write_all(format!("{}\n", key.trim()).as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("setup-api-key failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

pub struct Soloist {
    child: Arc<Mutex<Option<Child>>>,
    tx: mpsc::Sender<Cmd>,
    pub status: Arc<Mutex<Status>>,
}

impl Soloist {
    /// Start soloist.exe (or reuse one already running) and connect to it.
    /// Returns at once; progress/errors show up in `status`.
    pub fn start(exe: PathBuf, ctx: egui::Context) -> Self {
        let status = Arc::new(Mutex::new(Status::default()));
        let child = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        let (st, ch) = (status.clone(), child.clone());
        thread::spawn(move || {
            if let Err(e) = run(&exe, &st, &ch, &rx, &ctx) {
                log::error!("soloist: {e}");
                // Reset everything else too: it's no longer connected, logged in or playing.
                *st.lock().unwrap() = Status { error: Some(e), ..Default::default() };
                ctx.request_repaint();
            }
        });
        Self { child, tx, status }
    }

    pub fn send(&self, cmd: Cmd) {
        self.status.lock().unwrap().expect(&cmd);
        let _ = self.tx.send(cmd);
    }

    /// Raw sender, used by media keys.
    pub fn sender(&self) -> mpsc::Sender<Cmd> {
        self.tx.clone()
    }

    /// Kill the child process (only if we started it).
    pub fn stop(&self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait(); // really gone, so a restart can't connect to the dying one
        }
    }
}

impl Drop for Soloist {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_port() -> Option<(u16, SystemTime)> {
    let p = data_dir().join("ws.port");
    let port = std::fs::read_to_string(&p).ok()?.trim().parse().ok()?;
    Some((port, std::fs::metadata(&p).ok()?.modified().ok()?))
}

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

fn connect(port: u16) -> Option<Ws> {
    let (ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{port}")).ok()?;
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(50)));
    }
    Some(ws)
}

/// Put Soloist in a Windows job object that kills it when Tonegem exits for any reason
/// (closed, crashed, killed), so no orphan "Tonegem" device stays behind.
fn die_with_app(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    // SAFETY: plain Win32 calls with valid arguments. The job handle is deliberately
    // never closed: Windows closes it when Tonegem exits, which ends the job.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        AssignProcessToJobObject(job, child.as_raw_handle() as _);
    }
}

fn run(
    exe: &Path,
    st: &Mutex<Status>,
    child: &Mutex<Option<Child>>,
    rx: &mpsc::Receiver<Cmd>,
    ctx: &egui::Context,
) -> Result<(), String> {
    // Reuse a Soloist already running with WebSocket on (e.g. after a crash).
    let mut ws = read_port().and_then(|(port, _)| connect(port));
    if ws.is_none() {
        let started = SystemTime::now();
        let _ = std::fs::create_dir_all(crate::config::config_dir());
        let log = File::create(log_path()).map_err(|e| e.to_string())?;
        let c = hidden(Command::new(exe).args(["-n", DEVICE_NAME, "--ws", "127.0.0.1:0"]))
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log)
            .spawn()
            .map_err(|e| format!("Can't start soloist.exe: {e}"))?;
        die_with_app(&c);
        *child.lock().unwrap() = Some(c);

        // Wait for Soloist to write a fresh ws.port. `None` = `stop` took and killed it.
        let deadline = Instant::now() + Duration::from_secs(20);
        while ws.is_none() {
            match child.lock().unwrap().as_mut() {
                None => return Ok(()),
                Some(c) => {
                    if let Ok(Some(code)) = c.try_wait() {
                        return Err(exit_message(code.code()));
                    }
                }
            }
            if Instant::now() > deadline {
                return Err(format!("Soloist didn't open its control port. Log: {}", log_path().display()));
            }
            thread::sleep(Duration::from_millis(200));
            ws = read_port().filter(|(_, t)| *t >= started).and_then(|(port, _)| connect(port));
        }
    }
    let mut ws = ws.unwrap();
    st.lock().unwrap().connected = true;

    let mut keep: Option<Keep> = None;
    loop {
        loop {
            let cmd = match rx.try_recv() {
                Ok(cmd) => cmd,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()), // `Soloist` was dropped
            };
            if let Cmd::KeepModes = cmd {
                keep = Some(Keep::arm(keep.take(), &st.lock().unwrap()));
            } else if let Some(k) = &mut keep {
                k.note(&cmd);
            }
            for msg in cmd.to_json() {
                ws.send(Message::text(msg.to_string())).map_err(|e| format!("Soloist connection lost: {e}"))?;
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                if let Ok(v) = serde_json::from_str::<Value>(&t) {
                    let mut restore = vec![];
                    let logged_in_now;
                    {
                        let mut s = st.lock().unwrap();
                        let before = s.logged_in;
                        handle_event(&mut s, &v);
                        logged_in_now = s.logged_in && !before;
                        if let (Some(k), "options_changed" | "playback_state") = (&mut keep, v["type"].as_str().unwrap_or_default()) {
                            restore = k.restore(&s);
                        }
                    }
                    ctx.request_repaint();
                    if logged_in_now {
                        // Not earlier: Soloist rejects commands until it is logged in.
                        let msg = json!({"type": "command", "command": "get_queue"});
                        ws.send(Message::text(msg.to_string())).map_err(|e| format!("Soloist connection lost: {e}"))?;
                    }
                    for msg in restore.iter().flat_map(Cmd::to_json) {
                        ws.send(Message::text(msg.to_string())).map_err(|e| format!("Soloist connection lost: {e}"))?;
                    }
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => {
                let code = child.lock().unwrap().as_mut().and_then(|c| c.try_wait().ok().flatten());
                return Err(match code {
                    Some(code) => exit_message(code.code()),
                    None => format!("Soloist connection lost: {e}"),
                });
            }
        }
    }
}

fn exit_message(code: Option<i32>) -> String {
    match code {
        Some(10) => "Soloist build expired (they last 90 days). Download the new one from Spotify's \
                     Soloist page and replace soloist.exe."
            .into(),
        _ if log_says("API key setup is incomplete") => {
            "Soloist has no API key yet: paste your Soloist key below and click Save & start.".into()
        }
        Some(c) => format!("Soloist stopped (exit code {c}). Log: {}", log_path().display()),
        None => format!("Soloist stopped. Log: {}", log_path().display()),
    }
}

/// Soloist prints its fatal error last; check the end of its log for `text`.
fn log_says(text: &str) -> bool {
    // Bytes + lossy: slicing a String mid-character would panic.
    std::fs::read(log_path())
        .is_ok_and(|log| String::from_utf8_lossy(&log[log.len().saturating_sub(2000)..]).contains(text))
}

/// Parse a Soloist "Entity" (track/episode) object.
fn entity(v: &Value) -> Option<NowPlaying> {
    let d = &v["decorations"];
    let covers = d["visual_identity"]["cover"].as_array();
    let cover = covers.and_then(|c| {
        ["default", "large", "small", "xlarge"]
            .iter()
            .find_map(|size| c.iter().find(|i| i["size"] == *size))
            .or(c.first())
            .and_then(|i| i["url"].as_str())
            .map(String::from)
    });
    let artists = d["creators"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c["entity"]["decorations"]["identity"]["name"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    Some(NowPlaying {
        uri: v["uri"].as_str()?.to_string(),
        name: d["identity"]["name"].as_str().unwrap_or_default().to_string(),
        artists,
        cover,
        duration_ms: d["playback"]["duration_ms"].as_u64().unwrap_or(0),
    })
}

fn set_position(s: &mut Status, p: &Value) {
    let Some(ms) = p["position_ms"].as_u64() else { return };
    let new = Status {
        position_ms: ms,
        timestamp_ms: p["timestamp_ms"].as_u64().unwrap_or_else(now_ms),
        speed: p["speed"].as_f64().unwrap_or(1.0),
        state: s.state.clone(),
        track: s.track.clone(),
        ..Default::default()
    };
    if held(s.seek_hold) && new.position_ms().abs_diff(s.position_ms()) > 1000 {
        return; // from before the seek
    }
    s.seek_hold = None;
    (s.position_ms, s.timestamp_ms, s.speed) = (new.position_ms, new.timestamp_ms, new.speed);
}

fn set_volume(s: &mut Status, v: &Value) {
    let Some(vol) = v.as_u64().map(|v| v.min(100) as u8) else { return };
    if held(s.volume_hold) && vol != s.volume {
        return; // from before the change
    }
    (s.volume, s.volume_hold) = (vol, None);
}

fn held(until: Option<Instant>) -> bool {
    until.is_some_and(|t| Instant::now() < t)
}

/// New current item. A pending seek belonged to the old song.
fn set_track(s: &mut Status, item: &Value) {
    let track = entity(item);
    if track.as_ref().map(|t| &t.uri) != s.track.as_ref().map(|t| &t.uri) {
        s.seek_hold = None;
    }
    s.track = track;
}

fn set_options(s: &mut Status, o: &Value) {
    if let Some(b) = o["shuffle"].as_bool() {
        s.shuffle = b;
    }
    if let Some(r) = o["repeat"].as_str() {
        s.repeat = r.to_string();
    }
}

fn handle_event(s: &mut Status, v: &Value) {
    match v["type"].as_str().unwrap_or_default() {
        "auth_state" => s.logged_in = v["logged_in"].as_bool().unwrap_or(false),
        "playback_state" => {
            s.state = v["status"].as_str().unwrap_or("idle").to_string();
            set_track(s, &v["item"]);
            set_position(s, &v["position"]);
            set_volume(s, &v["volume"]);
            set_options(s, &v["options"]);
        }
        "position_sync" => set_position(s, &v["position"]),
        "track_changed" => set_track(s, &v["item"]),
        "playback_changed" => {
            // Freeze/unfreeze extrapolation at the current position.
            s.position_ms = s.position_ms();
            s.timestamp_ms = now_ms();
            s.state = v["status"].as_str().unwrap_or("idle").to_string();
        }
        "volume_changed" => set_volume(s, &v["volume"]),
        "options_changed" => set_options(s, &v["options"]),
        "queue_changed" => {
            s.upcoming = v["upcoming"]
                .as_array()
                .map(|a| a.iter().filter_map(|e| entity(&e["item"])).collect())
                .unwrap_or_default();
        }
        "error" => s.error = v["message"].as_str().map(|m| format!("Soloist: {m}")),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_playback_state() {
        let v: Value = serde_json::from_str(r#"{"type": "playback_state", "status": "paused",
            "item": {"uri": "spotify:track:2JRo", "entity_type": "track", "decorations": {
              "identity": {"name": "My Song"},
              "visual_identity": {"cover": [{"url": "big", "size": "large"}, {"url": "mid", "size": "default"}]},
              "creators": [{"entity": {"decorations": {"identity": {"name": "A"}}}}, {"entity": {"decorations": {"identity": {"name": "B"}}}}],
              "playback": {"duration_ms": 210000}}},
            "position": {"position_ms": 45000, "timestamp_ms": 1, "speed": 1.0},
            "volume": 65, "options": {"shuffle": true, "repeat": "track"}}"#).unwrap();
        let mut s = Status::default();
        handle_event(&mut s, &v);
        let t = s.track.as_ref().unwrap();
        assert_eq!((t.name.as_str(), t.artists.as_str(), t.cover.as_deref()), ("My Song", "A, B", Some("mid")));
        assert_eq!((s.position_ms(), s.volume, s.shuffle, s.repeat.as_str()), (45000, 65, true, "track"));
    }

    #[test]
    fn sliders_ignore_old_values_after_a_change() {
        let position = |ms: u64| json!({"type": "position_sync", "position": {"position_ms": ms, "timestamp_ms": now_ms(), "speed": 1.0}});
        let volume = |v: u8| json!({"type": "volume_changed", "volume": v});
        let mut s = Status { state: "paused".into(), volume: 50, position_ms: 10_000, ..Default::default() };
        s.expect(&Cmd::Volume(80));
        s.expect(&Cmd::SeekMs(90_000));
        handle_event(&mut s, &volume(50));
        handle_event(&mut s, &position(10_200));
        assert_eq!((s.volume, s.position_ms()), (80, 90_000)); // no jump back
        handle_event(&mut s, &volume(80));
        handle_event(&mut s, &position(90_100));
        handle_event(&mut s, &volume(30)); // confirmed: later changes (phone) count again
        handle_event(&mut s, &position(5_000));
        assert_eq!((s.volume, s.position_ms()), (30, 5_000));
        s.expect(&Cmd::SeekMs(90_000));
        s.seek_hold = Some(Instant::now()); // never confirmed: Soloist wins after `HOLD`
        handle_event(&mut s, &position(6_000));
        assert_eq!(s.position_ms(), 6_000);
    }

    /// Fake Soloist: nothing may be sent before it reports that it is logged in.
    #[test]
    fn asks_for_queue_only_after_login() {
        let dir = std::env::temp_dir().join(format!("tonegem-test-{}", std::process::id()));
        // SAFETY: no other test reads or writes the environment.
        #[allow(unused_unsafe)]
        unsafe {
            std::env::set_var("LOCALAPPDATA", &dir)
        };
        std::fs::create_dir_all(data_dir()).unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::fs::write(data_dir().join("ws.port"), server.local_addr().unwrap().port().to_string()).unwrap();

        let _soloist = Soloist::start("unused.exe".into(), egui::Context::default());
        let mut ws = tungstenite::accept(server.accept().unwrap().0).unwrap();
        ws.get_ref().set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        assert!(ws.read().is_err(), "sent a command before login");
        ws.send(Message::text(r#"{"type": "auth_state", "logged_in": true}"#)).unwrap();
        ws.get_ref().set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(ws.read().unwrap().to_text().unwrap().contains("get_queue"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn restores_modes_after_reset() {
        let on = Status { shuffle: true, repeat: "track".into(), ..Default::default() };
        let reset = Status { repeat: "off".into(), ..Default::default() };
        let mut k = Keep::arm(None, &on);
        assert!(k.restore(&on).is_empty()); // nothing reset yet
        assert!(matches!(k.restore(&reset)[..], [Cmd::Shuffle(true), Cmd::Repeat("track")]));
        assert!(k.restore(&reset).is_empty()); // only once
        let mut k = Keep::arm(Some(k), &reset); // quick second click: still remembers
        k.note(&Cmd::Shuffle(false)); // user turned shuffle off meanwhile
        assert!(matches!(k.restore(&reset)[..], [Cmd::Repeat("track")]));
    }

    #[test]
    fn repeat_command_order() {
        let cmds = Cmd::Repeat("track").to_json();
        assert_eq!(cmds[1]["command"], "set_repeat_track");
        assert_eq!(cmds[1]["enabled"], true);
    }
}
