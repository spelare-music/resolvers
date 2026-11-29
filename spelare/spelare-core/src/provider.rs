use crate::error::Result;
use crate::types::*;
use async_trait::async_trait;
use std::path::PathBuf;

#[async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> &str;
    fn is_authenticated(&self) -> bool;
    async fn authenticate(
        &mut self,
        username: Option<String>,
        password: Option<String>,
    ) -> Result<bool>;
    async fn search(&self, query: &str, limit: usize) -> Result<SearchResults>;
    async fn search_with_offset(
        &self,
        query: &str,
        limit: usize,
        _offset: usize,
    ) -> Result<SearchResults> {
        self.search(query, limit).await
    }
    async fn get_track(&self, track_id: &str) -> Result<Track>;
    async fn get_track_credits(&self, track_id: &str) -> Result<TrackCredits>;
    async fn get_album(&self, album_id: &str) -> Result<Album>;
    async fn get_artist(&self, artist_id: &str) -> Result<Artist>;
    async fn get_artist_top_tracks(&self, artist_id: &str) -> Result<Vec<Track>>;
    async fn get_artist_albums(&self, artist_id: &str) -> Result<Vec<Album>>;
    async fn get_similar_artists(&self, artist_id: &str) -> Result<Vec<Artist>>;
    async fn get_playlist(&self, playlist_id: &str) -> Result<Playlist>;
    async fn get_playlist_tracks(
        &self,
        playlist_id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<Track>>;
    async fn get_user_playlists(&self) -> Result<Vec<Playlist>>;
    async fn get_user_liked_tracks(&self) -> Result<Vec<Track>>;
    async fn get_user_liked_albums(&self) -> Result<Vec<Album>>;
    async fn get_user_liked_artists(&self) -> Result<Vec<Artist>>;
    async fn like_track(&self, track_id: &str) -> Result<()>;
    async fn unlike_track(&self, track_id: &str) -> Result<()>;
    async fn like_album(&self, _album_id: &str) -> Result<()> {
        Err(crate::error::Error::NotSupported(
            "Album likes not supported".to_string(),
        ))
    }
    async fn unlike_album(&self, _album_id: &str) -> Result<()> {
        Err(crate::error::Error::NotSupported(
            "Album likes not supported".to_string(),
        ))
    }
    async fn follow_artist(&self, artist_id: &str) -> Result<()>;
    async fn unfollow_artist(&self, artist_id: &str) -> Result<()>;
    async fn is_following_artist(&self, artist_id: &str) -> Result<bool>;
    fn get_track_url(&self, track_id: &str) -> String;
    async fn get_track_stream_url(&self, track_id: &str) -> Result<String>;
    async fn get_track_audio_data(&self, track_id: &str) -> Result<Vec<u8>>;
    fn cache_dir(&self) -> PathBuf;
    async fn logout(&mut self) -> Result<()>;
    async fn seek(&self, position_ms: u32) -> Result<()>;
    fn set_quality(&self, quality: MusicQuality);

    fn supports_playlist_management(&self) -> bool {
        false
    }
    async fn create_playlist(
        &self,
        _name: &str,
        _description: Option<&str>,
        _is_private: bool,
    ) -> Result<Playlist> {
        Err(crate::error::Error::NotSupported(
            "Playlist creation not supported".to_string(),
        ))
    }
    async fn update_playlist(
        &self,
        _playlist_id: &str,
        _name: &str,
        _description: Option<&str>,
        _is_private: bool,
    ) -> Result<()> {
        Err(crate::error::Error::NotSupported(
            "Playlist update not supported".to_string(),
        ))
    }
    async fn delete_playlist(&self, _playlist_id: &str) -> Result<()> {
        Err(crate::error::Error::NotSupported(
            "Playlist deletion not supported".to_string(),
        ))
    }
    async fn add_tracks_to_playlist(&self, _playlist_id: &str, _track_ids: &[&str]) -> Result<()> {
        Err(crate::error::Error::NotSupported(
            "Adding tracks to playlist not supported".to_string(),
        ))
    }
    async fn remove_tracks_from_playlist(
        &self,
        _playlist_id: &str,
        _track_ids: &[&str],
    ) -> Result<()> {
        Err(crate::error::Error::NotSupported(
            "Removing tracks from playlist not supported".to_string(),
        ))
    }
}
