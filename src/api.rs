//! Spotify Web API client (api.spotify.com) and the data models the GUI shows.
//! To add a feature (e.g. top tracks), add a method here; see docs/EXTENDING.md.
//! All calls are blocking: run them on a background thread (`App::spawn`).

use crate::{auth::{self, Token}, config};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::{sync::Mutex, time::Duration};

const BASE: &str = "https://api.spotify.com/v1/";
pub const DEVICE_MISSING: &str = "device-missing";
/// The login has no permission to save songs or edit playlists: log in again.
pub const NEEDS_LOGIN: &str = "needs-login";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Image {
    pub url: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Artist {
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Album {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub images: Vec<Image>,
    #[serde(default)]
    pub artists: Vec<Artist>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Track {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub artists: Vec<Artist>,
    pub album: Option<Album>,
    pub duration_ms: u64,
    /// When it was added to the playlist / liked songs (ISO 8601, sorts as text).
    #[serde(default)]
    pub added_at: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub images: Vec<Image>,
    /// Changes whenever the playlist changes: used to skip re-downloading (cache).
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub owner: Option<Owner>,
    #[serde(default)]
    pub collaborative: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Owner {
    pub id: String,
}

/// The medium cover (~300 px). Spotify lists the largest first; own covers have only one.
pub fn medium(images: &[Image]) -> Option<&str> {
    images.get(1).or(images.first()).map(|i| i.url.as_str())
}

impl Playlist {
    /// Can the user with id `me` add songs?
    pub fn editable(&self, me: &str) -> bool {
        self.collaborative == Some(true) || self.owner.as_ref().is_some_and(|o| o.id == me)
    }
}

impl Track {
    pub fn uri(&self) -> String {
        format!("spotify:track:{}", self.id)
    }
    pub fn artists(&self) -> String {
        join_artists(&self.artists)
    }
    /// Smallest cover image (Spotify lists largest first).
    pub fn image(&self) -> Option<&str> {
        self.album.as_ref().and_then(|a| a.images.last()).map(|i| i.url.as_str())
    }
}

impl Album {
    pub fn artists(&self) -> String {
        join_artists(&self.artists)
    }
}

pub fn join_artists(a: &[Artist]) -> String {
    a.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn null_as_empty<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct Page<T> {
    items: Vec<T>,
    next: Option<String>,
}

pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub playlists: Vec<Playlist>,
}

pub struct Api {
    client_id: String,
    token: Mutex<Token>,
    agent: ureq::Agent,
}

impl Api {
    pub fn new(client_id: &str, token: Token) -> Self {
        Self {
            client_id: client_id.to_string(),
            token: Mutex::new(token),
            // ureq has no timeout by default: a dead connection would hang forever.
            agent: ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).build().into(),
        }
    }

    /// Valid access token; refreshes and saves it when expired.
    fn bearer(&self) -> Result<String, String> {
        let mut token = self.token.lock().unwrap();
        if token.is_expired() {
            *token = auth::refresh(&self.client_id, &token)?;
            config::save_token(Some(&token));
        }
        Ok(token.access_token.clone())
    }

    /// GET `path` (relative to /v1/, or a full URL) and parse JSON.
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let url = if path.starts_with("http") { path.to_string() } else { format!("{BASE}{path}") };
        self.agent
            .get(&url)
            .header("Authorization", &format!("Bearer {}", self.bearer()?))
            .call()
            .map_err(|e| format!("GET {path}: {e}"))?
            .body_mut()
            .read_json()
            .map_err(|e| format!("GET {path}: bad response ({e})"))
    }

    /// Download a cover image (public address, no login needed).
    pub fn image(&self, url: &str) -> Result<Vec<u8>, String> {
        self.agent.get(url).call().and_then(|mut r| r.body_mut().read_to_vec()).map_err(|e| e.to_string())
    }

    /// Follow `next` links and collect every page.
    fn get_all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>, String> {
        let mut out = Vec::new();
        let mut next = Some(path.to_string());
        while let Some(url) = next {
            let page: Page<T> = self.get(&url)?;
            out.extend(page.items);
            next = page.next;
        }
        Ok(out)
    }

    /// Play `uris` (track URIs) starting at `offset` on our Soloist device.
    /// Errors with `DEVICE_MISSING` if Spotify doesn't list the device.
    pub fn play_on_device(&self, device_name: &str, uris: &[String], offset: usize) -> Result<(), String> {
        #[derive(Deserialize)]
        struct Device {
            id: Option<String>,
            name: String,
        }
        #[derive(Deserialize)]
        struct Devices {
            devices: Vec<Device>,
        }
        let devices: Devices = self.get("me/player/devices")?;
        let id = devices
            .devices
            .into_iter()
            .find(|d| d.name == device_name)
            .and_then(|d| d.id)
            .ok_or(DEVICE_MISSING)?;
        self.agent
            .put(&format!("{BASE}me/player/play?device_id={id}"))
            .header("Authorization", &format!("Bearer {}", self.bearer()?))
            .send_json(serde_json::json!({"uris": uris, "offset": {"position": offset}}))
            .map_err(|e| format!("Play failed: {e}"))?;
        Ok(())
    }

    pub fn search(&self, query: &str) -> Result<SearchResults, String> {
        #[derive(Deserialize)]
        struct R {
            tracks: Option<Page<Value>>,
            albums: Option<Page<Option<Album>>>,
            playlists: Option<Page<Option<Playlist>>>,
        }
        let q = urlencoding::encode(query);
        let r: R = self.get(&format!("search?q={q}&type=track,album,playlist&limit=10"))?;
        Ok(SearchResults {
            tracks: parse_tracks(r.tracks.map(|p| p.items).unwrap_or_default()),
            albums: r.albums.map(|p| p.items.into_iter().flatten().collect()).unwrap_or_default(),
            playlists: r
                .playlists
                .map(|p| p.items.into_iter().flatten().collect())
                .unwrap_or_default(),
        })
    }

    /// Your Spotify user id.
    pub fn me(&self) -> Result<String, String> {
        let v: Value = self.get("me")?;
        v["id"].as_str().map(String::from).ok_or_else(|| "GET me: no user id".into())
    }

    /// Is this track in Liked Songs?
    pub fn is_liked(&self, uri: &str) -> Result<bool, String> {
        let v: Vec<bool> = self.get(&format!("me/library/contains?uris={}", urlencoding::encode(uri)))?;
        Ok(v.first() == Some(&true))
    }

    /// Add to or remove from Liked Songs.
    pub fn set_liked(&self, uri: &str, on: bool) -> Result<(), String> {
        let bearer = self.edit_bearer()?;
        let url = format!("{BASE}me/library?uris={}", urlencoding::encode(uri));
        if on {
            self.agent.put(&url).header("Authorization", &bearer).send_empty()
        } else {
            self.agent.delete(&url).header("Authorization", &bearer).call()
        }
        .map_err(|e| format!("Couldn't change Liked Songs: {e}"))?;
        Ok(())
    }

    pub fn add_to_playlist(&self, playlist_id: &str, uri: &str) -> Result<(), String> {
        self.agent
            .post(&format!("{BASE}playlists/{playlist_id}/items"))
            .header("Authorization", &self.edit_bearer()?)
            .send_json(serde_json::json!({"uris": [uri]}))
            .map_err(|e| format!("Couldn't add to the playlist: {e}"))?;
        Ok(())
    }

    /// Authorization header for changes; `NEEDS_LOGIN` if the login doesn't allow them.
    fn edit_bearer(&self) -> Result<String, String> {
        let bearer = self.bearer()?;
        if !self.token.lock().unwrap().can_edit() {
            return Err(NEEDS_LOGIN.into());
        }
        Ok(format!("Bearer {bearer}"))
    }

    pub fn saved_tracks(&self) -> Result<Vec<Track>, String> {
        let items: Vec<Value> = self.get_all("me/tracks?limit=50")?;
        Ok(parse_tracks(items.into_iter().map(|i| with_added_at(i, "track")).collect()))
    }

    /// Your most played tracks. `range`: short_term (~4 weeks), medium_term (~6 months),
    /// long_term (~1 year).
    pub fn top_tracks(&self, range: &str) -> Result<Vec<Track>, String> {
        // Spotify sometimes answers 502 to limit=50 (seen for short_term); 20 still works.
        let url = |n| format!("me/top/tracks?limit={n}&time_range={range}");
        let p: Page<Value> = self.get(&url(50)).or_else(|_| self.get(&url(20)))?;
        Ok(parse_tracks(p.items))
    }

    /// Last 50 played tracks, newest first (repeats removed).
    pub fn recently_played(&self) -> Result<Vec<Track>, String> {
        let p: Page<Value> = self.get("me/player/recently-played?limit=50")?;
        let mut tracks = parse_tracks(p.items.into_iter().map(|mut i| i["track"].take()).collect());
        let mut seen = std::collections::HashSet::new();
        tracks.retain(|t| seen.insert(t.id.clone()));
        Ok(tracks)
    }

    pub fn playlists(&self) -> Result<Vec<Playlist>, String> {
        let items: Vec<Option<Playlist>> = self.get_all("me/playlists?limit=50")?;
        Ok(items.into_iter().flatten().collect())
    }

    /// The playlist's current version id (cheap way to see if it changed).
    pub fn playlist_snapshot(&self, id: &str) -> Result<Option<String>, String> {
        let v: Value = self.get(&format!("playlists/{id}?fields=snapshot_id"))?;
        Ok(v["snapshot_id"].as_str().map(String::from))
    }

    pub fn playlist_tracks(&self, id: &str) -> Result<Vec<Track>, String> {
        let items: Vec<Value> =
            self.get_all(&format!("playlists/{id}/items?limit=50&additional_types=track"))?;
        // Newer API uses "item", older "track".
        Ok(parse_tracks(
            items
                .into_iter()
                .map(|i| {
                    let key = if i["item"].is_null() { "track" } else { "item" };
                    with_added_at(i, key)
                })
                .collect(),
        ))
    }

    pub fn album_tracks(&self, album: &Album) -> Result<Vec<Track>, String> {
        let items: Vec<Value> = self.get_all(&format!("albums/{}/tracks?limit=50", album.id))?;
        let mut tracks = parse_tracks(items);
        // Album track objects have no album field: fill it in for cover art.
        for t in &mut tracks {
            t.album = Some(album.clone());
        }
        Ok(tracks)
    }
}

/// Take the track out of a `{ "added_at": .., "<key>": track }` wrapper, keeping `added_at`.
fn with_added_at(mut wrapper: Value, key: &str) -> Value {
    let mut track = wrapper[key].take();
    if track.is_object() {
        track["added_at"] = wrapper["added_at"].take();
    }
    track
}

/// Keep only playable Spotify tracks (skips local files, episodes, nulls).
fn parse_tracks(values: Vec<Value>) -> Vec<Track> {
    values
        .into_iter()
        .filter(|v| v["type"] == "track" && v["is_local"] != true)
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_tracks_skips_unplayable() {
        let t = |id: Value, typ: &str, local: bool| {
            json!({"id": id, "name": "n", "type": typ, "is_local": local, "duration_ms": 1,
                   "artists": [{"name": "a"}, {"name": "b"}]})
        };
        let tracks = parse_tracks(vec![
            t(json!("abc"), "track", false),
            t(json!(null), "track", true),
            t(json!("ep"), "episode", false),
            Value::Null,
        ]);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "abc");
        assert_eq!(tracks[0].artists(), "a, b");
    }

    #[test]
    fn album_images_can_be_null() {
        let a: Album = serde_json::from_value(json!({"id": "x", "name": "n", "images": null})).unwrap();
        assert!(a.images.is_empty());
    }

    #[test]
    fn keeps_added_at() {
        let w = json!({"added_at": "2026-01-02T00:00:00Z", "track": {"id": "x"}});
        assert_eq!(with_added_at(w, "track")["added_at"], "2026-01-02T00:00:00Z");
    }

    #[test]
    fn playlist_null_images() {
        let p: Playlist = serde_json::from_value(json!({"id": "x", "name": "y", "images": null})).unwrap();
        assert!(p.images.is_empty());
    }
}
