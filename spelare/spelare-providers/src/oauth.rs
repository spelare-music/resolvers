//! OAuth authentication for Spotify, adapted from psst
//! This provides OAuth-based login flow similar to psst

use anyhow::{Context, Result};
use oauth2::{
    basic::{BasicClient, BasicErrorResponseType},
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, EndpointNotSet, EndpointSet, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, RefreshToken, RequestTokenError, Scope, TokenResponse, TokenUrl,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    time::{Duration, Instant},
};
use url::Url;

// Client ID of the official Web Spotify front-end (from psst)
const CLIENT_ID: &str = "65b708073fc0480ea92a077233ca87bd";

// All scopes we could possibly require (from psst)
const ACCESS_SCOPES: &str = "streaming,user-read-email,user-read-private,playlist-read-private,playlist-read-collaborative,playlist-modify-public,playlist-modify-private,user-follow-modify,user-follow-read,user-library-read,user-library-modify,user-top-read,user-read-recently-played";

pub const REDIRECT_PORT: u16 = 8888;
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300); // 5 minutes

pub fn generate_auth_url() -> (String, PkceCodeVerifier, CsrfToken) {
    let client = create_spotify_oauth_client(REDIRECT_PORT);
    let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();

    let (auth_url, state) = client
        .authorize_url(CsrfToken::new_random)
        .add_scopes(get_scopes())
        .set_pkce_challenge(pkce_challenge)
        .url();

    (auth_url.to_string(), pkce_verifier, state)
}

/// Token response containing access token, refresh token, and expiry information
#[derive(Debug, Clone)]
pub struct TokenInfo {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<u64>, // Expiry in seconds from now
}

pub async fn exchange_code_for_token(
    code: AuthorizationCode,
    pkce_verifier: PkceCodeVerifier,
) -> Result<TokenInfo> {
    let client = create_spotify_oauth_client(REDIRECT_PORT);
    let http = token_http_client()?;

    let token_response = client
        .exchange_code(code)
        .set_pkce_verifier(pkce_verifier)
        .request_async(&http)
        .await
        .context("Failed to exchange code for token")?;

    let access_token = token_response.access_token().secret().to_string();
    let refresh_token = token_response
        .refresh_token()
        .map(|rt| rt.secret().to_string());
    let expires_in = token_response.expires_in().map(|d| d.as_secs());

    Ok(TokenInfo {
        access_token,
        refresh_token,
        expires_in,
    })
}

/// Refresh an access token. Returns `None` when Spotify rejects the refresh grant.
pub async fn refresh_access_token(refresh_token: &str) -> Result<Option<TokenInfo>> {
    let client = create_spotify_oauth_client(REDIRECT_PORT);
    let http = token_http_client()?;
    let refresh_token = RefreshToken::new(refresh_token.to_string());

    let response = client
        .exchange_refresh_token(&refresh_token)
        .request_async(&http)
        .await;
    let token_response = match response {
        Err(RequestTokenError::ServerResponse(ref error))
            if error.error() == &BasicErrorResponseType::InvalidGrant =>
        {
            return Ok(None);
        }
        response => response.context("Failed to refresh access token")?,
    };

    let access_token = token_response.access_token().secret().to_string();
    let refresh_token = token_response
        .refresh_token()
        .map(|rt| rt.secret().to_string())
        .or(Some(refresh_token.secret().to_string())); // Use new refresh token or keep old one
    let expires_in = token_response.expires_in().map(|d| d.as_secs());

    Ok(Some(TokenInfo {
        access_token,
        refresh_token,
        expires_in,
    }))
}

pub fn get_authcode_listener(
    listener: TcpListener,
    timeout: Duration,
    expected_state: &CsrfToken,
) -> Result<AuthorizationCode> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            anyhow::bail!("Spotify sign-in timed out");
        }

        let (mut stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(remaining.min(Duration::from_millis(25)));
                continue;
            }
            Err(error) => return Err(error).context("Could not receive Spotify sign-in callback"),
        };

        stream.set_nonblocking(false)?;
        let io_timeout = remaining.min(Duration::from_secs(2));
        stream.set_read_timeout(Some(io_timeout))?;
        stream.set_write_timeout(Some(io_timeout))?;
        let mut line = String::new();
        let mut reader = BufReader::new(&mut stream).take(8192);
        if reader.read_line(&mut line).is_err() || !line.ends_with('\n') {
            continue;
        }
        match parse_callback(&line, expected_state) {
            Some(Ok(code)) => {
                respond(&mut stream, "200 OK", "Return to Spelare to finish signing in.");
                return Ok(code);
            }
            Some(Err(error)) => {
                respond(&mut stream, "400 Bad Request", "Spotify sign-in was canceled or denied.");
                return Err(error);
            }
            None => respond(&mut stream, "400 Bad Request", "Return to the original Spotify sign-in page."),
        }
    }
}

fn parse_callback(
    line: &str,
    expected_state: &CsrfToken,
) -> Option<Result<AuthorizationCode>> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/login" {
        return None;
    }
    let mut values = url.query_pairs();
    if values.find(|(key, _)| key == "state")?.1 != expected_state.secret().as_str() {
        return None;
    }
    if url.query_pairs().any(|(key, _)| key == "error") {
        return Some(Err(anyhow::anyhow!("Spotify sign-in was canceled or denied")));
    }
    let code = url.query_pairs().find(|(key, value)| key == "code" && !value.is_empty())?.1;
    Some(Ok(AuthorizationCode::new(code.into_owned())))
}

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
        message.len(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_url_preserves_the_loopback_pkce_flow() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        use sha2::{Digest, Sha256};
        use std::collections::HashMap;

        let (url, verifier, state) = generate_auth_url();
        let url = Url::parse(&url).unwrap();
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("accounts.spotify.com"));
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:8888/login");
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["code_challenge_method"], "S256");
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.secret()));
        assert_eq!(params["code_challenge"], challenge);
        assert_eq!(params["state"], *state.secret());
        assert!(params["scope"].split_whitespace().any(|scope| scope == "streaming"));
    }

    #[test]
    fn callback_accepts_the_expected_path_and_state() {
        let expected = CsrfToken::new("fixture-state".to_owned());
        let callback = parse_callback("GET /login?code=fixture-code&state=fixture-state HTTP/1.1", &expected);
        assert_eq!(callback.unwrap().unwrap().secret(), "fixture-code");
        assert!(parse_callback("GET /favicon.ico HTTP/1.1", &expected).is_none());
        assert!(parse_callback("GET /login?code=fixture-code HTTP/1.1", &expected).is_none());
        assert!(parse_callback("GET /login?state=fixture-state&error=access_denied HTTP/1.1", &expected).unwrap().is_err());
    }
}

pub fn configured_client_id() -> Option<String> {
    std::env::var("SPELARE_SPOTIFY_CLIENT_ID").ok()
        .filter(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .filter(|id| id != CLIENT_ID)
}

fn token_http_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn create_spotify_oauth_client(
    redirect_port: u16,
) -> BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet> {
    let redirect_address = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), redirect_port);
    let redirect_uri = format!("http://{redirect_address}/login");

    BasicClient::new(ClientId::new(configured_client_id().unwrap_or_else(|| CLIENT_ID.to_owned())))
        .set_auth_uri(AuthUrl::new("https://accounts.spotify.com/authorize".to_string()).unwrap())
        .set_token_uri(TokenUrl::new("https://accounts.spotify.com/api/token".to_string()).unwrap())
        .set_redirect_uri(RedirectUrl::new(redirect_uri).expect("Invalid redirect URL"))
}

fn get_scopes() -> Vec<Scope> {
    ACCESS_SCOPES
        .split(',')
        .map(|s| Scope::new(s.trim().to_string()))
        .collect()
}
