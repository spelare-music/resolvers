#![allow(deprecated)]

use crate::youtube_botguard::{BotGuardHelperClient, PoTokenPair};
use async_trait::async_trait;
use flate2::read::GzDecoder;
use reqwest::header::{ACCEPT, ACCEPT_ENCODING, ORIGIN, REFERER, USER_AGENT};
use rusty_ytdl::{
    choose_format, extract_functions, get_html5player, parse_video_formats, PlaybackSurface,
    PlayerResponse, RequestOptions, Thumbnail as RustyThumbnail, Video, VideoError, VideoFormat,
    VideoOptions, VideoQuality, VideoSearchOptions,
};
use serde_json::json;
use sha1::{Digest, Sha1};
use spelare_core::error::{Error, Result};
use spelare_core::types::{
    Album, Artist, ArtistSummary, MusicQuality, Playlist, SearchResults, Track, TrackCredits,
};
use spelare_core::Provider as ProviderTrait;
use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use url::Url;
use ytmapi_rs::auth::BrowserToken;
use ytmapi_rs::common::{
    AlbumID, ArtistChannelID, LikeStatus, PlaylistID, Thumbnail, VideoID, YoutubeID,
};
use ytmapi_rs::parse::{
    AlbumResult, ArtistSong, GetAlbum, GetArtist, ParsedSongAlbum, ParsedSongArtist, PlaylistItem,
    PlaylistSong, SearchResultAlbum, SearchResultArtist, SearchResultPlaylist, SearchResultSong,
    TableListSong,
};
use ytmapi_rs::YtMusic;

#[derive(Clone, Debug, Default)]
struct YoutubeSessionMetadata {
    visitor_data: Option<String>,
    data_sync_id: Option<String>,
}

impl YoutubeSessionMetadata {
    fn session_id(&self) -> Option<String> {
        self.data_sync_id
            .clone()
            .or_else(|| self.visitor_data.clone())
    }

    fn is_usable(&self) -> bool {
        self.visitor_data.is_some() || self.data_sync_id.is_some()
    }
}

const YTM_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";
const YTM_ORIGIN: &str = "https://music.youtube.com";
const YTM_REFERER: &str = "https://music.youtube.com/";
const YTM_PLAYER_API_URL: &str = "https://music.youtube.com/youtubei/v1/player";
const YTM_PLAYER_API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";
const YTM_WEB_CLIENT_NAME: &str = "WEB_REMIX";
const YTM_WEB_CLIENT_ID: &str = "67";
const YTM_WEB_CLIENT_VERSION: &str = "1.20250310.01.00";
const YTM_ANDROID_VR_CLIENT_NAME: &str = "ANDROID_VR";
const YTM_ANDROID_VR_CLIENT_ID: &str = "28";
const YTM_ANDROID_VR_CLIENT_VERSION: &str = "1.61.48";
const YTM_ANDROID_VR_USER_AGENT: &str = "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12; en_US; Oculus Quest 3; Build/SQ3A.220605.009.A1; Cronet/132.0.6808.3)";
const YTM_IOS_CLIENT_NAME: &str = "IOS";
const YTM_IOS_CLIENT_ID: &str = "5";
const YTM_IOS_CLIENT_VERSION: &str = "20.10.4";
const YTM_IOS_USER_AGENT: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
const YTM_CONSENT_COOKIE: &str = "SOCS=CAI";

#[derive(Clone, Copy)]
struct DirectPlayerClient {
    label: &'static str,
    client_name: &'static str,
    client_id: &'static str,
    client_version: &'static str,
    user_agent: &'static str,
    device_make: Option<&'static str>,
    device_model: Option<&'static str>,
    os_name: Option<&'static str>,
    os_version: Option<&'static str>,
    android_sdk_version: Option<u32>,
    include_auth: bool,
    include_cookie: bool,
    include_on_behalf_of_user: bool,
    use_signature_timestamp: bool,
    use_po_token: bool,
}

const DIRECT_PLAYER_CLIENTS: [DirectPlayerClient; 5] = [
    DirectPlayerClient {
        label: "visionos",
        client_name: "VISIONOS",
        client_id: "101",
        client_version: "1.02",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
        device_make: Some("Apple"),
        device_model: Some("RealityDevice17,1"),
        os_name: Some("visionOS"),
        os_version: Some("26.5.23O471"),
        android_sdk_version: None,
        include_auth: false,
        include_cookie: false,
        include_on_behalf_of_user: false,
        use_signature_timestamp: false,
        use_po_token: false,
    },
    DirectPlayerClient {
        label: "android_vr",
        client_name: YTM_ANDROID_VR_CLIENT_NAME,
        client_id: YTM_ANDROID_VR_CLIENT_ID,
        client_version: YTM_ANDROID_VR_CLIENT_VERSION,
        user_agent: YTM_ANDROID_VR_USER_AGENT,
        device_make: Some("Oculus"),
        device_model: Some("Quest 3"),
        os_name: Some("Android"),
        os_version: Some("12L"),
        android_sdk_version: Some(32),
        include_auth: false,
        include_cookie: false,
        include_on_behalf_of_user: false,
        use_signature_timestamp: false,
        use_po_token: false,
    },
    DirectPlayerClient {
        label: "ios",
        client_name: YTM_IOS_CLIENT_NAME,
        client_id: YTM_IOS_CLIENT_ID,
        client_version: YTM_IOS_CLIENT_VERSION,
        user_agent: YTM_IOS_USER_AGENT,
        device_make: Some("Apple"),
        device_model: Some("iPhone16,2"),
        os_name: Some("iPhone"),
        os_version: Some("18.3.2.22D82"),
        android_sdk_version: None,
        include_auth: false,
        include_cookie: false,
        include_on_behalf_of_user: false,
        use_signature_timestamp: false,
        use_po_token: false,
    },
    DirectPlayerClient {
        label: "web_remix_auth",
        client_name: YTM_WEB_CLIENT_NAME,
        client_id: YTM_WEB_CLIENT_ID,
        client_version: YTM_WEB_CLIENT_VERSION,
        user_agent: YTM_USER_AGENT,
        device_make: None,
        device_model: None,
        os_name: None,
        os_version: None,
        android_sdk_version: None,
        include_auth: true,
        include_cookie: true,
        include_on_behalf_of_user: false,
        use_signature_timestamp: true,
        use_po_token: true,
    },
    DirectPlayerClient {
        label: "web_remix_cookie_only",
        client_name: YTM_WEB_CLIENT_NAME,
        client_id: YTM_WEB_CLIENT_ID,
        client_version: YTM_WEB_CLIENT_VERSION,
        user_agent: YTM_USER_AGENT,
        device_make: None,
        device_model: None,
        os_name: None,
        os_version: None,
        android_sdk_version: None,
        include_auth: false,
        include_cookie: true,
        include_on_behalf_of_user: false,
        use_signature_timestamp: true,
        use_po_token: true,
    },
];

const STREAM_URL_CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct YoutubeStreamInfo {
    pub url: String,
    pub quality_label: String,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone)]
struct CachedStreamUrl {
    info: YoutubeStreamInfo,
    cached_at: Instant,
}

pub struct YoutubeMusicProvider {
    client: Arc<Mutex<Option<YtMusic<BrowserToken>>>>,
    cache_dir: PathBuf,
    quality: Arc<RwLock<MusicQuality>>,
    cookie: Arc<Mutex<Option<String>>>,
    po_token: Arc<Mutex<Option<String>>>,
    session_metadata: Arc<Mutex<YoutubeSessionMetadata>>,
    botguard_helper: BotGuardHelperClient,
    authenticated: Arc<AtomicBool>,
    stream_url_cache: Arc<std::sync::Mutex<HashMap<String, CachedStreamUrl>>>,
}

impl YoutubeMusicProvider {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            client: Arc::new(Mutex::new(None)),
            cache_dir,
            quality: Arc::new(RwLock::new(MusicQuality::VeryHigh)),
            cookie: Arc::new(Mutex::new(None)),
            po_token: Arc::new(Mutex::new(None)),
            session_metadata: Arc::new(Mutex::new(YoutubeSessionMetadata::default())),
            botguard_helper: BotGuardHelperClient::new(),
            authenticated: Arc::new(AtomicBool::new(false)),
            stream_url_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
        }
    }

    fn cookie_path(&self) -> PathBuf {
        self.cache_dir.join("browser_cookie.txt")
    }

    fn current_quality(&self) -> MusicQuality {
        *self
            .quality
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_quality_value(&self, quality: MusicQuality) {
        if let Ok(mut cache) = self.stream_url_cache.lock() {
            cache.clear();
        }

        *self
            .quality
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = quality;
    }

    fn stream_url_cache_key(track_id: &str, quality: MusicQuality) -> String {
        format!("{}:{:?}", track_id, quality)
    }

    fn cached_stream_url(&self, cache_key: &str) -> Option<YoutubeStreamInfo> {
        let mut cache = self.stream_url_cache.lock().ok()?;
        if let Some(cached) = cache.get(cache_key) {
            if cached.cached_at.elapsed() <= STREAM_URL_CACHE_TTL {
                return Some(cached.info.clone());
            }
        }
        cache.remove(cache_key);
        None
    }

    fn store_stream_url_cache(&self, cache_key: String, info: YoutubeStreamInfo) {
        if let Ok(mut cache) = self.stream_url_cache.lock() {
            cache.insert(
                cache_key,
                CachedStreamUrl {
                    info,
                    cached_at: Instant::now(),
                },
            );
        }
    }

    fn po_token_path(&self) -> PathBuf {
        self.cache_dir.join("po_token.txt")
    }

    async fn get_client(&self) -> Result<YtMusic<BrowserToken>> {
        self.ensure_client_initialized().await?;
        self.client
            .lock()
            .await
            .as_ref()
            .cloned()
            .ok_or_else(|| Error::Authentication("YouTube Music is not authenticated".to_string()))
    }

    async fn ensure_client_initialized(&self) -> Result<()> {
        let mut client_guard = self.client.lock().await;
        if client_guard.is_some() {
            return Ok(());
        }

        let cookie = match self.load_cached_cookie() {
            Some(cookie) => cookie,
            None => {
                return Err(Error::Authentication(
                    "No cached YouTube Music browser cookie found. Paste a Cookie header from music.youtube.com to sign in."
                        .to_string(),
                ))
            }
        };

        let po_token = self.load_cached_po_token();
        let client = Self::build_authenticated_client(&cookie).await?;
        *self.cookie.lock().await = Some(cookie);
        *self.po_token.lock().await = po_token;
        *self.session_metadata.lock().await = YoutubeSessionMetadata::default();
        *client_guard = Some(client);
        self.authenticated.store(true, Ordering::Relaxed);
        Ok(())
    }

    async fn build_authenticated_client(cookie: &str) -> Result<YtMusic<BrowserToken>> {
        let cookie = cookie.trim();
        let cookie_value = cookie.trim_end_matches(';');
        let headers = if Self::raw_cookie_value(cookie, "SAPISID").is_some_and(|v| !v.is_empty()) {
            format!("{cookie_value};")
        } else if let Some(sapisid) = Self::raw_cookie_value(cookie, "__Secure-3PAPISID")
            .filter(|v| !v.is_empty())
        {
            format!("SAPISID={sapisid}; {cookie_value};")
        } else {
            return Err(Error::Authentication("Missing YouTube Music SAPISID cookie".into()));
        };

        // The documented reqwest adapter keeps Spelare's cookie flow. HTTP/1.1
        // avoids stream resets when the browser headers are sent over HTTP/2.
        let transport = reqwest_ytmusic::Client::builder()
            .http1_only()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| Error::Network(format!("Failed to initialize YouTube Music HTTP client: {e}")))?;
        let client = ytmapi_rs::YtMusicBuilder::new_with_client(
            ytmapi_rs::client::Client::new_from_reqwest_client(transport),
        )
        .with_browser_token_cookie(headers)
        .build()
        .await
        .map_err(|e| Error::Authentication(format!("Failed to create YouTube Music client: {e}")))?;

        client.get_library_playlists().await.map_err(|e| {
            Error::Authentication(format!(
                "Failed to validate YouTube Music browser cookie. Copy a fresh Cookie header from an authenticated music.youtube.com request: {}",
                e
            ))
        })?;

        Ok(client)
    }

    fn load_cached_cookie(&self) -> Option<String> {
        let cookie_path = self.cookie_path();
        if !cookie_path.exists() {
            return None;
        }

        std::fs::read_to_string(cookie_path)
            .ok()
            .map(|cookie| cookie.trim().to_string())
            .filter(|cookie| !cookie.is_empty())
    }

    fn load_cached_po_token(&self) -> Option<String> {
        let po_token_path = self.po_token_path();
        if !po_token_path.exists() {
            return None;
        }

        std::fs::read_to_string(po_token_path)
            .ok()
            .and_then(|po_token| Self::normalize_po_token_input(&po_token))
    }

    fn normalize_cookie_input(raw_input: &str) -> Option<String> {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return None;
        }

        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("cookie:") {
            let value = trimmed[7..].trim();
            return (!value.is_empty()).then(|| value.to_string());
        }

        for line in trimmed.lines() {
            let line_trimmed = line.trim();
            if line_trimmed.to_ascii_lowercase().starts_with("cookie:") {
                let value = line_trimmed[7..].trim();
                return (!value.is_empty()).then(|| value.to_string());
            }
        }

        for key in ["\"Cookie\"", "\"cookie\"", "'Cookie'", "'cookie'"] {
            if let Some(key_index) = trimmed.find(key) {
                let after_key = &trimmed[key_index + key.len()..];
                if let Some(colon_index) = after_key.find(':') {
                    let after_colon = after_key[colon_index + 1..].trim_start();
                    let mut chars = after_colon.chars();
                    if let Some(quote) = chars.next().filter(|c| *c == '"' || *c == '\'') {
                        let rest = chars.as_str();
                        if let Some(end_index) = rest.find(quote) {
                            let value = &rest[..end_index];
                            if !value.trim().is_empty() {
                                return Some(value.to_string());
                            }
                        }
                    }
                }
            }
        }

        Some(trimmed.to_string())
    }

    fn normalize_po_token_input(raw_input: &str) -> Option<String> {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return None;
        }

        let lower = trimmed.to_ascii_lowercase();
        for prefix in [
            "po_token:",
            "po-token:",
            "po token:",
            "gvs_po_token:",
            "gvs-po-token:",
            "gvs po token:",
        ] {
            if lower.starts_with(prefix) {
                let value = trimmed[prefix.len()..].trim();
                return (!value.is_empty()).then(|| value.to_string());
            }
        }

        for key in [
            "\"poToken\"",
            "\"po_token\"",
            "\"gvsPoToken\"",
            "\"gvs_po_token\"",
            "'poToken'",
            "'po_token'",
            "'gvsPoToken'",
            "'gvs_po_token'",
        ] {
            if let Some(key_index) = trimmed.find(key) {
                let after_key = &trimmed[key_index + key.len()..];
                if let Some(colon_index) = after_key.find(':') {
                    let after_colon = after_key[colon_index + 1..].trim_start();
                    let mut chars = after_colon.chars();
                    if let Some(quote) = chars.next().filter(|c| *c == '"' || *c == '\'') {
                        let rest = chars.as_str();
                        if let Some(end_index) = rest.find(quote) {
                            let value = rest[..end_index].trim();
                            if !value.is_empty() {
                                return Some(value.to_string());
                            }
                        }
                    }
                }
            }
        }

        if trimmed.contains('\n') {
            return trimmed
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(|line| line.to_string());
        }

        Some(trimmed.to_string())
    }

    fn save_cookie(&self, cookie: &str) -> Result<()> {
        std::fs::create_dir_all(&self.cache_dir)
            .map_err(|e| Error::Io(format!("Failed to create cache directory: {}", e)))?;
        std::fs::write(self.cookie_path(), cookie)
            .map_err(|e| Error::Io(format!("Failed to save YouTube Music cookie: {}", e)))
    }

    fn save_po_token(&self, po_token: &str) -> Result<()> {
        std::fs::create_dir_all(&self.cache_dir)
            .map_err(|e| Error::Io(format!("Failed to create cache directory: {}", e)))?;
        std::fs::write(self.po_token_path(), po_token)
            .map_err(|e| Error::Io(format!("Failed to save YouTube Music PO token: {}", e)))
    }

    fn clear_cookie(&self) {
        let cookie_path = self.cookie_path();
        if cookie_path.exists() {
            let _ = std::fs::remove_file(cookie_path);
        }
    }

    fn clear_po_token(&self) {
        let po_token_path = self.po_token_path();
        if po_token_path.exists() {
            let _ = std::fs::remove_file(po_token_path);
        }
    }

    fn cookie_header_value(cookie: &str) -> String {
        let trimmed = cookie.trim();
        if trimmed.is_empty() {
            return YTM_CONSENT_COOKIE.to_string();
        }

        if trimmed.contains("SOCS=") {
            trimmed.to_string()
        } else {
            format!("{}; {}", trimmed, YTM_CONSENT_COOKIE)
        }
    }

    fn raw_cookie_value(cookie: &str, name: &str) -> Option<String> {
        Self::cookie_header_value(cookie)
            .split(';')
            .find_map(|pair| {
                let (cookie_name, cookie_value) = pair.trim().split_once('=')?;
                (cookie_name == name).then(|| cookie_value.to_string())
            })
    }

    fn sapisid_authorization(cookie: &str) -> Option<String> {
        let sapisid = Self::raw_cookie_value(cookie, "SAPISID")
            .or_else(|| Self::raw_cookie_value(cookie, "__Secure-3PAPISID"))?;
        let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let mut hasher = Sha1::new();
        hasher.update(format!("{} {} {}", elapsed, sapisid, YTM_ORIGIN));
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            hex.push_str(&format!("{:02x}", byte));
        }
        let value = format!("{}_{}", elapsed, hex);
        Some(format!("SAPISIDHASH {}", value))
    }

    fn extract_numeric_config_value(html: &str, key: &str) -> Option<u64> {
        let prefix = format!("\"{}\":", key);
        let start = html.find(&prefix)? + prefix.len();
        let digits: String = html[start..]
            .chars()
            .skip_while(|ch| ch.is_whitespace())
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        (!digits.is_empty()).then(|| digits.parse().ok()).flatten()
    }

    fn strip_xssi_prefix(response_text: &str) -> &str {
        let trimmed = response_text.trim_start();
        trimmed
            .strip_prefix(")]}'")
            .map(str::trim_start)
            .unwrap_or(trimmed)
    }

    fn decode_http_response_text(response_bytes: &[u8]) -> Result<String> {
        let decoded_bytes = if response_bytes.starts_with(&[0x1f, 0x8b]) {
            let mut decoder = GzDecoder::new(response_bytes);
            let mut decoded = Vec::new();
            decoder.read_to_end(&mut decoded).map_err(|error| {
                Error::Playback(format!(
                    "Failed to decode gzip-compressed YouTube Music player response: {}",
                    error
                ))
            })?;
            decoded
        } else {
            response_bytes.to_vec()
        };

        Ok(String::from_utf8_lossy(&decoded_bytes).into_owned())
    }

    fn normalize_data_sync_id(value: String) -> String {
        value
            .split_once("||")
            .map(|(left, _)| left.to_string())
            .unwrap_or(value)
    }

    fn extract_config_value(html: &str, key: &str) -> Option<String> {
        for prefix in [format!("\"{}\":\"", key), format!("'{}':'", key)] {
            let start = html.find(&prefix)? + prefix.len();
            let quote = prefix.chars().last()?;
            let mut value = String::new();
            let mut escaped = false;

            for ch in html[start..].chars() {
                if escaped {
                    value.push(match ch {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        other => other,
                    });
                    escaped = false;
                    continue;
                }

                if ch == '\\' {
                    escaped = true;
                    continue;
                }

                if ch == quote {
                    return Some(value);
                }

                value.push(ch);
            }
        }

        None
    }

    async fn current_session_metadata(
        &self,
        force_refresh: bool,
    ) -> Result<YoutubeSessionMetadata> {
        if !force_refresh {
            let cached = self.session_metadata.lock().await.clone();
            if cached.is_usable() {
                return Ok(cached);
            }
        }

        let cookie = self
            .cookie
            .lock()
            .await
            .clone()
            .or_else(|| self.load_cached_cookie())
            .ok_or_else(|| {
                Error::Authentication(
                    "YouTube Music browser cookie is unavailable for automatic token generation"
                        .to_string(),
                )
            })?;

        let html = reqwest::Client::new()
            .get("https://music.youtube.com")
            .header(USER_AGENT, YTM_USER_AGENT)
            .header(reqwest::header::COOKIE, Self::cookie_header_value(&cookie))
            .send()
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to fetch YouTube Music session metadata page: {}",
                    error
                ))
            })?
            .error_for_status()
            .map_err(|error| {
                Error::Playback(format!(
                    "YouTube Music session metadata page returned an error: {}",
                    error
                ))
            })?
            .text()
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to read YouTube Music session metadata page: {}",
                    error
                ))
            })?;

        let metadata = YoutubeSessionMetadata {
            visitor_data: Self::extract_config_value(&html, "VISITOR_DATA"),
            data_sync_id: Self::extract_config_value(&html, "DATASYNC_ID")
                .map(Self::normalize_data_sync_id),
        };

        if !metadata.is_usable() {
            return Err(Error::Playback(
                "Could not extract YouTube Music visitor/session identifiers for automatic token generation"
                    .to_string(),
            ));
        }

        *self.session_metadata.lock().await = metadata.clone();
        Ok(metadata)
    }

    async fn automatic_po_tokens(
        &self,
        track_id: &str,
        force_refresh: bool,
    ) -> Result<PoTokenPair> {
        let metadata = self.current_session_metadata(force_refresh).await?;
        let session_id = metadata.session_id().ok_or_else(|| {
            Error::Playback(
                "YouTube Music session identifiers are unavailable for automatic token generation"
                    .to_string(),
            )
        })?;

        self.botguard_helper
            .mint_tokens(&session_id, track_id, force_refresh)
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to mint YouTube Music BotGuard tokens: {}",
                    error
                ))
            })
    }

    async fn fetch_watch_page_html(&self, track_id: &str, cookie: Option<&str>) -> Result<String> {
        let mut request = reqwest::Client::new()
            .get(self.get_track_url(track_id))
            .header(USER_AGENT, YTM_USER_AGENT)
            .header(
                ACCEPT,
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.5");

        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, Self::cookie_header_value(cookie));
        }

        request
            .send()
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to fetch YouTube Music watch page: {}",
                    error
                ))
            })?
            .error_for_status()
            .map_err(|error| {
                Error::Playback(format!(
                    "YouTube Music watch page returned an error: {}",
                    error
                ))
            })?
            .text()
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to read YouTube Music watch page: {}",
                    error
                ))
            })
    }

    async fn fetch_html5player_functions(
        &self,
        watch_page_html: &str,
    ) -> Result<Vec<(String, String)>> {
        let Some(html5player_path) = get_html5player(watch_page_html) else {
            log::warn!("YouTube Music watch page did not expose an html5player URL");
            return Ok(Vec::new());
        };

        let html5player_url = Url::parse(YTM_ORIGIN)
            .and_then(|base| base.join(&html5player_path))
            .or_else(|_| Url::parse(&html5player_path))
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to resolve YouTube Music html5player URL '{}': {}",
                    html5player_path, error
                ))
            })?;

        let player_js = reqwest::Client::new()
            .get(html5player_url)
            .header(USER_AGENT, YTM_USER_AGENT)
            .send()
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to fetch YouTube Music html5player script: {}",
                    error
                ))
            })?
            .error_for_status()
            .map_err(|error| {
                Error::Playback(format!(
                    "YouTube Music html5player script returned an error: {}",
                    error
                ))
            })?
            .text()
            .await
            .map_err(|error| {
                Error::Playback(format!(
                    "Failed to read YouTube Music html5player script: {}",
                    error
                ))
            })?;

        Ok(extract_functions(player_js))
    }

    async fn fetch_direct_player_response(
        &self,
        client: DirectPlayerClient,
        track_id: &str,
        cookie: Option<&str>,
        session_metadata: &YoutubeSessionMetadata,
        watch_page_html: &str,
        player_request_po_token: Option<&str>,
    ) -> Result<PlayerResponse> {
        let sts = Self::extract_numeric_config_value(watch_page_html, "STS");
        let cookie_header = cookie.map(Self::cookie_header_value);
        let authorization = cookie.and_then(Self::sapisid_authorization);

        if client.include_auth && authorization.is_none() {
            return Err(Error::Playback(format!(
                "YouTube Music player request variant {} requires SAPISID auth cookies",
                client.label
            )));
        }

        let mut client_context = serde_json::Map::new();
        client_context.insert("clientName".to_string(), json!(client.client_name));
        client_context.insert("clientVersion".to_string(), json!(client.client_version));
        client_context.insert("gl".to_string(), json!("US"));
        client_context.insert("hl".to_string(), json!("en"));
        client_context.insert(
            "visitorData".to_string(),
            json!(session_metadata.visitor_data),
        );
        client_context.insert("userAgent".to_string(), json!(client.user_agent));
        if let Some(device_make) = client.device_make {
            client_context.insert("deviceMake".to_string(), json!(device_make));
        }
        if let Some(device_model) = client.device_model {
            client_context.insert("deviceModel".to_string(), json!(device_model));
        }
        if let Some(os_name) = client.os_name {
            client_context.insert("osName".to_string(), json!(os_name));
        }
        if let Some(os_version) = client.os_version {
            client_context.insert("osVersion".to_string(), json!(os_version));
        }
        if let Some(android_sdk_version) = client.android_sdk_version {
            client_context.insert("androidSdkVersion".to_string(), json!(android_sdk_version));
        }

        let mut context = serde_json::Map::new();
        context.insert(
            "client".to_string(),
            serde_json::Value::Object(client_context),
        );
        if client.include_on_behalf_of_user {
            context.insert(
                "user".to_string(),
                json!({"onBehalfOfUser": session_metadata.data_sync_id}),
            );
        }

        let mut body = serde_json::Map::new();
        body.insert("context".to_string(), serde_json::Value::Object(context));
        body.insert("videoId".to_string(), json!(track_id));
        body.insert("contentCheckOk".to_string(), json!(true));
        body.insert("racyCheckOk".to_string(), json!(true));

        if client.use_signature_timestamp {
            if let Some(sts) = sts {
                body.insert(
                    "playbackContext".to_string(),
                    json!({
                        "contentPlaybackContext": {
                            "signatureTimestamp": sts,
                        }
                    }),
                );
            }
        }

        if client.use_po_token {
            if let Some(po_token) = player_request_po_token.filter(|value| !value.is_empty()) {
                body.insert(
                    "serviceIntegrityDimensions".to_string(),
                    json!({"poToken": po_token}),
                );
            }
        }

        log::debug!(
            "YouTube Music direct player variant={} track_id={} has_cookie={} has_auth={} has_visitor_data={} has_data_sync_id={} has_sts={} has_po_token={}",
            client.label,
            track_id,
            client.include_cookie && cookie_header.is_some(),
            client.include_auth,
            session_metadata.visitor_data.is_some(),
            session_metadata.data_sync_id.is_some(),
            client.use_signature_timestamp && sts.is_some(),
            client.use_po_token && player_request_po_token.is_some(),
        );

        let body_bytes = serde_json::to_vec(&serde_json::Value::Object(body)).map_err(|error| {
            Error::Playback(format!(
                "Failed to serialize YouTube Music player request: {}",
                error
            ))
        })?;

        let (endpoint, origin, referer) = if client.client_name == "VISIONOS" {
            ("https://www.youtube.com/youtubei/v1/player", "https://www.youtube.com", "https://www.youtube.com/")
        } else {
            (YTM_PLAYER_API_URL, YTM_ORIGIN, YTM_REFERER)
        };
        let mut request = reqwest::Client::new()
            .post(endpoint)
            .query(&[("prettyPrint", "false"), ("key", YTM_PLAYER_API_KEY)])
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(USER_AGENT, client.user_agent)
            .header(reqwest::header::ACCEPT, "*/*")
            .header("X-Goog-Api-Format-Version", "1")
            .header("X-YouTube-Client-Name", client.client_id)
            .header("X-YouTube-Client-Version", client.client_version)
            .header("X-Origin", origin)
            .header(REFERER, referer)
            .body(body_bytes);

        if client.client_name == YTM_WEB_CLIENT_NAME {
            request = request.header(ORIGIN, YTM_ORIGIN);
        }

        if let Some(visitor_data) = session_metadata.visitor_data.as_deref() {
            request = request.header("X-Goog-Visitor-Id", visitor_data);
        }

        if client.include_cookie {
            if let Some(cookie_header) = cookie_header.as_deref() {
                request = request.header(reqwest::header::COOKIE, cookie_header);
            }
        }

        if client.include_auth {
            if let Some(authorization) = authorization.as_deref() {
                request = request.header("Authorization", authorization);
            }
        }

        let response = request.send().await.map_err(|error| {
            Error::Playback(format!(
                "Failed to request YouTube Music player response: {}",
                error
            ))
        })?;

        let status = response.status();
        let content_encoding = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("identity")
            .to_string();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("unknown")
            .to_string();
        let response_bytes = response.bytes().await.map_err(|error| {
            Error::Playback(format!(
                "Failed to read YouTube Music player response: {}",
                error
            ))
        })?;
        let response_text = Self::decode_http_response_text(&response_bytes)?;
        let response_body = Self::strip_xssi_prefix(&response_text);
        let body_preview: String = response_body.chars().take(160).collect();

        log::debug!(
            "YouTube Music direct player variant={} track_id={} status={} content_type={} content_encoding={} body_len={} body_prefix={:?}",
            client.label,
            track_id,
            status,
            content_type,
            content_encoding,
            response_body.len(),
            body_preview,
        );

        if !status.is_success() {
            return Err(Error::Playback(format!(
                "YouTube Music player request variant {} returned {}: {:?}",
                client.label, status, body_preview
            )));
        }

        let player_response = serde_json::from_str::<PlayerResponse>(response_body).map_err(|error| {
            Error::Playback(format!(
                "Failed to parse YouTube Music player response for variant {} (content_type={}, body_prefix={:?}): {}",
                client.label, content_type, body_preview, error
            ))
        })?;

        if let Some(playability_status) = player_response.playability_status.as_ref() {
            let status = playability_status.status.clone().unwrap_or_default();
            if !status.is_empty() && status != "OK" {
                let reason = playability_status.reason.clone().unwrap_or_default();
                return Err(Error::Playback(format!(
                    "YouTube Music player response variant {} status {}{}",
                    client.label,
                    status,
                    if reason.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", reason)
                    }
                )));
            }
        }

        log::debug!(
            "YouTube Music direct player variant={} succeeded for track_id={} has_streaming_data={} has_hls={}",
            client.label,
            track_id,
            player_response.streaming_data.is_some(),
            player_response.streaming_data.as_ref().is_some_and(|data| data.hls_manifest_url.is_some()),
        );

        Ok(player_response)
    }

    async fn fetch_direct_player_formats(
        &self,
        track_id: &str,
        cookie: Option<&str>,
        session_metadata: &YoutubeSessionMetadata,
        player_request_po_token: Option<&str>,
    ) -> Result<(Vec<VideoFormat>, bool)> {
        let watch_page_html = self.fetch_watch_page_html(track_id, cookie).await?;
        let format_functions = self.fetch_html5player_functions(&watch_page_html).await?;
        let mut last_error = None;

        // Prefer the signed-in Music player over formats returned by clients without the session.
        for client in DIRECT_PLAYER_CLIENTS.into_iter()
            .filter(|client| client.include_cookie && cookie.is_some())
            .chain(DIRECT_PLAYER_CLIENTS.into_iter().filter(|client| !client.include_cookie))
        {
            let player_response = match self
                .fetch_direct_player_response(
                    client,
                    track_id,
                    cookie,
                    session_metadata,
                    &watch_page_html,
                    player_request_po_token,
                )
                .await
            {
                Ok(player_response) => player_response,
                Err(error) => {
                    log::warn!(
                        "YouTube Music direct player variant {} failed for {}: {}",
                        client.label,
                        track_id,
                        error,
                    );
                    last_error = Some(error);
                    continue;
                }
            };

            let formats =
                parse_video_formats(&player_response, format_functions.clone()).unwrap_or_default();

            if formats.is_empty() {
                let error = Error::Playback(format!(
                    "YouTube Music player response variant {} did not contain any playable formats",
                    client.label
                ));
                log::warn!(
                    "YouTube Music direct player variant {} returned no playable formats for {}",
                    client.label,
                    track_id,
                );
                last_error = Some(error);
                continue;
            }

            return Ok((formats, client.use_po_token));
        }

        Err(last_error.unwrap_or_else(|| {
            Error::Playback("YouTube Music direct player request did not succeed".to_string())
        }))
    }

    async fn fetch_audio_from_formats(
        &self,
        track_id: &str,
        quality: MusicQuality,
        cookie: Option<String>,
        player_request_po_token: Option<String>,
        streaming_data_po_token: Option<String>,
        formats: Vec<VideoFormat>,
    ) -> Result<Vec<u8>> {
        let total_format_count = formats.len();
        let non_empty_url_count = formats
            .iter()
            .filter(|format| !format.url.is_empty())
            .count();
        let audio_by_mime_count = formats
            .iter()
            .filter(|format| format.mime_type.mime.essence_str().starts_with("audio/"))
            .count();
        let audio_by_dimensions_count = formats
            .iter()
            .filter(|format| format.width.is_none() && format.height.is_none())
            .count();

        let video_options = VideoOptions {
            quality: Self::rusty_quality(&quality),
            filter: VideoSearchOptions::Audio,
            request_options: RequestOptions {
                cookies: cookie.clone(),
                po_token: player_request_po_token.clone(),
                playback_surface: PlaybackSurface::YoutubeMusicWeb,
                ..Default::default()
            },
            ..Default::default()
        };

        let prefer_highest = matches!(quality, MusicQuality::High | MusicQuality::VeryHigh);
        let mut candidate_formats: Vec<VideoFormat> = formats
            .iter()
            .filter(|format| {
                format.mime_type.mime.essence_str().starts_with("audio/")
                    || (format.width.is_none()
                        && format.height.is_none()
                        && (format.audio_quality.is_some()
                            || format.audio_bitrate.is_some()
                            || format.audio_sample_rate.is_some()
                            || format.audio_channels.is_some()
                            || format.mime_type.codecs.iter().any(|codec| {
                                codec.contains("opus")
                                    || codec.contains("vorbis")
                                    || codec.contains("mp4a")
                                    || codec.contains("aac")
                            })))
            })
            .cloned()
            .collect();

        if candidate_formats.is_empty() {
            let mut remaining_formats = formats;
            while !remaining_formats.is_empty() {
                let selected_format =
                    choose_format(&remaining_formats, &video_options).map_err(|error| {
                        Self::log_rusty_ytdl_error("format preflight", track_id, &error);
                        Error::Playback(format!(
                            "Failed to select YouTube Music audio format: {}",
                            error
                        ))
                    })?;

                let remove_index = remaining_formats.iter().position(|format| {
                    format.itag == selected_format.itag
                        && format.url == selected_format.url
                        && format.bitrate == selected_format.bitrate
                });

                candidate_formats.push(selected_format);

                if let Some(index) = remove_index {
                    remaining_formats.remove(index);
                } else {
                    break;
                }
            }
        } else {
            candidate_formats.sort_by(|a, b| {
                let a_has_url = !a.url.is_empty();
                let b_has_url = !b.url.is_empty();
                let a_pref_webm = a.mime_type.mime.essence_str().starts_with("audio/webm");
                let b_pref_webm = b.mime_type.mime.essence_str().starts_with("audio/webm");
                let a_bitrate = a
                    .audio_bitrate
                    .unwrap_or(a.average_bitrate.unwrap_or(a.bitrate));
                let b_bitrate = b
                    .audio_bitrate
                    .unwrap_or(b.average_bitrate.unwrap_or(b.bitrate));
                let a_sample_rate = a
                    .audio_sample_rate
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                let b_sample_rate = b
                    .audio_sample_rate
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                let a_channels = a.audio_channels.unwrap_or(0) as u64;
                let b_channels = b.audio_channels.unwrap_or(0) as u64;

                b_has_url
                    .cmp(&a_has_url)
                    .then_with(|| {
                        if prefer_highest {
                            b_pref_webm.cmp(&a_pref_webm)
                        } else {
                            a_pref_webm.cmp(&b_pref_webm)
                        }
                    })
                    .then_with(|| {
                        if prefer_highest {
                            b_bitrate.cmp(&a_bitrate)
                        } else {
                            a_bitrate.cmp(&b_bitrate)
                        }
                    })
                    .then_with(|| {
                        if prefer_highest {
                            b_sample_rate.cmp(&a_sample_rate)
                        } else {
                            a_sample_rate.cmp(&b_sample_rate)
                        }
                    })
                    .then_with(|| {
                        if prefer_highest {
                            b_channels.cmp(&a_channels)
                        } else {
                            a_channels.cmp(&b_channels)
                        }
                    })
            });
        }

        if candidate_formats.is_empty() {
            return Err(Error::Playback(
                "No YouTube Music audio formats were available after filtering".to_string(),
            ));
        }

        if log::log_enabled!(log::Level::Debug) {
            log::debug!(
                "YouTube Music parsed {} formats for track_id={}: {} have non-empty URLs, {} audio-by-mime, {} audio-by-dimensions, {} candidate formats",
                total_format_count,
                track_id,
                non_empty_url_count,
                audio_by_mime_count,
                audio_by_dimensions_count,
                candidate_formats.len(),
            );
        }

        let mut last_error = None;
        for (index, selected_format) in candidate_formats.into_iter().enumerate() {
            if log::log_enabled!(log::Level::Debug) {
                log::debug!(
                    "YouTube Music candidate {} for track_id={}: itag={} mime={} audio_quality={:?} bitrate={} url_present={} po_token_present={}",
                    index + 1,
                    track_id,
                    selected_format.itag,
                    selected_format.mime_type.mime,
                    selected_format.audio_quality,
                    selected_format.bitrate,
                    !selected_format.url.is_empty(),
                    player_request_po_token.is_some(),
                );
            }

            if selected_format.url.is_empty() {
                log::warn!(
                    "Skipping YouTube Music format candidate {} for track_id={}: itag={} has no stream URL",
                    index + 1,
                    track_id,
                    selected_format.itag,
                );
                last_error = Some(Error::Playback(
                    "YouTube Music selected audio format has no stream URL".to_string(),
                ));
                continue;
            }

            let stream_url = Self::append_streaming_po_token(
                &selected_format.url,
                streaming_data_po_token.as_deref(),
            );

            match self
                .fetch_signed_media_bytes(track_id, &stream_url, streaming_data_po_token.is_some())
                .await
            {
                Ok(bytes) => {
                    let text_preview = Self::preview_text(&bytes, 160);
                    let hex_preview = Self::preview_hex(&bytes, 16);

                    log::debug!(
                        "YouTube Music fetched {} bytes for track_id={}: hex_prefix=[{}] text_prefix={:?}",
                        bytes.len(),
                        track_id,
                        hex_preview,
                        text_preview,
                    );

                    let looks_textual = Self::payload_looks_textual(&bytes);
                    let looks_html = Self::payload_looks_like_html(&bytes);
                    if bytes.len() < 256 || looks_html || (looks_textual && bytes.len() < 4096) {
                        log::error!(
                            "YouTube Music returned a suspicious non-audio payload for track_id={}: {} bytes, hex_prefix=[{}], text_prefix={:?}",
                            track_id,
                            bytes.len(),
                            hex_preview,
                            text_preview,
                        );
                        last_error = Some(Error::Playback(format!(
                            "YouTube Music returned non-audio payload ({} bytes)",
                            bytes.len()
                        )));
                        continue;
                    }

                    return Ok(bytes);
                }
                Err(error) => {
                    log::warn!(
                        "YouTube Music format candidate {} failed for track_id={}: {}",
                        index + 1,
                        track_id,
                        error,
                    );
                    last_error = Some(error);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| {
            Error::Playback(
                "No playable YouTube Music audio format produced a media URL".to_string(),
            )
        }))
    }

    fn select_stream_url_from_formats(
        track_id: &str,
        quality: MusicQuality,
        player_request_po_token: Option<String>,
        streaming_data_po_token: Option<String>,
        formats: Vec<VideoFormat>,
    ) -> Result<YoutubeStreamInfo> {
        let total_format_count = formats.len();
        let non_empty_url_count = formats
            .iter()
            .filter(|format| !format.url.is_empty())
            .count();
        let audio_by_mime_count = formats
            .iter()
            .filter(|format| format.mime_type.mime.essence_str().starts_with("audio/"))
            .count();
        let audio_by_dimensions_count = formats
            .iter()
            .filter(|format| format.width.is_none() && format.height.is_none())
            .count();

        let video_options = VideoOptions {
            quality: Self::rusty_quality(&quality),
            filter: VideoSearchOptions::Audio,
            request_options: RequestOptions {
                cookies: None,
                po_token: player_request_po_token.clone(),
                playback_surface: PlaybackSurface::YoutubeMusicWeb,
                ..Default::default()
            },
            ..Default::default()
        };

        let prefer_highest = matches!(quality, MusicQuality::High | MusicQuality::VeryHigh);
        let mut candidate_formats: Vec<VideoFormat> = formats
            .iter()
            .filter(|format| {
                format.mime_type.mime.essence_str().starts_with("audio/")
                    || (format.width.is_none()
                        && format.height.is_none()
                        && (format.audio_quality.is_some()
                            || format.audio_bitrate.is_some()
                            || format.audio_sample_rate.is_some()
                            || format.audio_channels.is_some()
                            || format.mime_type.codecs.iter().any(|codec| {
                                codec.contains("opus")
                                    || codec.contains("vorbis")
                                    || codec.contains("mp4a")
                                    || codec.contains("aac")
                            })))
            })
            .cloned()
            .collect();

        if candidate_formats.is_empty() {
            let mut remaining_formats = formats;
            while !remaining_formats.is_empty() {
                let selected_format =
                    choose_format(&remaining_formats, &video_options).map_err(|error| {
                        Self::log_rusty_ytdl_error("format preflight", track_id, &error);
                        Error::Playback(format!(
                            "Failed to select YouTube Music audio format: {}",
                            error
                        ))
                    })?;

                let remove_index = remaining_formats.iter().position(|format| {
                    format.itag == selected_format.itag
                        && format.url == selected_format.url
                        && format.bitrate == selected_format.bitrate
                });

                candidate_formats.push(selected_format);

                if let Some(index) = remove_index {
                    remaining_formats.remove(index);
                } else {
                    break;
                }
            }
        } else {
            candidate_formats.sort_by(|a, b| {
                let a_has_url = !a.url.is_empty();
                let b_has_url = !b.url.is_empty();
                let a_pref_webm = a.mime_type.mime.essence_str().starts_with("audio/webm");
                let b_pref_webm = b.mime_type.mime.essence_str().starts_with("audio/webm");
                let a_bitrate = a
                    .audio_bitrate
                    .unwrap_or(a.average_bitrate.unwrap_or(a.bitrate));
                let b_bitrate = b
                    .audio_bitrate
                    .unwrap_or(b.average_bitrate.unwrap_or(b.bitrate));
                let a_sample_rate = a
                    .audio_sample_rate
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                let b_sample_rate = b
                    .audio_sample_rate
                    .as_deref()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0);
                let a_channels = a.audio_channels.unwrap_or(0) as u64;
                let b_channels = b.audio_channels.unwrap_or(0) as u64;

                b_has_url
                    .cmp(&a_has_url)
                    .then_with(|| {
                        if prefer_highest {
                            b_pref_webm.cmp(&a_pref_webm)
                        } else {
                            a_pref_webm.cmp(&b_pref_webm)
                        }
                    })
                    .then_with(|| {
                        if prefer_highest {
                            b_bitrate.cmp(&a_bitrate)
                        } else {
                            a_bitrate.cmp(&b_bitrate)
                        }
                    })
                    .then_with(|| {
                        if prefer_highest {
                            b_sample_rate.cmp(&a_sample_rate)
                        } else {
                            a_sample_rate.cmp(&b_sample_rate)
                        }
                    })
                    .then_with(|| {
                        if prefer_highest {
                            b_channels.cmp(&a_channels)
                        } else {
                            a_channels.cmp(&b_channels)
                        }
                    })
            });
        }

        if candidate_formats.is_empty() {
            return Err(Error::Playback(
                "No YouTube Music audio formats were available after filtering".to_string(),
            ));
        }

        if log::log_enabled!(log::Level::Debug) {
            log::debug!(
                "YouTube Music parsed {} formats for track_id={}: {} have non-empty URLs, {} audio-by-mime, {} audio-by-dimensions, {} candidate formats",
                total_format_count,
                track_id,
                non_empty_url_count,
                audio_by_mime_count,
                audio_by_dimensions_count,
                candidate_formats.len(),
            );
        }

        for (index, selected_format) in candidate_formats.into_iter().enumerate() {
            if log::log_enabled!(log::Level::Debug) {
                log::debug!(
                    "YouTube Music candidate {} for track_id={}: itag={} mime={} audio_quality={:?} bitrate={} url_present={} po_token_present={}",
                    index + 1,
                    track_id,
                    selected_format.itag,
                    selected_format.mime_type.mime,
                    selected_format.audio_quality,
                    selected_format.bitrate,
                    !selected_format.url.is_empty(),
                    player_request_po_token.is_some(),
                );
            }

            if selected_format.url.is_empty() {
                continue;
            }

            let bitrate = selected_format.audio_bitrate.unwrap_or(
                selected_format
                    .average_bitrate
                    .unwrap_or(selected_format.bitrate),
            );
            let codec = selected_format
                .mime_type
                .codecs
                .first()
                .cloned()
                .unwrap_or_else(|| selected_format.mime_type.container.to_string());
            return Ok(YoutubeStreamInfo {
                url: Self::append_streaming_po_token(
                    &selected_format.url,
                    streaming_data_po_token.as_deref(),
                ),
                quality_label: format!("{} {} kbps", codec, bitrate / 1000),
                duration_ms: selected_format
                    .approx_duration_ms
                    .as_deref()
                    .and_then(|duration| duration.parse().ok())
                    .filter(|&duration| duration > 0),
            });
        }

        Err(Error::Playback(
            "No playable YouTube Music audio format produced a stream URL".to_string(),
        ))
    }

    async fn resolve_track_stream_url_once(
        &self,
        track_id: &str,
        quality: MusicQuality,
        cookie: Option<String>,
        player_request_po_token: Option<String>,
        streaming_data_po_token: Option<String>,
    ) -> Result<YoutubeStreamInfo> {
        let session_metadata = self.current_session_metadata(false).await?;
        let (formats, use_po_token) = self
            .fetch_direct_player_formats(
                track_id,
                cookie.as_deref(),
                &session_metadata,
                player_request_po_token.as_deref(),
            )
            .await?;

        Self::select_stream_url_from_formats(
            track_id,
            quality,
            player_request_po_token.filter(|_| use_po_token),
            streaming_data_po_token.filter(|_| use_po_token),
            formats,
        )
    }

    pub async fn search_tracks(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        let client = self.get_client().await?;
        Ok(client
            .search_songs(query)
            .await
            .map_err(|e| Error::Provider(format!("YouTube Music track search failed: {}", e)))?
            .into_iter()
            .take(limit)
            .map(|song| Self::convert_search_song(&song))
            .collect())
    }

    pub async fn get_track_stream_url_with_quality(
        &self,
        track_id: &str,
    ) -> Result<YoutubeStreamInfo> {
        self.resolve_stream_url_with_quality(track_id, false).await
    }

    pub async fn refresh_track_stream_url(
        &self,
        track_id: &str,
        rejected_url: &str,
    ) -> Result<YoutubeStreamInfo> {
        let key = Self::stream_url_cache_key(track_id, self.current_quality());
        if let Ok(mut cache) = self.stream_url_cache.lock() {
            if let Some(cached) = cache.get(&key) {
                if cached.info.url == rejected_url {
                    cache.remove(&key);
                } else if cached.cached_at.elapsed() <= STREAM_URL_CACHE_TTL {
                    return Ok(cached.info.clone());
                }
            }
        }
        self.resolve_stream_url_with_quality(track_id, true).await
    }

    async fn resolve_stream_url_with_quality(
        &self,
        track_id: &str,
        force_refresh: bool,
    ) -> Result<YoutubeStreamInfo> {
        let cookie = self.cookie.lock().await.clone();
        let manual_po_token = self.po_token.lock().await.clone();
        let quality = self.current_quality();
        let cache_key = Self::stream_url_cache_key(track_id, quality);
        let mut last_error = None;

        if let Some(cached) = self.cached_stream_url(&cache_key) {
            return Ok(cached);
        }

        for refresh in [false, true].into_iter().skip(usize::from(force_refresh)) {
            let Ok(tokens) = self.automatic_po_tokens(track_id, refresh).await else {
                continue;
            };
            match self
                .resolve_track_stream_url_once(
                    track_id,
                    quality,
                    cookie.clone(),
                    Some(tokens.player_request_po_token),
                    Some(tokens.streaming_data_po_token),
                )
                .await
            {
                Ok(info) => {
                    self.store_stream_url_cache(cache_key, info.clone());
                    return Ok(info);
                }
                Err(error) => {
                    log::warn!(
                        "YouTube Music automatic token stream URL attempt failed for {}: {}",
                        track_id,
                        error
                    );
                    last_error = Some(error);
                    self.botguard_helper.reset();
                }
            }
        }

        if let Some(manual_po_token) = manual_po_token {
            match self
                .resolve_track_stream_url_once(
                    track_id,
                    quality,
                    cookie.clone(),
                    Some(manual_po_token.clone()),
                    Some(manual_po_token),
                )
                .await
            {
                Ok(info) => {
                    self.store_stream_url_cache(cache_key, info.clone());
                    return Ok(info);
                }
                Err(error) => last_error = Some(error),
            }
        }

        match self
            .resolve_track_stream_url_once(track_id, quality, cookie, None, None)
            .await
        {
            Ok(info) => {
                self.store_stream_url_cache(cache_key, info.clone());
                Ok(info)
            }
            Err(error) => Err(last_error.unwrap_or(error)),
        }
    }

    fn append_streaming_po_token(stream_url: &str, po_token: Option<&str>) -> String {
        let Some(po_token) = po_token.filter(|value| !value.is_empty()) else {
            return stream_url.to_string();
        };

        match Url::parse(stream_url) {
            Ok(mut url) => {
                url.query_pairs_mut().append_pair("pot", po_token);
                url.into()
            }
            Err(_) => {
                let separator = if stream_url.contains('?') { '&' } else { '?' };
                format!(
                    "{}{}pot={}",
                    stream_url,
                    separator,
                    urlencoding::encode(po_token)
                )
            }
        }
    }

    fn parse_duration(input: &str) -> Duration {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Duration::ZERO;
        }

        if let Ok(seconds) = trimmed.parse::<u64>() {
            return Duration::from_secs(seconds);
        }

        let mut total = 0_u64;
        for part in trimmed.split(':') {
            let Ok(value) = part.parse::<u64>() else {
                return Duration::ZERO;
            };
            total = total.saturating_mul(60).saturating_add(value);
        }

        Duration::from_secs(total)
    }

    fn pick_thumbnail(thumbnails: &[Thumbnail], target_width: u64) -> Option<String> {
        thumbnails
            .iter()
            .min_by_key(|thumb| {
                let width = thumb.width;
                if width >= target_width {
                    width - target_width
                } else {
                    target_width - width
                }
            })
            .map(|thumb| thumb.url.clone())
    }

    fn track_is_liked(status: &LikeStatus) -> bool {
        matches!(status, LikeStatus::Liked)
    }

    fn convert_artists(artists: &[ParsedSongArtist]) -> Vec<ArtistSummary> {
        artists
            .iter()
            .map(|artist| ArtistSummary {
                name: artist.name.clone(),
                id: artist.id.as_ref().map(|id| id.get_raw().to_string()),
            })
            .collect()
    }

    fn convert_song_album(album: &ParsedSongAlbum) -> (String, Option<String>) {
        (album.name.clone(), Some(album.id.get_raw().to_string()))
    }

    fn convert_search_song(song: &SearchResultSong) -> Track {
        let (album, album_id) = song
            .album
            .as_ref()
            .map(Self::convert_song_album)
            .unwrap_or_else(|| ("YouTube Music".to_string(), None));

        Track {
            id: song.video_id.get_raw().to_string(),
            title: song.title.clone(),
            artists: vec![ArtistSummary {
                name: song.artist.clone(),
                id: None,
            }],
            album,
            album_id,
            duration: Self::parse_duration(&song.duration),
            provider: "YouTube Music".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["YouTube Music".to_string()],
            local_track_id: None,
            cover_art_url: Self::pick_thumbnail(&song.thumbnails, 640),
            is_liked: false,
        }
    }

    fn convert_table_song(song: &TableListSong) -> Track {
        let (album, album_id) = Self::convert_song_album(&song.album);

        Track {
            id: song.video_id.get_raw().to_string(),
            title: song.title.clone(),
            artists: Self::convert_artists(&song.artists),
            album,
            album_id,
            duration: Self::parse_duration(&song.duration),
            provider: "YouTube Music".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["YouTube Music".to_string()],
            local_track_id: None,
            cover_art_url: Self::pick_thumbnail(&song.thumbnails, 640),
            is_liked: Self::track_is_liked(&song.like_status),
        }
    }

    fn convert_playlist_song(song: &PlaylistSong) -> Track {
        let (album, album_id) = Self::convert_song_album(&song.album);

        Track {
            id: song.video_id.get_raw().to_string(),
            title: song.title.clone(),
            artists: Self::convert_artists(&song.artists),
            album,
            album_id,
            duration: Self::parse_duration(&song.duration),
            provider: "YouTube Music".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["YouTube Music".to_string()],
            local_track_id: None,
            cover_art_url: Self::pick_thumbnail(&song.thumbnails, 640),
            is_liked: Self::track_is_liked(&song.like_status),
        }
    }

    fn convert_artist_song(song: &ArtistSong) -> Track {
        let (album, album_id) = Self::convert_song_album(&song.album);

        Track {
            id: song.video_id.get_raw().to_string(),
            title: song.title.clone(),
            artists: Self::convert_artists(&song.artists),
            album,
            album_id,
            duration: Duration::ZERO,
            provider: "YouTube Music".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["YouTube Music".to_string()],
            local_track_id: None,
            cover_art_url: None,
            is_liked: Self::track_is_liked(&song.like_status),
        }
    }

    fn convert_search_album(album: &SearchResultAlbum) -> Album {
        Album {
            id: album.album_id.get_raw().to_string(),
            title: album.title.clone(),
            artists: vec![ArtistSummary {
                name: album.artist.clone(),
                id: None,
            }],
            cover_art_url: Self::pick_thumbnail(&album.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&album.thumbnails, 160),
            tracks: Vec::new(),
            mbid: None,
            available_providers: vec!["YouTube Music".to_string()],
            provider: "YouTube Music".to_string(),
            year: Some(album.year.clone()),
            description: None,
            album_type: None,
        }
    }

    fn convert_album_result(album: &AlbumResult) -> Album {
        Album {
            id: album.album_id.get_raw().to_string(),
            title: album.title.clone(),
            artists: Vec::new(),
            cover_art_url: Self::pick_thumbnail(&album.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&album.thumbnails, 160),
            tracks: Vec::new(),
            mbid: None,
            available_providers: vec!["YouTube Music".to_string()],
            provider: "YouTube Music".to_string(),
            year: Some(album.year.clone()),
            description: None,
            album_type: None,
        }
    }

    fn convert_full_album(album_id: &str, album: &GetAlbum) -> Album {
        let artists = Self::convert_artists(&album.artists);
        let tracks = album
            .tracks
            .iter()
            .map(|track| Track {
                id: track.video_id.get_raw().to_string(),
                title: track.title.clone(),
                artists: artists.clone(),
                album: album.title.clone(),
                album_id: Some(album_id.to_string()),
                duration: Self::parse_duration(&track.duration),
                provider: "YouTube Music".to_string(),
                mbid: None,
                isrc: None,
                available_providers: vec!["YouTube Music".to_string()],
                local_track_id: None,
                cover_art_url: Self::pick_thumbnail(&album.thumbnails, 640),
                is_liked: Self::track_is_liked(&track.like_status),
            })
            .collect();

        Album {
            id: album_id.to_string(),
            title: album.title.clone(),
            artists,
            cover_art_url: Self::pick_thumbnail(&album.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&album.thumbnails, 160),
            tracks,
            mbid: None,
            available_providers: vec!["YouTube Music".to_string()],
            provider: "YouTube Music".to_string(),
            year: Some(album.year.clone()),
            description: album.description.clone(),
            album_type: None,
        }
    }

    fn convert_search_artist(artist: &SearchResultArtist) -> Artist {
        Artist {
            id: artist.browse_id.get_raw().to_string(),
            name: artist.artist.clone(),
            image_url: Self::pick_thumbnail(&artist.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&artist.thumbnails, 160),
            mbid: None,
            available_providers: vec!["YouTube Music".to_string()],
            provider: "YouTube Music".to_string(),
            biography: None,
            is_followed: false,
            lastfm: None,
        }
    }

    fn convert_full_artist(artist: &GetArtist) -> Artist {
        Artist {
            id: artist.channel_id.get_raw().to_string(),
            name: artist.name.clone(),
            image_url: Self::pick_thumbnail(&artist.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&artist.thumbnails, 160),
            mbid: None,
            available_providers: vec!["YouTube Music".to_string()],
            provider: "YouTube Music".to_string(),
            biography: artist.description.clone(),
            is_followed: artist.subscribed,
            lastfm: None,
        }
    }

    fn convert_playlist_variant(playlist: &SearchResultPlaylist) -> Option<Playlist> {
        match playlist {
            SearchResultPlaylist::Featured(featured) => Some(Playlist {
                id: featured.playlist_id.get_raw().to_string(),
                name: featured.title.clone(),
                description: None,
                cover_art_url: Self::pick_thumbnail(&featured.thumbnails, 640),
                thumbnail_url: Self::pick_thumbnail(&featured.thumbnails, 160),
                tracks: Vec::new(),
                provider: "YouTube Music".to_string(),
                total_tracks: None,
                creator: Some(featured.author.clone()),
                listenbrainz_mbid: None,
                sync_enabled: false,
                is_private: false,
                last_synced_at: None,
                sync_status: spelare_core::types::SyncStatus::NotLinked,
                last_sync_error: None,
            }),
            SearchResultPlaylist::Community(community) => Some(Playlist {
                id: community.playlist_id.get_raw().to_string(),
                name: community.title.clone(),
                description: None,
                cover_art_url: Self::pick_thumbnail(&community.thumbnails, 640),
                thumbnail_url: Self::pick_thumbnail(&community.thumbnails, 160),
                tracks: Vec::new(),
                provider: "YouTube Music".to_string(),
                total_tracks: None,
                creator: Some(community.author.clone()),
                listenbrainz_mbid: None,
                sync_enabled: false,
                is_private: false,
                last_synced_at: None,
                sync_status: spelare_core::types::SyncStatus::NotLinked,
                last_sync_error: None,
            }),
            SearchResultPlaylist::Podcast(_) => None,
            _ => None,
        }
    }

    fn convert_library_playlist(playlist: ytmapi_rs::parse::LibraryPlaylist) -> Playlist {
        Playlist {
            id: playlist.playlist_id.get_raw().to_string(),
            name: playlist.title,
            description: None,
            cover_art_url: Self::pick_thumbnail(&playlist.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&playlist.thumbnails, 160),
            tracks: Vec::new(),
            provider: "YouTube Music".to_string(),
            total_tracks: None,
            creator: Some(playlist.author),
            listenbrainz_mbid: None,
            sync_enabled: false,
            is_private: false,
            last_synced_at: None,
            sync_status: spelare_core::types::SyncStatus::NotLinked,
            last_sync_error: None,
        }
    }

    async fn build_track_from_video_id(&self, track_id: &str) -> Result<Track> {
        let cookie = self.cookie.lock().await.clone();
        let quality = self.current_quality();
        let video = Video::new_with_options(
            track_id.to_string(),
            VideoOptions {
                quality: Self::rusty_quality(&quality),
                filter: VideoSearchOptions::Audio,
                request_options: RequestOptions {
                    cookies: cookie,
                    playback_surface: PlaybackSurface::YoutubeMusicWeb,
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .map_err(|e| Error::Playback(format!("Failed to prepare YouTube Music track: {}", e)))?;

        let info = video.get_basic_info().await.map_err(|e| {
            Error::Playback(format!(
                "Failed to load YouTube Music track metadata: {}",
                e
            ))
        })?;

        Ok(Track {
            id: info.video_details.video_id,
            title: info.video_details.title,
            artists: vec![ArtistSummary {
                name: info.video_details.owner_channel_name,
                id: Some(info.video_details.channel_id),
            }],
            album: "YouTube Music".to_string(),
            album_id: None,
            duration: Self::parse_duration(&info.video_details.length_seconds),
            provider: "YouTube Music".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["YouTube Music".to_string()],
            local_track_id: None,
            cover_art_url: info
                .video_details
                .thumbnails
                .iter()
                .max_by_key(|thumb| thumb.width)
                .map(|thumb| thumb.url.clone()),
            is_liked: false,
        })
    }

    fn pick_rusty_thumbnail(thumbnails: Option<&Vec<RustyThumbnail>>) -> Option<String> {
        thumbnails?
            .iter()
            .max_by_key(|thumb| thumb.width)
            .map(|thumb| thumb.url.clone())
    }

    fn build_track_from_player_response(
        track_id: &str,
        player_response: &PlayerResponse,
    ) -> Result<Track> {
        let video_details = player_response.video_details.as_ref();
        let micro_format = player_response
            .micro_format
            .as_ref()
            .and_then(|micro| micro.player_micro_format_renderer.as_ref());

        let title = video_details
            .and_then(|details| details.title.as_ref())
            .cloned()
            .or_else(|| {
                micro_format
                    .and_then(|renderer| renderer.title.as_ref())
                    .and_then(|title| title.simple_text.clone())
            })
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                Error::Playback(
                    "YouTube Music player response did not include a track title".to_string(),
                )
            })?;

        let artist_name = video_details
            .and_then(|details| details.author.as_ref())
            .cloned()
            .or_else(|| micro_format.and_then(|renderer| renderer.owner_channel_name.clone()))
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "YouTube Music".to_string());

        let duration = video_details
            .and_then(|details| details.length_seconds.as_ref())
            .cloned()
            .or_else(|| micro_format.and_then(|renderer| renderer.length_seconds.clone()))
            .map(|value| Self::parse_duration(&value))
            .unwrap_or(Duration::ZERO);

        let cover_art_url = video_details
            .and_then(|details| details.thumbnail.as_ref())
            .and_then(|thumbnail| Self::pick_rusty_thumbnail(thumbnail.thumbnails.as_ref()))
            .or_else(|| {
                micro_format
                    .and_then(|renderer| renderer.thumbnail.as_ref())
                    .and_then(|thumbnail| Self::pick_rusty_thumbnail(thumbnail.thumbnails.as_ref()))
            });

        Ok(Track {
            id: video_details
                .and_then(|details| details.video_id.as_ref())
                .cloned()
                .unwrap_or_else(|| track_id.to_string()),
            title,
            artists: vec![ArtistSummary {
                name: artist_name,
                id: video_details
                    .and_then(|details| details.channel_id.as_ref())
                    .cloned()
                    .or_else(|| {
                        micro_format.and_then(|renderer| renderer.external_channel_id.clone())
                    }),
            }],
            album: "YouTube Music".to_string(),
            album_id: None,
            duration,
            provider: "YouTube Music".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["YouTube Music".to_string()],
            local_track_id: None,
            cover_art_url,
            is_liked: false,
        })
    }

    async fn build_track_from_direct_player_response(&self, track_id: &str) -> Result<Track> {
        let cookie = self.cookie.lock().await.clone();
        let session_metadata = self.current_session_metadata(false).await?;
        let watch_page_html = self
            .fetch_watch_page_html(track_id, cookie.as_deref())
            .await?;
        let mut last_error = None;

        for client in DIRECT_PLAYER_CLIENTS {
            let player_response = match self
                .fetch_direct_player_response(
                    client,
                    track_id,
                    cookie.as_deref(),
                    &session_metadata,
                    &watch_page_html,
                    None,
                )
                .await
            {
                Ok(player_response) => player_response,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };

            match Self::build_track_from_player_response(track_id, &player_response) {
                Ok(track) => return Ok(track),
                Err(error) => last_error = Some(error),
            }
        }

        Err(last_error.unwrap_or_else(|| {
            Error::Playback(
                "YouTube Music direct player response did not include track metadata".to_string(),
            )
        }))
    }

    fn rusty_quality(quality: &MusicQuality) -> VideoQuality {
        match quality {
            MusicQuality::Low | MusicQuality::Normal => VideoQuality::LowestAudio,
            MusicQuality::High | MusicQuality::VeryHigh => VideoQuality::HighestAudio,
        }
    }

    fn preview_text(bytes: &[u8], limit: usize) -> String {
        bytes
            .iter()
            .take(limit)
            .map(|byte| match byte {
                b'\n' | b'\r' | b'\t' => ' ',
                0x20..=0x7e => *byte as char,
                _ => '.',
            })
            .collect()
    }

    fn preview_hex(bytes: &[u8], limit: usize) -> String {
        bytes
            .iter()
            .take(limit)
            .map(|byte| format!("{:02x}", byte))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn payload_looks_textual(bytes: &[u8]) -> bool {
        let sample = &bytes[..bytes.len().min(128)];
        if sample.is_empty() {
            return false;
        }

        let printable = sample
            .iter()
            .filter(|byte| matches!(byte, b'\n' | b'\r' | b'\t' | 0x20..=0x7e))
            .count();

        printable * 100 / sample.len() >= 85
    }

    fn payload_looks_like_html(bytes: &[u8]) -> bool {
        let preview = Self::preview_text(bytes, 256);
        let lower = preview
            .trim_start_matches('.')
            .trim_start()
            .to_ascii_lowercase();

        lower.starts_with("<!doctype html")
            || lower.starts_with("<html")
            || lower.starts_with("<?xml")
            || lower.contains("<head")
            || lower.contains("<body")
            || lower.contains("consent.youtube.com")
            || lower.contains("sorry/index")
    }

    fn log_rusty_ytdl_error(stage: &str, track_id: &str, error: &VideoError) {
        match error {
            VideoError::VideoPlayerResponseError(reason) => log::error!(
                "YouTube Music {} failed for track_id={}: player response error: {}",
                stage,
                track_id,
                reason,
            ),
            VideoError::FormatNotFound => log::error!(
                "YouTube Music {} failed for track_id={}: no matching playback format found",
                stage,
                track_id,
            ),
            VideoError::VideoSourceNotFound => log::error!(
                "YouTube Music {} failed for track_id={}: video source not found",
                stage,
                track_id,
            ),
            VideoError::VideoIsPrivate => log::error!(
                "YouTube Music {} failed for track_id={}: video is private or login-gated",
                stage,
                track_id,
            ),
            VideoError::BodyCannotParsed => log::error!(
                "YouTube Music {} failed for track_id={}: response body could not be parsed",
                stage,
                track_id,
            ),
            VideoError::Reqwest(error) => log::error!(
                "YouTube Music {} failed for track_id={}: request error: {}",
                stage,
                track_id,
                error,
            ),
            VideoError::ReqwestMiddleware(error) => log::error!(
                "YouTube Music {} failed for track_id={}: request middleware error: {}",
                stage,
                track_id,
                error,
            ),
            other => log::error!(
                "YouTube Music {} failed for track_id={}: {}",
                stage,
                track_id,
                other,
            ),
        }
    }

    fn extract_signed_ipv6(stream_url: &str) -> Option<Ipv6Addr> {
        let url = Url::parse(stream_url).ok()?;
        let signed_ip = url
            .query_pairs()
            .find(|(key, _)| key == "ip")
            .map(|(_, value)| value.into_owned())?;

        signed_ip.parse().ok()
    }

    async fn fetch_signed_media_bytes(
        &self,
        track_id: &str,
        stream_url: &str,
        po_token_present: bool,
    ) -> Result<Vec<u8>> {
        let signed_ipv6 = Self::extract_signed_ipv6(stream_url);
        let mut attempts = vec![None];

        if let Some(ipv6) = signed_ipv6 {
            attempts.push(Some(IpAddr::V6(ipv6)));
        }

        let mut last_error = None;

        for (attempt_index, bound_ip) in attempts.into_iter().enumerate() {
            let mut client_builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::limited(10))
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(20))
                .no_gzip()
                .no_brotli()
                .no_deflate();

            if let Some(ip) = bound_ip {
                client_builder = client_builder.local_address(ip);
            }

            let client = client_builder.build().map_err(|error| {
                Error::Playback(format!(
                    "Failed to create YouTube Music media client: {}",
                    error
                ))
            })?;

            log::debug!(
                "YouTube Music media fetch attempt {} for track_id={}: bound_local_ip={:?} po_token_present={} url={}",
                attempt_index + 1,
                track_id,
                bound_ip,
                po_token_present,
                stream_url,
            );

            let response = match client
                .get(stream_url)
                .header(USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36")
                .header(ACCEPT, "*/*")
                .header(ACCEPT_ENCODING, "identity")
                .header(REFERER, self.get_track_url(track_id))
                .header(ORIGIN, "https://music.youtube.com")
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => {
                    let error_message = format!(
                        "Failed to request YouTube Music media URL: {}",
                        error
                    );
                    log::warn!(
                        "YouTube Music media fetch attempt {} failed for track_id={}: {}",
                        attempt_index + 1,
                        track_id,
                        error_message,
                    );
                    last_error = Some(error_message);
                    continue;
                }
            };

            let status = response.status();
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("unknown")
                .to_string();
            let content_encoding = response
                .headers()
                .get(reqwest::header::CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("identity")
                .to_string();
            let content_length = response.content_length();

            if !status.is_success() {
                let error_body = response.bytes().await.unwrap_or_default();
                let body_preview = Self::preview_text(&error_body, 160);
                let po_token_hint = if !po_token_present && status == reqwest::StatusCode::FORBIDDEN
                {
                    "; playback may require a YouTube GVS PO token"
                } else {
                    ""
                };
                let error_message = format!(
                    "YouTube Music media fetch returned {} (content_type={}, content_encoding={}, body_prefix={:?}{})",
                    status, content_type, content_encoding, body_preview, po_token_hint,
                );
                log::warn!(
                    "YouTube Music media fetch attempt {} failed for track_id={}: {}",
                    attempt_index + 1,
                    track_id,
                    error_message,
                );
                last_error = Some(error_message);
                continue;
            }

            let body = response.bytes().await.map_err(|error| {
                Error::Playback(format!(
                    "Failed to read YouTube Music media response body: {}",
                    error
                ))
            })?;

            log::debug!(
                "YouTube Music media fetch succeeded for track_id={}: status={} content_type={} content_length_header={:?} bytes_downloaded={} bound_local_ip={:?}",
                track_id,
                status,
                content_type,
                content_length,
                body.len(),
                bound_ip,
            );

            return Ok(body.to_vec());
        }

        Err(Error::Playback(last_error.unwrap_or_else(|| {
            "YouTube Music media fetch failed without a specific error".to_string()
        })))
    }

    async fn fetch_track_audio_data_once(
        &self,
        track_id: &str,
        quality: MusicQuality,
        cookie: Option<String>,
        player_request_po_token: Option<String>,
        streaming_data_po_token: Option<String>,
    ) -> Result<Vec<u8>> {
        let session_metadata = self.current_session_metadata(false).await?;

        match self
            .fetch_direct_player_formats(
                track_id,
                cookie.as_deref(),
                &session_metadata,
                player_request_po_token.as_deref(),
            )
            .await
        {
            Ok((formats, use_po_token)) => {
                return self
                    .fetch_audio_from_formats(
                        track_id,
                        quality,
                        cookie,
                        player_request_po_token.filter(|_| use_po_token),
                        streaming_data_po_token.filter(|_| use_po_token),
                        formats,
                    )
                    .await;
            }
            Err(error) => {
                log::warn!(
                    "YouTube Music direct player flow failed for {}: {}. Falling back to legacy extractor.",
                    track_id,
                    error,
                );
            }
        }

        let video_options = VideoOptions {
            quality: Self::rusty_quality(&quality),
            filter: VideoSearchOptions::Audio,
            request_options: RequestOptions {
                cookies: cookie.clone(),
                po_token: player_request_po_token.clone(),
                playback_surface: PlaybackSurface::YoutubeMusicWeb,
                ..Default::default()
            },
            ..Default::default()
        };
        let video =
            Video::new_with_options(track_id.to_string(), video_options).map_err(|error| {
                Self::log_rusty_ytdl_error("video setup", track_id, &error);
                Error::Playback(format!("Failed to prepare YouTube Music audio: {}", error))
            })?;

        let info = video.get_info().await.map_err(|error| {
            Self::log_rusty_ytdl_error("info preflight", track_id, &error);
            Error::Playback(format!("Failed to inspect YouTube Music audio: {}", error))
        })?;

        self.fetch_audio_from_formats(
            track_id,
            quality,
            cookie,
            player_request_po_token,
            streaming_data_po_token,
            info.formats,
        )
        .await
    }
}

#[async_trait]
impl ProviderTrait for YoutubeMusicProvider {
    fn name(&self) -> &str {
        "YouTube Music"
    }

    fn is_authenticated(&self) -> bool {
        self.authenticated.load(Ordering::Relaxed)
    }

    async fn authenticate(
        &mut self,
        username: Option<String>,
        password: Option<String>,
    ) -> Result<bool> {
        if let Some(cookie) = username.as_deref().and_then(Self::normalize_cookie_input) {
            if cookie.is_empty() {
                return Err(Error::Authentication(
                    "Paste the Cookie header from an authenticated music.youtube.com request."
                        .to_string(),
                ));
            }

            let po_token = password
                .as_deref()
                .and_then(Self::normalize_po_token_input)
                .or_else(|| self.load_cached_po_token());
            let client = Self::build_authenticated_client(&cookie).await?;
            self.save_cookie(&cookie)?;
            if let Some(po_token) = po_token.as_deref() {
                self.save_po_token(po_token)?;
            }
            *self.cookie.lock().await = Some(cookie);
            *self.po_token.lock().await = po_token;
            *self.session_metadata.lock().await = YoutubeSessionMetadata::default();
            self.botguard_helper.reset();
            *self.client.lock().await = Some(client);
            self.authenticated.store(true, Ordering::Relaxed);
            return Ok(true);
        } else if username.is_some() {
            return Err(Error::Authentication(
                "No usable Cookie header was found in the pasted input. Paste either the Cookie header value itself or the full raw request headers from music.youtube.com."
                    .to_string(),
            ));
        }

        self.ensure_client_initialized().await?;
        Ok(true)
    }

    async fn search(&self, query: &str, limit: usize) -> Result<SearchResults> {
        let client = self.get_client().await?;
        let (tracks, albums, artists, playlists) = tokio::join!(
            client.search_songs(query),
            client.search_albums(query),
            client.search_artists(query),
            client.search_playlists(query),
        );
        let tracks = tracks
            .map_err(|e| Error::Provider(format!("YouTube Music track search failed: {}", e)))?
            .into_iter()
            .take(limit)
            .map(|song| Self::convert_search_song(&song))
            .collect();
        let albums = albums
            .map_err(|e| Error::Provider(format!("YouTube Music album search failed: {}", e)))?
            .into_iter()
            .take(limit)
            .map(|album| Self::convert_search_album(&album))
            .collect();
        let artists = artists
            .map_err(|e| Error::Provider(format!("YouTube Music artist search failed: {}", e)))?
            .into_iter()
            .take(limit)
            .map(|artist| Self::convert_search_artist(&artist))
            .collect();
        let playlists = playlists
            .map_err(|e| Error::Provider(format!("YouTube Music playlist search failed: {}", e)))?
            .into_iter()
            .filter_map(|playlist| Self::convert_playlist_variant(&playlist))
            .take(limit)
            .collect();

        Ok(SearchResults {
            tracks,
            albums,
            artists,
            playlists,
        })
    }

    async fn search_with_offset(
        &self,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> Result<SearchResults> {
        let mut results = self.search(query, limit.saturating_add(offset)).await?;
        results.tracks = results
            .tracks
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        results.albums = results
            .albums
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        results.artists = results
            .artists
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        results.playlists = results
            .playlists
            .into_iter()
            .skip(offset)
            .take(limit)
            .collect();
        Ok(results)
    }

    async fn get_track(&self, track_id: &str) -> Result<Track> {
        match self.build_track_from_direct_player_response(track_id).await {
            Ok(track) => Ok(track),
            Err(error) => {
                log::debug!(
                    "YouTube Music direct player metadata lookup failed for {}: {}. Falling back to legacy extractor.",
                    track_id,
                    error
                );
                self.build_track_from_video_id(track_id).await
            }
        }
    }

    async fn get_track_credits(&self, _track_id: &str) -> Result<TrackCredits> {
        Err(Error::NotSupported(
            "Track credits are not available from YouTube Music".to_string(),
        ))
    }

    async fn get_album(&self, album_id: &str) -> Result<Album> {
        let client = self.get_client().await?;
        let album_id_ref = AlbumID::from_raw(album_id);
        let album = client
            .get_album(&album_id_ref)
            .await
            .map_err(|e| Error::Provider(format!("Failed to load YouTube Music album: {}", e)))?;
        Ok(Self::convert_full_album(album_id, &album))
    }

    async fn get_artist(&self, artist_id: &str) -> Result<Artist> {
        let client = self.get_client().await?;
        let artist_id_ref = ArtistChannelID::from_raw(artist_id);
        let artist = client
            .get_artist(&artist_id_ref)
            .await
            .map_err(|e| Error::Provider(format!("Failed to load YouTube Music artist: {}", e)))?;
        Ok(Self::convert_full_artist(&artist))
    }

    async fn get_artist_top_tracks(&self, artist_id: &str) -> Result<Vec<Track>> {
        let client = self.get_client().await?;
        let artist_id_ref = ArtistChannelID::from_raw(artist_id);
        let artist = client.get_artist(&artist_id_ref).await.map_err(|e| {
            Error::Provider(format!("Failed to load YouTube Music artist songs: {}", e))
        })?;

        Ok(artist
            .top_releases
            .songs
            .map(|songs| {
                songs
                    .results
                    .iter()
                    .map(Self::convert_artist_song)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default())
    }

    async fn get_artist_albums(&self, artist_id: &str) -> Result<Vec<Album>> {
        let client = self.get_client().await?;
        let artist_id_ref = ArtistChannelID::from_raw(artist_id);
        let artist = client.get_artist(&artist_id_ref).await.map_err(|e| {
            Error::Provider(format!("Failed to load YouTube Music artist albums: {}", e))
        })?;
        let artist_name = artist.name.clone();
        let artist_channel_id = artist.channel_id.get_raw().to_string();

        let mut albums = Vec::new();

        for release_group in [artist.top_releases.albums, artist.top_releases.singles]
            .into_iter()
            .flatten()
        {
            if let (Some(browse_id), Some(params)) = (release_group.browse_id, release_group.params)
            {
                let fetched = client
                    .get_artist_albums(browse_id, params)
                    .await
                    .map_err(|e| {
                        Error::Provider(format!(
                            "Failed to expand YouTube Music artist releases: {}",
                            e
                        ))
                    })?;
                albums.extend(fetched.into_iter().map(|album| Album {
                    id: album.browse_id.get_raw().to_string(),
                    title: album.title,
                    artists: vec![ArtistSummary {
                        name: artist_name.clone(),
                        id: Some(artist_channel_id.clone()),
                    }],
                    cover_art_url: Self::pick_thumbnail(&album.thumbnails, 640),
                    thumbnail_url: Self::pick_thumbnail(&album.thumbnails, 160),
                    tracks: Vec::new(),
                    mbid: None,
                    available_providers: vec!["YouTube Music".to_string()],
                    provider: "YouTube Music".to_string(),
                    year: album.year,
                    description: None,
                    album_type: None,
                }));
            } else {
                albums.extend(release_group.results.iter().map(|album| {
                    let mut converted = Self::convert_album_result(album);
                    converted.artists = vec![ArtistSummary {
                        name: artist_name.clone(),
                        id: Some(artist_channel_id.clone()),
                    }];
                    converted
                }));
            }
        }

        Ok(albums)
    }

    async fn get_similar_artists(&self, _artist_id: &str) -> Result<Vec<Artist>> {
        Ok(Vec::new())
    }

    async fn get_playlist(&self, playlist_id: &str) -> Result<Playlist> {
        let client = self.get_client().await?;
        let playlist_id_ref = PlaylistID::from_raw(playlist_id);
        let details = client
            .get_playlist_details(&playlist_id_ref)
            .await
            .map_err(|e| {
                Error::Provider(format!(
                    "Failed to load YouTube Music playlist details: {}",
                    e
                ))
            })?;
        let tracks = self.get_playlist_tracks(playlist_id, 0, u32::MAX).await?;

        Ok(Playlist {
            id: details.id.get_raw().to_string(),
            name: details.title,
            description: details.description,
            cover_art_url: Self::pick_thumbnail(&details.thumbnails, 640),
            thumbnail_url: Self::pick_thumbnail(&details.thumbnails, 160),
            tracks,
            provider: "YouTube Music".to_string(),
            total_tracks: None,
            creator: Some(details.author),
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
    ) -> Result<Vec<Track>> {
        let client = self.get_client().await?;
        let playlist_id_ref = PlaylistID::from_raw(playlist_id);
        let items = client
            .get_playlist_tracks(&playlist_id_ref)
            .await
            .map_err(|e| {
                Error::Provider(format!(
                    "Failed to load YouTube Music playlist tracks: {}",
                    e
                ))
            })?;

        Ok(items
            .into_iter()
            .filter_map(|item| match item {
                PlaylistItem::Song(song) if song.is_available => {
                    Some(Self::convert_playlist_song(&song))
                }
                _ => None,
            })
            .skip(offset as usize)
            .take(limit as usize)
            .collect())
    }

    async fn get_user_playlists(&self) -> Result<Vec<Playlist>> {
        let client = self.get_client().await?;
        let playlists = client.get_library_playlists().await.map_err(|e| {
            Error::Provider(format!(
                "Failed to load YouTube Music library playlists: {}",
                e
            ))
        })?;

        Ok(playlists
            .into_iter()
            .map(Self::convert_library_playlist)
            .collect())
    }

    async fn get_user_liked_tracks(&self) -> Result<Vec<Track>> {
        let client = self.get_client().await?;
        let tracks = client.get_library_songs().await.map_err(|e| {
            Error::Provider(format!("Failed to load YouTube Music library songs: {}", e))
        })?;

        Ok(tracks
            .into_iter()
            .map(|song| Self::convert_table_song(&song))
            .collect())
    }

    async fn get_user_liked_albums(&self) -> Result<Vec<Album>> {
        Ok(Vec::new())
    }

    async fn get_user_liked_artists(&self) -> Result<Vec<Artist>> {
        let client = self.get_client().await?;
        let artists = client
            .get_library_artist_subscriptions()
            .await
            .map_err(|e| {
                Error::Provider(format!("Failed to load YouTube Music subscriptions: {}", e))
            })?;

        Ok(artists
            .into_iter()
            .map(|artist| Artist {
                id: artist.channel_id.get_raw().to_string(),
                name: artist.name,
                image_url: Self::pick_thumbnail(&artist.thumbnails, 640),
                thumbnail_url: Self::pick_thumbnail(&artist.thumbnails, 160),
                mbid: None,
                available_providers: vec!["YouTube Music".to_string()],
                provider: "YouTube Music".to_string(),
                biography: None,
                is_followed: true,
                lastfm: None,
            })
            .collect())
    }

    async fn like_track(&self, track_id: &str) -> Result<()> {
        let client = self.get_client().await?;
        let track_id_ref = VideoID::from_raw(track_id);
        client
            .rate_song(&track_id_ref, LikeStatus::Liked)
            .await
            .map_err(|e| Error::Provider(format!("Failed to like YouTube Music track: {}", e)))?;
        Ok(())
    }

    async fn unlike_track(&self, track_id: &str) -> Result<()> {
        let client = self.get_client().await?;
        let track_id_ref = VideoID::from_raw(track_id);
        client
            .rate_song(&track_id_ref, LikeStatus::Indifferent)
            .await
            .map_err(|e| Error::Provider(format!("Failed to unlike YouTube Music track: {}", e)))?;
        Ok(())
    }

    async fn follow_artist(&self, _artist_id: &str) -> Result<()> {
        Err(Error::NotSupported(
            "Following artists is not implemented for YouTube Music yet".to_string(),
        ))
    }

    async fn unfollow_artist(&self, _artist_id: &str) -> Result<()> {
        Err(Error::NotSupported(
            "Unfollowing artists is not implemented for YouTube Music yet".to_string(),
        ))
    }

    async fn is_following_artist(&self, artist_id: &str) -> Result<bool> {
        Ok(self.get_artist(artist_id).await?.is_followed)
    }

    fn get_track_url(&self, track_id: &str) -> String {
        format!("https://music.youtube.com/watch?v={}", track_id)
    }

    async fn get_track_stream_url(&self, track_id: &str) -> Result<String> {
        self.get_track_stream_url_with_quality(track_id)
            .await
            .map(|info| info.url)
    }

    async fn get_track_audio_data(&self, track_id: &str) -> Result<Vec<u8>> {
        let cookie = self.cookie.lock().await.clone();
        let manual_po_token = self.po_token.lock().await.clone();
        let quality = self.current_quality();
        let mut last_error = None;

        if let Ok(tokens) = self.automatic_po_tokens(track_id, false).await {
            match self
                .fetch_track_audio_data_once(
                    track_id,
                    quality,
                    cookie.clone(),
                    Some(tokens.player_request_po_token.clone()),
                    Some(tokens.streaming_data_po_token.clone()),
                )
                .await
            {
                Ok(bytes) => return Ok(bytes),
                Err(error) => {
                    log::warn!(
                        "YouTube Music automatic token attempt failed for {}: {}",
                        track_id,
                        error
                    );
                    last_error = Some(error);
                    self.botguard_helper.reset();
                }
            }

            if let Ok(tokens) = self.automatic_po_tokens(track_id, true).await {
                match self
                    .fetch_track_audio_data_once(
                        track_id,
                        quality,
                        cookie.clone(),
                        Some(tokens.player_request_po_token),
                        Some(tokens.streaming_data_po_token),
                    )
                    .await
                {
                    Ok(bytes) => return Ok(bytes),
                    Err(error) => {
                        log::warn!(
                            "YouTube Music refreshed automatic token attempt failed for {}: {}",
                            track_id,
                            error
                        );
                        last_error = Some(error);
                    }
                }
            }
        }

        if let Some(manual_po_token) = manual_po_token {
            match self
                .fetch_track_audio_data_once(
                    track_id,
                    quality,
                    cookie.clone(),
                    Some(manual_po_token.clone()),
                    Some(manual_po_token),
                )
                .await
            {
                Ok(bytes) => return Ok(bytes),
                Err(error) => last_error = Some(error),
            }
        }

        match self
            .fetch_track_audio_data_once(track_id, quality, cookie, None, None)
            .await
        {
            Ok(bytes) => Ok(bytes),
            Err(error) => Err(last_error.unwrap_or(error)),
        }
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    async fn logout(&mut self) -> Result<()> {
        *self.client.lock().await = None;
        *self.cookie.lock().await = None;
        *self.po_token.lock().await = None;
        *self.session_metadata.lock().await = YoutubeSessionMetadata::default();
        self.botguard_helper.reset();
        self.authenticated.store(false, Ordering::Relaxed);
        self.clear_cookie();
        self.clear_po_token();
        Ok(())
    }

    async fn seek(&self, _position_ms: u32) -> Result<()> {
        Err(Error::NotSupported(
            "Seeking is handled by the local decoder for YouTube Music playback".to_string(),
        ))
    }

    fn set_quality(&self, quality: MusicQuality) {
        self.set_quality_value(quality);
    }
}
