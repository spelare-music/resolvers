//! Tidal provider implementation using tidalrs
//!
//! This implementation uses cached OAuth tokens for API access and a PKCE login
//! flow for Max-capable sessions.

#![allow(deprecated)]

use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{Deserialize, Serialize};
use spelare_core::error::{Error, Result};
use spelare_core::types::*;
use spelare_core::Provider as ProviderTrait;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tidalrs::{Authz, SearchQuery, TidalClient};
use tokio::sync::Mutex;
use url::Url;

// Tidal API credentials
//
// IMPORTANT: If you get "missing field `subStatus`" or "error decoding response body" errors:
// 1. Verify credentials at https://developer.tidal.com - ensure they match exactly
// 2. Check that your app is active and approved in the Developer Dashboard
// 3. Ensure the client secret matches exactly (no extra spaces, correct encoding)
//
// The error typically means the API rejected the request (invalid credentials) but tidalrs
// tried to parse the error response as a success response, causing a deserialization error.
const CLIENT_ID: &str = "fX2JxdmntZWK0ixT";
const CLIENT_SECRET: &str = "1Nn9AfDAjxrgJFJbKNWLeAyKGVGmINuXPPLHVXAvxAg=";
const PKCE_CLIENT_ID: &str = "6BDSRdpK9hqEBTgU";
const PKCE_CLIENT_SECRET: &str = "xeuPmY7nbpZ9IIbLAcQ93shka1VNheUAqN6IcszjTG8=";
const PKCE_AUTHORIZE_URL: &str = "https://login.tidal.com/authorize";
const PKCE_REDIRECT_URI: &str = "https://tidal.com/android/login/auth";
const PKCE_TOKEN_SCOPE: &str = "r_usr+w_usr+w_sub";
const PLAYBACK_INFO_CACHE_TTL: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub enum TidalPlaybackSource {
    DirectUrl(String),
    DashManifest(String),
}

#[derive(Debug, Clone)]
pub struct TidalPlaybackInfo {
    pub source: TidalPlaybackSource,
    pub display_quality: String,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
}

#[derive(Debug, Clone)]
struct CachedPlaybackInfo {
    info: TidalPlaybackInfo,
    cached_at: Instant,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TidalDashPlaybackInfo {
    audio_quality: tidalrs::AudioQuality,
    #[serde(default)]
    bit_depth: Option<u32>,
    manifest: String,
    manifest_mime_type: String,
    #[serde(default)]
    sample_rate: Option<u32>,
}

impl TidalDashPlaybackInfo {
    fn unpack_manifest(&self) -> std::result::Result<String, base64::DecodeError> {
        let decoded = base64::engine::general_purpose::STANDARD.decode(self.manifest.as_bytes())?;

        Ok(String::from_utf8(decoded).expect("Failed to decode manifest, not UTF-8"))
    }
}

#[derive(Debug, Clone)]
struct PkceLoginContext {
    redirect_uri: String,
    code_verifier: String,
    code_challenge: String,
    client_unique_key: String,
}

#[derive(Debug, Deserialize)]
struct PkceTokenResponse {
    access_token: String,
    refresh_token: String,
    expires_in: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionResponse {
    user_id: u64,
    country_code: String,
}

fn create_tidal_client() -> TidalClient {
    // Create a custom reqwest client with a longer timeout (60 seconds)
    // The default timeout might be too short for large playlist fetches
    let reqwest_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    TidalClient::new(CLIENT_ID.to_string()).with_client(reqwest_client)
}

pub struct TidalProvider {
    client: Arc<Mutex<Option<TidalClient>>>,
    cache_dir: PathBuf,
    token_cache: crate::token_cache::TokenCache,
    authz: Arc<Mutex<Option<Authz>>>,
    auth_refresh: Mutex<()>,
    device_code: Arc<Mutex<Option<String>>>,
    pending_pkce: Arc<Mutex<Option<PkceLoginContext>>>,
    quality: Arc<Mutex<MusicQuality>>,
    playback_info_cache: Arc<std::sync::Mutex<HashMap<String, CachedPlaybackInfo>>>,
}

// Cached Authz structure for serialization
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedAuthz {
    access_token: String,
    refresh_token: String,
    user_id: u64,
    country_code: Option<String>,
    #[serde(default)]
    is_pkce: bool,
    /// Token expiry timestamp (Unix timestamp in seconds)
    /// None if expiry is unknown (for backward compatibility with old cached tokens)
    expires_at: Option<u64>,
}

impl From<&Authz> for CachedAuthz {
    fn from(authz: &Authz) -> Self {
        // Access Authz fields directly (they should be public)
        // If they're private, we'll need to use a different approach
        // For now, try accessing as fields
        CachedAuthz {
            access_token: authz.access_token.clone(),
            refresh_token: authz.refresh_token.clone(),
            user_id: authz.user_id,
            country_code: authz.country_code.clone(),
            is_pkce: false,
            expires_at: None, // Will be set when we get expires_in from token response
        }
    }
}

impl CachedAuthz {
    fn to_authz(&self) -> Authz {
        Authz::new(
            self.access_token.clone(),
            self.refresh_token.clone(),
            self.user_id,
            self.country_code.clone(),
        )
    }

    /// Check if the token is expired or will expire soon (within 5 minutes)
    fn is_expired(&self) -> bool {
        if let Some(expires_at) = self.expires_at {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let time_until_expiry = expires_at.saturating_sub(now);
            let is_expired = now + 300 >= expires_at;

            log::debug!(
                "Token expiry check: now={}, expires_at={}, time_until_expiry={}s ({} minutes), is_expired={}",
                now,
                expires_at,
                time_until_expiry,
                time_until_expiry / 60,
                is_expired
            );

            // Consider expired if within 5 minutes of expiry
            is_expired
        } else {
            // If no expiry info, assume not expired (for backward compatibility)
            log::debug!("Token expiry check: No expiry info available, assuming not expired");
            false
        }
    }
}

impl TidalProvider {
    fn create_pkce_client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }

    fn generate_pkce_context() -> PkceLoginContext {
        use rand::RngCore;
        use sha2::{Digest, Sha256};

        let mut verifier_bytes = [0_u8; 32];
        rand::thread_rng().fill_bytes(&mut verifier_bytes);

        let code_verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
        let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));

        let mut client_key_bytes = [0_u8; 8];
        rand::thread_rng().fill_bytes(&mut client_key_bytes);
        let client_unique_key = client_key_bytes
            .iter()
            .map(|byte| format!("{:02x}", byte))
            .collect();

        PkceLoginContext {
            redirect_uri: PKCE_REDIRECT_URI.to_string(),
            code_verifier,
            code_challenge,
            client_unique_key,
        }
    }

    fn build_pkce_authorize_url(context: &PkceLoginContext) -> Result<String> {
        let mut url = Url::parse(PKCE_AUTHORIZE_URL)
            .map_err(|e| Error::Authentication(format!("Invalid authorize URL: {}", e)))?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &context.redirect_uri)
            .append_pair("client_id", PKCE_CLIENT_ID)
            .append_pair("lang", "EN")
            .append_pair("appMode", "android")
            .append_pair("client_unique_key", &context.client_unique_key)
            .append_pair("code_challenge", &context.code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("restrict_signup", "true");
        Ok(url.to_string())
    }

    async fn open_browser(url: &str) {
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(url).output();
        }
        #[cfg(target_os = "windows")]
        {
            let _ = std::process::Command::new("cmd")
                .args(["/C", "start", url])
                .output();
        }
        #[cfg(target_os = "linux")]
        {
            let _ = std::process::Command::new("xdg-open").arg(url).output();
        }
    }

    async fn exchange_pkce_code(
        context: &PkceLoginContext,
        redirect_url: &str,
    ) -> Result<CachedAuthz> {
        let redirect = Url::parse(redirect_url)
            .map_err(|e| Error::Authentication(format!("Invalid Tidal redirect URL: {}", e)))?;
        let params: std::collections::HashMap<_, _> = redirect.query_pairs().into_owned().collect();

        if let Some(error) = params.get("error") {
            return Err(Error::Authentication(format!(
                "Tidal authorization failed: {}",
                error
            )));
        }

        if let Some(state) = params.get("state") {
            log::debug!("Received Tidal PKCE state: {}", state);
        }

        let code = params
            .get("code")
            .ok_or_else(|| Error::Authentication("Missing Tidal authorization code".to_string()))?;

        let token = Self::create_pkce_client()
            .post("https://auth.tidal.com/v1/oauth2/token")
            .form(&[
                ("code", code.as_str()),
                ("client_id", PKCE_CLIENT_ID),
                ("grant_type", "authorization_code"),
                ("redirect_uri", context.redirect_uri.as_str()),
                ("scope", PKCE_TOKEN_SCOPE),
                ("code_verifier", context.code_verifier.as_str()),
                ("client_unique_key", context.client_unique_key.as_str()),
            ])
            .send()
            .await
            .map_err(|e| {
                Error::Authentication(format!("Failed to exchange Tidal auth code: {}", e))
            })?;

        let status = token.status();
        let body = token.text().await.map_err(|e| {
            Error::Authentication(format!("Failed to read Tidal token response: {}", e))
        })?;
        if !status.is_success() {
            return Err(Error::Authentication(format!(
                "Tidal token exchange failed with status {}: {}",
                status, body
            )));
        }

        let token: PkceTokenResponse = serde_json::from_str(&body).map_err(|e| {
            Error::Authentication(format!("Failed to parse Tidal token response: {}", e))
        })?;

        let session = Self::create_pkce_client()
            .get("https://api.tidal.com/v1/sessions")
            .bearer_auth(&token.access_token)
            .send()
            .await
            .map_err(|e| Error::Authentication(format!("Failed to load Tidal session: {}", e)))?;
        let session_status = session.status();
        let session_body = session.text().await.map_err(|e| {
            Error::Authentication(format!("Failed to read Tidal session response: {}", e))
        })?;
        if !session_status.is_success() {
            return Err(Error::Authentication(format!(
                "Failed to fetch Tidal session details with status {}: {}",
                session_status, session_body
            )));
        }

        let session: SessionResponse = serde_json::from_str(&session_body).map_err(|e| {
            Error::Authentication(format!("Failed to parse Tidal session response: {}", e))
        })?;

        let expires_at = token.expires_in.map(|secs| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + secs
        });

        Ok(CachedAuthz {
            access_token: token.access_token,
            refresh_token: token.refresh_token,
            user_id: session.user_id,
            country_code: Some(session.country_code),
            is_pkce: true,
            expires_at,
        })
    }

    pub async fn start_pkce_authentication(&mut self) -> Result<String> {
        let context = Self::generate_pkce_context();
        let authorize_url = Self::build_pkce_authorize_url(&context)?;

        {
            let mut pending_pkce = self.pending_pkce.lock().await;
            *pending_pkce = Some(context.clone());
        }

        Self::open_browser(&authorize_url).await;

        Ok(authorize_url)
    }

    pub async fn finish_pkce_authentication(&mut self, redirect_url: String) -> Result<()> {
        let context = {
            let pending_pkce = self.pending_pkce.lock().await;
            pending_pkce.clone().ok_or_else(|| {
                Error::Authentication(
                    "No pending TIDAL login found. Start login again and paste the redirected URL."
                        .to_string(),
                )
            })?
        };

        let cached_authz = Self::exchange_pkce_code(&context, redirect_url.trim()).await?;
        let authz = cached_authz.to_authz();

        self.save_authz_to_file_with_expiry(&authz, cached_authz.expires_at, cached_authz.is_pkce)?;

        {
            let mut client_guard = self.client.lock().await;
            *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
        }
        {
            let mut authz_guard = self.authz.lock().await;
            *authz_guard = Some(authz);
        }
        {
            let mut pending_pkce = self.pending_pkce.lock().await;
            *pending_pkce = None;
        }

        Ok(())
    }

    fn map_quality_label(quality: tidalrs::AudioQuality) -> &'static str {
        match quality {
            tidalrs::AudioQuality::HiResLossless => "MAX",
            tidalrs::AudioQuality::Lossless => "Lossless",
            tidalrs::AudioQuality::High => "High",
            tidalrs::AudioQuality::Low => "Low",
        }
    }

    fn playback_info_cache_key(track_id: &str, quality: MusicQuality) -> String {
        format!("{}:{:?}", track_id, quality)
    }

    fn cached_playback_info(&self, cache_key: &str) -> Option<TidalPlaybackInfo> {
        let mut cache = self.playback_info_cache.lock().ok()?;
        if let Some(cached) = cache.get(cache_key) {
            if cached.cached_at.elapsed() <= PLAYBACK_INFO_CACHE_TTL {
                return Some(cached.info.clone());
            }
        }
        cache.remove(cache_key);
        None
    }

    fn store_playback_info_cache(&self, cache_key: String, info: TidalPlaybackInfo) {
        if let Ok(mut cache) = self.playback_info_cache.lock() {
            cache.insert(
                cache_key,
                CachedPlaybackInfo {
                    info,
                    cached_at: Instant::now(),
                },
            );
        }
    }

    fn parse_direct_url(playback_info: &TidalDashPlaybackInfo) -> Result<Option<String>> {
        if !playback_info
            .manifest_mime_type
            .contains("application/vnd.tidal.bts")
        {
            return Ok(None);
        }

        let manifest = playback_info.unpack_manifest().map_err(|e| {
            Error::Provider(format!("Failed to decode Tidal stream manifest: {}", e))
        })?;
        let value: serde_json::Value = serde_json::from_str(&manifest)
            .map_err(|e| Error::Provider(format!("Failed to parse Tidal BTS manifest: {}", e)))?;
        Ok(value
            .get("urls")
            .and_then(|urls| urls.as_array())
            .and_then(|urls| urls.first())
            .and_then(|url| url.as_str())
            .map(|url| url.to_string()))
    }

    /// Construct a Tidal cover art URL from a UUID
    /// Format: https://resources.tidal.com/images/{first8}/{next4}/{next4}/{next4}/{rest}/1280x1280.jpg
    /// Example: 756221c2-ee7a-4fff-8e64-52fe514be2e7 ->
    ///          https://resources.tidal.com/images/756221c2/ee7a/4fff/8e64/52fe514be2e7/1280x1280.jpg
    pub fn format_tidal_cover_url(cover_id: &str, size: &str) -> String {
        // Remove dashes from UUID
        let uuid = cover_id.replace('-', "");

        // Split UUID into parts: first 8 chars, then 4, 4, 4, then the rest
        if uuid.len() >= 20 {
            let part1 = &uuid[0..8];
            let part2 = &uuid[8..12];
            let part3 = &uuid[12..16];
            let part4 = &uuid[16..20];
            let part5 = &uuid[20..];
            format!(
                "https://resources.tidal.com/images/{}/{}/{}/{}/{}/{}.jpg",
                part1, part2, part3, part4, part5, size
            )
        } else {
            // Fallback for invalid UUID format
            format!(
                "https://resources.tidal.com/images/{}/{}.jpg",
                cover_id, size
            )
        }
    }

    /// Construct a Tidal artist picture URL from a UUID
    /// Format: https://resources.tidal.com/images/{first8}/{next4}/{next4}/{next4}/{rest}/750x750.jpg
    /// Similar to album covers but for artist pictures
    fn format_tidal_artist_picture_url(picture_id: &str, size: &str) -> String {
        // Remove dashes from UUID
        let uuid = picture_id.replace('-', "");

        // Split UUID into parts: first 8 chars, then 4, 4, 4, then the rest
        if uuid.len() >= 20 {
            let part1 = &uuid[0..8];
            let part2 = &uuid[8..12];
            let part3 = &uuid[12..16];
            let part4 = &uuid[16..20];
            let part5 = &uuid[20..];
            format!(
                "https://resources.tidal.com/images/{}/{}/{}/{}/{}/{}.jpg",
                part1, part2, part3, part4, part5, size
            )
        } else {
            // Fallback for invalid UUID format
            format!(
                "https://resources.tidal.com/images/{}/{}.jpg",
                picture_id, size
            )
        }
    }

    /// Construct a Tidal playlist cover art URL from a UUID
    /// Format: https://resources.tidal.com/images/{first8}/{next4}/{next4}/{next4}/{rest}/{size}.jpg
    /// Example: 2455e3c8-f47f-476e-a23e-78ac8cc43be3 ->
    ///          https://resources.tidal.com/images/2455e3c8/f47f/476e/a23e/78ac8cc43be3/160x160.jpg
    pub fn format_tidal_playlist_cover_url(cover_id: &str, size: &str) -> String {
        // Remove dashes from UUID
        let uuid = cover_id.replace('-', "");

        // Split UUID into parts: first 8 chars, then 4, 4, 4, then the rest
        if uuid.len() >= 20 {
            let part1 = &uuid[0..8];
            let part2 = &uuid[8..12];
            let part3 = &uuid[12..16];
            let part4 = &uuid[16..20];
            let part5 = &uuid[20..];
            format!(
                "https://resources.tidal.com/images/{}/{}/{}/{}/{}/{}.jpg",
                part1, part2, part3, part4, part5, size
            )
        } else {
            // Fallback for invalid UUID format
            format!(
                "https://resources.tidal.com/images/{}/{}.jpg",
                cover_id, size
            )
        }
    }

    /// Refresh an access token using a refresh token
    async fn refresh_access_token(
        refresh_token: &str,
        is_pkce: bool,
    ) -> Result<(String, String, Option<u64>)> {
        use base64::{engine::general_purpose, Engine as _};

        // Create basic auth header
        let credentials = if is_pkce {
            format!("{}:{}", PKCE_CLIENT_ID, PKCE_CLIENT_SECRET)
        } else {
            format!("{}:{}", CLIENT_ID, CLIENT_SECRET)
        };
        let encoded = general_purpose::STANDARD.encode(credentials.as_bytes());

        let client = reqwest::Client::new();
        let response = client
            .post("https://auth.tidal.com/v1/oauth2/token")
            .header("Authorization", format!("Basic {}", encoded))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(Self::refresh_token_form_body(refresh_token))
            .send()
            .await
            .map_err(|e| Error::Authentication(format!("Failed to refresh token: {}", e)))?;

        let status = response.status();
        let response_body = response.text().await.map_err(|e| {
            Error::Authentication(format!("Failed to read refresh response: {}", e))
        })?;

        if !status.is_success() {
            return Err(Error::Authentication(format!(
                "Token refresh failed with status {}: {}",
                status, response_body
            )));
        }

        // Parse the response
        let json_value: serde_json::Value = serde_json::from_str(&response_body).map_err(|e| {
            Error::Authentication(format!(
                "Failed to parse refresh response: {} - {}",
                e, response_body
            ))
        })?;

        let access_token = json_value
            .get("access_token")
            .and_then(|t| t.as_str())
            .ok_or_else(|| {
                Error::Authentication("Missing access_token in refresh response".to_string())
            })?
            .to_string();

        // New refresh token (may or may not be present, use old one if not)
        let new_refresh_token = json_value
            .get("refresh_token")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| refresh_token.to_string());

        // Get expires_in (in seconds)
        let expires_in = json_value
            .get("expires_in")
            .and_then(|e| e.as_u64())
            .map(|secs| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + secs
            });

        Ok((access_token, new_refresh_token, expires_in))
    }

    fn refresh_token_form_body(refresh_token: &str) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("refresh_token", refresh_token)
            .finish()
    }

    fn cached_authz_path(&self) -> PathBuf {
        self.cache_dir.join("tidal_authz.json")
    }

    fn clear_cached_auth_files(&self) {
        let authz_path = self.cached_authz_path();
        if authz_path.exists() {
            if let Err(error) = std::fs::remove_file(&authz_path) {
                log::warn!(
                    "Failed to remove invalid Tidal cache file {:?}: {}",
                    authz_path,
                    error
                );
            }
        }

        if let Err(error) = self.token_cache.remove("Tidal") {
            log::warn!("Failed to remove Tidal token cache: {}", error);
        }
    }

    async fn clear_auth_state(&self) {
        {
            let mut client_guard = self.client.lock().await;
            *client_guard = None;
        }

        {
            let mut authz_guard = self.authz.lock().await;
            *authz_guard = None;
        }
    }

    async fn clear_auth_state_and_cache(&self) {
        self.clear_auth_state().await;
        self.clear_cached_auth_files();
    }

    async fn install_cached_authz(&self, cached_authz: &CachedAuthz) {
        let authz = cached_authz.to_authz();

        {
            let mut client_guard = self.client.lock().await;
            *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
        }

        {
            let mut authz_guard = self.authz.lock().await;
            *authz_guard = Some(authz);
        }
    }

    async fn refresh_cached_authz(&self, cached_authz: &mut CachedAuthz) -> Result<()> {
        if cached_authz.refresh_token.trim().is_empty() {
            self.clear_auth_state_and_cache().await;
            return Err(Error::Authentication(
                "Tidal session expired and no refresh token is available".to_string(),
            ));
        }

        let (new_access_token, new_refresh_token, expires_at) =
            Self::refresh_access_token(&cached_authz.refresh_token, cached_authz.is_pkce).await?;

        cached_authz.access_token = new_access_token;
        cached_authz.refresh_token = new_refresh_token;
        cached_authz.expires_at = expires_at;

        let authz = cached_authz.to_authz();
        self.save_authz_to_file_with_expiry(&authz, expires_at, cached_authz.is_pkce)?;
        self.install_cached_authz(cached_authz).await;

        Ok(())
    }

    async fn force_refresh_cached_authz(&self, rejected_token: &str) -> Result<()> {
        let _refresh = self.auth_refresh.lock().await;
        let result = async {
            let cached_authz_str = self.load_cached_authz_from_file()?.ok_or_else(|| {
                Error::Authentication("No cached Tidal session found".to_string())
            })?;

            let mut cached_authz: CachedAuthz =
                serde_json::from_str(&cached_authz_str).map_err(|e| {
                    Error::Authentication(format!("Failed to parse cached authz: {}", e))
                })?;

            if cached_authz.access_token != rejected_token && !cached_authz.is_expired() {
                return Ok(());
            }
            self.refresh_cached_authz(&mut cached_authz).await
        }
        .await;

        if let Err(error) = result {
            self.clear_auth_state_and_cache().await;
            return Err(error);
        }

        Ok(())
    }

    /// Make a direct HTTP request to the Tidal token endpoint to see the raw response
    /// Includes r_usr w_usr w_sub scopes for user playlist access, user data, and subscription management
    async fn make_direct_authorize_request(device_code: &str) -> Result<String> {
        use base64::{engine::general_purpose, Engine as _};

        // Create basic auth header
        let credentials = format!("{}:{}", CLIENT_ID, CLIENT_SECRET);
        let encoded = general_purpose::STANDARD.encode(credentials.as_bytes());

        // Request r_usr w_usr w_sub scopes for user playlist access, user data, and subscription management
        let scope = "r_usr w_usr w_sub";

        let client = reqwest::Client::new();
        let response = client
            .post("https://auth.tidal.com/v1/oauth2/token")
            .header("Authorization", format!("Basic {}", encoded))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(format!(
                "grant_type=urn:ietf:params:oauth:grant-type:device_code&device_code={}&scope={}",
                device_code, scope
            ))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to make request: {}", e)))?;

        let status = response.status();
        let response_body = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read response: {}", e)))?;

        log::debug!(
            "[TIDAL AUTH DEBUG] Direct HTTP request - Status: {}, Body: {}",
            status,
            response_body
        );

        Ok(response_body)
    }

    /// Make a direct HTTP request to the Tidal device authorization endpoint with scopes
    /// This allows us to request r_usr w_usr w_sub scopes which are needed for user playlists, user data, and subscription management
    async fn make_direct_device_authorization_request() -> Result<serde_json::Value> {
        use base64::{engine::general_purpose, Engine as _};

        // Create basic auth header
        let credentials = format!("{}:{}", CLIENT_ID, CLIENT_SECRET);
        let encoded = general_purpose::STANDARD.encode(credentials.as_bytes());

        // Request r_usr w_usr w_sub scopes for user playlist access, user data, and subscription management
        let scope = "r_usr w_usr w_sub";

        let client = reqwest::Client::new();
        let response = client
            .post("https://auth.tidal.com/v1/oauth2/device_authorization")
            .header("Authorization", format!("Basic {}", encoded))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(format!("scope={}", scope))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to make request: {}", e)))?;

        let status = response.status();
        let response_body = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read response: {}", e)))?;

        log::debug!(
            "[TIDAL AUTH DEBUG] Direct device authorization request - Status: {}, Body: {}",
            status,
            response_body
        );

        if !status.is_success() {
            return Err(Error::Authentication(format!(
                "Device authorization failed: {} - {}",
                status, response_body
            )));
        }

        serde_json::from_str(&response_body).map_err(|e| {
            Error::Authentication(format!(
                "Failed to parse device authorization response: {} - {}",
                e, response_body
            ))
        })
    }

    pub fn new(cache_dir: PathBuf) -> Self {
        let token_cache = crate::token_cache::TokenCache::new(cache_dir.join("tokens"));
        Self {
            client: Arc::new(Mutex::new(None)),
            cache_dir,
            token_cache,
            authz: Arc::new(Mutex::new(None)),
            auth_refresh: Mutex::new(()),
            device_code: Arc::new(Mutex::new(None)),
            pending_pkce: Arc::new(Mutex::new(None)),
            quality: Arc::new(Mutex::new(MusicQuality::VeryHigh)),
            playback_info_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    /// Check if we have a valid cached token (without loading it into memory)
    pub fn has_valid_cached_token(&self) -> bool {
        if let Ok(Some(cached)) = self.token_cache.load("Tidal") {
            !cached.is_expired()
        } else {
            false
        }
    }

    /// Load cached Authz token and restore client if valid
    /// Automatically refreshes token if expired
    async fn load_cached_authz(&mut self) -> Result<bool> {
        let Some(cached_authz_str) = self.load_cached_authz_from_file()? else {
            return Ok(false);
        };

        let mut cached_authz: CachedAuthz = match serde_json::from_str(&cached_authz_str) {
            Ok(cached_authz) => cached_authz,
            Err(error) => {
                log::warn!("Failed to parse cached Tidal authz: {}", error);
                self.clear_auth_state_and_cache().await;
                return Ok(false);
            }
        };

        log::debug!(
            "Checking cached authz expiry: user_id={}, expires_at={:?}",
            cached_authz.user_id,
            cached_authz.expires_at
        );

        if cached_authz.is_expired() {
            log::info!("Cached Tidal token expired, attempting refresh...");
            match self.refresh_cached_authz(&mut cached_authz).await {
                Ok(()) => {
                    log::info!("Successfully refreshed Tidal access token and restored session");
                    log::debug!("New token expires_at={:?}", cached_authz.expires_at);
                }
                Err(error) => {
                    log::error!(
                        "Failed to refresh expired Tidal token: {}. Re-authentication is required.",
                        error
                    );
                    self.clear_auth_state_and_cache().await;
                    return Ok(false);
                }
            }
        } else {
            log::debug!("Cached token is still valid, restoring in-memory Tidal client");
            self.install_cached_authz(&cached_authz).await;
        }

        log::info!("Restored Tidal client from cached authz");
        Ok(true)
    }

    /// Load cached Authz from file
    fn load_cached_authz_from_file(&self) -> Result<Option<String>> {
        let authz_path = self.cached_authz_path();
        if !authz_path.exists() {
            return Ok(None);
        }
        std::fs::read_to_string(&authz_path)
            .map(Some)
            .map_err(|e| Error::Authentication(format!("Failed to read cached authz: {}", e)))
    }

    /// Save Authz to cache file
    fn save_authz_to_file(&self, authz: &Authz) -> Result<()> {
        self.save_authz_to_file_with_expiry(authz, None, false)
    }

    /// Save Authz to cache file with expiry information
    fn save_authz_to_file_with_expiry(
        &self,
        authz: &Authz,
        expires_at: Option<u64>,
        is_pkce: bool,
    ) -> Result<()> {
        let authz_path = self.cached_authz_path();
        log::debug!(
            "Saving authz to cache: path={:?}, user_id={}, expires_at={:?}",
            authz_path,
            authz.user_id,
            expires_at
        );

        std::fs::create_dir_all(&self.cache_dir).map_err(|e| {
            log::error!("Failed to create cache dir {:?}: {}", self.cache_dir, e);
            Error::Authentication(format!("Failed to create cache dir: {}", e))
        })?;

        let mut cached_authz = CachedAuthz::from(authz);
        cached_authz.expires_at = expires_at;
        cached_authz.is_pkce = is_pkce;

        log::debug!(
            "Serializing cached authz: user_id={}, expires_at={:?}",
            cached_authz.user_id,
            cached_authz.expires_at
        );

        let content = serde_json::to_string_pretty(&cached_authz).map_err(|e| {
            log::error!("Failed to serialize authz: {}", e);
            Error::Authentication(format!("Failed to serialize authz: {}", e))
        })?;

        log::debug!("Writing authz cache file, size={} bytes", content.len());

        std::fs::write(&authz_path, content).map_err(|e| {
            log::error!("Failed to write authz cache to {:?}: {}", authz_path, e);
            Error::Authentication(format!("Failed to write authz cache: {}", e))
        })?;

        log::info!(
            "Saved Tidal authz to cache: user_id={}, expires_at={:?}",
            authz.user_id,
            expires_at
        );
        Ok(())
    }

    /// Manually check authorization status (for manual button trigger)
    /// This will attempt to complete the authorization if the user has authorized
    pub async fn check_authorization_status(&mut self) -> Result<bool> {
        log::debug!("[TIDAL AUTH DEBUG] Manual authorization check requested");

        // Try to load from cache first
        if self.load_cached_authz().await? {
            log::debug!("[TIDAL AUTH DEBUG] Found cached authorization");
            return Ok(true);
        }

        // Check if we have a stored device code
        let device_code = {
            let device_code_guard = self.device_code.lock().await;
            device_code_guard.as_ref().map(|s| s.clone())
        };

        if let Some(device_code) = device_code {
            log::debug!("[TIDAL AUTH DEBUG] Found stored device code, attempting authorization...");

            // Create a client and try to authorize with the stored device code
            let client = create_tidal_client();

            log::debug!("[TIDAL AUTH DEBUG] Manual check: Calling authorize() endpoint with device_code: {}", device_code);
            log::debug!("[TIDAL AUTH DEBUG] Manual check: Making HTTP request to Tidal authorization endpoint...");
            let authorize_start = std::time::Instant::now();
            let authorize_result = client.authorize(&device_code, CLIENT_SECRET).await;
            let authorize_duration = authorize_start.elapsed();
            log::debug!("[TIDAL AUTH DEBUG] Manual check: Received response from authorize() endpoint (took {:?})", authorize_duration);
            match authorize_result {
                Ok(token) => {
                    log::debug!("[TIDAL AUTH DEBUG] Manual check: Authorization successful!");
                    if let Some(authz) = token.authz() {
                        log::debug!(
                            "[TIDAL AUTH DEBUG] Token data: user_id={}, username={}",
                            authz.user_id,
                            token.user.username
                        );

                        // Save to file
                        self.save_authz_to_file(&authz)?;

                        // Create client with authz and store it
                        let client = create_tidal_client().with_authz(authz.clone());

                        {
                            let mut client_guard = self.client.lock().await;
                            *client_guard = Some(client);
                        }
                        {
                            let mut authz_guard = self.authz.lock().await;
                            *authz_guard = Some(authz);
                        }

                        // Clear device code since we're done
                        {
                            let mut device_code_guard = self.device_code.lock().await;
                            *device_code_guard = None;
                        }

                        return Ok(true);
                    } else {
                        log::error!("[TIDAL AUTH DEBUG] Manual check: Authorization token received but authz() returned None");
                        return Err(Error::Authentication(
                            "Failed to extract authz from token".to_string(),
                        ));
                    }
                }
                Err(e) => {
                    let error_string = format!("{}", e);
                    let error_debug = format!("{:?}", e);

                    log::debug!("[TIDAL AUTH DEBUG] Manual check error: {}", error_string);
                    log::debug!(
                        "[TIDAL AUTH DEBUG] Manual check error debug: {}",
                        error_debug
                    );

                    // Check if it's still pending
                    let is_pending = error_string.contains("authorization_pending")
                        || error_string.contains("pending")
                        || error_debug.contains("authorization_pending")
                        || error_debug.contains("missing field `subStatus`");

                    if is_pending {
                        log::debug!("[TIDAL AUTH DEBUG] Manual check: Still pending, user hasn't authorized yet");
                        return Ok(false); // Still waiting
                    } else {
                        // Real error
                        log::warn!(
                            "[TIDAL AUTH DEBUG] Manual check failed with error: {}",
                            error_string
                        );
                        return Err(Error::Authentication(format!(
                            "Authorization check failed: {}",
                            error_string
                        )));
                    }
                }
            }
        } else {
            log::debug!("[TIDAL AUTH DEBUG] No stored device code found");
            Ok(false)
        }
    }

    /// Authenticate using device authorization flow
    pub async fn authenticate_device_flow(&mut self) -> Result<String> {
        log::info!("Starting Tidal device authorization flow");
        log::debug!(
            "Using client ID: {} (length: {})",
            CLIENT_ID,
            CLIENT_ID.len()
        );
        log::debug!("Client secret length: {}", CLIENT_SECRET.len());

        // Validate client ID format (basic check)
        if CLIENT_ID.is_empty() {
            return Err(Error::Authentication("Client ID is empty".to_string()));
        }

        // Create a new client
        log::debug!("Creating TidalClient...");
        let client = create_tidal_client();

        // Start device authorization with r_usr w_usr w_sub scopes for user playlist access, user data, and subscription management
        // Use direct HTTP request to ensure we request the required scopes
        log::debug!("Calling device_authorization() with r_usr w_usr w_sub scopes...");

        // Try direct request first to get scopes
        let (device_code, user_code, verification_url) =
            match Self::make_direct_device_authorization_request().await {
                Ok(json_response) => {
                    let device_code = json_response
                        .get("device_code")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            Error::Authentication("Missing device_code in response".to_string())
                        })?;
                    let user_code = json_response
                        .get("user_code")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            Error::Authentication("Missing user_code in response".to_string())
                        })?;
                    let verification_uri = json_response
                        .get("verification_uri")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            Error::Authentication(
                                "Missing verification_uri in response".to_string(),
                            )
                        })?;
                    let verification_uri_complete = json_response
                        .get("verification_uri_complete")
                        .and_then(|v| v.as_str())
                        .unwrap_or(verification_uri);

                    log::debug!("[TIDAL AUTH DEBUG] Direct device authorization successful with r_usr w_usr w_sub scopes");
                    (
                        device_code.to_string(),
                        user_code.to_string(),
                        verification_uri_complete.to_string(),
                    )
                }
                Err(e) => {
                    // Fallback to tidalrs if direct request fails
                    log::warn!("Direct device authorization request failed: {}, falling back to tidalrs (scopes may not be included)", e);
                    let device_auth = match client.device_authorization().await {
                        Ok(auth) => auth,
                        Err(tidalrs_err) => {
                            // Log the full error details
                            log::error!("Device authorization failed (both direct and tidalrs)");
                            log::error!("Direct request error: {}", e);
                            log::error!("Tidalrs error display: {}", tidalrs_err);
                            log::error!("Tidalrs error debug: {:?}", tidalrs_err);

                            // Get all error information
                            let error_string = format!("{}", tidalrs_err);
                            let error_debug = format!("{:?}", tidalrs_err);

                            // Try to extract additional error information if available
                            // Use Debug format to get the full structure
                            let full_error_info = format!(
                                "Full error data:\n  Display: {}\n  Debug: {:?}",
                                error_string, e
                            );

                            log::error!("{}", full_error_info);

                            // Check for specific error patterns
                            let is_missing_field = error_debug.contains("missing field");
                            let is_decode_error = error_string.contains("decode")
                                || error_string.contains("deserialize")
                                || error_string.contains("decoding");
                            let is_not_limited_device = error_string
                                .contains("not a Limited Input Device")
                                || error_string.contains("Limited Input Device client");

                            // Build comprehensive error message with all data
                            let mut detailed_error = String::new();

                            if is_not_limited_device {
                                detailed_error.push_str(&format!(
                                    "❌ Device Authorization Flow Not Available\n\n\
                        Your Tidal app is not configured as a 'Limited Input Device' client.\n\n\
                        To fix this, you have two options:\n\n\
                        Option 1: Configure your app for device authorization (recommended)\n\
                        1. Go to https://developer.tidal.com\n\
                        2. Find your app (Client ID: {})\n\
                        3. Update the app settings to enable 'Limited Input Device' mode\n\
                        4. Save and try again\n\n\
                        Option 2: Use a different authentication method\n\
                        The current implementation uses device authorization flow. If you cannot\n\
                        enable Limited Input Device mode, you may need to use a different\n\
                        authentication flow (like Authorization Code with PKCE).\n\n",
                                    CLIENT_ID
                                ));
                            } else if is_decode_error || is_missing_field {
                                // The "missing field" error typically means the API returned an error response
                                // that tidalrs tried to parse as a success response
                                detailed_error.push_str("Tidal API authentication failed. The API returned an error response that couldn't be parsed.\n\n");

                                if is_missing_field {
                                    detailed_error.push_str("This usually indicates:\n");
                                    detailed_error
                                        .push_str("1. ❌ Invalid client ID or client secret\n");
                                    detailed_error.push_str("2. ❌ Client credentials not registered/active in Tidal Developer Dashboard\n");
                                    detailed_error.push_str(
                                        "3. ❌ API endpoint or response format changed\n\n",
                                    );
                                    detailed_error.push_str("Please verify your credentials at: https://developer.tidal.com\n");
                                    detailed_error
                                        .push_str(&format!("Client ID: {}\n\n", CLIENT_ID));
                                } else {
                                    detailed_error.push_str("This usually means:\n");
                                    detailed_error.push_str("1. Invalid client ID/secret\n");
                                    detailed_error.push_str("2. API endpoint changed\n");
                                    detailed_error.push_str("3. Network/connection issue\n\n");
                                }
                            } else {
                                detailed_error.push_str("Device authorization failed.\n\n");
                            }

                            // Always append the full error data
                            detailed_error.push_str("=== COMPLETE ERROR DATA ===\n");
                            detailed_error.push_str(&full_error_info);
                            detailed_error.push_str("\n\n=== RAW ERROR FORMATS ===\n");
                            detailed_error.push_str(&format!("Display format: {}\n", error_string));
                            detailed_error.push_str(&format!("Debug format: {}\n", error_debug));

                            return Err(Error::Authentication(detailed_error));
                        }
                    };
                    (
                        device_auth.device_code.clone(),
                        device_auth.user_code.clone(),
                        device_auth.url.clone(),
                    )
                }
            };

        // Store device code for manual checks
        {
            let mut device_code_guard = self.device_code.lock().await;
            *device_code_guard = Some(device_code.clone());
        }

        log::info!("Please visit: {}", verification_url);
        log::info!("Enter code: {}", user_code);
        log::info!("Waiting for you to authorize on the website...");
        log::debug!("[TIDAL AUTH DEBUG] Stored device_code: {}", device_code);

        // Open browser (platform-specific)
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open")
                .arg(&verification_url)
                .output()
                .ok();
        }
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("cmd")
                .args(["/C", "start", &verification_url])
                .output()
                .ok();
        }
        #[cfg(target_os = "linux")]
        {
            std::process::Command::new("xdg-open")
                .arg(&verification_url)
                .output()
                .ok();
        }

        // Poll for authorization - the user needs to visit the URL and enter the code
        // Device authorization flow requires polling until the user completes authorization
        let mut poll_interval = Duration::from_secs(5); // Start with 5 second intervals
        let max_wait_time = Duration::from_secs(600); // 10 minutes total timeout
        let start_time = std::time::Instant::now();
        let mut poll_count = 0;

        log::info!("Polling for authorization (this may take a while, please complete authorization in your browser)...");

        let authz_token = loop {
            poll_count += 1;

            // Check if we've exceeded the maximum wait time
            if start_time.elapsed() > max_wait_time {
                return Err(Error::Authentication(
                    format!("Authorization timeout: User did not complete authorization within {} seconds. Please try again.", max_wait_time.as_secs())
                ));
            }

            // Log progress every 10 polls
            if poll_count % 10 == 0 {
                let elapsed = start_time.elapsed().as_secs();
                log::info!(
                    "Still waiting for authorization... (poll #{}, {} seconds elapsed)",
                    poll_count,
                    elapsed
                );
            }

            // Try to authorize - first check with direct HTTP request to see raw response
            log::debug!(
                "[TIDAL AUTH DEBUG] Poll #{}: Calling authorize() endpoint with device_code: {}",
                poll_count,
                device_code
            );
            log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Making HTTP request to Tidal authorization endpoint...", poll_count);

            // Make a direct HTTP request first to see the raw response
            // This helps us handle the response even if tidalrs can't parse it
            // This request includes r_usr w_usr w_sub scopes for user playlist access, user data, and subscription management
            let raw_response = Self::make_direct_authorize_request(&device_code).await;

            // Check if direct request succeeded
            if let Ok(response_body) = raw_response {
                log::debug!(
                    "[TIDAL AUTH DEBUG] Poll #{}: Raw HTTP response body: {}",
                    poll_count,
                    response_body
                );

                // Check if this is a successful response
                if let Ok(json_value) = serde_json::from_str::<serde_json::Value>(&response_body) {
                    if let Some(access_token) =
                        json_value.get("access_token").and_then(|t| t.as_str())
                    {
                        log::debug!("[TIDAL AUTH DEBUG] Poll #{}: SUCCESS! Direct HTTP request returned access_token. Using this response.", poll_count);

                        // Parse the successful response and create Authz
                        if let Some(refresh_token) =
                            json_value.get("refresh_token").and_then(|t| t.as_str())
                        {
                            if let Some(user_id) =
                                json_value.get("user_id").and_then(|id| id.as_u64())
                            {
                                let country_code = json_value
                                    .get("user")
                                    .and_then(|u| u.get("countryCode"))
                                    .and_then(|c| c.as_str())
                                    .map(|s| s.to_string());

                                let authz = Authz::new(
                                    access_token.to_string(),
                                    refresh_token.to_string(),
                                    user_id,
                                    country_code,
                                );

                                // Calculate expires_at from expires_in if available
                                let expires_at = json_value
                                    .get("expires_in")
                                    .and_then(|e| e.as_u64())
                                    .map(|secs| {
                                        std::time::SystemTime::now()
                                            .duration_since(std::time::UNIX_EPOCH)
                                            .unwrap()
                                            .as_secs()
                                            + secs
                                    });

                                // Save to file with expiry
                                self.save_authz_to_file_with_expiry(&authz, expires_at, false)?;

                                // Create client with authz and store it
                                let client = create_tidal_client().with_authz(authz.clone());

                                {
                                    let mut client_guard = self.client.lock().await;
                                    *client_guard = Some(client);
                                }
                                {
                                    let mut authz_guard = self.authz.lock().await;
                                    *authz_guard = Some(authz);
                                }

                                // Clear device code since we're done
                                {
                                    let mut device_code_guard = self.device_code.lock().await;
                                    *device_code_guard = None;
                                }

                                // Get username from response
                                let username = json_value
                                    .get("user")
                                    .and_then(|u| u.get("username"))
                                    .and_then(|u| u.as_str())
                                    .unwrap_or("Tidal User")
                                    .to_string();

                                log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Successfully authenticated as: {}", poll_count, username);
                                return Ok(username);
                            }
                        }
                    }
                }
            }

            // If direct request didn't succeed, try tidalrs (but it might fail if device code was consumed)
            let authorize_start = std::time::Instant::now();
            let authorize_result = client.authorize(&device_code, CLIENT_SECRET).await;
            let authorize_duration = authorize_start.elapsed();
            log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Received response from authorize() endpoint (took {:?})", poll_count, authorize_duration);
            match authorize_result {
                Ok(token) => {
                    log::debug!(
                        "[TIDAL AUTH DEBUG] Poll #{}: Authorization successful! Got token.",
                        poll_count
                    );
                    if let Some(authz) = token.authz() {
                        log::debug!(
                            "[TIDAL AUTH DEBUG] Token data: user_id={}, username={}",
                            authz.user_id,
                            token.user.username
                        );
                    } else {
                        log::debug!(
                            "[TIDAL AUTH DEBUG] Token data: username={} (authz not available)",
                            token.user.username
                        );
                    }
                    break token;
                }
                Err(e) => {
                    let error_string = format!("{}", e);
                    let error_debug = format!("{:?}", e);

                    // Log all error details for debugging
                    log::debug!(
                        "[TIDAL AUTH DEBUG] Poll #{}: Got error response from authorize()",
                        poll_count
                    );
                    log::debug!("[TIDAL AUTH DEBUG] Poll #{} error details:", poll_count);
                    log::debug!("[TIDAL AUTH DEBUG]   Error string: {}", error_string);
                    log::debug!("[TIDAL AUTH DEBUG]   Error debug: {}", error_debug);
                    log::debug!(
                        "[TIDAL AUTH DEBUG]   Error type: {:?}",
                        std::any::type_name_of_val(&e)
                    );

                    // Check the raw response to see what the API actually returned
                    let raw_response = Self::make_direct_authorize_request(&device_code).await;
                    if let Ok(response_body) = raw_response {
                        log::debug!(
                            "[TIDAL AUTH DEBUG] Poll #{}: Raw API response: {}",
                            poll_count,
                            response_body
                        );

                        // Parse the response to check for specific errors or success
                        if let Ok(json_value) =
                            serde_json::from_str::<serde_json::Value>(&response_body)
                        {
                            // Check if we have access_token (success!)
                            if let Some(access_token) =
                                json_value.get("access_token").and_then(|t| t.as_str())
                            {
                                log::debug!("[TIDAL AUTH DEBUG] Poll #{}: SUCCESS! Got access_token from direct HTTP request", poll_count);

                                // Parse the successful response and create Authz
                                if let Some(refresh_token) =
                                    json_value.get("refresh_token").and_then(|t| t.as_str())
                                {
                                    if let Some(user_id) =
                                        json_value.get("user_id").and_then(|id| id.as_u64())
                                    {
                                        let country_code = json_value
                                            .get("user")
                                            .and_then(|u| u.get("countryCode"))
                                            .and_then(|c| c.as_str())
                                            .map(|s| s.to_string());

                                        let authz = Authz::new(
                                            access_token.to_string(),
                                            refresh_token.to_string(),
                                            user_id,
                                            country_code,
                                        );

                                        // Save to file
                                        self.save_authz_to_file(&authz)?;

                                        // Create client with authz and store it
                                        let client =
                                            create_tidal_client().with_authz(authz.clone());

                                        {
                                            let mut client_guard = self.client.lock().await;
                                            *client_guard = Some(client);
                                        }
                                        {
                                            let mut authz_guard = self.authz.lock().await;
                                            *authz_guard = Some(authz);
                                        }

                                        // Clear device code since we're done
                                        {
                                            let mut device_code_guard =
                                                self.device_code.lock().await;
                                            *device_code_guard = None;
                                        }

                                        // Get username from response
                                        let username = json_value
                                            .get("user")
                                            .and_then(|u| u.get("username"))
                                            .and_then(|u| u.as_str())
                                            .unwrap_or("Tidal User")
                                            .to_string();

                                        log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Successfully authenticated as: {}", poll_count, username);
                                        return Ok(username);
                                    }
                                }
                            }

                            // Check for errors
                            if let Some(error) = json_value.get("error").and_then(|e| e.as_str()) {
                                log::debug!(
                                    "[TIDAL AUTH DEBUG] Poll #{}: API error type: {}",
                                    poll_count,
                                    error
                                );

                                if error == "invalid_client" {
                                    log::error!("[TIDAL AUTH DEBUG] Poll #{}: INVALID CLIENT CREDENTIALS! The API rejected the client ID/secret.", poll_count);
                                    if let Some(desc) =
                                        json_value.get("error_description").and_then(|d| d.as_str())
                                    {
                                        log::error!(
                                            "[TIDAL AUTH DEBUG] Poll #{}: Error description: {}",
                                            poll_count,
                                            desc
                                        );
                                    }
                                    return Err(Error::Authentication(
                                        format!("Invalid client credentials. Please verify your client ID and secret at https://developer.tidal.com\n\nRaw API response: {}", response_body)
                                    ));
                                } else if error == "authorization_pending" {
                                    log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Authorization still pending (user hasn't authorized yet)", poll_count);
                                    // Continue polling
                                } else if error == "slow_down" {
                                    if let Some(desc) =
                                        json_value.get("error_description").and_then(|d| d.as_str())
                                    {
                                        log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Server requested slower polling: {}", poll_count, desc);
                                        // Try to extract interval from description (e.g., "use the interval: 2 seconds")
                                        if desc.contains("interval:") {
                                            if let Some(interval_str) =
                                                desc.split("interval:").nth(1)
                                            {
                                                if let Some(secs_str) =
                                                    interval_str.split_whitespace().next()
                                                {
                                                    if let Ok(secs) = secs_str.parse::<u64>() {
                                                        poll_interval =
                                                            Duration::from_secs(secs.max(2)); // At least 2 seconds
                                                        log::debug!("[TIDAL AUTH DEBUG] Poll #{}: Setting poll interval to {} seconds", poll_count, secs);
                                                    }
                                                }
                                            }
                                        } else {
                                            poll_interval += Duration::from_secs(5);
                                        }
                                    } else {
                                        poll_interval += Duration::from_secs(5);
                                    }
                                    tokio::time::sleep(poll_interval).await;
                                    continue;
                                } else if error == "access_denied" {
                                    log::error!(
                                        "[TIDAL AUTH DEBUG] Poll #{}: User denied authorization",
                                        poll_count
                                    );
                                    return Err(Error::Authentication("User denied authorization. Please try again and approve the request.".to_string()));
                                } else if error == "expired_token" || error == "invalid_request" {
                                    // Check if it's the "unused Device Authorization" error (device code already consumed)
                                    if let Some(desc) =
                                        json_value.get("error_description").and_then(|d| d.as_str())
                                    {
                                        if desc.contains("unused Device Authorization") {
                                            log::warn!("[TIDAL AUTH DEBUG] Poll #{}: Device code already consumed (likely by our direct HTTP request). This is expected if we got a successful response.", poll_count);
                                            // This might mean we already got the token from the direct request above
                                            // Continue to next iteration to check
                                            tokio::time::sleep(poll_interval).await;
                                            continue;
                                        }
                                    }
                                    log::error!("[TIDAL AUTH DEBUG] Poll #{}: Device code expired or invalid request", poll_count);
                                    return Err(Error::Authentication("Authorization code expired or invalid. Please try logging in again.".to_string()));
                                }
                            }
                        }
                    }

                    // Check if this is an "authorization_pending" error (user hasn't authorized yet)
                    // or a "slow_down" error (need to poll less frequently)
                    let is_pending = error_string.contains("authorization_pending")
                        || error_string.contains("pending")
                        || error_debug.contains("authorization_pending");
                    let is_slow_down =
                        error_string.contains("slow_down") || error_debug.contains("slow_down");
                    // Check for the specific "missing field `subStatus`" error
                    // This appears to be how Tidal API returns "authorization_pending"
                    // but in a format that tidalrs can't parse
                    let is_substatus_decode_error = error_debug
                        .contains("missing field `subStatus`")
                        || (error_string.contains("decode") && error_debug.contains("subStatus"));
                    let is_decode_error = (error_string.contains("decode")
                        || error_string.contains("decoding")
                        || error_debug.contains("missing field"))
                        && !is_substatus_decode_error;
                    let is_access_denied = error_string.contains("access_denied")
                        || error_debug.contains("access_denied");
                    let is_expired =
                        error_string.contains("expired") || error_debug.contains("expired");

                    if is_pending {
                        // User hasn't authorized yet, continue polling
                        log::debug!("Authorization pending (poll #{}), waiting {} seconds before next poll...", poll_count, poll_interval.as_secs());
                        tokio::time::sleep(poll_interval).await;
                        continue;
                    } else if is_slow_down {
                        // Server is asking us to slow down, increase polling interval
                        poll_interval += Duration::from_secs(5);
                        log::info!(
                            "Server requested slower polling, increasing interval to {} seconds",
                            poll_interval.as_secs()
                        );
                        tokio::time::sleep(poll_interval).await;
                        continue;
                    } else if is_substatus_decode_error {
                        // This specific error ("missing field `subStatus`") happens because:
                        // 1. The API returns "sub_status" (snake_case) but tidalrs expects "subStatus" (camelCase)
                        // 2. OR the API returned an error response that tidalrs tried to parse as success
                        // We've already checked the raw response above, so if we get here it means
                        // we should continue polling (it's likely authorization_pending)
                        log::debug!("Received 'missing field subStatus' error (poll #{}), checked raw response above, waiting {} seconds...", poll_count, poll_interval.as_secs());
                        tokio::time::sleep(poll_interval).await;
                        continue;
                    } else if is_decode_error {
                        // Other decode errors - might be real issues, but try a few times
                        // Limit to prevent infinite loops on actual API errors
                        if poll_count > 50 {
                            log::error!("Too many decode errors after {} polls, giving up. This might indicate an API issue.", poll_count);
                            let full_error_info = format!(
                                "Full error data:\n  Display: {}\n  Debug: {:?}",
                                error_string, e
                            );
                            let mut detailed_error = String::from(
                                "Failed to complete authorization after many decode errors.\n\n",
                            );
                            detailed_error.push_str("This might indicate:\n");
                            detailed_error.push_str("1. API response format changed\n");
                            detailed_error.push_str("2. Network/connection issues\n\n");
                            detailed_error.push_str("=== COMPLETE ERROR DATA ===\n");
                            detailed_error.push_str(&full_error_info);
                            return Err(Error::Authentication(detailed_error));
                        }
                        log::debug!(
                            "Received decode error (poll #{}), waiting {} seconds before retry...",
                            poll_count,
                            poll_interval.as_secs()
                        );
                        tokio::time::sleep(poll_interval).await;
                        continue;
                    } else if is_access_denied {
                        log::error!("User denied authorization");
                        return Err(Error::Authentication(
                            "User denied authorization. Please try again and approve the request."
                                .to_string(),
                        ));
                    } else if is_expired {
                        log::error!("Device code expired");
                        return Err(Error::Authentication(
                            "Authorization code expired. Please try logging in again.".to_string(),
                        ));
                    } else {
                        // This is a real error we don't recognize
                        log::error!(
                            "Authorization failed with unexpected error (poll #{})",
                            poll_count
                        );
                        log::error!("Error display: {}", e);
                        log::error!("Error debug: {:?}", e);

                        let full_error_info = format!(
                            "Full error data:\n  Display: {}\n  Debug: {:?}",
                            error_string, e
                        );

                        log::error!("{}", full_error_info);

                        let mut detailed_error =
                            String::from("Failed to complete authorization.\n\n");
                        detailed_error.push_str("=== COMPLETE ERROR DATA ===\n");
                        detailed_error.push_str(&full_error_info);
                        detailed_error.push_str("\n\n=== RAW ERROR FORMATS ===\n");
                        detailed_error.push_str(&format!("Display format: {}\n", error_string));
                        detailed_error.push_str(&format!("Debug format: {}\n", error_debug));

                        return Err(Error::Authentication(detailed_error));
                    }
                }
            }
        };

        log::info!(
            "Successfully authenticated as: {}",
            authz_token.user.username
        );

        // Extract Authz and save it
        let authz = authz_token
            .authz()
            .ok_or_else(|| Error::Authentication("Failed to extract authz token".to_string()))?;

        // Save to file
        self.save_authz_to_file(&authz)?;

        // Create client with authz and store it
        let client = create_tidal_client().with_authz(authz.clone());

        {
            let mut client_guard = self.client.lock().await;
            *client_guard = Some(client);
        }
        {
            let mut authz_guard = self.authz.lock().await;
            *authz_guard = Some(authz);
        }

        // Clear device code since we're done
        {
            let mut device_code_guard = self.device_code.lock().await;
            *device_code_guard = None;
        }

        log::info!("Tidal authentication successful");
        Ok(authz_token.user.username)
    }

    /// Get a reference to the client mutex for operations
    /// Note: Since TidalClient doesn't implement Clone, we work with the mutex directly
    pub fn get_client_mutex(&self) -> Arc<Mutex<Option<TidalClient>>> {
        Arc::clone(&self.client)
    }

    /// Ensure the client is initialized (sets up client from authz if needed)
    pub async fn ensure_client_initialized(&self) -> Result<()> {
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        Ok(())
    }

    /// Ensure client is available, recreating from authz if needed
    /// Check and refresh token if expired (can be called with &self due to interior mutability)
    pub async fn check_and_refresh_token_if_needed(&self) -> Result<()> {
        let _refresh = self.auth_refresh.lock().await;
        log::debug!("Checking if token refresh is needed...");

        // Check if we have a cached authz and if it's expired
        match self.load_cached_authz_from_file() {
            Ok(Some(cached_authz_str)) => {
                log::debug!("Found cached authz, parsing...");
                match serde_json::from_str::<CachedAuthz>(&cached_authz_str) {
                    Ok(mut cached_authz) => {
                        log::debug!(
                            "Cached authz loaded: user_id={}, has_expires_at={}, expires_at={:?}",
                            cached_authz.user_id,
                            cached_authz.expires_at.is_some(),
                            cached_authz.expires_at
                        );

                        if cached_authz.is_expired() {
                            log::info!("Tidal token expired, refreshing...");
                            match self.refresh_cached_authz(&mut cached_authz).await {
                                Ok(()) => {
                                    log::info!("Successfully refreshed Tidal access token and updated in-memory state");
                                }
                                Err(error) => {
                                    log::error!(
                                        "Failed to refresh Tidal token: {}. Clearing cached session.",
                                        error
                                    );
                                    self.clear_auth_state_and_cache().await;
                                    return Err(error);
                                }
                            }
                        } else {
                            log::debug!("Token is still valid, no refresh needed");

                            let should_restore_in_memory = {
                                let authz_changed = self.authz.lock().await.as_ref().is_none_or(
                                    |authz| authz.access_token != cached_authz.access_token,
                                );
                                let client_missing =
                                    self.client.try_lock().is_ok_and(|client| client.is_none());
                                authz_changed || client_missing
                            };

                            if should_restore_in_memory {
                                log::debug!("Restoring in-memory Tidal auth state from cache");
                                self.install_cached_authz(&cached_authz).await;
                            }
                        }
                    }
                    Err(e) => {
                        log::warn!("Failed to parse cached authz: {}", e);
                        self.clear_auth_state_and_cache().await;
                        return Err(Error::Authentication(format!(
                            "Failed to parse cached Tidal authz: {}",
                            e
                        )));
                    }
                }
            }
            Ok(None) => {
                log::debug!("No cached authz file found");
            }
            Err(e) => {
                log::warn!("Failed to load cached authz file: {}", e);
            }
        }
        Ok(())
    }

    /// Fetch artist biography from Tidal API
    async fn get_artist_biography(&self, artist_id: &str) -> Option<String> {
        let authz_guard = self.authz.lock().await;
        let (access_token, country_code) = authz_guard
            .as_ref()
            .map(|a| (a.access_token.clone(), a.country_code.clone()))?;
        drop(authz_guard);

        let client = reqwest::Client::new();

        // Try v1 API first as requested
        let mut v1_url = format!("https://api.tidal.com/v1/artists/{}/bio", artist_id);
        if let Some(ref cc) = country_code {
            v1_url.push_str(&format!("?countryCode={}", cc));
        }

        log::debug!("Fetching artist biography from Tidal v1: {}", v1_url);
        if let Ok(response) = client
            .get(&v1_url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
        {
            if response.status().is_success() {
                #[derive(Deserialize)]
                struct TidalV1Bio {
                    text: String,
                }
                if let Ok(bio) = response.json::<TidalV1Bio>().await {
                    log::debug!("Successfully fetched biography from Tidal v1");
                    return Some(bio.text.replace("\\n", "\n").replace("<br/>", "\n\n"));
                }
            }
        }

        // Fallback to v2 biography endpoint
        let mut v2_url = format!(
            "https://openapi.tidal.com/v2/artists/{}/biography",
            artist_id
        );
        if let Some(ref cc) = country_code {
            v2_url.push_str(&format!("?countryCode={}", cc));
        }

        log::debug!("Fetching artist biography from Tidal v2: {}", v2_url);
        if let Ok(response) = client
            .get(&v2_url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
        {
            if response.status().is_success() {
                #[derive(Deserialize)]
                struct TidalV2BioResponse {
                    data: Vec<TidalV2Bio>,
                }
                #[derive(Deserialize)]
                struct TidalV2Bio {
                    attributes: TidalV2BioAttributes,
                }
                #[derive(Deserialize)]
                struct TidalV2BioAttributes {
                    text: String,
                }

                if let Ok(bio_data) = response.json::<TidalV2BioResponse>().await {
                    if let Some(bio) = bio_data.data.first() {
                        log::debug!("Successfully fetched biography from Tidal v2");
                        return Some(
                            bio.attributes
                                .text
                                .replace("\\n", "\n")
                                .replace("<br/>", "\n\n"),
                        );
                    }
                }
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::{CachedAuthz, TidalProvider};
    use spelare_core::MusicQuality;
    use spelare_core::Provider;
    use std::fs;
    use tempfile::TempDir;

    fn test_provider() -> (TidalProvider, TempDir) {
        let temp_dir = TempDir::new().expect("temp dir should be created");
        let provider = TidalProvider::new(temp_dir.path().join("tidal"));
        (provider, temp_dir)
    }

    #[test]
    fn very_high_prefers_max_quality_first() {
        let qualities = TidalProvider::quality_preferences(MusicQuality::VeryHigh);

        assert_eq!(qualities[0], tidalrs::AudioQuality::HiResLossless);
        assert_eq!(qualities[1], tidalrs::AudioQuality::Lossless);
    }

    #[test]
    fn hires_quality_uses_max_label() {
        assert_eq!(
            TidalProvider::map_quality_label(tidalrs::AudioQuality::HiResLossless),
            "MAX"
        );
    }

    #[test]
    fn lossless_quality_does_not_use_max_label() {
        assert_eq!(
            TidalProvider::map_quality_label(tidalrs::AudioQuality::Lossless),
            "Lossless"
        );
    }

    #[test]
    fn parses_dash_playback_info_without_bit_depth_or_sample_rate() {
        let playback_info = TidalProvider::parse_dash_playback_info(
            r#"{
                "audioQuality": "LOW",
                "manifest": "e30=",
                "manifestMimeType": "application/dash+xml"
            }"#,
        )
        .expect("playback info should deserialize");

        assert_eq!(playback_info.audio_quality, tidalrs::AudioQuality::Low);
        assert_eq!(playback_info.manifest_mime_type, "application/dash+xml");
        assert_eq!(playback_info.bit_depth, None);
        assert_eq!(playback_info.sample_rate, None);
    }

    #[test]
    fn refresh_token_form_body_encodes_reserved_characters() {
        let body = TidalProvider::refresh_token_form_body("abc+/%=&xyz");

        assert_eq!(
            body,
            "grant_type=refresh_token&refresh_token=abc%2B%2F%25%3D%26xyz"
        );
    }

    #[test]
    fn expired_cached_auth_without_refresh_token_is_not_authenticated() {
        let (provider, _temp_dir) = test_provider();
        let expired_authz = CachedAuthz {
            access_token: "expired-access".to_string(),
            refresh_token: String::new(),
            user_id: 1,
            country_code: Some("SE".to_string()),
            is_pkce: true,
            expires_at: Some(1),
        };

        fs::create_dir_all(provider.cache_dir.clone()).expect("cache dir should exist");
        fs::write(
            provider.cached_authz_path(),
            serde_json::to_string(&expired_authz).expect("authz should serialize"),
        )
        .expect("cached authz should write");

        assert!(!provider.is_authenticated());
    }

    #[test]
    fn malformed_cached_auth_is_not_authenticated() {
        let (provider, _temp_dir) = test_provider();

        fs::create_dir_all(provider.cache_dir.clone()).expect("cache dir should exist");
        fs::write(provider.cached_authz_path(), "not-json").expect("cached authz should write");

        assert!(!provider.is_authenticated());
    }
}

#[async_trait]
impl ProviderTrait for TidalProvider {
    fn name(&self) -> &str {
        "Tidal"
    }

    fn is_authenticated(&self) -> bool {
        if let Ok(guard) = self.client.try_lock() {
            if guard.is_some() {
                return true;
            }
        }

        if let Ok(guard) = self.authz.try_lock() {
            if guard.is_some() {
                return true;
            }
        }

        if let Ok(Some(cached_authz_str)) = self.load_cached_authz_from_file() {
            if let Ok(cached_authz) = serde_json::from_str::<CachedAuthz>(&cached_authz_str) {
                return !cached_authz.access_token.trim().is_empty()
                    && (!cached_authz.is_expired()
                        || !cached_authz.refresh_token.trim().is_empty());
            }
        }

        false
    }

    async fn authenticate(
        &mut self,
        _username: Option<String>,
        _password: Option<String>,
    ) -> Result<bool> {
        if self.load_cached_authz().await? {
            log::info!("Restored Tidal authentication from cache");
            return Ok(true);
        }

        let login_url = self.start_pkce_authentication().await?;
        Err(Error::Authentication(format!(
            "TIDAL login started in your browser. Paste the final redirected URL back into Spelare to finish login. If the browser did not open, use this URL: {}",
            login_url
        )))
    }

    async fn search(&self, query: &str, limit: usize) -> Result<SearchResults> {
        // Check and refresh token if expired (before API call)
        self.check_and_refresh_token_if_needed().await?;

        // Ensure client is available
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        // Perform search using SearchQuery
        let mut search_query = SearchQuery::new(query);
        search_query.limit = Some(limit as u32);
        let search_results = client
            .search(search_query)
            .await
            .map_err(|e| Error::Provider(format!("Search failed: {}", e)))?;

        // Convert search results
        let mut tracks = Vec::new();
        for track in search_results.tracks.items.iter().take(limit) {
            tracks.push(spelare_core::Track {
                id: track.id.to_string(),
                title: track.title.clone(),
                artists: track
                    .artists
                    .iter()
                    .map(|a| ArtistSummary {
                        name: a.name.clone(),
                        id: Some(a.id.to_string()),
                    })
                    .collect(),
                album: track.album.title.clone(),
                album_id: Some(track.album.id.to_string()),
                duration: Duration::from_secs(track.duration as u64),
                provider: "Tidal".to_string(),
                mbid: None,
                isrc: track.isrc.clone(),
                available_providers: vec!["Tidal".to_string()],
                cover_art_url: {
                    // AlbumSummary doesn't have cover_url, so we construct it from the cover ID
                    // The cover field contains the UUID which we can use to construct the URL
                    track
                        .album
                        .cover
                        .as_ref()
                        .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
                },
                is_liked: false,
                local_track_id: None,
            });
        }

        let mut albums = Vec::new();
        for album in search_results.albums.items.iter().take(limit) {
            let cover_art_url = album
                .cover
                .as_ref()
                .map(|id| Self::format_tidal_cover_url(id, "640x640"));
            let thumbnail_url = album
                .cover
                .as_ref()
                .map(|id| Self::format_tidal_cover_url(id, "160x160"));

            albums.push(spelare_core::Album {
                id: album.id.to_string(),
                title: album.title.clone(),
                artists: album
                    .artists
                    .iter()
                    .map(|a| ArtistSummary {
                        name: a.name.clone(),
                        id: Some(a.id.to_string()),
                    })
                    .collect(),
                cover_art_url,
                thumbnail_url,
                tracks: Vec::new(), // Would need to fetch separately
                provider: "Tidal".to_string(),
                mbid: None,
                available_providers: vec!["Tidal".to_string()],
                year: album
                    .release_date
                    .as_ref()
                    .map(|d| d.split('-').next().unwrap_or(d).to_string()),
                description: None,
                album_type: None,
            });
        }

        let mut artists = Vec::new();
        for artist in search_results.artists.items.iter().take(limit) {
            // Use picture if available, otherwise fallback to selected_album_cover_fallback
            let image_url = artist
                .picture
                .as_ref()
                .map(|picture_id| Self::format_tidal_artist_picture_url(picture_id, "750x750"))
                .or_else(|| {
                    artist
                        .selected_album_cover_fallback
                        .as_ref()
                        .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
                });

            let thumbnail_url = artist
                .picture
                .as_ref()
                .map(|picture_id| Self::format_tidal_artist_picture_url(picture_id, "320x214"))
                .or_else(|| {
                    artist
                        .selected_album_cover_fallback
                        .as_ref()
                        .map(|cover_id| Self::format_tidal_cover_url(cover_id, "160x160"))
                });

            artists.push(spelare_core::Artist {
                id: artist.id.to_string(),
                name: artist.name.clone(),
                image_url,
                thumbnail_url,
                provider: "Tidal".to_string(),
                mbid: None,
                available_providers: vec!["Tidal".to_string()],
                biography: None,
                is_followed: false,
                lastfm: None,
            });
        }

        let mut playlists = Vec::new();
        for playlist in search_results.playlists.items.iter().take(limit) {
            // Try to get cover art from playlist square_image field (common in Tidal API)
            let cover_art_url = playlist
                .square_image
                .as_ref()
                .map(|square_id| Self::format_tidal_playlist_cover_url(square_id, "640x640"));
            let thumbnail_url = playlist
                .square_image
                .as_ref()
                .map(|square_id| Self::format_tidal_playlist_cover_url(square_id, "160x160"));

            playlists.push(spelare_core::Playlist {
                id: playlist.uuid.to_string(),
                name: playlist.title.clone(),
                description: Some(playlist.description.clone()),
                cover_art_url,
                thumbnail_url,
                tracks: Vec::new(),
                provider: "Tidal".to_string(),
                total_tracks: Some(playlist.number_of_tracks),
                creator: None,
                listenbrainz_mbid: None,
                sync_enabled: false,
                is_private: false,
                last_synced_at: None,
                sync_status: spelare_core::types::SyncStatus::NotLinked,
                last_sync_error: None,
            });
        }

        Ok(SearchResults {
            tracks,
            albums,
            artists,
            playlists,
        })
    }

    async fn get_track(&self, track_id: &str) -> Result<Track> {
        // Check and refresh token if expired (before API call)
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let track_id_num = track_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid track ID: {}", e)))?;
        let track = client
            .track(track_id_num)
            .await
            .map_err(|e| Error::NotFound(format!("Track not found: {}", e)))?;

        Ok(spelare_core::Track {
            id: track_id.to_string(),
            title: track.title.clone(),
            artists: track
                .artists
                .iter()
                .map(|a| ArtistSummary {
                    name: a.name.clone(),
                    id: Some(a.id.to_string()),
                })
                .collect(),
            album: track.album.title.clone(),
            album_id: Some(track.album.id.to_string()),
            duration: Duration::from_secs(track.duration as u64),
            provider: "Tidal".to_string(),
            mbid: None,
            isrc: track.isrc.clone(),
            available_providers: vec!["Tidal".to_string()],
            cover_art_url: {
                // AlbumSummary doesn't have cover_url, so we construct it from the cover ID
                // The cover field contains the UUID which we can use to construct the URL
                track
                    .album
                    .cover
                    .as_ref()
                    .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
            },
            is_liked: false,
            local_track_id: None,
        })
    }

    async fn get_track_credits(&self, track_id: &str) -> Result<TrackCredits> {
        self.check_and_refresh_token_if_needed().await?;

        let authz_guard = self.authz.lock().await;
        let (access_token, country_code) = if let Some(authz) = authz_guard.as_ref() {
            (authz.access_token.clone(), authz.country_code.clone())
        } else {
            return Err(Error::Authentication("Not authenticated".to_string()));
        };
        drop(authz_guard);

        let client = reqwest::Client::new();
        let url = format!(
            "https://api.tidal.com/v1/tracks/{}/credits?countryCode={}",
            track_id,
            country_code.as_deref().unwrap_or("US")
        );
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch track credits: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Network(format!(
                "Failed to fetch track credits: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct TidalCredit {
            #[serde(rename = "type")]
            role: String,
            contributors: Vec<TidalContributor>,
        }

        #[derive(Deserialize)]
        struct TidalContributor {
            name: String,
            id: Option<u64>,
        }

        let data: Vec<TidalCredit> = response.json().await.map_err(|e| {
            Error::Network(format!("Failed to parse track credits response: {}", e))
        })?;

        Ok(TrackCredits {
            credits: data
                .into_iter()
                .map(|c| Credit {
                    role: c.role,
                    contributors: c
                        .contributors
                        .into_iter()
                        .map(|con| ArtistSummary {
                            name: con.name,
                            id: con.id.map(|id| id.to_string()),
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    async fn get_album(&self, album_id: &str) -> Result<Album> {
        // Check and refresh token if expired (before API call)
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let album_id_num = album_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid album ID: {}", e)))?;
        let album = client
            .album(album_id_num)
            .await
            .map_err(|e| Error::NotFound(format!("Album not found: {}", e)))?;

        // Fetch album tracks with pagination
        let mut all_tracks = Vec::new();
        let mut offset = 0u32;
        let limit = 100u32;

        loop {
            let album_tracks = client
                .album_tracks(album_id_num, Some(offset), Some(limit))
                .await
                .map_err(|e| Error::Provider(format!("Failed to fetch album tracks: {}", e)))?;

            let items_count = album_tracks.items.len() as u32;

            for track in album_tracks.items {
                all_tracks.push(spelare_core::Track {
                    id: track.id.to_string(),
                    title: track.title.clone(),
                    artists: track
                        .artists
                        .iter()
                        .map(|a| ArtistSummary {
                            name: a.name.clone(),
                            id: Some(a.id.to_string()),
                        })
                        .collect(),
                    album: album.title.clone(),
                    album_id: Some(album.id.to_string()),
                    duration: Duration::from_secs(track.duration as u64),
                    provider: "Tidal".to_string(),
                    mbid: None,
                    isrc: track.isrc.clone(),
                    available_providers: vec!["Tidal".to_string()],
                    cover_art_url: album
                        .cover
                        .as_ref()
                        .map(|id| Self::format_tidal_cover_url(id, "640x640")),
                    is_liked: false,
                    local_track_id: None,
                });
            }

            if items_count < limit {
                break;
            }

            offset += items_count;
        }

        let tracks = all_tracks;

        Ok(spelare_core::Album {
            id: album_id.to_string(),
            title: album.title.clone(),
            artists: album
                .artists
                .iter()
                .map(|a| ArtistSummary {
                    name: a.name.clone(),
                    id: Some(a.id.to_string()),
                })
                .collect(),
            cover_art_url: album
                .cover
                .as_ref()
                .map(|id| Self::format_tidal_cover_url(id, "640x640")),
            thumbnail_url: album
                .cover
                .as_ref()
                .map(|id| Self::format_tidal_cover_url(id, "160x160")),
            tracks,
            provider: "Tidal".to_string(),
            mbid: None,
            available_providers: vec!["Tidal".to_string()],
            year: album
                .release_date
                .as_ref()
                .map(|d| d.split('-').next().unwrap_or(d).to_string()),
            description: None,
            album_type: None,
        })
    }

    async fn get_artist(&self, artist_id: &str) -> Result<Artist> {
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let artist_id_num = artist_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid artist ID: {}", e)))?;
        let artist = client
            .artist(artist_id_num)
            .await
            .map_err(|e| Error::NotFound(format!("Artist not found: {}", e)))?;

        // Use picture if available, otherwise fallback to selected_album_cover_fallback
        let image_url = artist
            .picture
            .as_ref()
            .map(|picture_id| Self::format_tidal_artist_picture_url(picture_id, "750x750"))
            .or_else(|| {
                artist
                    .selected_album_cover_fallback
                    .as_ref()
                    .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
            });

        let thumbnail_url = artist
            .picture
            .as_ref()
            .map(|picture_id| Self::format_tidal_artist_picture_url(picture_id, "320x214"))
            .or_else(|| {
                artist
                    .selected_album_cover_fallback
                    .as_ref()
                    .map(|cover_id| Self::format_tidal_cover_url(cover_id, "160x160"))
            });

        // Fetch biography from Tidal API
        let biography = self.get_artist_biography(artist_id).await;

        Ok(spelare_core::Artist {
            id: artist_id.to_string(),
            name: artist.name.clone(),
            image_url,
            thumbnail_url,
            provider: "Tidal".to_string(),
            mbid: None,
            available_providers: vec!["Tidal".to_string()],
            biography,
            is_followed: false,
            lastfm: None,
        })
    }

    async fn get_artist_top_tracks(&self, artist_id: &str) -> Result<Vec<spelare_core::Track>> {
        log::info!(
            "Fetching top tracks for artist {} from Tidal API",
            artist_id
        );

        let authz_guard = self.authz.lock().await;
        let (access_token, country_code) = authz_guard
            .as_ref()
            .map(|a| (a.access_token.clone(), a.country_code.clone()))
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;
        drop(authz_guard);

        let client = reqwest::Client::new();
        let url = format!(
            "https://api.tidal.com/v1/artists/{}/toptracks?countryCode={}&limit=50",
            artist_id,
            country_code.as_deref().unwrap_or("US")
        );
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch top tracks: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Network(format!(
                "Failed to fetch top tracks: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct TidalTracksResponse {
            items: Vec<TidalTrack>,
        }

        #[derive(Deserialize)]
        struct TidalTrack {
            id: u64,
            title: String,
            artists: Vec<TidalArtistSummary>,
            album: TidalAlbumSummary,
            duration: u64,
            isrc: Option<String>,
        }

        #[derive(Deserialize)]
        struct TidalArtistSummary {
            id: u64,
            name: String,
        }

        #[derive(Deserialize)]
        struct TidalAlbumSummary {
            id: u64,
            title: String,
            cover: Option<String>,
        }

        let data: TidalTracksResponse = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse top tracks response: {}", e)))?;

        Ok(data
            .items
            .into_iter()
            .map(|t| {
                let cover_art_url = t
                    .album
                    .cover
                    .as_ref()
                    .map(|id| Self::format_tidal_cover_url(id, "640x640"));

                spelare_core::Track {
                    id: t.id.to_string(),
                    title: t.title,
                    artists: t
                        .artists
                        .into_iter()
                        .map(|a| ArtistSummary {
                            name: a.name,
                            id: Some(a.id.to_string()),
                        })
                        .collect(),
                    album: t.album.title,
                    album_id: Some(t.album.id.to_string()),
                    duration: Duration::from_secs(t.duration),
                    provider: "Tidal".to_string(),
                    mbid: None,
                    isrc: t.isrc,
                    available_providers: vec!["Tidal".to_string()],
                    cover_art_url,
                    is_liked: false,
                    local_track_id: None,
                }
            })
            .collect())
    }

    async fn get_artist_albums(&self, artist_id: &str) -> Result<Vec<spelare_core::Album>> {
        log::info!("Fetching albums for artist {} from Tidal API", artist_id);

        let authz_guard = self.authz.lock().await;
        let (access_token, country_code) = authz_guard
            .as_ref()
            .map(|a| (a.access_token.clone(), a.country_code.clone()))
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;
        drop(authz_guard);

        let client = reqwest::Client::new();
        let country = country_code.as_deref().unwrap_or("US");

        let mut all_albums = Vec::new();
        let limit = 50;
        let filters = ["ALBUMS", "EPSANDSINGLES"];

        for filter in filters {
            let mut offset = 0;
            log::info!(
                "Fetching {} for artist {} from Tidal API",
                filter,
                artist_id
            );

            loop {
                let url = format!(
                    "https://api.tidal.com/v1/artists/{}/albums?countryCode={}&limit={}&offset={}&filter={}",
                    artist_id, country, limit, offset, filter
                );

                let response = client
                    .get(&url)
                    .header("Authorization", format!("Bearer {}", access_token))
                    .send()
                    .await
                    .map_err(|e| {
                        Error::Network(format!("Failed to fetch artist albums ({}): {}", filter, e))
                    })?;

                if !response.status().is_success() {
                    log::warn!("Failed to fetch from {}: HTTP {}", url, response.status());
                    break;
                }

                #[derive(Deserialize)]
                struct TidalAlbumsResponse {
                    items: Vec<TidalAlbum>,
                }

                #[derive(Deserialize)]
                struct TidalAlbum {
                    id: u64,
                    title: String,
                    artists: Vec<TidalArtistSummary>,
                    cover: Option<String>,
                    release_date: Option<String>,
                    #[serde(rename = "type")]
                    album_type: Option<String>,
                    #[serde(rename = "numberOfTracks")]
                    number_of_tracks: Option<u32>,
                }

                #[derive(Deserialize)]
                struct TidalArtistSummary {
                    id: u64,
                    name: String,
                }

                fn parse_tidal_album_type(
                    tidal_type: Option<&str>,
                    track_count: Option<u32>,
                ) -> Option<AlbumType> {
                    match tidal_type {
                        Some("SINGLE") => Some(AlbumType::Single),
                        Some("EP") => Some(AlbumType::EP),
                        Some("COMPILATION") => Some(AlbumType::Compilation),
                        Some("ALBUM") => Some(AlbumType::Album),
                        None => {
                            // Use track count heuristic if type not provided
                            match track_count {
                                Some(1..=3) => Some(AlbumType::Single),
                                Some(4..=6) => Some(AlbumType::EP),
                                Some(7..) => Some(AlbumType::Album),
                                _ => Some(AlbumType::Album),
                            }
                        }
                        _ => None,
                    }
                }

                let data_value: serde_json::Value = response.json().await.map_err(|e| {
                    Error::Network(format!("Failed to parse artist albums response: {}", e))
                })?;

                let data: TidalAlbumsResponse =
                    serde_json::from_value(data_value).map_err(|e| {
                        Error::Network(format!("Failed to deserialize artist albums: {}", e))
                    })?;

                let items_len = data.items.len();
                if items_len == 0 {
                    break;
                }

                for a in data.items {
                    let cover_art_url = a
                        .cover
                        .as_ref()
                        .map(|id| Self::format_tidal_cover_url(id, "640x640"));
                    let thumbnail_url = a
                        .cover
                        .as_ref()
                        .map(|id| Self::format_tidal_cover_url(id, "160x160"));
                    let album_type =
                        parse_tidal_album_type(a.album_type.as_deref(), a.number_of_tracks);
                    log::info!(
                        "Tidal album: {} (type: {:?}, raw_type: {:?}, tracks: {:?})",
                        a.title,
                        album_type,
                        a.album_type,
                        a.number_of_tracks
                    );

                    all_albums.push(spelare_core::Album {
                        id: a.id.to_string(),
                        title: a.title,
                        artists: a
                            .artists
                            .into_iter()
                            .map(|art| ArtistSummary {
                                name: art.name,
                                id: Some(art.id.to_string()),
                            })
                            .collect(),
                        cover_art_url,
                        thumbnail_url,
                        tracks: Vec::new(),
                        provider: "Tidal".to_string(),
                        mbid: None,
                        available_providers: vec!["Tidal".to_string()],
                        year: a
                            .release_date
                            .as_ref()
                            .map(|d| d.split('-').next().unwrap_or(d).to_string()),
                        description: None,
                        album_type,
                    });
                }

                if items_len < limit as usize {
                    break;
                }
                offset += limit;
            }
        }

        Ok(all_albums)
    }

    async fn get_similar_artists(&self, artist_id: &str) -> Result<Vec<spelare_core::Artist>> {
        let authz_guard = self.authz.lock().await;
        let (access_token, country_code) = authz_guard
            .as_ref()
            .map(|a| (a.access_token.clone(), a.country_code.clone()))
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;
        drop(authz_guard);

        // Try v1 API first as it's more likely to work with existing credentials
        let mut url = format!("https://api.tidal.com/v1/artists/{}/similar", artist_id);
        if let Some(ref cc) = country_code {
            url.push_str(&format!("?countryCode={}", cc));
        }

        log::info!("Fetching similar artists from Tidal v1: {}", url);

        let client = reqwest::Client::new();
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch similar artists: {}", e)))?;

        let status = response.status();

        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            log::warn!(
                "Tidal v1 similar artists failed (HTTP {}), trying v2... Body: {}",
                status,
                body
            );

            // Fallback to v2 API
            let mut v2_url = format!(
                "https://openapi.tidal.com/v2/artists/{}/similarArtists",
                artist_id
            );
            if let Some(cc) = country_code.clone() {
                v2_url.push_str(&format!("?countryCode={}", cc));
            }

            let v2_response = client
                .get(&v2_url)
                .header("Authorization", format!("Bearer {}", access_token))
                .send()
                .await
                .map_err(|e| {
                    Error::Network(format!("Failed to fetch similar artists v2: {}", e))
                })?;

            if !v2_response.status().is_success() {
                let v2_status = v2_response.status();
                let v2_body = v2_response.text().await.unwrap_or_default();
                log::error!(
                    "Tidal v2 similar artists error: {} - {}",
                    v2_status,
                    v2_body
                );
                return Err(Error::Network(format!(
                    "Failed to fetch similar artists: HTTP {}",
                    v2_status
                )));
            }

            #[derive(Deserialize)]
            struct TidalV2Response {
                data: Vec<TidalV2Artist>,
            }

            #[derive(Deserialize)]
            struct TidalV2Artist {
                id: String,
                attributes: TidalV2ArtistAttributes,
            }

            #[derive(Deserialize)]
            struct TidalV2ArtistAttributes {
                name: String,
                #[serde(rename = "imageLinks")]
                image_links: Option<Vec<TidalV2ImageLink>>,
            }

            #[derive(Deserialize)]
            struct TidalV2ImageLink {
                href: String,
                meta: TidalV2ImageMeta,
            }

            #[derive(Deserialize)]
            struct TidalV2ImageMeta {
                width: u32,
            }

            let data: TidalV2Response = v2_response.json().await.map_err(|e| {
                Error::Network(format!(
                    "Failed to parse similar artists v2 response: {}",
                    e
                ))
            })?;

            return Ok(data
                .data
                .into_iter()
                .map(|a| {
                    let image_url = a
                        .attributes
                        .image_links
                        .as_ref()
                        .and_then(|links| {
                            links.iter().find(|l| l.meta.width >= 600).or(links.first())
                        })
                        .map(|l| l.href.clone());
                    let thumbnail_url = a
                        .attributes
                        .image_links
                        .as_ref()
                        .and_then(|links| {
                            links.iter().find(|l| l.meta.width >= 160).or(links.first())
                        })
                        .map(|l| l.href.clone());

                    spelare_core::Artist {
                        id: a.id,
                        name: a.attributes.name,
                        image_url,
                        thumbnail_url,
                        provider: "Tidal".to_string(),
                        mbid: None,
                        available_providers: vec!["Tidal".to_string()],
                        biography: None,
                        is_followed: false,
                        lastfm: None,
                    }
                })
                .collect());
        }

        // V1 Success
        #[derive(Deserialize)]
        struct TidalV1Response {
            items: Vec<TidalV1Artist>,
        }

        #[derive(Deserialize)]
        struct TidalV1Artist {
            id: u64,
            name: String,
            picture: Option<String>,
            #[serde(rename = "selectedAlbumCoverFallback")]
            selected_album_cover_fallback: Option<String>,
        }

        let data: TidalV1Response = response.json().await.map_err(|e| {
            Error::Network(format!(
                "Failed to parse similar artists v1 response: {}",
                e
            ))
        })?;

        log::info!("Found {} similar artists from Tidal v1", data.items.len());

        Ok(data
            .items
            .into_iter()
            .map(|a| {
                let image_url = a
                    .picture
                    .as_ref()
                    .map(|picture_id| Self::format_tidal_artist_picture_url(picture_id, "750x750"))
                    .or_else(|| {
                        a.selected_album_cover_fallback
                            .as_ref()
                            .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
                    });

                let thumbnail_url = a
                    .picture
                    .as_ref()
                    .map(|picture_id| Self::format_tidal_artist_picture_url(picture_id, "320x214"))
                    .or_else(|| {
                        a.selected_album_cover_fallback
                            .as_ref()
                            .map(|cover_id| Self::format_tidal_cover_url(cover_id, "160x160"))
                    });

                spelare_core::Artist {
                    id: a.id.to_string(),
                    name: a.name,
                    image_url,
                    thumbnail_url,
                    provider: "Tidal".to_string(),
                    mbid: None,
                    available_providers: vec!["Tidal".to_string()],
                    biography: None,
                    is_followed: false,
                    lastfm: None,
                }
            })
            .collect())
    }

    async fn get_playlist(&self, playlist_id: &str) -> Result<Playlist> {
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let playlist = client
            .playlist(playlist_id)
            .await
            .map_err(|e| Error::NotFound(format!("Playlist not found: {}", e)))?;

        // Fetch initial playlist tracks (first page only)
        let mut tracks = Vec::new();
        let limit = 100u32;

        let playlist_tracks = client
            .playlist_tracks(playlist_id, Some(0), Some(limit))
            .await
            .map_err(|e| Error::Provider(format!("Failed to fetch playlist tracks: {}", e)))?;

        for track in playlist_tracks.items {
            tracks.push(spelare_core::Track {
                id: track.id.to_string(),
                title: track.title.clone(),
                artists: track
                    .artists
                    .iter()
                    .map(|a| ArtistSummary {
                        name: a.name.clone(),
                        id: Some(a.id.to_string()),
                    })
                    .collect(),
                album: track.album.title.clone(),
                album_id: Some(track.album.id.to_string()),
                duration: Duration::from_secs(track.duration as u64),
                provider: "Tidal".to_string(),
                mbid: None,
                isrc: track.isrc.clone(),
                available_providers: vec!["Tidal".to_string()],
                cover_art_url: {
                    // AlbumSummary doesn't have cover_url, so we construct it from the cover ID
                    // The cover field contains the UUID which we can use to construct the URL
                    track
                        .album
                        .cover
                        .as_ref()
                        .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
                },
                is_liked: false,
                local_track_id: None,
            });
        }

        // Try to get cover art from playlist square_image field (common in Tidal API)
        let cover_art_url = playlist
            .square_image
            .as_ref()
            .map(|square_id| Self::format_tidal_playlist_cover_url(square_id, "640x640"));
        let thumbnail_url = playlist
            .square_image
            .as_ref()
            .map(|square_id| Self::format_tidal_playlist_cover_url(square_id, "160x160"));

        Ok(spelare_core::Playlist {
            id: playlist_id.to_string(),
            name: playlist.title.clone(),
            description: Some(playlist.description.replace("<br/>", "\n\n")),
            cover_art_url,
            thumbnail_url,
            tracks,
            provider: "Tidal".to_string(),
            total_tracks: Some(playlist.number_of_tracks),
            creator: None,
            listenbrainz_mbid: None,
            sync_enabled: false,
            is_private: false,
            last_synced_at: None,
            sync_status: spelare_core::types::SyncStatus::NotLinked,
            last_sync_error: None,
        })
    }

    async fn get_playlist_tracks(
        &self,
        playlist_id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<spelare_core::Track>> {
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        log::debug!(
            "Fetching playlist tracks for {} (offset: {}, limit: {})",
            playlist_id,
            offset,
            limit
        );
        let playlist_tracks = client
            .playlist_tracks(playlist_id, Some(offset), Some(limit))
            .await
            .map_err(|e| Error::Provider(format!("Failed to fetch playlist tracks: {}", e)))?;

        log::debug!(
            "Fetched {} tracks for playlist {}",
            playlist_tracks.items.len(),
            playlist_id
        );

        let mut tracks = Vec::new();
        for track in playlist_tracks.items {
            tracks.push(spelare_core::Track {
                id: track.id.to_string(),
                title: track.title.clone(),
                artists: track
                    .artists
                    .iter()
                    .map(|a| ArtistSummary {
                        name: a.name.clone(),
                        id: Some(a.id.to_string()),
                    })
                    .collect(),
                album: track.album.title.clone(),
                album_id: Some(track.album.id.to_string()),
                duration: Duration::from_secs(track.duration as u64),
                provider: "Tidal".to_string(),
                mbid: None,
                isrc: track.isrc.clone(),
                available_providers: vec!["Tidal".to_string()],
                cover_art_url: {
                    track
                        .album
                        .cover
                        .as_ref()
                        .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
                },
                is_liked: false,
                local_track_id: None,
            });
        }

        Ok(tracks)
    }

    async fn get_user_playlists(&self) -> Result<Vec<spelare_core::Playlist>> {
        // Check and refresh token if expired (before API call)
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let mut all_playlists = Vec::new();
        let mut offset = 0u32;
        let limit = 100u32;

        loop {
            let playlists = client
                .user_playlists(Some(offset), Some(limit))
                .await
                .map_err(|e| Error::Provider(format!("Failed to get playlists: {}", e)))?;

            let items_count = playlists.items.len() as u32;
            if items_count == 0 {
                break;
            }

            for playlist in playlists.items {
                // Try to get cover art from playlist square_image field (common in Tidal API)
                let cover_art_url = playlist
                    .square_image
                    .as_ref()
                    .map(|square_id| Self::format_tidal_playlist_cover_url(square_id, "640x640"));
                let thumbnail_url = playlist
                    .square_image
                    .as_ref()
                    .map(|square_id| Self::format_tidal_playlist_cover_url(square_id, "160x160"));

                // Convert directly from the playlist item to avoid extra API calls
                all_playlists.push(spelare_core::Playlist {
                    id: playlist.uuid.to_string(),
                    name: playlist.title.clone(),
                    description: Some(playlist.description.clone()),
                    cover_art_url,
                    thumbnail_url,
                    tracks: Vec::new(),
                    provider: "Tidal".to_string(),
                    total_tracks: Some(playlist.number_of_tracks),
                    creator: None,
                    listenbrainz_mbid: None,
                    sync_enabled: false,
                    is_private: false,
                    last_synced_at: None,
                    sync_status: spelare_core::types::SyncStatus::NotLinked,
                    last_sync_error: None,
                });
            }

            offset += items_count;
        }

        Ok(all_playlists)
    }

    async fn get_user_liked_tracks(&self) -> Result<Vec<spelare_core::Track>> {
        // Check and refresh token if needed
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        // Fetch favorite tracks (usercollections) with pagination
        let mut all_tracks = Vec::new();
        let mut offset = Some(0u32);
        let limit = Some(100u32); // Maximum items per request
        let mut total_fetched = 0u32;

        loop {
            let favorite_tracks = client
                .favorite_tracks(offset, limit, None, None)
                .await
                .map_err(|e| Error::Provider(format!("Failed to get favorite tracks: {}", e)))?;

            let items_count = favorite_tracks.items.len() as u32;
            if items_count == 0 {
                break;
            }

            // Convert favorite track items to spelare_core::Track
            for favorite in favorite_tracks.items {
                let track = favorite.item;
                all_tracks.push(spelare_core::Track {
                    id: track.id.to_string(),
                    title: track.title.clone(),
                    artists: track
                        .artists
                        .iter()
                        .map(|a| ArtistSummary {
                            name: a.name.clone(),
                            id: Some(a.id.to_string()),
                        })
                        .collect(),
                    album: track.album.title.clone(),
                    album_id: Some(track.album.id.to_string()),
                    duration: Duration::from_secs(track.duration as u64),
                    provider: "Tidal".to_string(),
                    mbid: None,
                    isrc: track.isrc.clone(),
                    available_providers: vec!["Tidal".to_string()],
                    cover_art_url: {
                        // AlbumSummary doesn't have cover_url, so we construct it from the cover ID
                        // The cover field contains the UUID which we can use to construct the URL
                        track
                            .album
                            .cover
                            .as_ref()
                            .map(|cover_id| Self::format_tidal_cover_url(cover_id, "640x640"))
                    },
                    is_liked: true,
                    local_track_id: None,
                });
            }

            total_fetched += items_count;

            // Update offset for next page
            offset = Some(total_fetched);
        }

        log::info!("Fetched {} liked tracks from Tidal", all_tracks.len());
        Ok(all_tracks)
    }

    async fn get_user_liked_albums(&self) -> Result<Vec<spelare_core::Album>> {
        // Check and refresh token if expired (before API call)
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        // Fetch favorite albums with pagination
        let mut all_albums = Vec::new();
        let mut offset = Some(0u32);
        let limit = Some(100u32); // Maximum items per request
        let mut total_fetched = 0u32;

        loop {
            let favorite_albums = client
                .favorite_albums(offset, limit, None, None)
                .await
                .map_err(|e| Error::Provider(format!("Failed to get favorite albums: {}", e)))?;

            let items_count = favorite_albums.items.len() as u32;
            if items_count == 0 {
                break;
            }

            // Convert favorite album items to spelare_core::Album
            for favorite in favorite_albums.items {
                let album = favorite.item;
                let cover_art_url = album
                    .cover
                    .as_ref()
                    .map(|id| Self::format_tidal_cover_url(id, "640x640"));
                let thumbnail_url = album
                    .cover
                    .as_ref()
                    .map(|id| Self::format_tidal_cover_url(id, "160x160"));

                all_albums.push(spelare_core::Album {
                    id: album.id.to_string(),
                    title: album.title.clone(),
                    artists: album
                        .artists
                        .iter()
                        .map(|a| ArtistSummary {
                            name: a.name.clone(),
                            id: Some(a.id.to_string()),
                        })
                        .collect(),
                    cover_art_url,
                    thumbnail_url,
                    tracks: Vec::new(), // Would need to fetch separately
                    provider: "Tidal".to_string(),
                    mbid: None,
                    available_providers: vec!["Tidal".to_string()],
                    year: album
                        .release_date
                        .as_ref()
                        .map(|d| d.split('-').next().unwrap_or(d).to_string()),
                    description: None,
                    album_type: None,
                });
            }

            total_fetched += items_count;

            // Update offset for next page
            offset = Some(total_fetched);
        }

        log::info!("Fetched {} liked albums from Tidal", all_albums.len());
        Ok(all_albums)
    }

    async fn get_user_liked_artists(&self) -> Result<Vec<spelare_core::Artist>> {
        // Check and refresh token if expired (before API call)
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        // Fetch favorite artists with pagination
        let mut all_artists = Vec::new();
        let mut offset = Some(0u32);
        let limit = Some(100u32); // Maximum items per request
        let mut total_fetched = 0u32;

        loop {
            let favorite_artists = client
                .favorite_artists(offset, limit, None, None)
                .await
                .map_err(|e| Error::Provider(format!("Failed to get favorite artists: {}", e)))?;

            let items_count = favorite_artists.items.len() as u32;
            if items_count == 0 {
                break;
            }

            // Convert favorite artist items to spelare_core::Artist
            for favorite in favorite_artists.items {
                let artist = favorite.item;
                all_artists.push(spelare_core::Artist {
                    id: artist.id.to_string(),
                    name: artist.name.clone(),
                    image_url: artist.picture_url(750, 750),
                    thumbnail_url: artist.picture_url(320, 320),
                    provider: "Tidal".to_string(),
                    mbid: None,
                    available_providers: vec!["Tidal".to_string()],
                    biography: None,
                    is_followed: true,
                    lastfm: None,
                });
            }

            total_fetched += items_count;

            // Update offset for next page
            offset = Some(total_fetched);
        }

        log::info!("Fetched {} liked artists from Tidal", all_artists.len());
        Ok(all_artists)
    }

    fn set_quality(&self, quality: MusicQuality) {
        if let Ok(mut cache) = self.playback_info_cache.lock() {
            cache.clear();
        }

        if let Ok(mut q) = self.quality.try_lock() {
            *q = quality;
        } else {
            let quality_clone = self.quality.clone();
            tokio::spawn(async move {
                let mut q = quality_clone.lock().await;
                *q = quality;
            });
        }
    }

    async fn like_track(&self, track_id: &str) -> Result<()> {
        log::info!("Liking track {} on Tidal", track_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let track_id_num = track_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid track ID: {}", e)))?;

        client
            .add_favorite_track(track_id_num)
            .await
            .map_err(|e| Error::Provider(format!("Failed to like track: {}", e)))?;
        Ok(())
    }

    async fn unlike_track(&self, track_id: &str) -> Result<()> {
        log::info!("Unliking track {} on Tidal", track_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let track_id_num = track_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid track ID: {}", e)))?;

        client
            .remove_favorite_track(track_id_num)
            .await
            .map_err(|e| Error::Provider(format!("Failed to unlike track: {}", e)))?;
        Ok(())
    }

    async fn like_album(&self, album_id: &str) -> Result<()> {
        log::info!("Liking album {} on Tidal", album_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let album_id_num = album_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid album ID: {}", e)))?;

        client
            .add_favorite_album(album_id_num)
            .await
            .map_err(|e| Error::Provider(format!("Failed to like album: {}", e)))?;
        Ok(())
    }

    async fn unlike_album(&self, album_id: &str) -> Result<()> {
        log::info!("Unliking album {} on Tidal", album_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let album_id_num = album_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid album ID: {}", e)))?;

        client
            .remove_favorite_album(album_id_num)
            .await
            .map_err(|e| Error::Provider(format!("Failed to unlike album: {}", e)))?;
        Ok(())
    }

    async fn follow_artist(&self, artist_id: &str) -> Result<()> {
        log::info!("Following artist {} on Tidal", artist_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let artist_id_num = artist_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid artist ID: {}", e)))?;

        client
            .add_favorite_artist(artist_id_num)
            .await
            .map_err(|e| Error::Provider(format!("Failed to follow artist: {}", e)))?;
        Ok(())
    }

    async fn unfollow_artist(&self, artist_id: &str) -> Result<()> {
        log::info!("Unfollowing artist {} on Tidal", artist_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let artist_id_num = artist_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid artist ID: {}", e)))?;

        client
            .remove_favorite_artist(artist_id_num)
            .await
            .map_err(|e| Error::Provider(format!("Failed to unfollow artist: {}", e)))?;
        Ok(())
    }

    async fn is_following_artist(&self, artist_id: &str) -> Result<bool> {
        log::debug!("Checking if artist {} is followed on Tidal", artist_id);
        self.check_and_refresh_token_if_needed().await?;
        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;
        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let artist_id_num = artist_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid artist ID: {}", e)))?;

        let favorites = client
            .favorite_artists(Some(0), Some(100), None, None)
            .await
            .map_err(|e| Error::Provider(format!("Failed to fetch favorite artists: {}", e)))?;

        Ok(favorites.items.iter().any(|a| a.item.id == artist_id_num))
    }

    fn get_track_url(&self, track_id: &str) -> String {
        format!("https://tidal.com/track/{}", track_id)
    }

    async fn get_track_stream_url(&self, track_id: &str) -> Result<String> {
        match self.get_track_playback_info(track_id).await?.source {
            TidalPlaybackSource::DirectUrl(url) => Ok(url),
            TidalPlaybackSource::DashManifest(_) => Err(Error::Playback(
                "Tidal track requires DASH playback".to_string(),
            )),
        }
    }

    async fn get_track_audio_data(&self, track_id: &str) -> Result<Vec<u8>> {
        let stream_url = self.get_track_stream_url(track_id).await?;
        let response = reqwest::get(&stream_url)
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch audio: {}", e)))?;
        let bytes = response
            .bytes()
            .await
            .map_err(|e| Error::Network(format!("Failed to read audio data: {}", e)))?;
        Ok(bytes.to_vec())
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    async fn logout(&mut self) -> Result<()> {
        self.clear_auth_state().await;

        let mut pending_pkce_guard = self.pending_pkce.lock().await;
        *pending_pkce_guard = None;

        self.clear_cached_auth_files();

        log::info!("Logged out from Tidal and cleared cache");
        Ok(())
    }

    async fn seek(&self, position_ms: u32) -> Result<()> {
        self.seek(position_ms).await
    }
}

impl TidalProvider {
    /// Restore authentication from cache only, without starting login flow
    /// Returns true if cached auth was successfully restored, false otherwise
    pub async fn restore_cached_auth(&mut self) -> Result<bool> {
        // Only try to load from cache, don't start interactive login
        self.load_cached_authz().await
    }

    fn quality_preferences(desired_quality: MusicQuality) -> Vec<tidalrs::AudioQuality> {
        match desired_quality {
            MusicQuality::VeryHigh => vec![
                tidalrs::AudioQuality::HiResLossless,
                tidalrs::AudioQuality::Lossless,
                tidalrs::AudioQuality::High,
                tidalrs::AudioQuality::Low,
            ],
            MusicQuality::High => vec![tidalrs::AudioQuality::High, tidalrs::AudioQuality::Low],
            MusicQuality::Normal => vec![tidalrs::AudioQuality::High, tidalrs::AudioQuality::Low],
            MusicQuality::Low => vec![tidalrs::AudioQuality::Low],
        }
    }

    fn playback_quality_param(quality: tidalrs::AudioQuality) -> &'static str {
        match quality {
            tidalrs::AudioQuality::Low => "LOW",
            tidalrs::AudioQuality::High => "HIGH",
            tidalrs::AudioQuality::Lossless => "LOSSLESS",
            tidalrs::AudioQuality::HiResLossless => "HI_RES_LOSSLESS",
        }
    }

    fn parse_dash_playback_info(body: &str) -> Result<TidalDashPlaybackInfo> {
        serde_json::from_str(body).map_err(|e| {
            Error::Provider(format!(
                "Failed to parse Tidal playback info response: {}",
                e
            ))
        })
    }

    async fn fetch_dash_playback_info(
        &self,
        track_id: u64,
        quality: tidalrs::AudioQuality,
    ) -> Result<TidalDashPlaybackInfo> {
        let mut allow_forced_refresh = true;

        loop {
            let authz_guard = self.authz.lock().await;
            let (access_token, country_code) = if let Some(authz) = authz_guard.as_ref() {
                (
                    authz.access_token.clone(),
                    authz
                        .country_code
                        .clone()
                        .unwrap_or_else(|| "US".to_string()),
                )
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            };
            drop(authz_guard);

            let response = reqwest::Client::new()
                .get(format!(
                    "https://api.tidal.com/v1/tracks/{}/playbackinfopostpaywall",
                    track_id
                ))
                .query(&[
                    ("audioquality", Self::playback_quality_param(quality)),
                    ("playbackmode", "STREAM"),
                    ("assetpresentation", "FULL"),
                    ("countryCode", country_code.as_str()),
                ])
                .header("Authorization", format!("Bearer {}", access_token))
                .header(
                    reqwest::header::USER_AGENT,
                    "Mozilla/5.0 (Linux; Android 12; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/91.0.4472.114 Safari/537.36",
                )
                .send()
                .await
                .map_err(|e| {
                    Error::Network(format!("Failed to fetch Tidal playback info: {}", e))
                })?;

            let status = response.status();
            let body = response.text().await.map_err(|e| {
                Error::Network(format!(
                    "Failed to read Tidal playback info response: {}",
                    e
                ))
            })?;

            if status.is_success() {
                return Self::parse_dash_playback_info(&body);
            }

            if allow_forced_refresh
                && matches!(
                    status,
                    reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                )
            {
                log::warn!(
                    "Tidal playback request returned HTTP {} for track {}; forcing token refresh and retrying once",
                    status.as_u16(),
                    track_id
                );

                allow_forced_refresh = false;
                self.force_refresh_cached_authz(&access_token).await.map_err(|error| {
                    Error::Authentication(format!(
                        "Tidal playback authentication refresh failed: {}",
                        error
                    ))
                })?;
                continue;
            }

            return Err(Error::Provider(format!(
                "Tidal playback request failed for track {} at quality {}: HTTP {} {}",
                track_id,
                Self::playback_quality_param(quality),
                status.as_u16(),
                body
            )));
        }
    }

    pub async fn get_track_playback_info(&self, track_id: &str) -> Result<TidalPlaybackInfo> {
        self.check_and_refresh_token_if_needed().await?;

        let track_id_num = track_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid track ID: {}", e)))?;
        let desired_quality = *self.quality.lock().await;
        let cache_key = Self::playback_info_cache_key(track_id, desired_quality);

        if let Some(cached) = self.cached_playback_info(&cache_key) {
            return Ok(cached);
        }

        let mut last_error = None;
        for quality in Self::quality_preferences(desired_quality) {
            match self.fetch_dash_playback_info(track_id_num, quality).await {
                Ok(playback_info) => {
                    let actual_quality = playback_info.audio_quality;

                    if let Some(url) = Self::parse_direct_url(&playback_info)? {
                        let info = TidalPlaybackInfo {
                            source: TidalPlaybackSource::DirectUrl(url),
                            display_quality: Self::map_quality_label(actual_quality).to_string(),
                            bit_depth: playback_info.bit_depth,
                            sample_rate: playback_info.sample_rate,
                        };
                        self.store_playback_info_cache(cache_key, info.clone());
                        return Ok(info);
                    }

                    if playback_info
                        .manifest_mime_type
                        .contains("application/dash+xml")
                    {
                        let info = TidalPlaybackInfo {
                            source: TidalPlaybackSource::DashManifest(
                                playback_info.unpack_manifest().map_err(|e| {
                                    Error::Provider(format!(
                                        "Failed to decode Tidal DASH manifest: {}",
                                        e
                                    ))
                                })?,
                            ),
                            display_quality: Self::map_quality_label(actual_quality).to_string(),
                            bit_depth: playback_info.bit_depth,
                            sample_rate: playback_info.sample_rate,
                        };
                        self.store_playback_info_cache(cache_key, info.clone());
                        return Ok(info);
                    }

                    last_error = Some(format!(
                        "Unsupported Tidal manifest type {}",
                        playback_info.manifest_mime_type
                    ));
                }
                Err(e) => {
                    last_error = Some(e.to_string());
                }
            }
        }

        Err(Error::Provider(format!(
            "Failed to resolve Tidal playback info for track {}. Last error: {}",
            track_id,
            last_error.unwrap_or_else(|| "Unknown error".to_string())
        )))
    }

    /// Get track stream URL and quality
    /// Returns both the URL and the quality level that was successfully used
    pub async fn get_track_stream_url_with_quality(
        &self,
        track_id: &str,
    ) -> Result<(String, String)> {
        let playback_info = self.get_track_playback_info(track_id).await?;
        match playback_info.source {
            TidalPlaybackSource::DirectUrl(url) => Ok((url, playback_info.display_quality)),
            TidalPlaybackSource::DashManifest(_) => Err(Error::Playback(
                "Tidal track requires DASH playback".to_string(),
            )),
        }
    }

    /// Seek to a position in milliseconds
    /// For Tidal, this is currently a no-op as playback is handled by the GUI
    pub async fn seek(&self, _position_ms: u32) -> Result<()> {
        Ok(())
    }

    /// Get albums for a specific artist
    /// This is a helper method that uses the tidalrs artist_albums API
    pub async fn get_artist_albums(&self, artist_id: &str) -> Result<Vec<spelare_core::Album>> {
        // Check and refresh token if expired
        self.check_and_refresh_token_if_needed().await?;

        let client_mutex = self.get_client_mutex();
        let mut client_guard = client_mutex.lock().await;

        // Recreate client from authz if needed
        if client_guard.is_none() {
            let authz_guard = self.authz.lock().await;
            if let Some(authz) = authz_guard.as_ref() {
                *client_guard = Some(create_tidal_client().with_authz(authz.clone()));
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        }

        let client = client_guard
            .as_mut()
            .ok_or_else(|| Error::Authentication("Not authenticated".to_string()))?;

        let artist_id_num = artist_id
            .parse::<u64>()
            .map_err(|e| Error::NotFound(format!("Invalid artist ID: {}", e)))?;

        // Fetch albums with pagination - get up to 100 albums
        let mut all_albums = Vec::new();
        let mut offset = 0;
        let limit = 50;

        loop {
            let albums_result = client
                .artist_albums(artist_id_num, None, Some(offset), Some(limit))
                .await
                .map_err(|e| Error::Provider(format!("Failed to get artist albums: {}", e)))?;

            let items_len = albums_result.items.len();
            for album in albums_result.items {
                let cover_art_url = album
                    .cover
                    .as_ref()
                    .map(|id| Self::format_tidal_cover_url(id, "640x640"));
                let thumbnail_url = album.cover_url(160, 160);

                all_albums.push(spelare_core::Album {
                    id: album.id.to_string(),
                    title: album.title.clone(),
                    artists: album
                        .artists
                        .iter()
                        .map(|a| spelare_core::ArtistSummary {
                            name: a.name.clone(),
                            id: Some(a.id.to_string()),
                        })
                        .collect(),
                    cover_art_url,
                    thumbnail_url,
                    tracks: Vec::new(), // Would need to fetch separately
                    provider: "Tidal".to_string(),
                    mbid: None,
                    available_providers: vec!["Tidal".to_string()],
                    year: album
                        .release_date
                        .as_ref()
                        .map(|d| d.split('-').next().unwrap_or(d).to_string()),
                    description: None,
                    album_type: None,
                });
            }

            // Check if there are more albums
            if items_len < limit as usize || all_albums.len() >= 100 {
                break;
            }
            offset += limit;
        }

        Ok(all_albums)
    }
}

impl TidalProvider {
    async fn playlist_sync_client(
        &self,
    ) -> Result<tokio::sync::OwnedMutexGuard<Option<TidalClient>>> {
        self.check_and_refresh_token_if_needed().await?;
        let mut client = self.get_client_mutex().lock_owned().await;
        if client.is_none() {
            let authz = self
                .authz
                .lock()
                .await
                .clone()
                .ok_or_else(|| Error::Authentication("Not authenticated".into()))?;
            *client = Some(create_tidal_client().with_authz(authz));
        }
        Ok(client)
    }

    pub async fn sync_playlist_snapshot(&self, id: &str) -> Result<(Playlist, String)> {
        let first = self
            .playlist_sync_client()
            .await?
            .as_ref()
            .unwrap()
            .playlist(id)
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        let mut playlist = self.get_playlist(id).await?;
        let mut offset = 100;
        while offset < first.number_of_tracks {
            playlist
                .tracks
                .extend(self.get_playlist_tracks(id, offset, 100).await?);
            offset += 100;
        }
        let latest = self
            .playlist_sync_client()
            .await?
            .as_ref()
            .unwrap()
            .playlist(id)
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        if playlist.tracks.len() != first.number_of_tracks as usize || first.etag != latest.etag {
            return Err(Error::Provider(
                "Playlist changed or could not be read completely".into(),
            ));
        }
        Ok((playlist, latest.etag.unwrap_or_default()))
    }

    pub async fn sync_create_playlist(&self, title: &str) -> Result<String> {
        let client = self.playlist_sync_client().await?;
        client
            .as_ref()
            .unwrap()
            .create_playlist(title, "")
            .await
            .map(|p| p.uuid)
            .map_err(|e| Error::Provider(e.to_string()))
    }

    pub async fn sync_add_playlist_tracks(
        &self,
        id: &str,
        tracks: &[&str],
        version: &str,
    ) -> Result<()> {
        if version.is_empty() {
            return Err(Error::Provider("Playlist revision is unavailable".into()));
        }
        let tracks = tracks
            .iter()
            .map(|id| id.parse::<u64>())
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Provider(e.to_string()))?;
        self.playlist_sync_client()
            .await?
            .as_ref()
            .unwrap()
            .add_tracks_to_playlist(id, version, tracks, true)
            .await
            .map_err(|e| Error::Provider(e.to_string()))
    }

    pub async fn sync_remove_playlist_track(
        &self,
        id: &str,
        index: usize,
        track: &str,
        version: &str,
    ) -> Result<()> {
        let client = self.playlist_sync_client().await?;
        let client = client.as_ref().unwrap();
        let playlist = client
            .playlist(id)
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        if playlist.number_of_videos > 0 {
            return Err(Error::NotSupported(
                "Removing by index in a mixed audio/video TIDAL playlist".into(),
            ));
        }
        if version.is_empty() || playlist.etag.as_deref() != Some(version) {
            return Err(Error::Provider("Playlist changed".into()));
        }
        let page = client
            .playlist_tracks(id, Some(index as u32), Some(1))
            .await
            .map_err(|e| Error::Provider(e.to_string()))?;
        if page
            .items
            .first()
            .is_none_or(|item| item.id.to_string() != track)
        {
            return Err(Error::Provider("Playlist item changed".into()));
        }
        client
            .remove_track_from_playlist_by_index(id, version, index)
            .await
            .map_err(|e| Error::Provider(e.to_string()))
    }
}
