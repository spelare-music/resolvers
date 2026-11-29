use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub name: String,
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artists: Vec<ArtistSummary>,
    pub album: String,
    pub album_id: Option<String>,
    pub duration: Duration,

    // Multi-provider support
    #[serde(default)]
    pub mbid: Option<String>, // MusicBrainz ID
    #[serde(default)]
    pub isrc: Option<String>, // International Standard Recording Code
    #[serde(default)]
    pub available_providers: Vec<String>, // ["Spotify", "Tidal"]
    #[serde(default)]
    pub local_track_id: Option<i64>, // Local database ID for provider lookup

    // Deprecated - kept for backward compatibility
    #[deprecated(since = "0.2.0", note = "Use available_providers instead")]
    pub provider: String,

    pub cover_art_url: Option<String>,
    pub is_liked: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum AlbumType {
    Album,
    EP,
    Single,
    Compilation,
    AppearsOn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artists: Vec<ArtistSummary>,
    pub cover_art_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub tracks: Vec<Track>,

    // Multi-provider support
    #[serde(default)]
    pub mbid: Option<String>, // MusicBrainz ID
    #[serde(default)]
    pub available_providers: Vec<String>, // ["Spotify", "Tidal"]

    // Deprecated - kept for backward compatibility
    #[deprecated(since = "0.2.0", note = "Use available_providers instead")]
    pub provider: String,

    pub year: Option<String>,
    pub description: Option<String>,
    pub album_type: Option<AlbumType>,
}

/// Last.fm artist information
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LastFmInfo {
    pub url: Option<String>,
    pub image_url: Option<String>,
    pub bio: Option<String>,
    pub listeners: Option<u64>,
    pub play_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    pub image_url: Option<String>,
    pub thumbnail_url: Option<String>,

    // Multi-provider support
    #[serde(default)]
    pub mbid: Option<String>, // MusicBrainz ID
    #[serde(default)]
    pub available_providers: Vec<String>, // ["Spotify", "Tidal"]

    // Deprecated - kept for backward compatibility
    #[deprecated(since = "0.2.0", note = "Use available_providers instead")]
    pub provider: String,

    pub biography: Option<String>,
    pub is_followed: bool,

    /// Last.fm metadata (listeners, plays, bio, image)
    #[serde(default)]
    pub lastfm: Option<LastFmInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credit {
    pub role: String,
    pub contributors: Vec<ArtistSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackCredits {
    pub credits: Vec<Credit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStatus {
    Synced,
    Syncing,
    Pending,
    Error(String),
    NotLinked,
}

impl SyncStatus {
    pub fn is_syncing(&self) -> bool {
        matches!(self, SyncStatus::Syncing)
    }

    pub fn has_error(&self) -> Option<&String> {
        match self {
            SyncStatus::Error(msg) => Some(msg),
            _ => None,
        }
    }

    pub fn to_i32(&self) -> i32 {
        match self {
            SyncStatus::NotLinked => 0,
            SyncStatus::Synced => 1,
            SyncStatus::Syncing => 2,
            SyncStatus::Pending => 3,
            SyncStatus::Error(_) => 4,
        }
    }

    pub fn from_i32(value: i32) -> Self {
        match value {
            1 => SyncStatus::Synced,
            2 => SyncStatus::Syncing,
            3 => SyncStatus::Pending,
            4 => SyncStatus::Error(String::new()),
            _ => SyncStatus::NotLinked,
        }
    }
}

impl Default for SyncStatus {
    fn default() -> Self {
        SyncStatus::NotLinked
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub cover_art_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub tracks: Vec<Track>,
    pub provider: String,
    pub total_tracks: Option<u32>,
    pub creator: Option<String>,
    #[serde(default)]
    pub listenbrainz_mbid: Option<String>,
    #[serde(default)]
    pub sync_enabled: bool,
    #[serde(default)]
    pub is_private: bool,
    #[serde(default)]
    pub last_synced_at: Option<i64>,
    #[serde(default)]
    pub sync_status: SyncStatus,
    #[serde(skip)]
    pub last_sync_error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum MusicQuality {
    Low,
    Normal,
    High,
    #[default]
    VeryHigh,
}

impl std::fmt::Display for MusicQuality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MusicQuality::Low => write!(f, "Low"),
            MusicQuality::Normal => write!(f, "Normal"),
            MusicQuality::High => write!(f, "High"),
            MusicQuality::VeryHigh => write!(f, "Very High"),
        }
    }
}

impl MusicQuality {
    pub fn all() -> &'static [MusicQuality] {
        &[
            MusicQuality::Low,
            MusicQuality::Normal,
            MusicQuality::High,
            MusicQuality::VeryHigh,
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub albums: Vec<Album>,
    pub artists: Vec<Artist>,
    pub playlists: Vec<Playlist>,
}
