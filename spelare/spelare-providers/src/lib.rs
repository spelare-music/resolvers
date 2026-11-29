#![allow(deprecated)]

pub mod oauth;
pub mod spotify;
pub mod soundcloud;
pub mod tidal;
pub mod token_cache;
mod youtube_botguard;
pub mod youtube_music;

pub use spotify::SpotifyProvider;
pub use soundcloud::SoundcloudProvider;
pub use tidal::{TidalPlaybackInfo, TidalPlaybackSource, TidalProvider};
pub use youtube_music::YoutubeMusicProvider;
