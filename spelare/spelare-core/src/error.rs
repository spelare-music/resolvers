use thiserror::Error;

#[derive(Error, Debug, Clone)]
pub enum Error {
    #[error("Provider error: {0}")]
    Provider(String),

    #[error("Authentication failed: {0}")]
    Authentication(String),

    #[error("Network error: {0}")]
    Network(String),

    #[error("Playback error: {0}")]
    Playback(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Operation not supported: {0}")]
    NotSupported(String),

    #[error("IO error: {0}")]
    Io(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Database error: {0}")]
    Database(String),

    #[error("Service rate limited; retry after {0} seconds")]
    RateLimited(u64),

    #[error("ListenBrainz API error: {0}")]
    ListenBrainzApi(String),

    #[error("ListenBrainz authentication failed")]
    ListenBrainzAuth,

    #[error("ListenBrainz rate limited, retry after {0} seconds")]
    ListenBrainzRateLimited(u64),

    #[error("Playlist not found on ListenBrainz: {0}")]
    ListenBrainzPlaylistNotFound(String),

    #[error("Recording MBID required for playlist sync")]
    MissingRecordingMbid,

    #[error("Sync conflict: {0}")]
    SyncConflict(String),

    #[error("Invalid playlist: {0}")]
    InvalidPlaylist(String),
}

pub type Result<T> = std::result::Result<T, Error>;
