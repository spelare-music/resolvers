pub mod charts;
mod spotify_audio;
mod playlist_sync;

use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use spelare_core::{AlbumType, Provider, Track};
use spelare_providers::{
    SoundcloudProvider, SpotifyProvider, TidalPlaybackSource, TidalProvider, YoutubeMusicProvider,
};
use std::{
    collections::VecDeque,
    env, fs,
    io::{self, BufRead, Read, Write},
    path::{Path as FilePath, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex, MutexGuard},
    time::timeout,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
enum Service {
    Tidal,
    Spotify,
    YoutubeMusic,
    SoundCloud,
}

impl Service {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "tidal" => Some(Self::Tidal),
            "spotify" => Some(Self::Spotify),
            "youtube-music" => Some(Self::YoutubeMusic),
            "soundcloud" => Some(Self::SoundCloud),
            _ => None,
        }
    }

    fn address(self) -> &'static str {
        match self {
            Self::Tidal => "127.0.0.1:17982",
            Self::Spotify => "127.0.0.1:17983",
            Self::YoutubeMusic => "127.0.0.1:17984",
            Self::SoundCloud => "127.0.0.1:17985",
        }
    }

    fn cache_name(self) -> &'static str {
        match self {
            Self::Tidal => "tidal",
            Self::Spotify => "spotify",
            Self::YoutubeMusic => "youtube_music",
            Self::SoundCloud => "soundcloud",
        }
    }

    fn track_id(self, id: &str) -> bool {
        match self {
            Self::Tidal | Self::SoundCloud => {
                !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
            }
            Self::Spotify => id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()),
            Self::YoutubeMusic => {
                id.len() == 11
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }
        }
    }
}

enum Backend {
    Tidal(TidalProvider),
    Spotify(Mutex<SpotifyProvider>),
    YoutubeMusic(YoutubeMusicProvider),
    SoundCloud(SoundcloudProvider),
}

impl Backend {
    fn new(service: Service, cache: PathBuf) -> Self {
        match service {
            Service::Tidal => Self::Tidal(TidalProvider::new(cache)),
            Service::Spotify => Self::Spotify(Mutex::new(SpotifyProvider::new(cache))),
            Service::YoutubeMusic => Self::YoutubeMusic(YoutubeMusicProvider::new(cache)),
            Service::SoundCloud => Self::SoundCloud(SoundcloudProvider::new(cache)),
        }
    }

    async fn restore(&mut self) -> bool {
        match self {
            Self::SoundCloud(_) => true,
            Self::Tidal(provider) => provider.restore_cached_auth().await.unwrap_or(false),
            Self::Spotify(provider) => provider
                .get_mut()
                .load_cached_token()
                .await
                .unwrap_or(false),
            Self::YoutubeMusic(provider) => {
                provider.authenticate(None, None).await.unwrap_or(false)
            }
        }
    }

    async fn login(&mut self) -> Result<(), i32> {
        match self {
            Self::SoundCloud(_) => Ok(()),
            Self::Spotify(provider) => provider
                .get_mut()
                .authenticate_oauth()
                .await
                .map(|_| ())
                .map_err(|_| 1),
            Self::Tidal(provider) => {
                let url = provider.start_pkce_authentication().await.map_err(|_| 1)?;
                println!("Open {url} and paste the final redirected URL.");
                io::stdout().flush().map_err(|_| 1)?;
                let input = read_login_input().map_err(|_| 1)?;
                provider
                    .finish_pkce_authentication(input.value)
                    .await
                    .map_err(|_| 1)
            }
            Self::YoutubeMusic(provider) => {
                let input = read_login_input().map_err(|_| 1)?;
                provider
                    .authenticate(Some(input.value), input.po_token)
                    .await
                    .map(|_| ())
                    .map_err(|error| {
                        let message = error.to_string();
                        if message.contains("Missing YouTube Music SAPISID") {
                            43
                        } else if message.contains("Web error") {
                            45
                        } else if message.contains("Failed to create YouTube Music client") {
                            46
                        } else {
                            44
                        }
                    })
            }
        }
    }

    async fn catalog_provider(&self) -> Result<CatalogProvider<'_>, StatusCode> {
        match self {
            Self::Spotify(provider) => {
                let mut provider = provider.lock().await;
                provider
                    .refresh_resolver_token()
                    .await
                    .map_err(|_| StatusCode::UNAUTHORIZED)?;
                Ok(CatalogProvider::Spotify(provider))
            }
            Self::Tidal(provider) => {
                provider
                    .check_and_refresh_token_if_needed()
                    .await
                    .map_err(|_| StatusCode::UNAUTHORIZED)?;
                Ok(CatalogProvider::Shared(provider))
            }
            Self::YoutubeMusic(provider) => Ok(CatalogProvider::Shared(provider)),
            Self::SoundCloud(provider) => Ok(CatalogProvider::Shared(provider)),
        }
    }
}

enum CatalogProvider<'a> {
    Shared(&'a dyn Provider),
    Spotify(MutexGuard<'a, SpotifyProvider>),
}

impl CatalogProvider<'_> {
    fn provider(&self) -> &dyn Provider {
        match self {
            Self::Shared(provider) => *provider,
            Self::Spotify(provider) => &**provider,
        }
    }
}

#[derive(Deserialize)]
struct LoginInput {
    value: String,
    po_token: Option<String>,
}

fn read_login_input() -> Result<LoginInput, ()> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(131_073)
        .read_line(&mut line)
        .map_err(|_| ())?;
    serde_json::from_str(&line).map_err(|_| ())
}

#[derive(Clone)]
struct App {
    service: Service,
    backend: Arc<Backend>,
    background_search: Arc<Mutex<()>>,
    playback_query: watch::Sender<String>,
    audio: spotify_audio::Output,
    stream_key: Uuid,
    manifests: Arc<Mutex<VecDeque<(Uuid, String)>>>,
    youtube_streams: Arc<Mutex<VecDeque<YoutubeStream>>>,
    media_client: reqwest::Client,
}

#[derive(Clone)]
struct YoutubeStream {
    key: Uuid,
    track_id: String,
    url: reqwest::Url,
    refresh: Arc<Mutex<()>>,
}

#[derive(Deserialize)]
struct SearchQuery {
    query: String,
    #[serde(default)]
    catalog: bool,
    qid: Option<String>,
    #[serde(default)]
    playback: bool,
}
#[derive(Deserialize)]
struct PlaybackPriority {
    qid: String,
}
#[derive(Deserialize)]
struct CatalogQuery {
    artist: String,
    album: Option<String>,
    #[serde(default)]
    releases: bool,
}
#[derive(Deserialize)]
struct TrackQuery {
    id: String,
}
#[derive(Deserialize)]
struct BrowseQuery {
    kind: String,
    id: String,
}

fn track_item(track: Track) -> Value {
    let artist = track
        .artists
        .iter()
        .map(|artist| artist.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    // SoundCloud tracks without a release share a synthetic album name, but have individual artwork.
    let cover_art = if track.album == "SoundCloud"
        && track.available_providers.iter().any(|provider| provider == "SoundCloud")
    {
        None
    } else {
        track.cover_art_url
    };
    json!({"id": track.id, "artist": artist, "track": track.title,
           "album": track.album, "duration": track.duration.as_secs(), "coverArtUrl": cover_art})
}

async fn local_request(State(app): State<App>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let path = request.uri().path();
    let stream = path.starts_with("/audio/")
        || path.starts_with("/manifest/")
        || path.starts_with("/youtube-audio/");
    if headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        != Some(app.service.address())
        || headers.contains_key(header::ORIGIN)
        || (!stream
            && !headers
                .get(header::USER_AGENT)
                .is_some_and(|ua| ua == "TomahawkResolver/1"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if stream || path == "/playlist" || path == "/browse" {
        next.run(request).await
    } else {
        timeout(Duration::from_secs(20), next.run(request))
            .await
            .unwrap_or_else(|_| StatusCode::GATEWAY_TIMEOUT.into_response())
    }
}

async fn background_search_slot<'a>(
    queue: &'a Mutex<()>,
    playback_query: &watch::Sender<String>,
    qid: Option<&str>,
) -> Option<MutexGuard<'a, ()>> {
    let mut priority = playback_query.subscribe();
    tokio::select! {
        biased;
        _ = priority.wait_for(|selected| qid == Some(selected.as_str())) => None,
        guard = queue.lock() => Some(guard),
    }
}

async fn search(
    State(app): State<App>,
    Query(args): Query<SearchQuery>,
) -> Result<Response, StatusCode> {
    let query = args.query.trim();
    if query.is_empty() || query.chars().count() > 200 {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Keep background searches outside the backend lock so playback can pass them.
    let _background = if args.playback || args.catalog {
        None
    } else {
        background_search_slot(
            &app.background_search,
            &app.playback_query,
            args.qid.as_deref(),
        )
        .await
    };
    if !args.catalog {
        if let Backend::YoutubeMusic(provider) = app.backend.as_ref() {
            let tracks = provider.search_tracks(query, 15).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
            return Ok(Json(tracks.into_iter().map(track_item).collect::<Vec<_>>()).into_response());
        }
    }
    let catalog = app.backend.catalog_provider().await?;
    match catalog.provider().search(query, 15).await {
        Ok(results) => {
            let tracks: Vec<_> = results.tracks.into_iter().map(track_item).collect();
            if !args.catalog {
                return Ok(Json(tracks).into_response());
            }
            let artists: Vec<_> = results
                .artists
                .into_iter()
                .map(|artist| artist.name)
                .collect();
            let albums: Vec<_> = results
                .albums
                .into_iter()
                .filter_map(|album| {
                    Some(json!({"artist": album.artists.first()?.name, "album": album.title,
                                "coverArtUrl": album.cover_art_url.or(album.thumbnail_url)}))
                })
                .collect();
            Ok(
                Json(json!({"tracks": tracks, "artists": artists, "albums": albums}))
                    .into_response(),
            )
        }
        Err(spelare_core::Error::RateLimited(seconds)) => Ok((
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, seconds.to_string())],
        )
            .into_response()),
        Err(_) => Err(StatusCode::BAD_GATEWAY),
    }
}

async fn prioritize(
    State(app): State<App>,
    Query(args): Query<PlaybackPriority>,
) -> Result<Json<Value>, StatusCode> {
    if args.qid.is_empty() || args.qid.len() > 128 {
        return Err(StatusCode::BAD_REQUEST);
    }
    app.playback_query.send_replace(args.qid);
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn youtube_retries_a_rejected_wide_range_with_a_smaller_chunk() {
        let router = Router::new().route("/", get(|headers: HeaderMap| async move {
            if headers.get(header::RANGE) != Some(&header::HeaderValue::from_static("bytes=0-65535")) {
                return StatusCode::FORBIDDEN.into_response();
            }
            (
                StatusCode::PARTIAL_CONTENT,
                [(header::CONTENT_RANGE, "bytes 0-65535/1000000")],
                "",
            ).into_response()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = reqwest::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut chunk_bytes = YOUTUBE_CHUNK_BYTES;
        let (_, last, length) = youtube_bounded_chunk(&client, &url, 0, u64::MAX, &mut chunk_bytes).await.unwrap();
        assert_eq!((last, length), (65_535, 1_000_000));
        assert_eq!(chunk_bytes, YOUTUBE_FALLBACK_CHUNK_BYTES);
        server.abort();
    }

    #[tokio::test]
    async fn youtube_resumes_after_a_failed_range_and_truncated_body() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let encoded: Vec<u8> = (0..700_000).map(|byte| (byte % 251) as u8).collect();
        let source = Arc::new(encoded.clone());
        let later_requests = Arc::new(AtomicUsize::new(0));
        let seen = later_requests.clone();
        let router = Router::new().route("/", get(move |headers: HeaderMap| {
            let source = source.clone();
            let seen = seen.clone();
            async move {
                let range = headers[header::RANGE].to_str().unwrap().strip_prefix("bytes=").unwrap();
                let (start, end) = range.split_once('-').unwrap();
                let start: usize = start.parse().unwrap();
                let end = end.parse::<usize>().unwrap().min(source.len() - 1);
                let mut body_end = end;
                if start == YOUTUBE_CHUNK_BYTES as usize {
                    if seen.fetch_add(1, Ordering::Relaxed) == 0 {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    body_end = start + 1233;
                }
                (
                    StatusCode::PARTIAL_CONTENT,
                    [(header::CONTENT_RANGE, format!("bytes {start}-{end}/{}", source.len()))],
                    source[start..=body_end].to_vec(),
                ).into_response()
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap()).parse().unwrap();
        let server = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
        let key = Uuid::new_v4();
        let app = App {
            service: Service::YoutubeMusic,
            backend: Arc::new(Backend::new(Service::SoundCloud, PathBuf::new())),
            background_search: Arc::new(Mutex::new(())),
            playback_query: watch::channel(String::new()).0,
            audio: spotify_audio::Output::default(),
            stream_key: Uuid::new_v4(),
            manifests: Arc::new(Mutex::new(VecDeque::new())),
            youtube_streams: Arc::new(Mutex::new(VecDeque::from([YoutubeStream {
                key,
                track_id: "fixture".to_owned(),
                url,
                refresh: Arc::new(Mutex::new(())),
            }]))),
            media_client: reqwest::Client::builder().no_proxy().build().unwrap(),
        };
        let response = youtube_audio(State(app), Path(key.to_string()), HeaderMap::new()).await.unwrap();
        let relayed = axum::body::to_bytes(response.into_body(), encoded.len()).await.unwrap();
        assert_eq!(relayed.as_ref(), encoded);
        assert_eq!(later_requests.load(Ordering::Relaxed), 2);
        server.abort();
    }

    #[tokio::test]
    async fn promoting_a_waiting_search_bypasses_the_background_slot() {
        let background = Mutex::new(());
        let current = background.lock().await;
        let (priority, _) = watch::channel(String::new());
        let selected = background_search_slot(&background, &priority, Some("selected"));
        tokio::pin!(selected);
        assert!(timeout(Duration::from_millis(10), &mut selected)
            .await
            .is_err());

        priority.send_replace("selected".to_owned());
        assert!(timeout(Duration::from_secs(1), selected)
            .await
            .unwrap()
            .is_none());
        let normal = background_search_slot(&background, &priority, Some("other"));
        tokio::pin!(normal);
        assert!(timeout(Duration::from_millis(10), &mut normal)
            .await
            .is_err());

        drop(current);
        assert!(timeout(Duration::from_secs(1), normal)
            .await
            .unwrap()
            .is_some());
    }
}

async fn catalog(
    State(app): State<App>,
    Query(args): Query<CatalogQuery>,
) -> Result<Json<Value>, StatusCode> {
    let artist = args.artist.trim();
    let album = args.album.as_deref().unwrap_or_default().trim();
    let query = format!("{artist} {album}");
    if artist.is_empty()
        || query.chars().count() > 300
        || matches!(app.service, Service::SoundCloud)
    {
        return Err(StatusCode::BAD_REQUEST);
    }

    let matches =
        |candidate: &str, name: &str| candidate.trim().to_lowercase() == name.to_lowercase();
    let _background = if album.is_empty() {
        Some(app.background_search.lock().await)
    } else {
        None
    };
    let catalog = app.backend.catalog_provider().await?;
    let provider = catalog.provider();
    let results = provider
        .search(query.trim_end(), 15)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;

    if !album.is_empty() {
        let entry = results
            .albums
            .into_iter()
            .find(|entry| {
                matches(&entry.title, album)
                    && entry
                        .artists
                        .iter()
                        .any(|credit| matches(&credit.name, artist))
            })
            .ok_or(StatusCode::NOT_FOUND)?;
        let release = provider
            .get_album(&entry.id)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let tracks: Vec<_> = release.tracks.into_iter().map(track_item).collect();
        let cover_art = release.cover_art_url.or(release.thumbnail_url)
            .or(entry.cover_art_url).or(entry.thumbnail_url);
        return Ok(Json(json!({"tracks": tracks, "coverArtUrl": cover_art})));
    }

    let entry = results
        .artists
        .into_iter()
        .find(|entry| matches(&entry.name, artist))
        .ok_or(StatusCode::NOT_FOUND)?;
    if args.releases {
        let releases = provider
            .get_artist_albums(&entry.id)
            .await
            .unwrap_or_default();
        let mut albums: Vec<_> = releases
            .into_iter()
            .filter(|album| matches!(album.album_type, None | Some(AlbumType::Album)))
            .map(|album| album.title)
            .take(24)
            .collect();
        if albums.is_empty() {
            albums = results
                .albums
                .into_iter()
                .filter(|album| {
                    album
                        .artists
                        .iter()
                        .any(|credit| matches(&credit.name, artist))
                })
                .map(|album| album.title)
                .collect();
        }
        return Ok(Json(json!({"albums": albums})));
    }

    let search_image = entry
        .image_url
        .clone()
        .or_else(|| entry.thumbnail_url.clone());
    let detail = provider.get_artist(&entry.id).await.unwrap_or(entry);
    Ok(Json(
        json!({"image": detail.image_url.or(detail.thumbnail_url).or(search_image), "biography": detail.biography}),
    ))
}

async fn track(
    State(app): State<App>,
    Query(args): Query<TrackQuery>,
) -> Result<Json<Value>, StatusCode> {
    if !app.service.track_id(&args.id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let catalog = app.backend.catalog_provider().await?;
    catalog
        .provider()
        .get_track(&args.id)
        .await
        .map(track_item)
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

async fn playlist_response(provider: &dyn Provider, id: &str) -> Result<Value, StatusCode> {
    let playlist = provider
        .get_playlist(id)
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut tracks = playlist.tracks;
    let total = playlist.total_tracks.unwrap_or(tracks.len() as u32);
    // Spelare's get_playlist returns the first 100 entries. Advance by the
    // source page size since unavailable entries can be omitted by providers.
    let mut offset = 100;
    while offset < total {
        let page = provider
            .get_playlist_tracks(id, offset, 100)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        tracks.extend(page);
        offset += 100;
    }
    Ok(
        json!({"title": playlist.name, "info": playlist.description.unwrap_or_default(),
              "creator": playlist.creator.unwrap_or_else(|| provider.name().to_owned()),
              "tracks": tracks.into_iter().map(track_item).collect::<Vec<_>>()}),
    )
}

async fn tidal_playlist(
    State(app): State<App>,
    Query(args): Query<TrackQuery>,
) -> Result<Json<Value>, StatusCode> {
    if !matches!(app.service, Service::Tidal) || Uuid::parse_str(&args.id).is_err() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let catalog = app.backend.catalog_provider().await?;
    playlist_response(catalog.provider(), &args.id)
        .await
        .map(Json)
}

async fn browse(
    State(app): State<App>,
    Query(args): Query<BrowseQuery>,
) -> Result<Json<Value>, StatusCode> {
    if !matches!(app.service, Service::Spotify) || !app.service.track_id(&args.id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let catalog = app.backend.catalog_provider().await?;
    let provider = catalog.provider();
    let failure = |_| StatusCode::BAD_GATEWAY;
    let (title, tracks) = match args.kind.as_str() {
        "track" => {
            let track = provider.get_track(&args.id).await.map_err(failure)?;
            (track.title.clone(), vec![track])
        }
        "album" => {
            let album = provider.get_album(&args.id).await.map_err(failure)?;
            (album.title, album.tracks)
        }
        "artist" => {
            let artist = provider.get_artist(&args.id).await.map_err(failure)?;
            let tracks = provider
                .get_artist_top_tracks(&args.id)
                .await
                .map_err(failure)?;
            (artist.name, tracks)
        }
        "playlist" => return playlist_response(provider, &args.id).await.map(Json),
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    Ok(Json(
        json!({"title": title, "tracks": tracks.into_iter().map(track_item).collect::<Vec<_>>()}),
    ))
}

#[derive(Deserialize)]
struct SoundCloudLink {
    url: String,
}

async fn soundcloud_link(
    State(app): State<App>,
    Query(args): Query<SoundCloudLink>,
) -> Result<Json<Value>, StatusCode> {
    let url = reqwest::Url::parse(&args.url).map_err(|_| StatusCode::BAD_REQUEST)?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("soundcloud.com" | "www.soundcloud.com")
        )
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Backend::SoundCloud(provider) = app.backend.as_ref() else {
        return Err(StatusCode::NOT_FOUND);
    };
    provider
        .get_track_from_url(url.as_str())
        .await
        .map(track_item)
        .map(Json)
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

async fn credits(
    State(app): State<App>,
    Query(args): Query<TrackQuery>,
) -> Result<Json<Value>, StatusCode> {
    let Backend::Tidal(provider) = app.backend.as_ref() else {
        return Err(StatusCode::NOT_FOUND);
    };
    if !app.service.track_id(&args.id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let credits = provider.get_track_credits(&args.id).await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut rows = Vec::new();
    for credit in credits.credits {
        for contributor in credit.contributors {
            rows.push(json!({"role": credit.role, "name": contributor.name}));
        }
    }
    Ok(Json(json!({"credits": rows})))
}

fn youtube_media_url(value: &str) -> Result<reqwest::Url, StatusCode> {
    let url = reqwest::Url::parse(value).map_err(|_| StatusCode::BAD_GATEWAY)?;
    if url.scheme() != "https"
        || !url.host_str().is_some_and(|host| host.ends_with(".googlevideo.com"))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(StatusCode::BAD_GATEWAY);
    }
    Ok(url)
}

async fn playback(
    State(app): State<App>,
    Query(args): Query<TrackQuery>,
) -> Result<Json<Value>, StatusCode> {
    if !app.service.track_id(&args.id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let address = app.service.address();
    let url = match app.backend.as_ref() {
        Backend::Spotify(_) => format!("http://{address}/audio/{}/{}.wav", app.stream_key, args.id),
        Backend::YoutubeMusic(provider) => {
            let info = provider
                .get_track_stream_url_with_quality(&args.id)
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
            let url = youtube_media_url(&info.url)?;
            let key = Uuid::new_v4();
            let mut streams = app.youtube_streams.lock().await;
            if streams.len() == 16 {
                streams.pop_front();
            }
            streams.push_back(YoutubeStream {
                key,
                track_id: args.id,
                url,
                refresh: Arc::new(Mutex::new(())),
            });
            return Ok(Json(json!({
                "url": format!("http://{address}/youtube-audio/{key}"),
                "quality": info.quality_label,
                "durationMs": info.duration_ms,
            })));
        }
        Backend::SoundCloud(provider) => {
            let url = provider
                .get_track_stream_url(&args.id)
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
            return Ok(Json(json!({"url": url, "nativeHttp": true})));
        }
        Backend::Tidal(provider) => {
            let info = provider
                .get_track_playback_info(&args.id)
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
            let url = match info.source {
                TidalPlaybackSource::DirectUrl(url) => url,
                TidalPlaybackSource::DashManifest(xml) => {
                    let key = Uuid::new_v4();
                    let mut manifests = app.manifests.lock().await;
                    if manifests.len() == 16 {
                        manifests.pop_front();
                    }
                    manifests.push_back((key, xml));
                    format!("http://{address}/manifest/{key}.mpd")
                }
            };
            return Ok(Json(json!({
                "url": url,
                "quality": if info.display_quality == "MAX" {
                    "Hi-Res Lossless"
                } else {
                    &info.display_quality
                },
                "bitDepth": info.bit_depth,
                "sampleRate": info.sample_rate,
            })));
        }
    };
    Ok(Json(json!({"url": url})))
}

const YOUTUBE_CHUNK_BYTES: u64 = 512 * 1024;
const YOUTUBE_FALLBACK_CHUNK_BYTES: u64 = 64 * 1024;
const YOUTUBE_MIN_CHUNK_BYTES: u64 = 4 * 1024;

async fn youtube_chunk(
    client: &reqwest::Client,
    url: reqwest::Url,
    start: u64,
    end: u64,
) -> Result<(reqwest::Response, u64, u64), StatusCode> {
    let response = client
        .get(url)
        .header(header::RANGE, format!("bytes={start}-{end}"))
        .send()
        .await
        .map_err(|error| {
            eprintln!(
                "YouTube Music media request failed (connect: {}, timeout: {}).",
                error.is_connect(),
                error.is_timeout()
            );
            StatusCode::BAD_GATEWAY
        })?;
    if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
        return Err(response.status());
    }
    if response.status() != StatusCode::PARTIAL_CONTENT {
        eprintln!(
            "YouTube Music media server returned HTTP {} for a bounded range.",
            response.status().as_u16()
        );
        return Err(response.status());
    }
    let (span, length) = response
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("bytes "))
        .and_then(|value| value.split_once('/'))
        .ok_or_else(|| {
            eprintln!("YouTube Music media response did not include a valid Content-Range.");
            StatusCode::BAD_GATEWAY
        })?;
    let (first, last) = span.split_once('-').ok_or(StatusCode::BAD_GATEWAY)?;
    let last: u64 = last.parse().map_err(|_| StatusCode::BAD_GATEWAY)?;
    let length: u64 = length.parse().map_err(|_| StatusCode::BAD_GATEWAY)?;
    if first.parse().ok() != Some(start) || last < start || last > end || last >= length {
        return Err(StatusCode::BAD_GATEWAY);
    }
    Ok((response, last, length))
}

async fn youtube_bounded_chunk(
    client: &reqwest::Client,
    url: &reqwest::Url,
    start: u64,
    requested_end: u64,
    chunk_bytes: &mut u64,
) -> Result<(reqwest::Response, u64, u64), StatusCode> {
    let mut size = *chunk_bytes;
    loop {
        let end = requested_end.min(start.saturating_add(size - 1));
        let result = youtube_chunk(client, url.clone(), start, end).await;
        if result.is_ok() {
            *chunk_bytes = size;
            return result;
        }
        if !matches!(&result, Err(StatusCode::FORBIDDEN)) || end - start < YOUTUBE_MIN_CHUNK_BYTES {
            return result;
        }
        let smaller = (size / 4)
            .min(YOUTUBE_FALLBACK_CHUNK_BYTES)
            .min((end - start + 1) / 4)
            .max(YOUTUBE_MIN_CHUNK_BYTES);
        if smaller >= size || smaller >= end - start + 1 {
            return result;
        }
        size = smaller;
    }
}

async fn youtube_stream_chunk(
    app: &App,
    stream: &mut YoutubeStream,
    start: u64,
    end: u64,
    chunk_bytes: &mut u64,
) -> Result<(reqwest::Response, u64, u64), StatusCode> {
    let first = youtube_bounded_chunk(&app.media_client, &stream.url, start, end, chunk_bytes).await;
    match first {
        Err(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::GONE) => {
            let _refresh = stream.refresh.lock().await;
            let current = app.youtube_streams.lock().await.iter()
                .find(|entry| entry.key == stream.key)
                .map(|entry| entry.url.clone())
                .ok_or(StatusCode::NOT_FOUND)?;
            if current != stream.url {
                stream.url = current;
            } else if let Backend::YoutubeMusic(provider) = app.backend.as_ref() {
                let renewed = timeout(
                    Duration::from_secs(5),
                    provider.refresh_track_stream_url(&stream.track_id, stream.url.as_str()),
                )
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
                let renewed = youtube_media_url(&renewed.url)?;
                // Resuming a byte range requires the same encoded audio format.
                if stream.url.query_pairs().find(|(key, _)| key == "itag")
                    != renewed.query_pairs().find(|(key, _)| key == "itag")
                {
                    return Err(StatusCode::BAD_GATEWAY);
                }
                if let Some(entry) = app.youtube_streams.lock().await.iter_mut()
                    .find(|entry| entry.key == stream.key)
                {
                    entry.url = renewed.clone();
                }
                stream.url = renewed;
            } else {
                return first;
            }
        }
        Err(status) if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        _ => return first,
    }
    youtube_bounded_chunk(&app.media_client, &stream.url, start, end, chunk_bytes).await
}

async fn youtube_audio(
    State(app): State<App>,
    Path(key): Path<String>,
    request_headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let key = Uuid::parse_str(&key).map_err(|_| StatusCode::NOT_FOUND)?;
    let mut stream = app
        .youtube_streams
        .lock()
        .await
        .iter()
        .find(|stream| stream.key == key)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;
    let range = request_headers.get(header::RANGE);
    let (start, requested_end) = if let Some(range) = range {
        let (start, end) = range
            .to_str()
            .ok()
            .and_then(|value| value.strip_prefix("bytes="))
            .and_then(|value| value.split_once('-'))
            .ok_or(StatusCode::RANGE_NOT_SATISFIABLE)?;
        let start: u64 = start
            .parse()
            .map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?;
        let end = if end.is_empty() {
            u64::MAX
        } else {
            end.parse().map_err(|_| StatusCode::RANGE_NOT_SATISFIABLE)?
        };
        if end < start {
            return Err(StatusCode::RANGE_NOT_SATISFIABLE);
        }
        (start, end)
    } else {
        (0, u64::MAX)
    };

    // The CDN may reject unbounded Range requests. Fetch bounded ranges while
    // presenting VLC with one continuous, seekable HTTP resource.
    let mut chunk_bytes = YOUTUBE_CHUNK_BYTES;
    let (mut upstream, mut last, length) = youtube_stream_chunk(&app, &mut stream, start, requested_end, &mut chunk_bytes).await.map_err(|status| {
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            status
        } else {
            StatusCode::BAD_GATEWAY
        }
    })?;
    let end = requested_end.min(length - 1);
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let (sender, receiver) =
        tokio::sync::mpsc::channel::<Result<axum::body::Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        let mut next = start;
        let mut stalled = 0;
        while !sender.is_closed() && next <= end {
            match upstream.chunk().await {
                Ok(Some(data)) if data.len() as u64 <= last + 1 - next => {
                    next += data.len() as u64;
                    stalled = 0;
                    if sender.send(Ok(data)).await.is_err() {
                        return;
                    }
                    continue;
                }
                Ok(None) if next == last + 1 => {}
                _ => {
                    stalled += 1;
                    if stalled > 2 {
                        break;
                    }
                }
            }
            match youtube_stream_chunk(&app, &mut stream, next, end, &mut chunk_bytes).await {
                Ok((response, next_last, total)) if total == length => {
                    upstream = response;
                    last = next_last;
                }
                _ => break,
            }
        }
        if next > end {
            return;
        }
        let _ = sender
            .send(Err(std::io::Error::other(
                "YouTube Music audio stream interrupted",
            )))
            .await;
    });

    let mut response = Response::builder()
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, end - start + 1);
    if range.is_some() {
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{length}"),
        );
    }
    if let Some(content_type) = content_type {
        response = response.header(header::CONTENT_TYPE, content_type);
    }
    response
        .body(Body::from_stream(
            tokio_stream::wrappers::ReceiverStream::new(receiver),
        ))
        .map_err(|_| StatusCode::BAD_GATEWAY)
}

async fn manifest(
    State(app): State<App>,
    Path(file): Path<String>,
) -> Result<Response, StatusCode> {
    let key = file
        .strip_suffix(".mpd")
        .and_then(|key| Uuid::parse_str(key).ok())
        .ok_or(StatusCode::NOT_FOUND)?;
    let manifests = app.manifests.lock().await;
    let (_, xml) = manifests
        .iter()
        .find(|(entry, _)| *entry == key)
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((
        [(header::CONTENT_TYPE, "application/dash+xml")],
        xml.clone(),
    )
        .into_response())
}

fn arguments() -> Option<(Service, String)> {
    let mut args = env::args().skip(1);
    let first = args.next()?;
    let service = if first == "--service" {
        return Some((Service::from_name(&args.next()?)?, args.next()?));
    } else {
        let exe = env::current_exe().ok()?;
        Service::from_name(exe.file_stem()?.to_str()?)?
    };
    Some((service, first))
}

fn cache_dir(service: Service) -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    let path = base
        .join("tomahawk-resolvers")
        .join("spelare")
        .join(service.cache_name());
    if matches!(service, Service::Spotify) {
        if let Some(client_id) = spelare_providers::oauth::configured_client_id() {
            return Some(path.join("clients").join(client_id));
        }
    }
    Some(path)
}

fn private_cache(path: &FilePath) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("charts-catalog") => {
            let catalog = charts::ChartCatalog::default();
            if serde_json::to_writer(io::stdout().lock(), &catalog).is_err() {
                std::process::exit(1);
            }
            return;
        }
        Some("charts-fetch") => {
            let Some(id) = args.next() else {
                std::process::exit(1);
            };
            let mut segments = id.split(':');
            let source_id = segments.next().unwrap_or_default();
            let path: Vec<_> = segments.map(str::to_owned).collect();
            let catalog = charts::ChartCatalog::default();
            let Some(leaf) = catalog
                .source_by_id(source_id)
                .filter(|source| source.resolved_path(&path) == path)
                .and_then(|source| source.leaf_for_path(&path))
            else {
                std::process::exit(1);
            };
            match charts::ChartService::new().fetch(&leaf.request).await {
                Ok(page) => {
                    if serde_json::to_writer(io::stdout().lock(), &page).is_err() {
                        std::process::exit(1);
                    }
                }
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }

    let Some((service, command)) = arguments() else {
        std::process::exit(1)
    };
    if command == "check" {
        return;
    }
    let Some(cache) = cache_dir(service) else {
        std::process::exit(1)
    };
    if private_cache(&cache).is_err() {
        std::process::exit(1);
    }
    let mut backend = Backend::new(service, cache);
    if command == "login" || command == "login-json" {
        if let Err(code) = backend.login().await {
            std::process::exit(code);
        }
        return;
    }
    if command == "managed-serve" {
        std::thread::spawn(|| {
            let _ = io::stdin().read(&mut [0]);
            std::process::exit(0);
        });
    } else if command != "serve" {
        std::process::exit(1);
    }
    if !matches!(
        timeout(Duration::from_secs(30), backend.restore()).await,
        Ok(true)
    ) {
        std::process::exit(2);
    }
    let audio = spotify_audio::Output::default();
    if let Backend::Spotify(provider) = &mut backend {
        provider.get_mut().set_resolver_sink(audio.sink());
    }
    let app = App {
        service,
        backend: Arc::new(backend),
        background_search: Arc::new(Mutex::new(())),
        playback_query: watch::channel(String::new()).0,
        audio,
        stream_key: Uuid::new_v4(),
        manifests: Arc::new(Mutex::new(VecDeque::new())),
        youtube_streams: Arc::new(Mutex::new(VecDeque::new())),
        media_client: reqwest::Client::builder()
            .http1_only()
            .user_agent("Mozilla/5.0")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(15))
            .build()
            .expect("media transport client"),
    };
    let router = Router::new()
        .route("/search", get(search))
        .route("/prioritize", get(prioritize))
        .route("/catalog", get(catalog))
        .route("/track", get(track))
        .route("/credits", get(credits))
        .route("/soundcloud-link", get(soundcloud_link))
        .route("/playlist", get(tidal_playlist))
        .route("/playlist-sync", post(playlist_sync::request))
        .route("/browse", get(browse))
        .route("/playback", get(playback))
        .route("/manifest/{file}", get(manifest))
        .route("/youtube-audio/{key}", get(youtube_audio))
        .route("/audio/{key}/{file}", get(spotify_audio::stream))
        .layer(middleware::from_fn_with_state(app.clone(), local_request))
        .with_state(app);
    let Ok(listener) = TcpListener::bind(service.address()).await else {
        std::process::exit(1)
    };
    println!("READY");
    if axum::serve(listener, router).await.is_err() {
        std::process::exit(1);
    }
}
