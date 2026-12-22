//! Web API login: OAuth "authorization code + PKCE" with your own Client ID.
//! Browser redirects to http://127.0.0.1:8888/login, we catch the code there.
//! Token is stored in `%APPDATA%\tonegem\token.json` (see config.rs).

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const REDIRECT: &str = "http://127.0.0.1:8888/login";
const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
/// Permissions requested. Add one here if a new endpoint needs it (then log in again).
const SCOPES: &str = "user-read-private user-library-read playlist-read-private \
    playlist-read-collaborative user-read-playback-state user-modify-playback-state \
    user-top-read user-read-recently-played user-library-modify playlist-modify-public \
    playlist-modify-private";
/// Needed to save songs and edit playlists (added in 0.5; older logins lack them).
const EDIT_SCOPES: [&str; 3] = ["user-library-modify", "playlist-modify-public", "playlist-modify-private"];

#[derive(Clone, Serialize, Deserialize)]
pub struct Token {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unix seconds.
    pub expires_at: u64,
    /// Permissions Spotify granted (space separated). None in tokens from before 0.5.
    #[serde(default)]
    pub scope: Option<String>,
}

impl Token {
    pub fn is_expired(&self) -> bool {
        now() + 60 >= self.expires_at
    }
    /// May save songs and edit playlists.
    pub fn can_edit(&self) -> bool {
        let scope = self.scope.as_deref().unwrap_or_default();
        EDIT_SCOPES.iter().all(|s| scope.split(' ').any(|g| g == *s))
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
}

fn random_string(len: usize) -> String {
    let mut buf = vec![0u8; len];
    getrandom::fill(&mut buf).expect("OS random generator");
    URL_SAFE_NO_PAD.encode(buf)
}

/// POST to the token endpoint. Has a timeout, because ureq has none by default.
fn token_request<const N: usize>(form: [(&str, &str); N]) -> Result<TokenResponse, ureq::Error> {
    ureq::post(TOKEN_URL)
        .config()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .send_form(form)?
        .body_mut()
        .read_json()
}

/// Blocking: opens the browser and waits (max 5 min) for the redirect.
pub fn login(client_id: &str) -> Result<Token, String> {
    let verifier = random_string(48);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_string(12);
    let url = format!(
        "https://accounts.spotify.com/authorize?response_type=code&client_id={}&redirect_uri={}\
         &code_challenge_method=S256&code_challenge={challenge}&state={state}&scope={}",
        urlencoding::encode(client_id),
        urlencoding::encode(REDIRECT),
        urlencoding::encode(SCOPES),
    );

    let listener = TcpListener::bind("127.0.0.1:8888")
        .map_err(|e| format!("Port 8888 busy ({e}). Close other apps using it."))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    open::that(&url).map_err(|e| format!("Failed to open browser: {e}"))?;
    let code = wait_for_code(&listener, &state)?;

    let r = token_request([
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", REDIRECT),
        ("client_id", client_id),
        ("code_verifier", verifier.as_str()),
    ])
    .map_err(|e| format!("Token exchange failed: {e}"))?;
    Ok(Token {
        access_token: r.access_token,
        refresh_token: r.refresh_token,
        expires_at: now() + r.expires_in,
        scope: r.scope,
    })
}

/// New access token from the refresh token (no browser).
pub fn refresh(client_id: &str, old: &Token) -> Result<Token, String> {
    let rt = old.refresh_token.as_deref().ok_or("No refresh token")?;
    let r = token_request([("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", client_id)])
        .map_err(|e| match e {
            // Spotify rejected the refresh token itself.
            ureq::Error::StatusCode(400..=401) => "Spotify login expired. Please log out and log in again.".into(),
            e => format!("Can't reach Spotify: {e}"),
        })?;
    Ok(Token {
        access_token: r.access_token,
        // Spotify may rotate the refresh token, or omit it (old one stays valid).
        refresh_token: r.refresh_token.or_else(|| old.refresh_token.clone()),
        expires_at: now() + r.expires_in,
        scope: r.scope.or_else(|| old.scope.clone()),
    })
}

fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let _ = stream.set_nonblocking(false);
        // Browsers may open idle "preconnect" sockets: don't wait on them forever.
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut line = String::new();
        let _ = BufReader::new(&stream).read_line(&mut line);
        // "GET /login?code=...&state=... HTTP/1.1"; other requests (favicon) are ignored.
        let Some(query) = line.split_whitespace().nth(1).and_then(|p| p.strip_prefix("/login?")) else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            continue;
        };
        let result = parse_callback(query, state);
        let body = match &result {
            Ok(_) => "Tonegem: logged in. You can close this tab.",
            Err(_) => "Tonegem: login failed. Go back to the app.",
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        return result;
    }
    Err("Login timed out".into())
}

fn parse_callback(query: &str, state: &str) -> Result<String, String> {
    let get = |k: &str| {
        query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).map(|v| {
            urlencoding::decode(v).map(|s| s.into_owned()).unwrap_or_default()
        })
    };
    if let Some(e) = get("error") {
        return Err(format!("Spotify said: {e}"));
    }
    if get("state").as_deref() != Some(state) {
        return Err("Login state mismatch, try again".into());
    }
    get("code").ok_or_else(|| "No code in redirect".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_parsing() {
        assert_eq!(parse_callback("code=abc&state=xyz", "xyz").unwrap(), "abc");
        assert!(parse_callback("code=abc&state=bad", "xyz").is_err());
        assert!(parse_callback("error=access_denied&state=xyz", "xyz").is_err());
    }
}
