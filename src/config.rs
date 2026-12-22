//! Settings saved between runs, in `%APPDATA%\tonegem\`:
//! - `config.json`: `Config` (add a field with `#[serde(default)]` to persist a new setting)
//! - `token.json`: Web API login token (written by api.rs on refresh, kept separate so
//!   saving settings never overwrites a fresh token).

use crate::{
    app::{PlaylistSort, Sort},
    auth::Token,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    /// Your own Spotify Developer app Client ID.
    #[serde(default)]
    pub client_id: String,
    /// Full path to soloist.exe.
    #[serde(default)]
    pub soloist_path: String,
    /// UI size (egui zoom factor). 1.0 = 100%.
    #[serde(default = "default_scale")]
    pub ui_scale: f32,
    /// Track list sort (applies to every list) and direction.
    #[serde(default)]
    pub track_sort: Sort,
    #[serde(default)]
    pub track_sort_desc: bool,
    /// Sidebar playlist order.
    #[serde(default)]
    pub playlist_sort: PlaylistSort,
    /// Playlist ids in your own order (for `PlaylistSort::Custom`).
    #[serde(default)]
    pub playlist_order: Vec<String>,
    /// Playlist ids not shown in the sidebar.
    #[serde(default)]
    pub hidden_playlists: Vec<String>,
    /// Accent color (RGB).
    #[serde(default = "default_accent")]
    pub accent: [u8; 3],
    /// Track list open at the last exit: (`App::open_key`, title). None = search.
    #[serde(default)]
    pub last_list: Option<(String, String)>,
}

fn default_accent() -> [u8; 3] {
    crate::theme::DEFAULT_ACCENT
}

fn default_scale() -> f32 {
    1.25
}

impl Default for Config {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            soloist_path: String::new(),
            ui_scale: default_scale(),
            track_sort: Sort::default(),
            track_sort_desc: false,
            playlist_sort: PlaylistSort::default(),
            playlist_order: Vec::new(),
            hidden_playlists: Vec::new(),
            accent: default_accent(),
            last_list: None,
        }
    }
}

/// `%APPDATA%\tonegem`
pub fn config_dir() -> PathBuf {
    PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("tonegem")
}

pub fn read<T: for<'a> Deserialize<'a>>(name: &str) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(config_dir().join(name)).ok()?).ok()
}

pub fn write<T: Serialize>(name: &str, value: &T) {
    let _ = std::fs::create_dir_all(config_dir());
    if let Ok(json) = serde_json::to_string_pretty(value) {
        // Write a temp file, then swap it in: a crash mid-write can't leave a broken file.
        let tmp = config_dir().join(format!("{name}.tmp"));
        if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, config_dir().join(name))) {
            log::error!("failed to save {name}: {e}");
        }
    }
}

impl Config {
    pub fn load() -> Self {
        read("config.json").unwrap_or_default()
    }
    pub fn save(&self) {
        write("config.json", self);
    }
}

pub fn load_token() -> Option<Token> {
    // Fallback: v0.1 kept the token inside config.json as "webapi_token".
    read("token.json").or_else(|| {
        let old: serde_json::Value = read("config.json")?;
        let token: Token = serde_json::from_value(old["webapi_token"].clone()).ok()?;
        // Migrate once: token to its own file, and rewrite config.json without the
        // old fields (including v0.1's streaming credentials, no longer used).
        save_token(Some(&token));
        Config::load().save();
        Some(token)
    })
}

pub fn save_token(token: Option<&Token>) {
    match token {
        Some(t) => write("token.json", t),
        None => {
            let _ = std::fs::remove_file(config_dir().join("token.json"));
        }
    }
}
