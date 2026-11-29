//! Spotify provider implementation using librespot
//!
//! Note: This implementation is a starting point and may need adjustments
//! based on the actual librespot API. Please refer to librespot documentation
//! for the most up-to-date API usage.

#![allow(deprecated)]

use crate::oauth;
use crate::token_cache::{CachedToken, TokenCache, UserProfile};
use async_trait::async_trait;
use librespot_core::cache::Cache;
use librespot_core::config::SessionConfig;
use librespot_core::session::Session;
use librespot_core::spotify_uri::SpotifyUri;
use librespot_playback::{
    audio_backend::Sink as SpotifyAudioSink,
    config::{Bitrate, PlayerConfig},
    mixer::{Mixer, MixerConfig, VolumeGetter},
    player::Player,
};
use serde::Deserialize;
use serde_json;
use spelare_core::error::{Error, Result};
use spelare_core::types::*;
use spelare_core::Provider as ProviderTrait;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

#[derive(Deserialize)]
pub struct SpotifyImage {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Deserialize)]
pub struct SpotifyExternalIds {
    pub isrc: Option<String>,
}

pub fn pick_best_spotify_image(images: &[SpotifyImage], target_size: i32) -> Option<String> {
    if images.is_empty() {
        return None;
    }
    // Try to find one around target_size
    let best = images.iter().min_by_key(|img| {
        let w = img.width.unwrap_or(1000);
        (w as i32 - target_size).abs()
    });
    best.map(|img| img.url.clone())
}

// Custom mixer that applies volume control
struct VolumeMixer {
    volume: Arc<std::sync::Mutex<u16>>, // Volume in u16 (0-65535), using std::sync::Mutex for sync access
}

impl VolumeMixer {}

impl Mixer for VolumeMixer {
    fn open(_config: MixerConfig) -> std::result::Result<Self, librespot_core::Error> {
        // Create with default volume (100%)
        // Note: We can't use our shared Arc here since open is a static method
        // We'll create a new one and the caller will need to share it
        Ok(Self {
            volume: Arc::new(std::sync::Mutex::new(65535)),
        })
    }

    fn volume(&self) -> u16 {
        *self.volume.lock().unwrap()
    }

    fn set_volume(&self, volume: u16) {
        *self.volume.lock().unwrap() = volume;
    }
}

impl VolumeGetter for VolumeMixer {
    fn attenuation_factor(&self) -> f64 {
        // Convert u16 volume (0-65535) to attenuation factor (0.0-1.0)
        let vol = *self.volume.lock().unwrap();
        vol as f64 / 65535.0
    }
}

pub type ResolverSink = Arc<dyn Fn() -> Box<dyn SpotifyAudioSink> + Send + Sync>;

pub struct SpotifyProvider {
    resolver_sink: Option<ResolverSink>,
    search_retry_at: std::sync::Mutex<Option<Instant>>,
    session: Arc<Mutex<Option<Arc<Session>>>>,
    player: Arc<Mutex<Option<Arc<Player>>>>, // librespot Player for audio playback
    mixer_volume: Arc<std::sync::Mutex<u16>>, // Volume in mixer (0-65535, default 65535 = 100%)
    username: Option<String>,
    password: Option<String>,
    access_token: Arc<Mutex<Option<String>>>, // OAuth access token
    cache_dir: PathBuf,
    token_cache: TokenCache,
    quality: Arc<Mutex<MusicQuality>>,
}

impl SpotifyProvider {
    pub fn new(cache_dir: PathBuf) -> Self {
        let token_cache = TokenCache::new(cache_dir.join("tokens"));
        Self {
            resolver_sink: None,
            search_retry_at: std::sync::Mutex::new(None),
            session: Arc::new(Mutex::new(None)),
            player: Arc::new(Mutex::new(None)),
            mixer_volume: Arc::new(std::sync::Mutex::new(65535)), // Default to 100% volume (65535 = max)
            username: None,
            password: None,
            access_token: Arc::new(Mutex::new(None)),
            cache_dir,
            token_cache,
            quality: Arc::new(Mutex::new(MusicQuality::VeryHigh)),
        }
    }

    pub fn set_resolver_sink(&mut self, sink: ResolverSink) {
        self.resolver_sink = Some(sink);
    }

    pub async fn resolver_player(&mut self) -> Result<Arc<Player>> {
        self.ensure_playback_session().await?;
        self.player.lock().await.clone()
            .ok_or_else(|| Error::Playback("Spotify player not available".into()))
    }

    pub async fn refresh_resolver_token(&mut self) -> Result<()> {
        self.ensure_valid_token().await
    }

    pub async fn get_quality_str(&self) -> String {
        let q = self.quality.lock().await;
        match *q {
            MusicQuality::Low => "96kbps".to_string(),
            MusicQuality::Normal => "160kbps".to_string(),
            MusicQuality::High | MusicQuality::VeryHigh => "320kbps".to_string(),
        }
    }

    /// Check if we have a valid cached token (without loading it into memory)
    pub fn has_valid_cached_token(&self) -> bool {
        if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
            !cached.is_expired()
        } else {
            false
        }
    }

    pub async fn get_access_token(&self) -> Result<String> {
        // Try to get from memory first
        if let Ok(token_guard) = self.access_token.try_lock() {
            if let Some(token) = token_guard.as_ref() {
                return Ok(token.clone());
            }
        }

        // Try to load from cache
        if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
            if !cached.is_expired() {
                let mut token_guard = self.access_token.lock().await;
                *token_guard = Some(cached.access_token.clone());
                return Ok(cached.access_token);
            }
        }

        Err(Error::Authentication(
            "Not authenticated. Please log in.".to_string(),
        ))
    }

    /// Load cached token and restore authentication if valid
    pub async fn load_cached_token(&mut self) -> Result<bool> {
        if let Some(cached) = self
            .token_cache
            .load("Spotify")
            .map_err(|e| Error::Authentication(format!("Failed to load cached token: {}", e)))?
        {
            if cached.is_expired() {
                // Try to refresh if we have a refresh token
                if let Some(refresh_token) = &cached.refresh_token {
                    log::info!("Cached token expired, attempting refresh...");
                    match oauth::refresh_access_token(refresh_token).await {
                        Ok(Some(token_info)) => {
                            // Save the refreshed token
                            let expires_at = token_info.expires_in.map(|secs| {
                                SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .unwrap()
                                    .as_secs()
                                    + secs
                            });

                            // Fetch user profile if missing
                            let user_profile = if cached.user_profile.is_some() {
                                cached.user_profile.clone()
                            } else {
                                log::info!("User profile missing, fetching after token refresh...");
                                self.fetch_user_profile(&token_info.access_token).await.ok()
                            };

                            let new_cached = CachedToken {
                                access_token: token_info.access_token.clone(),
                                refresh_token: token_info.refresh_token.or(cached.refresh_token),
                                expires_at,
                                provider: "Spotify".to_string(),
                                user_profile: user_profile.clone(),
                            };

                            self.token_cache.save(&new_cached).map_err(|e| {
                                Error::Authentication(format!(
                                    "Failed to save refreshed token: {}",
                                    e
                                ))
                            })?;

                            // Update in-memory token
                            let mut token_guard = self.access_token.lock().await;
                            *token_guard = Some(token_info.access_token);

                            log::info!("Successfully refreshed access token");
                            return Ok(true);
                        }
                        Ok(None) => {
                            log::info!("Spotify rejected the saved refresh grant");
                            let _ = self.token_cache.remove("Spotify");
                        }
                        Err(_) => {
                            // A network or service error can leave the refresh token valid.
                            log::warn!("Spotify token refresh failed; keeping the saved session");
                        }
                    }
                } else {
                    log::info!("Cached token expired and no refresh token available");
                    let _ = self.token_cache.remove("Spotify");
                }
            } else {
                // Token is still valid, use it
                let mut token_guard = self.access_token.lock().await;
                *token_guard = Some(cached.access_token.clone());

                // If user profile is missing, fetch it
                if cached.user_profile.is_none() {
                    log::info!("User profile missing from cache, fetching...");
                    if let Ok(profile) = self.fetch_user_profile(&cached.access_token).await {
                        let mut updated_cache = cached.clone();
                        updated_cache.user_profile = Some(profile.clone());
                        if let Err(e) = self.token_cache.save(&updated_cache) {
                            log::warn!("Failed to save updated cache with profile: {}", e);
                        }
                    }
                }

                log::info!("Loaded valid cached token");
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Authenticate using OAuth flow (similar to psst)
    pub async fn authenticate_oauth(&mut self) -> Result<String> {
        use std::net::{Ipv4Addr, TcpListener};
        use std::process::Command;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, oauth::REDIRECT_PORT))
            .map_err(|error| Error::Authentication(format!("Could not start Spotify sign-in listener: {error}")))?;
        let (auth_url, pkce_verifier, state) = oauth::generate_auth_url();

        #[cfg(target_os = "macos")]
        let browser = Command::new("open").arg(&auth_url).spawn();
        #[cfg(target_os = "windows")]
        let browser = Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", &auth_url])
            .spawn();
        #[cfg(target_os = "linux")]
        let browser = Command::new("xdg-open").arg(&auth_url).spawn();

        browser.map_err(|error| Error::Authentication(format!("Could not open Spotify sign-in: {error}")))?;
        let code = tokio::task::spawn_blocking(move || {
            oauth::get_authcode_listener(listener, oauth::CALLBACK_TIMEOUT, &state)
        })
        .await
        .map_err(|error| Error::Authentication(format!("Could not wait for Spotify sign-in: {error}")))?
        .map_err(|error| Error::Authentication(error.to_string()))?;

        // Exchange code for token
        let token_info = oauth::exchange_code_for_token(code, pkce_verifier)
            .await
            .map_err(|e| {
                Error::Authentication(format!("Failed to exchange code for token: {}", e))
            })?;

        // Calculate expiry timestamp
        let expires_at = token_info.expires_in.map(|secs| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + secs
        });

        // Fetch user profile
        let user_profile = match self.fetch_user_profile(&token_info.access_token).await {
            Ok(profile) => {
                log::info!(
                    "Successfully fetched user profile: {}",
                    profile.display_name
                );
                Some(profile)
            }
            Err(e) => {
                log::warn!("Failed to fetch user profile: {}. Will retry later.", e);
                None
            }
        };

        // Cache the token
        let cached_token = CachedToken {
            access_token: token_info.access_token.clone(),
            refresh_token: token_info.refresh_token.clone(),
            expires_at,
            provider: "Spotify".to_string(),
            user_profile: user_profile.clone(),
        };
        self.token_cache
            .save(&cached_token)
            .map_err(|e| Error::Authentication(format!("Failed to cache token: {}", e)))?;

        // Store token in memory
        let mut token_guard = self.access_token.lock().await;
        *token_guard = Some(token_info.access_token.clone());

        log::info!("Authentication successful, token cached");

        // Note: librespot might need username/password or stored credentials
        // For now, we store the OAuth token for Web API calls
        // The actual session connection might still need username/password
        Ok(token_info.access_token)
    }

    /// Fetch user profile from Spotify API
    async fn fetch_user_profile(&self, access_token: &str) -> Result<UserProfile> {
        #[derive(Deserialize)]
        struct SpotifyUserProfile {
            display_name: String,
            email: String,
            id: String,
        }

        let client = reqwest::Client::new();
        let response = client
            .get("https://api.spotify.com/v1/me")
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch user profile: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Authentication(format!(
                "Failed to fetch user profile: HTTP {}",
                response.status()
            )));
        }

        let text = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read user profile response: {}", e)))?;

        let profile: SpotifyUserProfile = serde_json::from_str(&text)
            .map_err(|e| Error::Network(format!("Failed to parse user profile: {}", e)))?;

        Ok(UserProfile {
            display_name: profile.display_name,
            email: profile.email,
            id: profile.id,
        })
    }

    /// Get the current user profile (from cache if available)
    pub fn get_user_profile(&self) -> Option<UserProfile> {
        if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
            cached.user_profile.clone()
        } else {
            None
        }
    }

    fn track_uri(track_id: &str) -> String {
        if track_id.starts_with("spotify:track:") {
            track_id.to_string()
        } else {
            format!("spotify:track:{}", track_id)
        }
    }

    async fn playlist_owner_id(&self, access_token: &str) -> Result<String> {
        if let Some(profile) = self.get_user_profile() {
            return Ok(profile.id);
        }

        Ok(self.fetch_user_profile(access_token).await?.id)
    }

    /// Ensure we have a valid access token, refreshing if necessary
    #[allow(dead_code)]
    async fn ensure_valid_token(&mut self) -> Result<()> {
        // First check if we have a token in memory
        {
            let token_guard = self.access_token.lock().await;
            if token_guard.is_some() {
                // Check if cached token is still valid
                if let Some(cached) = self.token_cache.load("Spotify").map_err(|e| {
                    Error::Authentication(format!("Failed to load cached token: {}", e))
                })? {
                    if !cached.is_expired() {
                        return Ok(());
                    }
                }
            }
        }

        // Try to load from cache
        if self.load_cached_token().await? {
            return Ok(());
        }

        // No valid token, need to authenticate
        Err(Error::Authentication(
            "Not authenticated. Please authenticate first.".to_string(),
        ))
    }

    /// Check if user has a premium account (required for librespot playback)
    async fn check_premium_account(&self) -> Result<bool> {
        // Get access token
        let access_token = {
            if let Ok(token_guard) = self.access_token.try_lock() {
                token_guard.clone()
            } else {
                None
            }
        };

        let access_token = if let Some(token) = access_token {
            token
        } else {
            // Try to load from cache
            if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
                if !cached.is_expired() {
                    cached.access_token
                } else {
                    return Err(Error::Authentication(
                        "Access token expired. Please re-authenticate.".to_string(),
                    ));
                }
            } else {
                return Err(Error::Authentication(
                    "Not authenticated. Please authenticate first.".to_string(),
                ));
            }
        };

        // Check user profile for product field
        #[derive(Deserialize)]
        struct SpotifyUserProfile {
            #[serde(default)]
            product: Option<String>, // "premium", "free", etc.
        }

        let client = reqwest::Client::new();
        let response = client
            .get("https://api.spotify.com/v1/me")
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch user profile: {}", e)))?;

        if !response.status().is_success() {
            // If we can't check, assume premium and let librespot handle the error
            log::warn!("Could not check account type, proceeding with session creation");
            return Ok(true);
        }

        let text = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read user profile response: {}", e)))?;

        let profile: SpotifyUserProfile = serde_json::from_str(&text)
            .map_err(|e| Error::Network(format!("Failed to parse user profile: {}", e)))?;

        let is_premium = profile.product.as_deref() == Some("premium");
        Ok(is_premium)
    }

    /// Ensure we have a librespot session for playback
    /// This will create a session using OAuth refresh token (preferred) or username/password (fallback)
    pub async fn ensure_playback_session(&mut self) -> Result<()> {
        // Check if we already have a session
        {
            let session_guard = self.session.lock().await;
            if session_guard.is_some() {
                log::debug!("Librespot session already exists");
                return Ok(());
            }
        }

        // Check if user has premium account (librespot requires premium)
        match self.check_premium_account().await {
            Ok(true) => {
                log::debug!("User has premium account, proceeding with session creation");
            }
            Ok(false) => {
                return Err(Error::Authentication(
                    "Spotify Premium account required for playback. librespot does not support free accounts. Please upgrade to Spotify Premium.".to_string()
                ));
            }
            Err(e) => {
                // If we can't check, log warning but proceed (librespot will handle the error)
                log::warn!(
                    "Could not verify premium status: {}. Proceeding with session creation.",
                    e
                );
            }
        }

        // Check if we have OAuth refresh token available (preferred method, like psst)
        let has_refresh_token = if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
            cached.refresh_token.is_some()
        } else {
            false
        };

        log::debug!("No session found. OAuth refresh token available: {}, Username available: {}, Password available: {}",
                   has_refresh_token,
                   self.username.is_some(),
                   self.password.is_some());

        // Try to create session using OAuth refresh token (preferred) or username/password (fallback)
        if has_refresh_token || (self.username.is_some() && self.password.is_some()) {
            log::debug!("Creating librespot session with available credentials");
            match self.ensure_authenticated().await {
                Ok(_) => Ok(()),
                Err(e) => {
                    // Check if error is about free account
                    let error_msg = e.to_string();
                    if error_msg.contains("free") || error_msg.contains("premium") {
                        Err(Error::Authentication(
                            "Spotify Premium account required for playback. librespot does not support free accounts. Please upgrade to Spotify Premium.".to_string()
                        ))
                    } else {
                        Err(e)
                    }
                }
            }
        } else {
            log::warn!("Cannot create librespot session: no OAuth refresh token or username/password available");
            Err(Error::Authentication(
                "No credentials available. Please log in again with OAuth to enable playback."
                    .to_string(),
            ))
        }
    }

    #[allow(dead_code)]
    async fn ensure_authenticated(&mut self) -> Result<()> {
        // First, try to ensure we have a valid OAuth token
        self.ensure_valid_token().await?;

        // Check if we already have a valid session
        {
            let session_guard = self.session.lock().await;
            if session_guard.is_some() {
                return Ok(());
            }
        }

        // Try to use OAuth access token first (like psst does)
        // This is the preferred method as it doesn't require username/password
        let credentials = if let Some(cached) = self
            .token_cache
            .load("Spotify")
            .map_err(|e| Error::Authentication(format!("Failed to load cached token: {}", e)))?
        {
            // Use access token for librespot authentication
            log::debug!("Using OAuth access token for librespot authentication");
            librespot_core::authentication::Credentials::with_access_token(&cached.access_token)
        } else if self.username.is_some() && self.password.is_some() {
            // No cached token, try username/password as fallback
            log::debug!("No cached token, trying username/password");
            let username = self.username.as_ref().unwrap();
            let password = self.password.as_ref().unwrap();
            librespot_core::authentication::Credentials::with_password(
                username.as_str(),
                password.as_str(),
            )
        } else {
            return Err(Error::Authentication(
                "No OAuth token or username/password available for librespot session".to_string(),
            ));
        };

        // Create session config
        let session_config = SessionConfig::default();

        // Create cache (optional, but recommended for credential caching)
        // Cache::new takes: path, credentials_path, device_id_path, size_limit
        // Use credentials_path to cache credentials so we don't need username/password again
        let credentials_path = self.cache_dir.join("credentials.json");
        let cache = Cache::new(
            Some(self.cache_dir.clone()),
            Some(credentials_path.clone()),
            None,
            None, // size_limit: Option<u64>
        )
        .ok();

        // Create session - Session::new takes (config, cache) and returns Session directly
        let session = Session::new(session_config, cache);

        // Connect to Spotify - connect is an instance method that takes (credentials, proxy)
        // proxy: bool - whether to use a proxy (false = no proxy)
        session
            .connect(credentials, false)
            .await
            .map_err(|e| Error::Authentication(format!("Failed to connect to Spotify: {}", e)))?;

        // Store the session wrapped in Arc
        let mut session_guard = self.session.lock().await;
        let session_arc = Arc::new(session);
        *session_guard = Some(session_arc.clone());
        drop(session_guard); // Release lock before creating player

        // Create Player for audio playback
        self.create_player(session_arc).await?;

        Ok(())
    }

    /// Create a librespot Player for audio playback
    async fn create_player(&mut self, session: Arc<Session>) -> Result<()> {
        // Check if player already exists
        {
            let player_guard = self.player.lock().await;
            if player_guard.is_some() {
                log::debug!("Player already exists");
                return Ok(());
            }
        }

        log::debug!("Creating librespot Player for audio playback");

        let resolver_sink = self.resolver_sink.clone()
            .ok_or_else(|| Error::Playback("Tomahawk Spotify audio sink is unavailable".into()))?;

        // Player configuration - enable position updates
        let mut player_config = PlayerConfig::default();

        // Set bitrate based on quality setting
        let quality = self.quality.lock().await;
        player_config.bitrate = match *quality {
            MusicQuality::Low => Bitrate::Bitrate96,
            MusicQuality::Normal => Bitrate::Bitrate160,
            MusicQuality::High | MusicQuality::VeryHigh => Bitrate::Bitrate320,
        };
        drop(quality);

        // Set position update interval to 100ms for smooth progress bar updates
        player_config.position_update_interval = Some(Duration::from_millis(250));

        // Create custom volume-controllable mixer
        // Share the volume Arc with the mixer so we can update it later
        let mixer_volume_clone = Arc::clone(&self.mixer_volume);
        // Create mixer with our shared volume Arc
        // We create it directly since Mixer::open is static and we need to share the Arc
        let mixer_instance = VolumeMixer {
            volume: mixer_volume_clone,
        };
        let mixer = Box::new(mixer_instance);

        // Clone session from Arc for Player::new (Player needs owned Session)
        let session_clone = (*session).clone();
        let player = Player::new(player_config, session_clone, mixer, move || resolver_sink());

        // Store player (Player::new returns Arc<Player>)
        let mut player_guard = self.player.lock().await;
        *player_guard = Some(player.clone());
        drop(player_guard);

        log::debug!("Successfully created librespot Player");
        Ok(())
    }

    /// Play a track using librespot Player
    pub async fn play_track(&mut self, track_id: &str) -> Result<()> {
        // Ensure we have a player
        {
            let player_guard = self.player.lock().await;
            if player_guard.is_none() {
                // Try to create player if we have a session
                let session_guard = self.session.lock().await;
                if let Some(session) = session_guard.as_ref() {
                    let session_clone = session.clone();
                    drop(session_guard);
                    drop(player_guard);
                    self.create_player(session_clone).await?;
                } else {
                    return Err(Error::Authentication(
                        "No session available. Please authenticate first.".to_string(),
                    ));
                }
            }
        }

        // Convert track ID to SpotifyUri (player.load() expects SpotifyUri)
        let track_uri = format!("spotify:track:{}", track_id);
        let spotify_uri = SpotifyUri::from_uri(&track_uri)
            .map_err(|e| Error::Provider(format!("Invalid track URI: {}", e)))?;

        // Get player and load track
        let mut player_guard = self.player.lock().await;
        if let Some(player) = player_guard.as_mut() {
            // player.load() takes (SpotifyUri, bool, u32)
            // bool = play immediately, u32 = position in ms
            player.load(spotify_uri, true, 0);
            log::debug!("Loaded track {} for playback", track_id);
            Ok(())
        } else {
            Err(Error::Provider("Player not available".to_string()))
        }
    }

    /// Pause playback
    pub async fn pause(&mut self) -> Result<()> {
        let player_guard = self.player.lock().await;
        if let Some(player) = player_guard.as_ref() {
            player.pause();
            log::debug!("Spotify playback paused");
            Ok(())
        } else {
            Err(Error::Provider("Player not available".to_string()))
        }
    }

    /// Resume playback
    pub async fn resume(&mut self) -> Result<()> {
        let player_guard = self.player.lock().await;
        if let Some(player) = player_guard.as_ref() {
            player.play();
            log::debug!("Spotify playback resumed");
            Ok(())
        } else {
            Err(Error::Provider("Player not available".to_string()))
        }
    }

    /// Get current playback position in milliseconds
    /// Note: librespot Player doesn't expose get_position directly, so we track it manually
    /// This is a placeholder - position tracking should be done in the GUI layer
    pub async fn get_position(&self) -> Result<u32> {
        // librespot Player doesn't have a direct get_position() method
        // Position tracking needs to be done manually based on playback start time
        // For now, return 0 - the GUI will track position based on when playback started
        Ok(0)
    }

    /// Get playback state (playing/paused)
    /// Note: librespot Player doesn't expose get_state directly
    /// This is a placeholder - state should be tracked in the GUI layer
    pub async fn get_state(&self) -> Result<bool> {
        // librespot Player doesn't have a direct get_state() method
        // State should be tracked in the GUI based on pause/resume calls
        // For now, return true - the GUI tracks is_playing state
        Ok(true)
    }

    /// Set playback volume (0.0 to 1.0)
    pub async fn set_volume(&self, volume: f32) -> Result<()> {
        // Convert from 0.0-1.0 range to u16 (0-65535)
        let volume_u16 = (volume.clamp(0.0, 1.0) * 65535.0) as u16;

        // Update volume in the mixer (using std::sync::Mutex, so no await needed)
        // The mixer shares the same Arc, so updating this will affect the mixer
        let mut volume_guard = self.mixer_volume.lock().unwrap();
        *volume_guard = volume_u16;
        drop(volume_guard);

        // The VolumeMixer will read this volume value through the shared Arc
        // librespot Player will call the mixer's volume() and attenuation_factor() methods
        // which will return the updated volume, applying it to the audio stream

        log::debug!("Spotify volume set to {}% ({})", volume * 100.0, volume_u16);
        Ok(())
    }

    /// Seek to a position in milliseconds
    pub async fn seek(&self, position_ms: u32) -> Result<()> {
        let player_guard = self.player.lock().await;
        if let Some(player) = player_guard.as_ref() {
            player.seek(position_ms);
            log::debug!("Spotify seeked to {}ms", position_ms);
            Ok(())
        } else {
            Err(Error::Provider("Player not available".to_string()))
        }
    }
}

#[async_trait]
impl ProviderTrait for SpotifyProvider {
    fn name(&self) -> &str {
        "Spotify"
    }

    fn is_authenticated(&self) -> bool {
        // Check if we have a valid token (either in memory or cached)
        if self.access_token.try_lock().map_or(false, |t| t.is_some()) {
            return true;
        }

        // Check if we have a cached token
        // Note: We ignore errors here since this is just a check
        if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
            return !cached.is_expired();
        }

        // Check if we have a session (for librespot)
        self.session.try_lock().map_or(false, |s| s.is_some())
    }

    async fn authenticate(
        &mut self,
        username: Option<String>,
        password: Option<String>,
    ) -> Result<bool> {
        // Store username/password for potential librespot session use
        // IMPORTANT: Always store these when provided, even when loading from cache
        // This ensures playback will work later
        let had_username = username.is_some();
        let had_password = password.is_some();

        if had_username {
            self.username = username;
            log::debug!("Stored username for librespot session");
        }
        if had_password {
            self.password = password;
            log::debug!("Stored password for librespot session");
        }

        log::debug!(
            "Current state: username={}, password={}",
            self.username.is_some(),
            self.password.is_some()
        );

        // First, try to load cached token
        let had_cached_token = self.load_cached_token().await?;
        if had_cached_token {
            log::info!("Restored authentication from cached token");
            // Try to restore or create librespot session for playback
            // Only if username/password were provided in this call
            if had_username && had_password {
                log::info!("Username/password provided during login, attempting to create librespot session for playback...");
                // Try to create session, but don't fail if it doesn't work
                if let Err(e) = self.ensure_authenticated().await {
                    log::warn!("Failed to create librespot session: {}. Playback may not work until session is created.", e);
                } else {
                    log::info!("Successfully created librespot session for playback");
                }
            } else if self.username.is_some() && self.password.is_some() {
                // We have stored credentials from a previous login, try to use them
                log::info!("Stored username/password found, attempting to create librespot session for playback...");
                if let Err(e) = self.ensure_authenticated().await {
                    log::warn!("Failed to create librespot session with stored credentials: {}. Playback may not work.", e);
                } else {
                    log::info!("Successfully created librespot session for playback");
                }
            } else {
                log::warn!("No username/password available. Playback will not work until you log in again with username/password.");
            }
            return Ok(true);
        }

        // No cached token found
        // Only start OAuth flow if explicitly requested (username/password provided or explicit login)
        // Don't start OAuth on boot/restore if no credentials provided
        if !had_username && !had_password {
            // No credentials provided and no cached token - don't start OAuth automatically
            log::debug!("No cached token and no credentials provided - skipping OAuth (user must explicitly log in)");
            return Err(Error::Authentication(
                "Not authenticated. Please log in.".to_string(),
            ));
        }

        // Spotify has deprecated direct password authentication
        // Always use OAuth flow for authentication
        log::info!("Using OAuth flow for Spotify authentication (password auth is deprecated)");

        // If username/password were provided, log them but don't use them for direct auth
        if self.username.is_some() || self.password.is_some() {
            log::warn!("Username/password provided but Spotify no longer supports direct password authentication. Using OAuth flow instead.");
        }

        // Use OAuth authentication
        self.authenticate_oauth().await?;

        // If we have username/password, create librespot session for playback
        if self.username.is_some() && self.password.is_some() {
            log::info!("Attempting to create librespot session for playback...");
            // Try to create session, but don't fail if it doesn't work
            if let Err(e) = self.ensure_authenticated().await {
                log::warn!("Failed to create librespot session: {}. Playback may not work until session is created.", e);
            } else {
                log::info!("Successfully created librespot session for playback");
            }
        }

        // Note: OAuth gives us an access token for Web API calls
        // For audio streaming via librespot, we also create a session if username/password are available
        Ok(true)
    }

    async fn search(&self, query: &str, limit: usize) -> Result<SearchResults> {
        if let Some(remaining) = self.search_retry_at.lock().unwrap()
            .and_then(|deadline| deadline.checked_duration_since(Instant::now()))
        {
            return Err(Error::RateLimited(remaining.as_secs() + 1));
        }
        log::info!("Searching for '{}' on Spotify Web API", query);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/search?q={}&type=track&limit={}",
            urlencoding::encode(query),
            limit.clamp(1, 10)
        );

        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to search: {}", e)))?;

        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let seconds = response.headers().get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(30).max(1);
            *self.search_retry_at.lock().unwrap() = Instant::now().checked_add(Duration::from_secs(seconds));
            return Err(Error::RateLimited(seconds));
        }
        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Search failed: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifySearchResponse {
            tracks: Option<SpotifyTracksContainer>,
            albums: Option<SpotifyAlbumsContainer>,
            artists: Option<SpotifyArtistsContainer>,
            playlists: Option<SpotifyPlaylistsContainer>,
        }

        #[derive(Deserialize)]
        struct SpotifyTracksContainer {
            items: Vec<SpotifyTrack>,
        }
        #[derive(Deserialize)]
        struct SpotifyAlbumsContainer {
            items: Vec<SpotifyAlbum>,
        }
        #[derive(Deserialize)]
        struct SpotifyArtistsContainer {
            items: Vec<SpotifyArtist>,
        }
        #[derive(Deserialize)]
        struct SpotifyPlaylistsContainer {
            items: Vec<SpotifyPlaylist>,
        }

        #[derive(Deserialize)]
        struct SpotifyTrack {
            id: String,
            name: String,
            duration_ms: u64,
            artists: Vec<SpotifyArtistSummary>,
            album: SpotifyAlbumSummary,
            external_ids: Option<SpotifyExternalIds>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtistSummary {
            id: String,
            name: String,
        }
        #[derive(Deserialize)]
        struct SpotifyAlbumSummary {
            id: String,
            name: String,
            images: Vec<SpotifyImage>,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbum {
            id: String,
            name: String,
            artists: Vec<SpotifyArtistSummary>,
            images: Vec<SpotifyImage>,
            release_date: Option<String>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: String,
            name: String,
            images: Vec<SpotifyImage>,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylist {
            id: String,
            name: String,
            description: Option<String>,
            images: Vec<SpotifyImage>,
            tracks: SpotifyPlaylistTracksSummary,
            owner: SpotifyUser,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistTracksSummary {
            total: u32,
        }
        #[derive(Deserialize)]
        struct SpotifyUser {
            display_name: Option<String>,
            id: String,
        }

        let search_data: SpotifySearchResponse = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse search response: {}", e)))?;

        let mut tracks = Vec::new();
        if let Some(container) = search_data.tracks {
            for t in container.items {
                tracks.push(spelare_core::Track {
                    id: t.id,
                    title: t.name,
                    artists: t
                        .artists
                        .into_iter()
                        .map(|a| ArtistSummary {
                            name: a.name,
                            id: Some(a.id),
                        })
                        .collect(),
                    album: t.album.name,
                    album_id: Some(t.album.id),
                    duration: Duration::from_millis(t.duration_ms),
                    provider: "Spotify".to_string(),
                    mbid: None,
                    isrc: t.external_ids.and_then(|e| e.isrc),
                    available_providers: vec!["Spotify".to_string()],
                    local_track_id: None,
                    cover_art_url: pick_best_spotify_image(&t.album.images, 640),
                    is_liked: false,
                });
            }
        }

        let mut albums = Vec::new();
        if let Some(container) = search_data.albums {
            for a in container.items {
                albums.push(spelare_core::Album {
                    id: a.id,
                    title: a.name,
                    artists: a
                        .artists
                        .into_iter()
                        .map(|art| ArtistSummary {
                            name: art.name,
                            id: Some(art.id),
                        })
                        .collect(),
                    cover_art_url: pick_best_spotify_image(&a.images, 640),
                    thumbnail_url: pick_best_spotify_image(&a.images, 160),
                    tracks: Vec::new(),
                    provider: "Spotify".to_string(),
                    mbid: None,
                    available_providers: vec!["Spotify".to_string()],
                    year: a
                        .release_date
                        .map(|d| d.split('-').next().unwrap_or(&d).to_string()),
                    description: None,
                    album_type: None,
                });
            }
        }

        let mut artists = Vec::new();
        if let Some(container) = search_data.artists {
            for a in container.items {
                artists.push(spelare_core::Artist {
                    id: a.id,
                    name: a.name,
                    image_url: pick_best_spotify_image(&a.images, 640),
                    thumbnail_url: pick_best_spotify_image(&a.images, 160),
                    provider: "Spotify".to_string(),
                    mbid: None,
                    available_providers: vec!["Spotify".to_string()],
                    biography: None,
                    is_followed: false,
                    lastfm: None,
                });
            }
        }

        let mut playlists = Vec::new();
        if let Some(container) = search_data.playlists {
            for p in container.items {
                playlists.push(spelare_core::Playlist {
                    id: p.id,
                    name: p.name,
                    description: p.description,
                    cover_art_url: pick_best_spotify_image(&p.images, 640),
                    thumbnail_url: pick_best_spotify_image(&p.images, 160),
                    tracks: Vec::new(),
                    provider: "Spotify".to_string(),
                    total_tracks: Some(p.tracks.total),
                    creator: Some(p.owner.display_name.unwrap_or(p.owner.id)),
                    listenbrainz_mbid: None,
                    sync_enabled: false,
                    is_private: false,
                    last_synced_at: None,
                    sync_status: spelare_core::types::SyncStatus::NotLinked,
                    last_sync_error: None,
                });
            }
        }

        Ok(SearchResults {
            tracks,
            albums,
            artists,
            playlists,
        })
    }

    async fn get_track(&self, track_id: &str) -> Result<spelare_core::Track> {
        log::info!("Fetching track {} from Spotify Web API", track_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/tracks/{}", track_id);
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch track: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::NotFound(format!(
                "Track not found: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifyTrackResponse {
            name: String,
            duration_ms: u64,
            artists: Vec<SpotifyArtist>,
            album: SpotifyAlbum,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: String,
            name: String,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbum {
            id: String,
            name: String,
            images: Vec<SpotifyImage>,
        }

        let track_data: SpotifyTrackResponse = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse track response: {}", e)))?;

        let cover_art_url = pick_best_spotify_image(&track_data.album.images, 640);

        Ok(spelare_core::Track {
            id: track_id.to_string(),
            title: track_data.name,
            artists: track_data
                .artists
                .into_iter()
                .map(|a| ArtistSummary {
                    name: a.name,
                    id: Some(a.id),
                })
                .collect(),
            album: track_data.album.name,
            album_id: Some(track_data.album.id),
            duration: Duration::from_millis(track_data.duration_ms),
            provider: "Spotify".to_string(),
            mbid: None,
            isrc: None,
            available_providers: vec!["Spotify".to_string()],
            local_track_id: None,
            cover_art_url,
            is_liked: false,
        })
    }

    async fn get_track_credits(&self, _track_id: &str) -> Result<TrackCredits> {
        // Spotify doesn't have a simple credits endpoint like Tidal
        Ok(TrackCredits { credits: vec![] })
    }

    async fn get_album(&self, album_id: &str) -> Result<spelare_core::Album> {
        log::info!("Fetching album {} from Spotify Web API", album_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/albums/{}", album_id);
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch album: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::NotFound(format!(
                "Album not found: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifyAlbumResponse {
            name: String,
            artists: Vec<SpotifyArtist>,
            images: Vec<SpotifyImage>,
            release_date: Option<String>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: String,
            name: String,
        }

        let album_data: SpotifyAlbumResponse = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse album response: {}", e)))?;

        let cover_art_url = pick_best_spotify_image(&album_data.images, 640);
        let thumbnail_url = pick_best_spotify_image(&album_data.images, 160);

        Ok(spelare_core::Album {
            id: album_id.to_string(),
            title: album_data.name,
            artists: album_data
                .artists
                .into_iter()
                .map(|a| ArtistSummary {
                    name: a.name,
                    id: Some(a.id),
                })
                .collect(),
            cover_art_url,
            thumbnail_url,
            tracks: Vec::new(), // Tracks are usually fetched separately or via a different endpoint
            provider: "Spotify".to_string(),
            mbid: None,
            available_providers: vec!["Spotify".to_string()],
            year: album_data
                .release_date
                .map(|d| d.split('-').next().unwrap_or(&d).to_string()),
            description: None,
            album_type: None,
        })
    }

    async fn get_artist(&self, artist_id: &str) -> Result<spelare_core::Artist> {
        log::info!("Fetching artist {} from Spotify Web API", artist_id);

        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/artists/{}", artist_id);
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch artist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::NotFound(format!(
                "Artist not found: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifyArtistResponse {
            name: String,
            images: Vec<SpotifyImage>,
        }

        let artist_data: SpotifyArtistResponse = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse artist response: {}", e)))?;

        let image_url = pick_best_spotify_image(&artist_data.images, 640);
        let thumbnail_url = pick_best_spotify_image(&artist_data.images, 160);

        Ok(spelare_core::Artist {
            id: artist_id.to_string(),
            name: artist_data.name,
            image_url,
            thumbnail_url,
            provider: "Spotify".to_string(),
            mbid: None,
            available_providers: vec!["Spotify".to_string()],
            biography: None,
            is_followed: false,
            lastfm: None,
        })
    }

    async fn get_artist_top_tracks(&self, artist_id: &str) -> Result<Vec<spelare_core::Track>> {
        log::info!(
            "Fetching top tracks for artist {} from Spotify Web API",
            artist_id
        );

        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        // Market is required for top-tracks, we'll use US as default
        let url = format!(
            "https://api.spotify.com/v1/artists/{}/top-tracks?market=US",
            artist_id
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
        struct SpotifyTopTracksResponse {
            tracks: Vec<SpotifyTrack>,
        }

        #[derive(Deserialize)]
        struct SpotifyTrack {
            id: String,
            name: String,
            artists: Vec<SpotifyArtistSummary>,
            album: SpotifyAlbumSummary,
            duration_ms: u64,
            external_ids: Option<SpotifyExternalIds>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtistSummary {
            id: String,
            name: String,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbumSummary {
            id: String,
            name: String,
            images: Vec<SpotifyImage>,
        }

        let data: SpotifyTopTracksResponse = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse top tracks response: {}", e)))?;

        Ok(data
            .tracks
            .into_iter()
            .map(|t| {
                let cover_art_url = pick_best_spotify_image(&t.album.images, 640);

                spelare_core::Track {
                    id: t.id.clone(),
                    title: t.name,
                    artists: t
                        .artists
                        .into_iter()
                        .map(|a| ArtistSummary {
                            name: a.name,
                            id: Some(a.id),
                        })
                        .collect(),
                    album: t.album.name,
                    album_id: Some(t.album.id),
                    duration: Duration::from_millis(t.duration_ms),
                    provider: "Spotify".to_string(),
                    mbid: None,
                    isrc: t.external_ids.and_then(|e| e.isrc),
                    available_providers: vec!["Spotify".to_string()],
                    local_track_id: None,
                    cover_art_url,
                    is_liked: false,
                }
            })
            .collect())
    }

    async fn get_artist_albums(&self, artist_id: &str) -> Result<Vec<spelare_core::Album>> {
        log::info!(
            "Fetching albums for artist {} from Spotify Web API",
            artist_id
        );

        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/artists/{}/albums?include_groups=album,single,appears_on,compilation&limit=50", artist_id);
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch artist albums: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Network(format!(
                "Failed to fetch artist albums: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifyAlbumsResponse {
            items: Vec<SpotifyAlbumSummary>,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbumSummary {
            id: String,
            name: String,
            artists: Vec<SpotifyArtistSummary>,
            images: Vec<SpotifyImage>,
            release_date: Option<String>,
            album_group: Option<String>,
            total_tracks: Option<u32>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtistSummary {
            id: String,
            name: String,
        }

        fn parse_spotify_album_type(
            album_group: Option<&str>,
            track_count: Option<u32>,
        ) -> Option<AlbumType> {
            match album_group {
                Some("single") => {
                    // Use track count to distinguish singles from EPs
                    match track_count {
                        Some(1..=3) => Some(AlbumType::Single),
                        Some(4..=6) => Some(AlbumType::EP),
                        _ => Some(AlbumType::Single),
                    }
                }
                Some("compilation") => Some(AlbumType::Compilation),
                Some("appears_on") => Some(AlbumType::AppearsOn),
                Some("album") | None => Some(AlbumType::Album),
                _ => None,
            }
        }

        let data: SpotifyAlbumsResponse = response.json().await.map_err(|e| {
            Error::Network(format!("Failed to parse artist albums response: {}", e))
        })?;

        Ok(data
            .items
            .into_iter()
            .map(|a| {
                let cover_art_url = pick_best_spotify_image(&a.images, 640);
                let thumbnail_url = pick_best_spotify_image(&a.images, 160);
                let album_type = parse_spotify_album_type(a.album_group.as_deref(), a.total_tracks);

                spelare_core::Album {
                    id: a.id,
                    title: a.name,
                    artists: a
                        .artists
                        .into_iter()
                        .map(|art| ArtistSummary {
                            name: art.name,
                            id: Some(art.id),
                        })
                        .collect(),
                    cover_art_url,
                    thumbnail_url,
                    tracks: Vec::new(),
                    provider: "Spotify".to_string(),
                    mbid: None,
                    available_providers: vec!["Spotify".to_string()],
                    year: a
                        .release_date
                        .as_ref()
                        .map(|d| d.split('-').next().unwrap_or(d).to_string()),
                    description: None,
                    album_type,
                }
            })
            .collect())
    }

    async fn get_similar_artists(&self, artist_id: &str) -> Result<Vec<spelare_core::Artist>> {
        log::info!(
            "Fetching similar artists for {} from Spotify Web API",
            artist_id
        );

        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/artists/{}/related-artists",
            artist_id
        );
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch related artists: {}", e)))?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            log::error!("Spotify related artists error: {} - {}", status, body);
            return Err(Error::NotFound(format!(
                "Related artists not found: HTTP {}",
                status
            )));
        }

        #[derive(Deserialize)]
        struct RelatedArtistsResponse {
            artists: Vec<SpotifyArtist>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: String,
            name: String,
            images: Vec<SpotifyImage>,
        }

        let data: RelatedArtistsResponse = response.json().await.map_err(|e| {
            Error::Network(format!("Failed to parse related artists response: {}", e))
        })?;

        log::info!("Found {} similar artists from Spotify", data.artists.len());

        Ok(data
            .artists
            .into_iter()
            .map(|a| {
                let image_url = pick_best_spotify_image(&a.images, 640);
                let thumbnail_url = pick_best_spotify_image(&a.images, 160);
                spelare_core::Artist {
                    id: a.id,
                    name: a.name,
                    image_url,
                    thumbnail_url,
                    provider: "Spotify".to_string(),
                    mbid: None,
                    available_providers: vec!["Spotify".to_string()],
                    biography: None,
                    is_followed: false,
                    lastfm: None,
                }
            })
            .collect())
    }

    async fn get_playlist(&self, playlist_id: &str) -> Result<spelare_core::Playlist> {
        log::info!("Fetching playlist {} from Spotify Web API", playlist_id);

        // Get access token (same logic as get_user_playlists)
        let access_token = {
            if let Ok(token_guard) = self.access_token.try_lock() {
                if let Some(token) = token_guard.as_ref() {
                    log::debug!("Using access token from memory");
                    Some(token.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        let access_token = if let Some(token) = access_token {
            token
        } else {
            log::debug!("Access token not in memory, loading from cache");
            if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
                if !cached.is_expired() {
                    cached.access_token
                } else {
                    log::warn!("Cached access token is expired");
                    return Err(Error::Authentication(
                        "Access token expired. Please re-authenticate.".to_string(),
                    ));
                }
            } else {
                log::error!("No cached token found");
                return Err(Error::Authentication(
                    "Not authenticated. Please authenticate first.".to_string(),
                ));
            }
        };

        let client = reqwest::Client::new();

        // First, get playlist metadata
        let playlist_url = format!("https://api.spotify.com/v1/playlists/{}", playlist_id);
        let response = client
            .get(&playlist_url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch playlist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::NotFound(format!(
                "Failed to fetch playlist: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistResponse {
            id: String,
            name: String,
            description: Option<String>,
            images: Vec<SpotifyImage>,
            tracks: SpotifyPlaylistTracksSummary,
            owner: SpotifyUser,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistTracksSummary {
            total: u32,
        }

        #[derive(Deserialize)]
        struct SpotifyUser {
            display_name: Option<String>,
        }

        let text = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read playlist response: {}", e)))?;

        let playlist_data: SpotifyPlaylistResponse = serde_json::from_str(&text)
            .map_err(|e| Error::Network(format!("Failed to parse playlist response: {}", e)))?;

        // Now fetch playlist tracks
        #[derive(Deserialize)]
        struct SpotifyTrackItem {
            track: Option<SpotifyTrack>,
        }

        #[derive(Deserialize)]
        struct SpotifyTrack {
            id: Option<String>,
            name: String,
            artists: Vec<SpotifyArtist>,
            album: SpotifyAlbum,
            duration_ms: u64,
            external_ids: Option<SpotifyExternalIds>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: Option<String>,
            name: String,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbum {
            id: Option<String>,
            name: Option<String>,
            images: Vec<SpotifyImage>,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistTracksResponse {
            items: Vec<SpotifyTrackItem>,
        }

        let mut all_tracks = Vec::new();
        let url = format!(
            "https://api.spotify.com/v1/playlists/{}/tracks?limit=100",
            playlist_id
        );

        // Fetch initial playlist tracks (first page only)
        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch playlist tracks: {}", e)))?;

        if response.status().is_success() {
            let text = response
                .text()
                .await
                .map_err(|e| Error::Network(format!("Failed to read tracks response: {}", e)))?;

            let tracks_response: SpotifyPlaylistTracksResponse = serde_json::from_str(&text)
                .map_err(|e| Error::Network(format!("Failed to parse tracks response: {}", e)))?;

            for item in tracks_response.items {
                if let Some(track) = item.track {
                    if let Some(track_id) = track.id {
                        let cover_art_url = pick_best_spotify_image(&track.album.images, 640);
                        let isrc = track.external_ids.and_then(|e| e.isrc);
                        all_tracks.push(spelare_core::Track {
                            id: track_id,
                            title: track.name,
                            artists: track
                                .artists
                                .into_iter()
                                .map(|a| ArtistSummary {
                                    name: a.name,
                                    id: a.id,
                                })
                                .collect(),
                            album: track
                                .album
                                .name
                                .unwrap_or_else(|| "Unknown Album".to_string()),
                            album_id: track.album.id,
                            duration: Duration::from_millis(track.duration_ms),
                            provider: "Spotify".to_string(),
                            mbid: None,
                            isrc,
                            available_providers: vec!["Spotify".to_string()],
                            local_track_id: None,
                            cover_art_url,
                            is_liked: false,
                        });
                    }
                }
            }
        }

        let cover_art_url = pick_best_spotify_image(&playlist_data.images, 640);
        let thumbnail_url = pick_best_spotify_image(&playlist_data.images, 64);
        let creator = playlist_data.owner.display_name.clone();

        Ok(spelare_core::Playlist {
            id: playlist_data.id,
            name: playlist_data.name,
            description: playlist_data
                .description
                .map(|d| d.replace("<br/>", "\n\n")),
            cover_art_url,
            thumbnail_url,
            tracks: all_tracks,
            provider: "Spotify".to_string(),
            total_tracks: Some(playlist_data.tracks.total),
            creator,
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
        // Get access token
        let access_token = {
            if let Ok(token_guard) = self.access_token.try_lock() {
                if let Some(token) = token_guard.as_ref() {
                    Some(token.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        let access_token = if let Some(token) = access_token {
            token
        } else {
            if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
                if !cached.is_expired() {
                    cached.access_token
                } else {
                    return Err(Error::Authentication("Access token expired".to_string()));
                }
            } else {
                return Err(Error::Authentication("Not authenticated".to_string()));
            }
        };

        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/playlists/{}/tracks?offset={}&limit={}",
            playlist_id, offset, limit
        );

        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to fetch playlist tracks: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Network(format!(
                "Failed to fetch playlist tracks: HTTP {}",
                response.status()
            )));
        }

        #[derive(Deserialize)]
        struct SpotifyTrackItem {
            track: Option<SpotifyTrack>,
        }

        #[derive(Deserialize)]
        struct SpotifyTrack {
            id: Option<String>,
            name: String,
            artists: Vec<SpotifyArtist>,
            album: SpotifyAlbum,
            duration_ms: u64,
            external_ids: Option<SpotifyExternalIds>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: Option<String>,
            name: String,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbum {
            id: Option<String>,
            name: Option<String>,
            images: Vec<SpotifyImage>,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistTracksResponse {
            items: Vec<SpotifyTrackItem>,
        }

        let text = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read tracks response: {}", e)))?;

        let tracks_response: SpotifyPlaylistTracksResponse = serde_json::from_str(&text)
            .map_err(|e| Error::Network(format!("Failed to parse tracks response: {}", e)))?;

        let mut tracks = Vec::new();
        for item in tracks_response.items {
            if let Some(track) = item.track {
                if let Some(track_id) = track.id {
                    let cover_art_url = pick_best_spotify_image(&track.album.images, 640);
                    let isrc = track.external_ids.and_then(|e| e.isrc);
                    tracks.push(spelare_core::Track {
                        id: track_id,
                        title: track.name,
                        artists: track
                            .artists
                            .into_iter()
                            .map(|a| ArtistSummary {
                                name: a.name,
                                id: a.id,
                            })
                            .collect(),
                        album: track
                            .album
                            .name
                            .unwrap_or_else(|| "Unknown Album".to_string()),
                        album_id: track.album.id,
                        duration: Duration::from_millis(track.duration_ms),
                        provider: "Spotify".to_string(),
                        mbid: None,
                        isrc,
                        available_providers: vec!["Spotify".to_string()],
                        local_track_id: None,
                        cover_art_url,
                        is_liked: false,
                    });
                }
            }
        }

        Ok(tracks)
    }

    async fn get_user_playlists(&self) -> Result<Vec<spelare_core::Playlist>> {
        log::info!("Fetching user playlists from Spotify Web API");

        // Get access token
        let access_token = {
            // First try to get from memory
            if let Ok(token_guard) = self.access_token.try_lock() {
                if let Some(token) = token_guard.as_ref() {
                    log::debug!("Using access token from memory");
                    Some(token.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        let access_token = if let Some(token) = access_token {
            token
        } else {
            // Try to load from cache
            log::debug!("Access token not in memory, loading from cache");
            if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
                if !cached.is_expired() {
                    cached.access_token
                } else {
                    log::warn!("Cached access token is expired");
                    return Err(Error::Authentication(
                        "Access token expired. Please re-authenticate.".to_string(),
                    ));
                }
            } else {
                log::error!("No cached token found");
                return Err(Error::Authentication(
                    "Not authenticated. Please authenticate first.".to_string(),
                ));
            }
        };

        // Fetch playlists from Spotify Web API
        #[derive(Deserialize)]
        struct SpotifyPlaylistItem {
            id: String,
            name: String,
            description: Option<String>,
            images: Vec<SpotifyImage>,
            tracks: SpotifyPlaylistTracksSummary,
            owner: SpotifyUser,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistTracksSummary {
            total: u32,
        }

        #[derive(Deserialize)]
        struct SpotifyUser {
            display_name: Option<String>,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistsResponse {
            items: Vec<SpotifyPlaylistItem>,
            next: Option<String>,
        }

        let client = reqwest::Client::new();
        let mut all_playlists = Vec::new();
        let mut url = Some("https://api.spotify.com/v1/me/playlists?limit=50".to_string());

        // Handle pagination
        while let Some(current_url) = url {
            let response = client
                .get(&current_url)
                .header("Authorization", format!("Bearer {}", access_token))
                .send()
                .await
                .map_err(|e| Error::Network(format!("Failed to fetch playlists: {}", e)))?;

            if !response.status().is_success() {
                return Err(Error::Authentication(format!(
                    "Failed to fetch playlists: HTTP {}",
                    response.status()
                )));
            }

            let text = response
                .text()
                .await
                .map_err(|e| Error::Network(format!("Failed to read playlists response: {}", e)))?;

            let playlists_response: SpotifyPlaylistsResponse = serde_json::from_str(&text)
                .map_err(|e| {
                    Error::Network(format!("Failed to parse playlists response: {}", e))
                })?;

            // Convert Spotify playlists to our Playlist format
            for item in playlists_response.items {
                let cover_art_url = pick_best_spotify_image(&item.images, 640);
                let thumbnail_url = pick_best_spotify_image(&item.images, 64);
                let creator = item.owner.display_name.clone();
                all_playlists.push(spelare_core::Playlist {
                    id: item.id,
                    name: item.name,
                    description: item.description,
                    cover_art_url,
                    thumbnail_url,
                    tracks: Vec::new(),
                    provider: "Spotify".to_string(),
                    total_tracks: Some(item.tracks.total),
                    creator,
                    listenbrainz_mbid: None,
                    sync_enabled: false,
                    is_private: false,
                    last_synced_at: None,
                    sync_status: spelare_core::types::SyncStatus::NotLinked,
                    last_sync_error: None,
                });
            }

            // Check if there are more pages
            url = playlists_response.next;
        }

        log::info!(
            "Successfully fetched {} playlists from Spotify",
            all_playlists.len()
        );
        Ok(all_playlists)
    }

    async fn get_user_liked_tracks(&self) -> Result<Vec<spelare_core::Track>> {
        log::info!("Fetching user's liked tracks from Spotify Web API");

        // Get access token (same logic as get_user_playlists)
        let access_token = {
            if let Ok(token_guard) = self.access_token.try_lock() {
                if let Some(token) = token_guard.as_ref() {
                    log::debug!("Using access token from memory");
                    Some(token.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        let access_token = if let Some(token) = access_token {
            token
        } else {
            log::debug!("Access token not in memory, loading from cache");
            if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
                if !cached.is_expired() {
                    cached.access_token
                } else {
                    log::warn!("Cached access token is expired");
                    return Err(Error::Authentication(
                        "Access token expired. Please re-authenticate.".to_string(),
                    ));
                }
            } else {
                log::error!("No cached token found");
                return Err(Error::Authentication(
                    "Not authenticated. Please authenticate first.".to_string(),
                ));
            }
        };

        let client = reqwest::Client::new();
        let mut all_tracks = Vec::new();
        let mut offset = 0;
        let limit = 50; // Maximum items per request

        #[derive(Deserialize)]
        struct SpotifySavedTrackItem {
            track: SpotifyTrack,
        }

        #[derive(Deserialize)]
        struct SpotifyTrack {
            id: Option<String>,
            name: String,
            artists: Vec<SpotifyArtist>,
            album: SpotifyAlbum,
            duration_ms: u64,
            external_ids: Option<SpotifyExternalIds>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: Option<String>,
            name: String,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbum {
            id: Option<String>,
            name: Option<String>,
            images: Vec<SpotifyImage>,
        }

        #[derive(Deserialize)]
        struct SpotifySavedTracksResponse {
            items: Vec<SpotifySavedTrackItem>,
            total: u32,
        }

        loop {
            let url = format!(
                "https://api.spotify.com/v1/me/tracks?limit={}&offset={}",
                limit, offset
            );
            let response = client
                .get(&url)
                .header("Authorization", format!("Bearer {}", access_token))
                .send()
                .await
                .map_err(|e| Error::Network(format!("Failed to fetch saved tracks: {}", e)))?;

            if !response.status().is_success() {
                let status = response.status();
                let error_text = response.text().await.unwrap_or_default();
                return Err(Error::Provider(format!(
                    "Failed to fetch saved tracks: HTTP {} - {}",
                    status, error_text
                )));
            }

            let text = response.text().await.map_err(|e| {
                Error::Network(format!("Failed to read saved tracks response: {}", e))
            })?;

            let data: SpotifySavedTracksResponse = serde_json::from_str(&text).map_err(|e| {
                Error::Network(format!("Failed to parse saved tracks response: {}", e))
            })?;

            let items_len = data.items.len();
            if items_len == 0 {
                break;
            }

            // Convert Spotify tracks to spelare_core::Track
            for item in data.items {
                let track = item.track;
                // Skip tracks without an ID (e.g., local files, unavailable tracks)
                if let Some(track_id) = track.id {
                    let cover_art_url = pick_best_spotify_image(&track.album.images, 640);
                    let isrc = track.external_ids.and_then(|e| e.isrc);

                    all_tracks.push(spelare_core::Track {
                        id: track_id,
                        title: track.name,
                        artists: track
                            .artists
                            .into_iter()
                            .map(|a| ArtistSummary {
                                name: a.name,
                                id: a.id,
                            })
                            .collect(),
                        album: track
                            .album
                            .name
                            .unwrap_or_else(|| "Unknown Album".to_string()),
                        album_id: track.album.id,
                        duration: Duration::from_millis(track.duration_ms),
                        provider: "Spotify".to_string(),
                        mbid: None,
                        isrc,
                        available_providers: vec!["Spotify".to_string()],
                        local_track_id: None,
                        cover_art_url,
                        is_liked: true,
                    });
                } else {
                    log::debug!("Skipping track without ID (likely local or unavailable track)");
                }
            }

            // Check if we've fetched all tracks
            if all_tracks.len() >= data.total as usize {
                break;
            }

            // Update offset for next page
            offset += limit;
        }

        log::info!("Fetched {} liked tracks from Spotify", all_tracks.len());
        Ok(all_tracks)
    }

    async fn get_user_liked_albums(&self) -> Result<Vec<spelare_core::Album>> {
        log::info!("Fetching user's liked albums from Spotify Web API");

        // Get access token (same logic as get_user_playlists)
        let access_token = {
            if let Ok(token_guard) = self.access_token.try_lock() {
                if let Some(token) = token_guard.as_ref() {
                    log::debug!("Using access token from memory");
                    Some(token.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        let access_token = if let Some(token) = access_token {
            token
        } else {
            log::debug!("Access token not in memory, loading from cache");
            if let Ok(Some(cached)) = self.token_cache.load("Spotify") {
                if !cached.is_expired() {
                    cached.access_token
                } else {
                    log::warn!("Cached access token is expired");
                    return Err(Error::Authentication(
                        "Access token expired. Please re-authenticate.".to_string(),
                    ));
                }
            } else {
                log::error!("No cached token found");
                return Err(Error::Authentication(
                    "Not authenticated. Please authenticate first.".to_string(),
                ));
            }
        };

        let client = reqwest::Client::new();
        let mut all_albums = Vec::new();
        let mut offset = 0;
        let limit = 50; // Maximum items per request

        #[derive(Deserialize)]
        struct SpotifySavedAlbumItem {
            album: SpotifyAlbum,
        }

        #[derive(Deserialize)]
        struct SpotifyAlbum {
            id: String,
            name: String,
            artists: Vec<SpotifyArtist>,
            images: Vec<SpotifyImage>,
            release_date: Option<String>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: String,
            name: String,
        }

        #[derive(Deserialize)]
        struct SpotifySavedAlbumsResponse {
            items: Vec<SpotifySavedAlbumItem>,
            total: u32,
        }

        loop {
            let url = format!(
                "https://api.spotify.com/v1/me/albums?limit={}&offset={}",
                limit, offset
            );
            let response = client
                .get(&url)
                .header("Authorization", format!("Bearer {}", access_token))
                .send()
                .await
                .map_err(|e| Error::Network(format!("Failed to fetch saved albums: {}", e)))?;

            if !response.status().is_success() {
                let status = response.status();
                let error_text = response.text().await.unwrap_or_default();
                return Err(Error::Provider(format!(
                    "Failed to fetch saved albums: HTTP {} - {}",
                    status, error_text
                )));
            }

            let text = response.text().await.map_err(|e| {
                Error::Network(format!("Failed to read saved albums response: {}", e))
            })?;

            let data: SpotifySavedAlbumsResponse = serde_json::from_str(&text).map_err(|e| {
                Error::Network(format!("Failed to parse saved albums response: {}", e))
            })?;

            let items_len = data.items.len();
            if items_len == 0 {
                break;
            }

            // Convert Spotify albums to spelare_core::Album
            for item in data.items {
                let album = item.album;
                let cover_art_url = pick_best_spotify_image(&album.images, 640);
                let thumbnail_url = pick_best_spotify_image(&album.images, 64);

                all_albums.push(spelare_core::Album {
                    id: album.id,
                    title: album.name,
                    artists: album
                        .artists
                        .into_iter()
                        .map(|a| ArtistSummary {
                            name: a.name,
                            id: Some(a.id),
                        })
                        .collect(),
                    cover_art_url,
                    thumbnail_url,
                    tracks: Vec::new(), // Would need to fetch separately
                    provider: "Spotify".to_string(),
                    mbid: None,
                    available_providers: vec!["Spotify".to_string()],
                    year: album
                        .release_date
                        .map(|d| d.split('-').next().unwrap_or(&d).to_string()),
                    description: None,
                    album_type: None,
                });
            }

            // Check if we've fetched all albums
            if all_albums.len() >= data.total as usize {
                break;
            }

            // Update offset for next page
            offset += limit;
        }

        log::info!("Fetched {} liked albums from Spotify", all_albums.len());
        Ok(all_albums)
    }

    async fn get_user_liked_artists(&self) -> Result<Vec<spelare_core::Artist>> {
        log::info!("Fetching user's followed artists from Spotify Web API");

        // Get access token
        let access_token = {
            if let Ok(token_guard) = self.access_token.try_lock() {
                if let Some(token) = token_guard.as_ref() {
                    Some(token.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };

        let access_token = match access_token {
            Some(token) => token,
            None => {
                // Try to get fresh token
                match self.get_access_token().await {
                    Ok(token) => token,
                    Err(e) => {
                        log::error!("Failed to get access token for Spotify: {}", e);
                        return Err(e);
                    }
                }
            }
        };

        use reqwest::Client;
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct SpotifyFollowedArtistsResponse {
            artists: SpotifyArtists,
        }

        #[derive(Deserialize)]
        struct SpotifyArtists {
            items: Vec<SpotifyArtist>,
        }

        #[derive(Deserialize)]
        struct SpotifyArtist {
            id: String,
            name: String,
            images: Vec<SpotifyImage>,
        }

        #[derive(Deserialize)]
        struct SpotifyImage {
            url: String,
            width: Option<u32>,
        }

        let client = Client::new();
        let url = "https://api.spotify.com/v1/me/following?type=artist&limit=50";

        let response = client
            .get(url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Provider(format!("Failed to fetch followed artists: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Spotify API error: {}",
                response.status()
            )));
        }

        let body = response
            .text()
            .await
            .map_err(|e| Error::Provider(format!("Failed to read response: {}", e)))?;

        let result: SpotifyFollowedArtistsResponse = serde_json::from_str(&body)
            .map_err(|e| Error::Provider(format!("Failed to parse response: {}", e)))?;

        let mut artists = Vec::new();
        for item in result.artists.items {
            let image_url = if !item.images.is_empty() {
                Some(item.images[0].url.clone())
            } else {
                None
            };

            let thumbnail_url = if !item.images.is_empty() {
                item.images
                    .iter()
                    .min_by_key(|i| i.width.unwrap_or(0))
                    .map(|i| i.url.clone())
            } else {
                None
            };

            artists.push(spelare_core::Artist {
                id: item.id,
                name: item.name,
                image_url,
                thumbnail_url,
                provider: "Spotify".to_string(),
                mbid: None,
                available_providers: vec!["Spotify".to_string()],
                biography: None,
                is_followed: true,
                lastfm: None,
            });
        }

        log::info!("Fetched {} followed artists from Spotify", artists.len());
        Ok(artists)
    }

    fn set_quality(&self, quality: MusicQuality) {
        if let Ok(mut q) = self.quality.try_lock() {
            *q = quality;
        } else {
            // If we can't lock, we'll just spawn a task to do it
            let quality_clone = self.quality.clone();
            tokio::spawn(async move {
                let mut q = quality_clone.lock().await;
                *q = quality;
            });
        }
    }

    fn supports_playlist_management(&self) -> bool {
        true
    }

    async fn create_playlist(
        &self,
        name: &str,
        description: Option<&str>,
        is_private: bool,
    ) -> Result<Playlist> {
        let access_token = self.get_access_token().await?;
        let user_id = self.playlist_owner_id(&access_token).await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/users/{}/playlists", user_id);

        #[derive(serde::Serialize)]
        struct CreatePlaylistRequest<'a> {
            name: &'a str,
            description: &'a str,
            public: bool,
            collaborative: bool,
        }

        #[derive(Deserialize)]
        struct SpotifyPlaylistOwner {
            display_name: Option<String>,
        }

        #[derive(Deserialize)]
        struct SpotifyCreatedPlaylist {
            id: String,
            name: String,
            description: Option<String>,
            images: Vec<SpotifyImage>,
            owner: SpotifyPlaylistOwner,
        }

        let response = client
            .post(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .json(&CreatePlaylistRequest {
                name,
                description: description.unwrap_or(""),
                public: !is_private,
                collaborative: false,
            })
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to create playlist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to create playlist: HTTP {}",
                response.status()
            )));
        }

        let playlist: SpotifyCreatedPlaylist = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse created playlist: {}", e)))?;

        Ok(Playlist {
            id: playlist.id,
            name: playlist.name,
            description: playlist.description,
            cover_art_url: pick_best_spotify_image(&playlist.images, 640),
            thumbnail_url: pick_best_spotify_image(&playlist.images, 64),
            tracks: Vec::new(),
            provider: "Spotify".to_string(),
            total_tracks: Some(0),
            creator: playlist.owner.display_name,
            listenbrainz_mbid: None,
            sync_enabled: false,
            is_private,
            last_synced_at: None,
            sync_status: spelare_core::types::SyncStatus::NotLinked,
            last_sync_error: None,
        })
    }

    async fn update_playlist(
        &self,
        playlist_id: &str,
        name: &str,
        description: Option<&str>,
        is_private: bool,
    ) -> Result<()> {
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/playlists/{}", playlist_id);

        #[derive(serde::Serialize)]
        struct UpdatePlaylistRequest<'a> {
            name: &'a str,
            description: &'a str,
            public: bool,
        }

        let response = client
            .put(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .json(&UpdatePlaylistRequest {
                name,
                description: description.unwrap_or(""),
                public: !is_private,
            })
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to update playlist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to update playlist: HTTP {}",
                response.status()
            )));
        }

        Ok(())
    }

    async fn delete_playlist(&self, playlist_id: &str) -> Result<()> {
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/playlists/{}/followers",
            playlist_id
        );

        let response = client
            .delete(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to delete playlist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to delete playlist: HTTP {}",
                response.status()
            )));
        }

        Ok(())
    }

    async fn add_tracks_to_playlist(&self, playlist_id: &str, track_ids: &[&str]) -> Result<()> {
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/playlists/{}/tracks",
            playlist_id
        );

        #[derive(serde::Serialize)]
        struct AddTracksRequest {
            uris: Vec<String>,
        }

        for chunk in track_ids.chunks(100) {
            let response = client
                .post(&url)
                .header("Authorization", format!("Bearer {}", access_token))
                .json(&AddTracksRequest {
                    uris: chunk
                        .iter()
                        .map(|track_id| Self::track_uri(track_id))
                        .collect(),
                })
                .send()
                .await
                .map_err(|e| Error::Network(format!("Failed to add playlist tracks: {}", e)))?;

            if !response.status().is_success() {
                return Err(Error::Provider(format!(
                    "Failed to add playlist tracks: HTTP {}",
                    response.status()
                )));
            }
        }

        Ok(())
    }

    async fn remove_tracks_from_playlist(
        &self,
        playlist_id: &str,
        track_ids: &[&str],
    ) -> Result<()> {
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/playlists/{}/tracks",
            playlist_id
        );

        #[derive(serde::Serialize)]
        struct RemoveTrackRequest {
            uri: String,
        }

        #[derive(serde::Serialize)]
        struct RemoveTracksRequest {
            tracks: Vec<RemoveTrackRequest>,
        }

        for chunk in track_ids.chunks(100) {
            let response = client
                .delete(&url)
                .header("Authorization", format!("Bearer {}", access_token))
                .json(&RemoveTracksRequest {
                    tracks: chunk
                        .iter()
                        .map(|track_id| RemoveTrackRequest {
                            uri: Self::track_uri(track_id),
                        })
                        .collect(),
                })
                .send()
                .await
                .map_err(|e| Error::Network(format!("Failed to remove playlist tracks: {}", e)))?;

            if !response.status().is_success() {
                return Err(Error::Provider(format!(
                    "Failed to remove playlist tracks: HTTP {}",
                    response.status()
                )));
            }
        }

        Ok(())
    }

    async fn like_track(&self, track_id: &str) -> Result<()> {
        log::info!("Liking track {} on Spotify", track_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/me/tracks?ids={}", track_id);

        let response = client
            .put(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to like track: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to like track: HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn unlike_track(&self, track_id: &str) -> Result<()> {
        log::info!("Unliking track {} on Spotify", track_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/me/tracks?ids={}", track_id);

        let response = client
            .delete(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to unlike track: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to unlike track: HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn like_album(&self, album_id: &str) -> Result<()> {
        log::info!("Liking album {} on Spotify", album_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/me/albums?ids={}", album_id);

        let response = client
            .put(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to like album: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to like album: HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn unlike_album(&self, album_id: &str) -> Result<()> {
        log::info!("Unliking album {} on Spotify", album_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!("https://api.spotify.com/v1/me/albums?ids={}", album_id);

        let response = client
            .delete(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to unlike album: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to unlike album: HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn follow_artist(&self, artist_id: &str) -> Result<()> {
        log::info!("Following artist {} on Spotify", artist_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/me/following?type=artist&ids={}",
            artist_id
        );

        let response = client
            .put(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .header("Content-Type", "application/json")
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to follow artist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to follow artist: HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn unfollow_artist(&self, artist_id: &str) -> Result<()> {
        log::info!("Unfollowing artist {} on Spotify", artist_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/me/following?type=artist&ids={}",
            artist_id
        );

        let response = client
            .delete(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .header("Content-Type", "application/json")
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to unfollow artist: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to unfollow artist: HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }

    async fn is_following_artist(&self, artist_id: &str) -> Result<bool> {
        log::debug!("Checking if artist {} is followed on Spotify", artist_id);
        let access_token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let url = format!(
            "https://api.spotify.com/v1/me/following/contains?type=artist&ids={}",
            artist_id
        );

        let response = client
            .get(&url)
            .header("Authorization", format!("Bearer {}", access_token))
            .send()
            .await
            .map_err(|e| Error::Network(format!("Failed to check follow status: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "Failed to check follow status: HTTP {}",
                response.status()
            )));
        }

        let follows: Vec<bool> = response
            .json()
            .await
            .map_err(|e| Error::Network(format!("Failed to parse response: {}", e)))?;

        Ok(follows.first().copied().unwrap_or(false))
    }

    fn get_track_url(&self, track_id: &str) -> String {
        format!("https://open.spotify.com/track/{}", track_id)
    }

    async fn get_track_stream_url(&self, track_id: &str) -> Result<String> {
        // librespot handles streaming internally, so we return the track ID
        // The actual streaming will be handled by librespot's audio backend
        Ok(format!("spotify:track:{}", track_id))
    }

    async fn get_track_audio_data(&self, _track_id: &str) -> Result<Vec<u8>> {
        // librespot handles audio streaming, not raw data
        Err(Error::Provider(
            "Use get_track_stream_url instead".to_string(),
        ))
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    async fn logout(&mut self) -> Result<()> {
        // Clear the session
        let mut session_guard = self.session.lock().await;
        *session_guard = None;

        // Clear access token
        let mut token_guard = self.access_token.lock().await;
        *token_guard = None;

        // Clear credentials
        self.username = None;
        self.password = None;

        // Remove cached token
        self.token_cache
            .remove("Spotify")
            .map_err(|e| Error::Provider(format!("Failed to remove cached token: {}", e)))?;

        log::info!("Logged out from Spotify and cleared cache");
        Ok(())
    }

    async fn seek(&self, position_ms: u32) -> Result<()> {
        self.seek(position_ms).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spelare_core::Playlist;
    use tempfile::TempDir;

    #[test]
    fn test_playlist_structure() {
        use spelare_core::types::SyncStatus;
        // Verify that Playlist structure matches what we expect
        let playlist = Playlist {
            id: "test_id".to_string(),
            name: "Test Playlist".to_string(),
            description: Some("A test playlist".to_string()),
            cover_art_url: Some("https://example.com/cover.jpg".to_string()),
            thumbnail_url: Some("https://example.com/thumb.jpg".to_string()),
            tracks: Vec::new(),
            provider: "Spotify".to_string(),
            total_tracks: Some(0),
            creator: Some("Test User".to_string()),
            listenbrainz_mbid: None,
            sync_enabled: false,
            is_private: false,
            last_synced_at: None,
            sync_status: SyncStatus::NotLinked,
            last_sync_error: None,
        };

        assert_eq!(playlist.id, "test_id");
        assert_eq!(playlist.name, "Test Playlist");
        assert_eq!(playlist.provider, "Spotify");
    }

    #[tokio::test]
    async fn test_spotify_provider_initialization() {
        let temp_dir = TempDir::new().unwrap();
        let cache_dir = temp_dir.path().to_path_buf();
        let provider = SpotifyProvider::new(cache_dir);

        assert_eq!(provider.name(), "Spotify");
        assert!(!provider.is_authenticated());
        assert!(provider.supports_playlist_management());
    }

    #[test]
    fn spotify_track_uri_preserves_existing_uris() {
        assert_eq!(
            SpotifyProvider::track_uri("spotify:track:abc123"),
            "spotify:track:abc123"
        );
        assert_eq!(SpotifyProvider::track_uri("abc123"), "spotify:track:abc123");
    }

    #[test]
    fn test_spotify_playlist_api_response_parsing() {
        // Test that we can parse a typical Spotify API response
        let json_response = r#"
        {
            "items": [
                {
                    "id": "37i9dQZF1DXcBWIGoYBM5M",
                    "name": "Today's Top Hits",
                    "description": "The most played songs right now",
                    "images": [
                        {
                            "url": "https://i.scdn.co/image/ab67706f00000002724554ed6bed6f051d9b0bfc"
                        }
                    ]
                },
                {
                    "id": "37i9dQZF1DX4JAvHpjipBk",
                    "name": "New Music Friday",
                    "description": null,
                    "images": [
                        {
                            "url": "https://i.scdn.co/image/ab67706f000000029bb6af539d072de34548d15c"
                        }
                    ]
                }
            ],
            "next": null
        }
        "#;

        #[derive(serde::Deserialize)]
        struct SpotifyPlaylistsResponse {
            items: Vec<SpotifyPlaylistItem>,
            next: Option<String>,
        }

        #[derive(serde::Deserialize)]
        struct SpotifyPlaylistItem {
            id: String,
            name: String,
            description: Option<String>,
            images: Vec<SpotifyImage>,
        }

        #[derive(serde::Deserialize)]
        struct SpotifyImage {
            url: String,
        }

        let response: SpotifyPlaylistsResponse = serde_json::from_str(json_response).unwrap();
        assert_eq!(response.items.len(), 2);
        assert_eq!(response.items[0].id, "37i9dQZF1DXcBWIGoYBM5M");
        assert_eq!(response.items[0].name, "Today's Top Hits");
        assert_eq!(
            response.items[0].description.as_deref(),
            Some("The most played songs right now")
        );
        assert_eq!(
            response.items[0].images[0].url,
            "https://i.scdn.co/image/ab67706f00000002724554ed6bed6f051d9b0bfc"
        );
        assert_eq!(response.items[1].name, "New Music Friday");
        assert!(response.next.is_none());
    }
}

impl SpotifyProvider {
    async fn playlist_api(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let token = self.get_access_token().await?;
        let client = reqwest::Client::new();
        let mut request = client
            .request(method, format!("https://api.spotify.com/v1/{path}"))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(body);
        }
        let reply = request
            .send()
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        match reply.status().as_u16() {
            200..=299 => reply
                .json()
                .await
                .map_err(|e| Error::Network(e.to_string())),
            401 => Err(Error::Authentication(
                "Spotify playlist access expired".into(),
            )),
            403 => Err(Error::Provider("Spotify playlist permission denied".into())),
            404 => Err(Error::NotFound("Spotify playlist unavailable".into())),
            status => Err(Error::Provider(format!("Spotify playlist HTTP {status}"))),
        }
    }

    pub async fn sync_create_playlist(&self, title: &str) -> Result<String> {
        let body = serde_json::json!({"name": title, "public": false});
        let data = self
            .playlist_api(reqwest::Method::POST, "me/playlists", Some(&body))
            .await?;
        data["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Provider("Missing Spotify playlist ID".into()))
    }

    pub async fn sync_playlist_snapshot(&self, id: &str) -> Result<serde_json::Value> {
        use reqwest::Method;
        use serde_json::{json, Value};
        let path = format!("playlists/{id}");
        let details = self
            .playlist_api(
                Method::GET,
                &format!("{path}?fields=name,snapshot_id"),
                None,
            )
            .await?;
        let version = details["snapshot_id"]
            .as_str()
            .ok_or_else(|| Error::Provider("Missing Spotify playlist snapshot".into()))?;
        let mut offset = 0;
        let mut rows = Vec::new();
        loop {
            let page = self
                .playlist_api(
                    Method::GET,
                    &format!("{path}/items?offset={offset}&limit=50"),
                    None,
                )
                .await?;
            let items = page["items"]
                .as_array()
                .ok_or_else(|| Error::Provider("Missing Spotify playlist items".into()))?;
            for item in items {
                let track = item
                    .get("item")
                    .or_else(|| item.get("track"))
                    .unwrap_or(&Value::Null);
                let data = if track["type"] == "track" && !track["id"].is_null() {
                    json!({
                        "id": track["id"], "track": track["name"], "artist": track["artists"][0]["name"],
                        "album": track["album"]["name"], "duration": track["duration_ms"].as_u64().unwrap_or(0) / 1000,
                        "coverArtUrl": track["album"]["images"][0]["url"],
                    })
                } else {
                    json!({})
                };
                rows.push(data);
            }
            if page["next"].is_null() {
                break;
            }
            if items.is_empty() || offset >= 10000 {
                return Err(Error::Provider("Incomplete Spotify playlist".into()));
            }
            offset += items.len();
        }
        let latest = self
            .playlist_api(Method::GET, &format!("{path}?fields=snapshot_id"), None)
            .await?;
        if latest["snapshot_id"].as_str() != Some(version) {
            return Err(Error::Provider(
                "Spotify playlist changed during the read".into(),
            ));
        }
        Ok(json!({"title": details["name"], "version": version, "tracks": rows}))
    }

    pub async fn sync_add_playlist_tracks(&self, id: &str, tracks: &[&str]) -> Result<()> {
        let uris = tracks
            .iter()
            .map(|track| format!("spotify:track:{track}"))
            .collect::<Vec<_>>();
        self.playlist_api(
            reqwest::Method::POST,
            &format!("playlists/{id}/items"),
            Some(&serde_json::json!({"uris": uris})),
        )
        .await
        .map(|_| ())
    }

    pub async fn sync_remove_playlist_track(
        &self,
        id: &str,
        track: &str,
        version: &str,
    ) -> Result<()> {
        let current = self.sync_playlist_snapshot(id).await?;
        if current["version"].as_str() != Some(version) || version.is_empty() {
            return Err(Error::Provider("Spotify playlist changed".into()));
        }
        let occurrences = current["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["id"].as_str() == Some(track))
            .count();
        if occurrences != 1 {
            return Err(Error::NotSupported(
                "Spotify removal by URI would remove multiple copies".into(),
            ));
        }
        self.playlist_api(reqwest::Method::DELETE, &format!("playlists/{id}/items"),
            Some(&serde_json::json!({"items": [{"uri": format!("spotify:track:{track}")}], "snapshot_id": version})))
            .await.map(|_| ())
    }
}
