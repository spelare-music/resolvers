//! Token cache for storing and loading authentication tokens
//! This allows users to stay authenticated across application restarts

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// User profile information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    /// Display name
    pub display_name: String,
    /// Email address
    pub email: String,
    /// User ID
    pub id: String,
}

/// Cached authentication token information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedToken {
    /// Access token
    pub access_token: String,
    /// Refresh token (if available)
    pub refresh_token: Option<String>,
    /// Token expiry timestamp (Unix timestamp in seconds)
    pub expires_at: Option<u64>,
    /// Provider name (e.g., "Spotify", "Tidal")
    pub provider: String,
    /// User profile information (if available)
    pub user_profile: Option<UserProfile>,
}

impl CachedToken {
    /// Check if the token is expired or will expire soon (within 5 minutes)
    pub fn is_expired(&self) -> bool {
        if let Some(expires_at) = self.expires_at {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            // Consider expired if within 5 minutes of expiry
            now + 300 >= expires_at
        } else {
            // If no expiry info, assume not expired (for tokens without expiry)
            false
        }
    }

    /// Check if we can refresh this token
    pub fn can_refresh(&self) -> bool {
        self.refresh_token.is_some()
    }
}

/// Token cache manager
pub struct TokenCache {
    cache_dir: PathBuf,
}

impl TokenCache {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self { cache_dir }
    }

    /// Get the path to the token cache file for a provider
    fn token_path(&self, provider: &str) -> PathBuf {
        self.cache_dir
            .join(format!("{}.token.json", provider.to_lowercase()))
    }

    /// Load cached token for a provider
    pub fn load(&self, provider: &str) -> Result<Option<CachedToken>> {
        let token_path = self.token_path(provider);

        if !token_path.exists() {
            return Ok(None);
        }

        let content = std::fs::read_to_string(&token_path)
            .with_context(|| format!("Failed to read token cache from {:?}", token_path))?;

        let token: CachedToken = serde_json::from_str(&content)
            .with_context(|| format!("Failed to parse token cache from {:?}", token_path))?;

        Ok(Some(token))
    }

    /// Save token to cache
    pub fn save(&self, token: &CachedToken) -> Result<()> {
        // Ensure cache directory exists
        std::fs::create_dir_all(&self.cache_dir)
            .with_context(|| format!("Failed to create cache directory {:?}", self.cache_dir))?;

        let token_path = self.token_path(&token.provider);
        let content = serde_json::to_string_pretty(token).context("Failed to serialize token")?;

        std::fs::write(&token_path, content)
            .with_context(|| format!("Failed to write token cache to {:?}", token_path))?;

        log::info!(
            "Saved token cache for {} to {:?}",
            token.provider,
            token_path
        );
        Ok(())
    }

    /// Remove cached token for a provider
    pub fn remove(&self, provider: &str) -> Result<()> {
        let token_path = self.token_path(provider);

        if token_path.exists() {
            std::fs::remove_file(&token_path)
                .with_context(|| format!("Failed to remove token cache {:?}", token_path))?;
            log::info!("Removed token cache for {}", provider);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn create_test_cache() -> (TokenCache, TempDir) {
        let temp_dir = TempDir::new().unwrap();
        let cache = TokenCache::new(temp_dir.path().to_path_buf());
        (cache, temp_dir)
    }

    #[test]
    fn test_token_expiry() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();

        // Token that expires in the future
        let future_token = CachedToken {
            access_token: "token1".to_string(),
            refresh_token: None,
            expires_at: Some(now + 3600), // 1 hour from now
            provider: "Spotify".to_string(),
            user_profile: None,
        };
        assert!(!future_token.is_expired());

        // Token that expired in the past
        let expired_token = CachedToken {
            access_token: "token2".to_string(),
            refresh_token: None,
            expires_at: Some(now - 3600), // 1 hour ago
            provider: "Spotify".to_string(),
            user_profile: None,
        };
        assert!(expired_token.is_expired());

        // Token without expiry
        let no_expiry_token = CachedToken {
            access_token: "token3".to_string(),
            refresh_token: None,
            expires_at: None,
            provider: "Spotify".to_string(),
            user_profile: None,
        };
        assert!(!no_expiry_token.is_expired());
    }

    #[test]
    fn test_token_refresh_capability() {
        let token_with_refresh = CachedToken {
            access_token: "token1".to_string(),
            refresh_token: Some("refresh1".to_string()),
            expires_at: None,
            provider: "Spotify".to_string(),
            user_profile: None,
        };
        assert!(token_with_refresh.can_refresh());

        let token_without_refresh = CachedToken {
            access_token: "token2".to_string(),
            refresh_token: None,
            expires_at: None,
            provider: "Spotify".to_string(),
            user_profile: None,
        };
        assert!(!token_without_refresh.can_refresh());
    }

    #[test]
    fn test_save_and_load_token() {
        let (cache, _temp_dir) = create_test_cache();

        let token = CachedToken {
            access_token: "test_access_token".to_string(),
            refresh_token: Some("test_refresh_token".to_string()),
            expires_at: Some(1234567890),
            provider: "Spotify".to_string(),
            user_profile: None,
        };

        // Save token
        cache.save(&token).unwrap();

        // Load token
        let loaded = cache.load("Spotify").unwrap();
        assert!(loaded.is_some());
        let loaded_token = loaded.unwrap();
        assert_eq!(loaded_token.access_token, "test_access_token");
        assert_eq!(
            loaded_token.refresh_token,
            Some("test_refresh_token".to_string())
        );
        assert_eq!(loaded_token.expires_at, Some(1234567890));
        assert_eq!(loaded_token.provider, "Spotify");
    }

    #[test]
    fn test_load_nonexistent_token() {
        let (cache, _temp_dir) = create_test_cache();

        let loaded = cache.load("Spotify").unwrap();
        assert!(loaded.is_none());
    }

    #[test]
    fn test_remove_token() {
        let (cache, _temp_dir) = create_test_cache();

        let token = CachedToken {
            access_token: "test_token".to_string(),
            refresh_token: None,
            expires_at: None,
            provider: "Spotify".to_string(),
            user_profile: None,
        };

        // Save token
        cache.save(&token).unwrap();
        assert!(cache.load("Spotify").unwrap().is_some());

        // Remove token
        cache.remove("Spotify").unwrap();
        assert!(cache.load("Spotify").unwrap().is_none());
    }

    #[test]
    fn test_token_path_generation() {
        let (cache, _temp_dir) = create_test_cache();
        let path = cache.token_path("Spotify");
        assert!(path.to_string_lossy().contains("spotify.token.json"));
    }
}
