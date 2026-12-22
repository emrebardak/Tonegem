//! Disk cache for library data, so lists show instantly at start:
//! `%LOCALAPPDATA%\tonegem\cache\<key>.json`. Safe to delete any time.
//! Spotify only allows temporary copies of its data, so nothing here is used after `MAX_AGE`.
//! Keys used: "playlists", "liked", "top_*", "recent", "playlist_<id>", "album_<id>".

use serde::{de::DeserializeOwned, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// The file exists and is younger than `MAX_AGE`.
fn fresh(path: &Path, now: SystemTime) -> bool {
    let written = std::fs::metadata(path).and_then(|m| m.modified());
    // A time in the future (clock changed) counts as old.
    written.is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age < MAX_AGE))
}

/// Delete everything older than `MAX_AGE`. Called at start.
pub fn delete_old() {
    let now = SystemTime::now();
    for folder in [dir(), dir().join("covers")] {
        for f in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if f.path().is_file() && !fresh(&f.path(), now) {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

fn dir() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
        .join("tonegem")
        .join("cache")
}

/// Keep keys file-name safe (Spotify IDs already are; this is belt and braces).
fn path(key: &str) -> PathBuf {
    let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    dir().join(format!("{safe}.json"))
}

/// Where the cover image `url` is kept, so it isn't downloaded at every start.
pub fn cover_path(url: &str) -> PathBuf {
    let name = url.rsplit('/').next().unwrap_or_default();
    let safe: String = name.chars().filter(char::is_ascii_alphanumeric).take(180).collect();
    dir().join("covers").join(format!("{safe}.jpg"))
}

/// Download the covers that are missing, and delete those not in `urls` anymore.
pub fn update_covers(urls: &[String], download: impl Fn(&str) -> Result<Vec<u8>, String>) {
    let _ = std::fs::create_dir_all(dir().join("covers"));
    let paths: Vec<PathBuf> = urls.iter().map(|u| cover_path(u)).collect();
    let now = SystemTime::now();
    for (url, path) in urls.iter().zip(&paths).filter(|(_, p)| !fresh(p, now)) {
        // Temp file first: a half-written image would stay broken forever.
        let tmp = path.with_extension("tmp");
        let result = download(url).and_then(|b| {
            std::fs::write(&tmp, b).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            log::warn!("cover {url}: {e}");
        }
    }
    for f in std::fs::read_dir(dir().join("covers")).into_iter().flatten().flatten() {
        if !paths.contains(&f.path()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Delete all cached lists (logout: the next account must not see them).
pub fn clear() {
    let _ = std::fs::remove_dir_all(dir().join("covers"));
    for f in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        if f.path().extension().is_some_and(|e| e == "json") {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

pub fn load<T: DeserializeOwned>(key: &str) -> Option<T> {
    let path = path(key);
    if !fresh(&path, SystemTime::now()) {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn save<T: Serialize>(key: &str, value: &T) {
    let _ = std::fs::create_dir_all(dir());
    if let Ok(json) = serde_json::to_vec(value) {
        if let Err(e) = std::fs::write(path(key), json) {
            log::warn!("cache write {key}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_expire_after_a_day() {
        let file = std::env::temp_dir().join(format!("tonegem-cache-test-{}", std::process::id()));
        assert!(!fresh(&file, SystemTime::now())); // missing
        std::fs::write(&file, "x").unwrap();
        let written = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert!(fresh(&file, written + Duration::from_secs(60)));
        assert!(!fresh(&file, written + MAX_AGE));
        assert!(!fresh(&file, written - Duration::from_secs(60)));
        std::fs::remove_file(&file).unwrap();
    }
}
