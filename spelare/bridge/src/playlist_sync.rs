use super::{track_item, App, Backend, Service};
use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use spelare_core::{Error, Result, Track};
use uuid::Uuid;

#[derive(Deserialize)]
pub(crate) struct Command {
    op: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    track: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    version: String,
    #[serde(default)]
    tracks: Vec<String>,
}

impl Service {
    fn valid_playlist(self, id: &str) -> bool {
        match self {
            Self::Tidal => Uuid::parse_str(id).is_ok(),
            Self::Spotify => self.track_id(id),
            Self::YoutubeMusic | Self::SoundCloud => false,
        }
    }
}

pub(crate) async fn request(
    State(app): State<App>,
    Json(command): Json<Command>,
) -> std::result::Result<Json<Value>, StatusCode> {
    let service = app.service;
    let valid = match command.op.as_str() {
        "create" => !command.title.trim().is_empty() && command.title.chars().count() <= 300,
        "match" => !command.artist.trim().is_empty() && !command.track.trim().is_empty(),
        "add" => {
            service.valid_playlist(&command.id)
                && (1..=50).contains(&command.tracks.len())
                && command.tracks.iter().all(|id| service.track_id(id))
        }
        "remove" => service.valid_playlist(&command.id) && service.track_id(&command.track),
        "read" => service.valid_playlist(&command.id),
        _ => false,
    };
    if !valid || !matches!(service, Service::Tidal | Service::Spotify) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(execute(&app, command).await.unwrap_or_else(|error| {
        // Some third-party network errors contain authenticated request URLs.
        // Return the operation category to the desktop without forwarding them.
        let message = match error {
            Error::Authentication(_) => "Sign in to the resolver and try again.",
            Error::NotFound(_) => "Playlist not found or inaccessible.",
            Error::NotSupported(_) => "This playlist or operation is unsupported by the resolver.",
            _ => "The resolver could not complete the playlist operation. Check access and try again.",
        };
        json!({"error": message})
    })))
}

fn normalized(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn match_track(command: &Command, mut results: Vec<Track>) -> Value {
    let title = normalized(&command.track);
    let artist = normalized(&command.artist);
    let album = normalized(&command.album);
    results.retain(|t| {
        normalized(&t.title) == title
            && t.artists
                .first()
                .is_some_and(|a| normalized(&a.name) == artist)
    });
    let matched = results
        .iter()
        .find(|t| !album.is_empty() && normalized(&t.album) == album)
        .or_else(|| results.first());
    json!({"id": matched.map(|track| &track.id)})
}

async fn execute(app: &App, command: Command) -> Result<Value> {
    let id = command.id.as_str();
    if command.op == "match" {
        let catalog = app
            .backend
            .catalog_provider()
            .await
            .map_err(|_| Error::Authentication("Playlist account unavailable".into()))?;
        let query = format!("{} {}", command.artist, command.track);
        let matches = catalog.provider().search(&query, 10).await?.tracks;
        return Ok(match_track(&command, matches));
    }
    let ids = command
        .tracks
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    match app.backend.as_ref() {
        Backend::Spotify(provider) => {
            let mut provider = provider.lock().await;
            provider.refresh_resolver_token().await?;
            match command.op.as_str() {
                "read" => provider.sync_playlist_snapshot(id).await,
                "create" => Ok(json!({"id": provider.sync_create_playlist(&command.title).await?})),
                "add" => {
                    provider.sync_add_playlist_tracks(id, &ids).await?;
                    Ok(json!({"ok": true}))
                }
                "remove" => {
                    provider
                        .sync_remove_playlist_track(id, &command.track, &command.version)
                        .await?;
                    Ok(json!({"ok": true}))
                }
                _ => unreachable!(),
            }
        }
        Backend::Tidal(provider) => match command.op.as_str() {
            "read" => {
                let (playlist, version) = provider.sync_playlist_snapshot(id).await?;
                Ok(json!({"title": playlist.name, "version": version,
                              "tracks": playlist.tracks.into_iter().map(track_item).collect::<Vec<_>>() }))
            }
            "create" => Ok(json!({"id": provider.sync_create_playlist(&command.title).await?})),
            "add" => {
                provider
                    .sync_add_playlist_tracks(id, &ids, &command.version)
                    .await?;
                Ok(json!({"ok": true}))
            }
            "remove" => {
                provider
                    .sync_remove_playlist_track(id, command.index, &command.track, &command.version)
                    .await?;
                Ok(json!({"ok": true}))
            }
            _ => unreachable!(),
        },
        Backend::YoutubeMusic(_) | Backend::SoundCloud(_) => {
            Err(Error::NotSupported("Playlist sync".into()))
        }
    }
}
