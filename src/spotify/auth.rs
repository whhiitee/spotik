use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::config::StoredTokens;

const AUTH_ENDPOINT: &str = "https://accounts.spotify.com/authorize";
const TOKEN_ENDPOINT: &str = "https://accounts.spotify.com/api/token";

/// First-party desktop Client ID trusted by Spotify's `client-token` and `login5` audio servers.
#[cfg(feature = "librespot")]
pub const LIBRESPOT_CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";
#[cfg(feature = "librespot")]
pub const LIBRESPOT_REDIRECT_PORT: u16 = 8898;
#[cfg(feature = "librespot")]
pub const LIBRESPOT_REDIRECT_PATH: &str = "/login";

const SCOPES: &str = "\
user-read-private \
user-read-email \
user-library-read \
user-library-modify \
playlist-read-private \
playlist-read-collaborative \
user-read-playback-state \
user-modify-playback-state \
user-read-currently-playing \
user-read-recently-played \
streaming";

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: i64,
    scope: Option<String>,
}

fn generate_pkce_verifier() -> String {
    let mut bytes = [0u8; 64];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn compute_pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn generate_state() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// Runs a full OAuth 2.0 PKCE login flow via system browser and local loopback listener.
pub async fn login_pkce(
    client: &reqwest::Client,
    client_id: &str,
    port: u16,
) -> Result<StoredTokens> {
    let redirect = redirect_uri(port);
    login_pkce_custom(client, client_id, port, "/callback", &redirect, SCOPES).await
}

/// Runs OAuth 2.0 PKCE using Spotify's first-party desktop Client ID so `librespot` (`login5`)
/// accepts the resulting access token and caches reusable session credentials on disk.
#[cfg(feature = "librespot")]
pub async fn login_pkce_librespot(client: &reqwest::Client) -> Result<StoredTokens> {
    let redirect = format!("http://127.0.0.1:{LIBRESPOT_REDIRECT_PORT}{LIBRESPOT_REDIRECT_PATH}");
    login_pkce_custom(
        client,
        LIBRESPOT_CLIENT_ID,
        LIBRESPOT_REDIRECT_PORT,
        LIBRESPOT_REDIRECT_PATH,
        &redirect,
        "streaming",
    )
    .await
}

async fn login_pkce_custom(
    client: &reqwest::Client,
    client_id: &str,
    port: u16,
    expected_path: &str,
    redirect: &str,
    scopes: &str,
) -> Result<StoredTokens> {
    let client_id = client_id.trim();
    if client_id.is_empty() {
        bail!("Spotify Client ID is empty. Add it in Settings → Spotify Account.");
    }

    let verifier = generate_pkce_verifier();
    let challenge = compute_pkce_challenge(&verifier);
    let state = generate_state();

    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("Could not bind local OAuth callback port {port}"))?;

    let mut auth_url = Url::parse(AUTH_ENDPOINT)?;
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge)
        .append_pair("state", &state)
        .append_pair("scope", scopes);

    let url_str = auth_url.to_string();
    if let Err(e) = open::that(&url_str) {
        tracing::warn!("Could not auto-open browser: {e}");
    }

    // Wait up to 3 minutes for the browser callback.
    let code = tokio::time::timeout(
        std::time::Duration::from_secs(180),
        accept_oauth_code(listener, expected_path, &state),
    )
    .await
    .context("OAuth login timed out after 3 minutes")??;

    exchange_code(client, client_id, &code, redirect, &verifier).await
}

async fn accept_oauth_code(
    listener: TcpListener,
    expected_path: &str,
    expected_state: &str,
) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut buf = [0u8; 4096];
        let Ok(Ok(n)) = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            stream.read(&mut buf),
        )
        .await
        else {
            continue;
        };
        if n == 0 {
            continue;
        }
        let req = String::from_utf8_lossy(&buf[..n]);
        let first_line = req.lines().next().unwrap_or("");
        let path = first_line.split_whitespace().nth(1).unwrap_or("");
        let path_matches = path == expected_path
            || path
                .strip_prefix(expected_path)
                .map(|rest| rest.starts_with('?'))
                .unwrap_or(false);
        if !path_matches {
            let _ = stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .await;
            continue;
        }

        let full_url = format!("http://127.0.0.1{path}");
        let parsed = Url::parse(&full_url)?;
        let mut code = None;
        let mut state = None;
        let mut error = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.to_string()),
                "state" => state = Some(v.to_string()),
                "error" => error = Some(v.to_string()),
                _ => {}
            }
        }

        if let Some(err) = error {
            let safe_err = html_escape(&err);
            let body = format!(
                "<html><body style='background:#0c0c0e;color:#f5f5f7;font-family:Segoe UI,sans-serif;text-align:center;padding-top:18vh'>\
                <h2>Авторизация отменена</h2><p>{safe_err}</p><p>Эту вкладку можно закрыть.</p></body></html>"
            );
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            bail!("Ошибка авторизации Spotify: {err}");
        }

        if state.as_deref() != Some(expected_state) {
            let _ = stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                .await;
            bail!("OAuth state mismatch — please try signing in again.");
        }

        let code = code.context("Missing authorization code in callback")?;
        let body = "<html><body style='background:#0c0c0e;color:#f5f5f7;font-family:Segoe UI,sans-serif;text-align:center;padding-top:18vh'>\
            <h2 style='color:#1ed760'>Connected to Spotik</h2>\
            <p>You can close this browser tab and return to the app.</p></body></html>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        return Ok(code);
    }
}

async fn exchange_code(
    client: &reqwest::Client,
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<StoredTokens> {
    let resp = client
        .post(TOKEN_ENDPOINT)
        .form(&[
            ("client_id", client_id),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", code_verifier),
        ])
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        bail!("Token exchange failed ({status}): {text}");
    }

    let tr: TokenResponse = resp.json().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    Ok(StoredTokens {
        access_token: tr.access_token,
        refresh_token: tr.refresh_token,
        expires_at_unix: now + tr.expires_in,
        scope: tr.scope,
    })
}

pub async fn refresh_tokens(
    client: &reqwest::Client,
    client_id: &str,
    refresh_token: &str,
) -> Result<StoredTokens> {
    let resp = client
        .post(TOKEN_ENDPOINT)
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", client_id),
        ])
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        bail!("Token refresh failed ({status}): {text}");
    }

    let tr: TokenResponse = resp.json().await?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    Ok(StoredTokens {
        access_token: tr.access_token,
        refresh_token: tr
            .refresh_token
            .or_else(|| Some(refresh_token.to_string())),
        expires_at_unix: now + tr.expires_in,
        scope: tr.scope,
    })
}

fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escape_prevents_xss() {
        assert_eq!(
            html_escape("<script>alert('x\"&')</script>"),
            "&lt;script&gt;alert(&#x27;x&quot;&amp;&#x27;)&lt;/script&gt;"
        );
    }
}
