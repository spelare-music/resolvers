//! SoundCloud provider implementation using soundcloud-rs
//!
//! This provider supports public SoundCloud API access without authentication.
//! It uses search-based track lookup since SoundCloud doesn't provide direct track lookup by ID.

#![allow(deprecated)]

use async_trait::async_trait;
use spelare_core::error::{Error, Result};
use spelare_core::provider::Provider;
use spelare_core::types::{
    Album, Artist, ArtistSummary, MusicQuality, Playlist, SearchResults, Track, TrackCredits,
};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::Mutex;
use urlencoding;

pub struct SoundcloudProvider {
    client: Arc<Mutex<Option<soundcloud_rs::Client>>>,
    cache_dir: PathBuf,
    quality: Arc<RwLock<MusicQuality>>,
}

impl SoundcloudProvider {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            client: Arc::new(Mutex::new(None)),
            cache_dir,
            quality: Arc::new(RwLock::new(MusicQuality::High)),
        }
    }

    pub async fn get_track_from_url(&self, url: &str) -> Result<Track> {
        self.ensure_client_initialized().await?;
        let client = self.client.lock().await;
        let client = client.as_ref().ok_or_else(|| Error::Provider("Client not initialized".into()))?;
        let track: soundcloud_rs::response::Track = client.get("resolve", Some(&[("url", url)]))
            .await.map_err(|e| Error::Provider(format!("SoundCloud link lookup failed: {e}")))?;
        Self::convert_sc_track(&track).ok_or_else(|| Error::NotFound("No playable SoundCloud track".into()))
    }

    async fn ensure_client_initialized(&self) -> Result<()> {
        let mut client_guard = self.client.lock().await;
        if client_guard.is_some() {
            return Ok(());
        }

        log::info!("Initializing SoundCloud client...");

        let sc_client = soundcloud_rs::Client::new()
            .await
            .map_err(|e| Error::Provider(format!("Failed to create SoundCloud client: {}", e)))?;

        *client_guard = Some(sc_client);
        log::info!("SoundCloud client initialized successfully");

        Ok(())
    }

    fn is_track_playable(sc_track: &soundcloud_rs::response::Track) -> bool {
        Self::select_playable_transcoding(sc_track).is_some()
    }

    fn is_preview_transcoding(transcoding: &soundcloud_rs::response::Transcoding) -> bool {
        if transcoding.snipped == Some(true) {
            return true;
        }

        transcoding
            .url
            .as_deref()
            .map(|url| url.contains("preview"))
            .unwrap_or(false)
            || transcoding
                .preset
                .as_deref()
                .map(|preset| preset.to_ascii_lowercase().contains("preview"))
                .unwrap_or(false)
    }

    fn select_playable_transcoding<'a>(
        sc_track: &'a soundcloud_rs::response::Track,
    ) -> Option<&'a soundcloud_rs::response::Transcoding> {
        let transcodings = sc_track.media.as_ref()?.transcodings.as_ref()?;

        use soundcloud_rs::response::StreamType;
        transcodings.iter().filter(|stream| {
            !Self::is_preview_transcoding(stream) && stream.url.is_some()
        }).filter_map(|stream| {
            let protocol = stream.format.as_ref()?.protocol.as_ref()?;
            match protocol {
                StreamType::Progressive => Some((0, stream)),
                StreamType::Hls => Some((1, stream)),
                _ => None,
            }
        }).min_by_key(|(priority, _)| *priority).map(|(_, stream)| stream)
    }

    async fn resolve_track(
        &self,
        client: &soundcloud_rs::Client,
        track_id: &str,
    ) -> Result<soundcloud_rs::response::Track> {
        if let Ok(track_id_num) = track_id.parse::<i64>() {
            return client
                .get_track(&soundcloud_rs::SoundcloudIdentifier::Id(track_id_num))
                .await
                .map_err(|e| Error::Provider(format!("SoundCloud track lookup failed: {}", e)));
        }

        let decoded = urlencoding::decode(track_id)
            .map_err(|_| Error::NotFound("Invalid track_id encoding".to_string()))?;
        let parts: Vec<&str> = decoded.split(':').collect();
        if parts.len() != 2 {
            return Err(Error::NotFound("Invalid track_id format".to_string()));
        }

        let query = format!("{} {}", parts[0], parts[1]);
        let search_results = client
            .search_tracks(Some(&soundcloud_rs::query::TracksQuery {
                q: Some(query),
                limit: Some(10),
                offset: None,
                ..Default::default()
            }))
            .await
            .map_err(|e| Error::Provider(format!("SoundCloud search failed: {}", e)))?;

        search_results
            .collection
            .into_iter()
            .find(|track| {
                Self::convert_sc_track(track)
                    .as_ref()
                    .map(|track| track.id.as_str())
                    == Some(track_id)
            })
            .ok_or_else(|| Error::NotFound("Track not found".to_string()))
    }

    async fn resolve_stream_url(
        &self,
        client: &soundcloud_rs::Client,
        sc_track: &soundcloud_rs::response::Track,
    ) -> Result<String> {
        let transcoding = Self::select_playable_transcoding(sc_track)
            .ok_or_else(|| Error::Provider("No playable non-preview stream found".to_string()))?;
        let path = transcoding
            .url
            .as_deref()
            .ok_or_else(|| Error::Provider("Missing transcoding URL".to_string()))?;

        let stream: soundcloud_rs::response::Stream =
            soundcloud_rs::Client::get_json(path, None, None::<&()>, &client.client_id)
                .await
                .map_err(|e| {
                    Error::Provider(format!("Failed to resolve SoundCloud stream: {}", e))
                })?;

        let url = stream
            .url
            .ok_or_else(|| Error::Provider("Missing resolved stream URL".to_string()))?;

        if url.contains("preview") {
            return Err(Error::Provider(
                "Resolved SoundCloud stream is preview-only".to_string(),
            ));
        }

        Ok(url)
    }

    fn convert_sc_track(sc_track: &soundcloud_rs::response::Track) -> Option<Track> {
        if !Self::is_track_playable(sc_track) {
            return None;
        }

        let user = sc_track.user.as_ref();
        let username = user
            .and_then(|u| u.username.clone())
            .unwrap_or_else(|| "unknown".to_string());

        let isrc = sc_track.isrc.clone();
        let track_id = sc_track.id.map(|id| id.to_string()).unwrap_or_else(|| {
            format!(
                "{}:{}",
                urlencoding::encode(&username),
                urlencoding::encode(sc_track.title.as_ref().unwrap_or(&"unknown".to_string()))
            )
        });

        Some(Track {
            id: track_id,
            title: sc_track
                .title
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            artists: vec![ArtistSummary {
                name: username.clone(),
                id: user.and_then(|u| u.id).map(|id| id.to_string()),
            }],
            album: sc_track
                .release
                .clone()
                .unwrap_or_else(|| "SoundCloud".to_string()),
            album_id: None,
            duration: Duration::from_millis(sc_track.duration.unwrap_or(0) as u64),
            provider: "SoundCloud".to_string(),
            mbid: None,
            isrc,
            available_providers: vec!["SoundCloud".to_string()],
            local_track_id: None,
            cover_art_url: sc_track
                .artwork_url
                .clone()
                .or_else(|| user.and_then(|u| u.avatar_url.clone())),
            is_liked: false,
        })
    }
}

#[async_trait]
impl Provider for SoundcloudProvider {
    fn name(&self) -> &str {
        "SoundCloud"
    }

    fn is_authenticated(&self) -> bool {
        true
    }

    async fn authenticate(
        &mut self,
        _username: Option<String>,
        _password: Option<String>,
    ) -> Result<bool> {
        self.ensure_client_initialized().await?;
        Ok(true)
    }

    async fn logout(&mut self) -> Result<()> {
        let mut client_guard = self.client.lock().await;
        *client_guard = None;
        log::info!("SoundCloud client logged out");
        Ok(())
    }

    fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    fn set_quality(&self, quality: MusicQuality) {
        *self
            .quality
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = quality;
    }

    async fn search(&self, query: &str, limit: usize) -> Result<SearchResults> {
        self.ensure_client_initialized().await?;

        let client_guard = self.client.lock().await;
        let client = client_guard
            .as_ref()
            .ok_or_else(|| Error::Provider("Client not initialized".to_string()))?;

        let tracks_query = soundcloud_rs::query::TracksQuery {
            q: Some(query.to_string()),
            limit: Some(limit as i32),
            offset: None,
            ..Default::default()
        };

        let tracks_result = client
            .search_tracks(Some(&tracks_query))
            .await
            .map_err(|e| Error::Provider(format!("SoundCloud search failed: {}", e)))?;

        let tracks: Vec<Track> = tracks_result
            .collection
            .iter()
            .filter_map(|t| Self::convert_sc_track(t))
            .collect();

        Ok(SearchResults {
            tracks,
            albums: Vec::new(),
            artists: Vec::new(),
            playlists: Vec::new(),
        })
    }

    async fn get_track(&self, track_id: &str) -> Result<Track> {
        self.ensure_client_initialized().await?;

        let client_guard = self.client.lock().await;
        let client = client_guard
            .as_ref()
            .ok_or_else(|| Error::Provider("Client not initialized".to_string()))?;

        let sc_track = self.resolve_track(client, track_id).await?;

        Self::convert_sc_track(&sc_track)
            .ok_or_else(|| Error::NotFound("Track not found".to_string()))
    }

    fn get_track_url(&self, track_id: &str) -> String {
        let decoded = urlencoding::decode(track_id)
            .map(|_| track_id.to_string())
            .unwrap_or_else(|_| track_id.to_string());

        let parts: Vec<&str> = decoded.split(':').collect();
        if parts.len() == 2 {
            let user_permalink = urlencoding::encode(parts[0]);
            let track_permalink = urlencoding::encode(parts[1]);
            format!(
                "https://soundcloud.com/{}/{}",
                user_permalink, track_permalink
            )
        } else {
            "https://soundcloud.com".to_string()
        }
    }

    async fn get_track_stream_url(&self, track_id: &str) -> Result<String> {
        self.ensure_client_initialized().await?;

        let client_guard = self.client.lock().await;
        let client = client_guard
            .as_ref()
            .ok_or_else(|| Error::Provider("Client not initialized".to_string()))?;

        let sc_track = self.resolve_track(client, track_id).await?;
        self.resolve_stream_url(client, &sc_track).await
    }

    async fn get_track_audio_data(&self, track_id: &str) -> Result<Vec<u8>> {
        let stream_url = self.get_track_stream_url(track_id).await?;

        let client = reqwest::Client::new();
        let response = client
            .get(&stream_url)
            .send()
            .await
            .map_err(|e| Error::Provider(format!("Failed to fetch audio data: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Provider("Failed to fetch audio data".to_string()));
        }

        let bytes = response
            .bytes()
            .await
            .map_err(|e| Error::Provider(format!("Failed to read audio data: {}", e)))?;

        Ok(bytes.to_vec())
    }

    async fn get_track_credits(&self, _track_id: &str) -> Result<TrackCredits> {
        Err(Error::Provider(
            "SoundCloud does not support track credits".to_string(),
        ))
    }

    async fn get_album(&self, _album_id: &str) -> Result<Album> {
        Err(Error::Provider(
            "SoundCloud does not support album lookup".to_string(),
        ))
    }

    async fn get_artist(&self, _artist_id: &str) -> Result<Artist> {
        Err(Error::Provider(
            "SoundCloud does not support artist lookup".to_string(),
        ))
    }

    async fn get_artist_top_tracks(&self, _artist_id: &str) -> Result<Vec<Track>> {
        Err(Error::Provider(
            "SoundCloud does not support artist top tracks".to_string(),
        ))
    }

    async fn get_artist_albums(&self, _artist_id: &str) -> Result<Vec<Album>> {
        Err(Error::Provider(
            "SoundCloud does not support artist albums".to_string(),
        ))
    }

    async fn get_similar_artists(&self, _artist_id: &str) -> Result<Vec<Artist>> {
        Ok(Vec::new())
    }

    async fn get_playlist(&self, _playlist_id: &str) -> Result<Playlist> {
        Err(Error::Provider(
            "SoundCloud does not support playlist lookup".to_string(),
        ))
    }

    async fn get_playlist_tracks(
        &self,
        _playlist_id: &str,
        _offset: u32,
        _limit: u32,
    ) -> Result<Vec<Track>> {
        Err(Error::Provider(
            "SoundCloud does not support playlist tracks".to_string(),
        ))
    }

    async fn get_user_liked_tracks(&self) -> Result<Vec<Track>> {
        Ok(Vec::new())
    }

    async fn get_user_liked_albums(&self) -> Result<Vec<Album>> {
        Ok(Vec::new())
    }

    async fn get_user_liked_artists(&self) -> Result<Vec<Artist>> {
        Ok(Vec::new())
    }

    async fn get_user_playlists(&self) -> Result<Vec<Playlist>> {
        Ok(Vec::new())
    }

    async fn like_track(&self, _track_id: &str) -> Result<()> {
        Err(Error::Provider(
            "SoundCloud does not support liking tracks".to_string(),
        ))
    }

    async fn unlike_track(&self, _track_id: &str) -> Result<()> {
        Err(Error::Provider(
            "SoundCloud does not support unliking tracks".to_string(),
        ))
    }

    async fn follow_artist(&self, _artist_id: &str) -> Result<()> {
        Err(Error::Provider(
            "SoundCloud does not support following artists".to_string(),
        ))
    }

    async fn unfollow_artist(&self, _artist_id: &str) -> Result<()> {
        Err(Error::Provider(
            "SoundCloud does not support unfollowing artists".to_string(),
        ))
    }

    async fn is_following_artist(&self, _artist_id: &str) -> Result<bool> {
        Ok(false)
    }

    async fn seek(&self, _position_ms: u32) -> Result<()> {
        Err(Error::Provider(
            "SoundCloud does not support seek".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::SoundcloudProvider;

    fn transcoding(
        url: &str,
        snipped: bool,
        protocol: soundcloud_rs::response::StreamType,
    ) -> soundcloud_rs::response::Transcoding {
        soundcloud_rs::response::Transcoding {
            url: Some(url.to_string()),
            snipped: Some(snipped),
            format: Some(soundcloud_rs::response::TranscodingFormat {
                protocol: Some(protocol),
                mime_type: None,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn playable_transcoding_skips_preview_progressive_streams() {
        let track = soundcloud_rs::response::Track {
            media: Some(soundcloud_rs::response::Media {
                transcodings: Some(vec![
                    transcoding(
                        "https://api-v2.soundcloud.com/media/preview.mp3",
                        true,
                        soundcloud_rs::response::StreamType::Progressive,
                    ),
                    transcoding(
                        "https://api-v2.soundcloud.com/media/full.mp3",
                        false,
                        soundcloud_rs::response::StreamType::Progressive,
                    ),
                ]),
            }),
            ..Default::default()
        };

        let selected = SoundcloudProvider::select_playable_transcoding(&track)
            .expect("expected playable transcoding");

        assert_eq!(
            selected.url.as_deref(),
            Some("https://api-v2.soundcloud.com/media/full.mp3")
        );
    }

    #[test]
    fn playable_transcoding_falls_back_to_full_hls() {
        let track = soundcloud_rs::response::Track {
            media: Some(soundcloud_rs::response::Media {
                transcodings: Some(vec![
                    transcoding(
                        "https://api-v2.soundcloud.com/media/preview.mp3",
                        true,
                        soundcloud_rs::response::StreamType::Progressive,
                    ),
                    transcoding(
                        "https://api-v2.soundcloud.com/media/full.m3u8",
                        false,
                        soundcloud_rs::response::StreamType::Hls,
                    ),
                ]),
            }),
            ..Default::default()
        };

        let selected = SoundcloudProvider::select_playable_transcoding(&track)
            .expect("expected full HLS transcoding");
        assert_eq!(
            selected.url.as_deref(),
            Some("https://api-v2.soundcloud.com/media/full.m3u8")
        );
    }
}
