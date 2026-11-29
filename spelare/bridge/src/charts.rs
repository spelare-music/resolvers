#![allow(deprecated)]

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

use spelare_core::{Album, Artist, ArtistSummary, Error, Result, Track};

const APPLE_RSS_BASE_URL: &str = "https://rss.marketingtools.apple.com/api/v2";
const DEEZER_API_URL: &str = "https://api.deezer.com";
const LASTFM_API_KEY: &str = "b25b959554ed76058ac220b7b2e0a026";
const LASTFM_API_URL: &str = "https://ws.audioscrobbler.com/2.0/";
const LISTENBRAINZ_API_URL: &str = "https://api.listenbrainz.org/1/stats/sitewide";
const USER_AGENT: &str = "Spelare/1.0 (https://github.com/jnylen/spelare-music)";
const DEFAULT_CHART_LIMIT: usize = 50;
const LASTFM_PLACEHOLDER_IMAGE_ID: &str = "2a96cbd8b46e442fc41c2b86b821562f";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum ChartSource {
    #[serde(rename = "lastfm")]
    LastFm,
    #[serde(rename = "listenbrainz")]
    ListenBrainz,
    #[serde(rename = "apple_music")]
    AppleMusic,
    #[serde(rename = "deezer")]
    Deezer,
}

impl ChartSource {
    pub fn id(self) -> &'static str {
        match self {
            Self::LastFm => "lastfm",
            Self::ListenBrainz => "listenbrainz",
            Self::AppleMusic => "apple_music",
            Self::Deezer => "deezer",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::LastFm => "Last.fm",
            Self::ListenBrainz => "ListenBrainz",
            Self::AppleMusic => "Apple Music",
            Self::Deezer => "Deezer",
        }
    }
}

impl fmt::Display for ChartSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChartEntityKind {
    Tracks,
    Albums,
    Artists,
}

impl ChartEntityKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tracks => "Tracks",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChartFilterKind {
    Scope,
    Country,
    Type,
    Chart,
    Range,
}

impl ChartFilterKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Scope => "Scope",
            Self::Country => "Country",
            Self::Type => "Type",
            Self::Chart => "Chart",
            Self::Range => "Range",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChartScope {
    Global,
    Country,
}

impl ChartScope {
    pub fn id(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Country => "country",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Country => "Country",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChartRange {
    ThisWeek,
    ThisMonth,
    AllTime,
}

impl ChartRange {
    pub fn id(self) -> &'static str {
        match self {
            Self::ThisWeek => "this_week",
            Self::ThisMonth => "this_month",
            Self::AllTime => "all_time",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ThisWeek => "This Week",
            Self::ThisMonth => "This Month",
            Self::AllTime => "All Time",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum LastFmChartKind {
    TopTracks,
    TopArtists,
}

impl LastFmChartKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::TopTracks => "top_tracks",
            Self::TopArtists => "top_artists",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TopTracks => "Top Tracks",
            Self::TopArtists => "Top Artists",
        }
    }

    pub fn entity_kind(self) -> ChartEntityKind {
        match self {
            Self::TopTracks => ChartEntityKind::Tracks,
            Self::TopArtists => ChartEntityKind::Artists,
        }
    }

    fn method(self, scope: ChartScope) -> &'static str {
        match (self, scope) {
            (Self::TopTracks, ChartScope::Global) => "chart.gettoptracks",
            (Self::TopArtists, ChartScope::Global) => "chart.gettopartists",
            (Self::TopTracks, ChartScope::Country) => "geo.gettoptracks",
            (Self::TopArtists, ChartScope::Country) => "geo.gettopartists",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ListenBrainzChartType {
    Recordings,
    Releases,
    Artists,
}

impl ListenBrainzChartType {
    pub fn id(self) -> &'static str {
        match self {
            Self::Recordings => "tracks",
            Self::Releases => "albums",
            Self::Artists => "artists",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Recordings => "Tracks",
            Self::Releases => "Albums",
            Self::Artists => "Artists",
        }
    }

    fn api_segment(self) -> &'static str {
        match self {
            Self::Recordings => "recordings",
            Self::Releases => "releases",
            Self::Artists => "artists",
        }
    }

    pub fn entity_kind(self) -> ChartEntityKind {
        match self {
            Self::Recordings => ChartEntityKind::Tracks,
            Self::Releases => ChartEntityKind::Albums,
            Self::Artists => ChartEntityKind::Artists,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum AppleChartType {
    Songs,
    Albums,
}

impl AppleChartType {
    pub fn id(self) -> &'static str {
        match self {
            Self::Songs => "songs",
            Self::Albums => "albums",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Songs => "Songs",
            Self::Albums => "Albums",
        }
    }

    fn feed_path(self) -> &'static str {
        match self {
            Self::Songs => "songs",
            Self::Albums => "albums",
        }
    }

    pub fn entity_kind(self) -> ChartEntityKind {
        match self {
            Self::Songs => ChartEntityKind::Tracks,
            Self::Albums => ChartEntityKind::Albums,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum DeezerChartType {
    Tracks,
    Albums,
    Artists,
}

impl DeezerChartType {
    pub fn id(self) -> &'static str {
        match self {
            Self::Tracks => "tracks",
            Self::Albums => "albums",
            Self::Artists => "artists",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tracks => "Tracks",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
        }
    }

    fn api_segment(self) -> &'static str {
        self.id()
    }

    pub fn entity_kind(self) -> ChartEntityKind {
        match self {
            Self::Tracks => ChartEntityKind::Tracks,
            Self::Albums => ChartEntityKind::Albums,
            Self::Artists => ChartEntityKind::Artists,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChartRequest {
    LastFm {
        scope: ChartScope,
        chart: LastFmChartKind,
        country: Option<String>,
        limit: usize,
    },
    ListenBrainz {
        range: ChartRange,
        chart_type: ListenBrainzChartType,
        count: usize,
    },
    AppleMusic {
        country_code: String,
        chart_type: AppleChartType,
        limit: usize,
    },
    Deezer {
        chart_type: DeezerChartType,
        limit: usize,
    },
}

impl ChartRequest {
    pub fn source(&self) -> ChartSource {
        match self {
            Self::LastFm { .. } => ChartSource::LastFm,
            Self::ListenBrainz { .. } => ChartSource::ListenBrainz,
            Self::AppleMusic { .. } => ChartSource::AppleMusic,
            Self::Deezer { .. } => ChartSource::Deezer,
        }
    }

    pub fn entity_kind(&self) -> ChartEntityKind {
        match self {
            Self::LastFm { chart, .. } => chart.entity_kind(),
            Self::ListenBrainz { chart_type, .. } => chart_type.entity_kind(),
            Self::AppleMusic { chart_type, .. } => chart_type.entity_kind(),
            Self::Deezer { chart_type, .. } => chart_type.entity_kind(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartCatalog {
    pub default_source_id: String,
    pub sources: Vec<ChartSourceCatalog>,
}

impl Default for ChartCatalog {
    fn default() -> Self {
        build_chart_catalog()
    }
}

impl ChartCatalog {
    pub fn source_by_id(&self, source_id: &str) -> Option<&ChartSourceCatalog> {
        self.sources
            .iter()
            .find(|source| source.source.id() == source_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartSourceCatalog {
    pub source: ChartSource,
    pub label: String,
    pub root_filter: ChartFilterKind,
    pub root_nodes: Vec<ChartFilterNode>,
    pub default_path: Vec<String>,
}

impl ChartSourceCatalog {
    pub fn resolved_path(&self, candidate: &[String]) -> Vec<String> {
        complete_path(&self.root_nodes, candidate, &self.default_path, 0, None).unwrap_or_default()
    }

    pub fn leaf_for_path(&self, candidate: &[String]) -> Option<&ChartLeaf> {
        let resolved_path = self.resolved_path(candidate);
        let mut current_nodes = self.root_nodes.as_slice();

        for segment in &resolved_path {
            let node = current_nodes.iter().find(|node| node.id == *segment)?;
            match &node.kind {
                ChartFilterNodeKind::Branch { children, .. } => current_nodes = children.as_slice(),
                ChartFilterNodeKind::Leaf(leaf) => return Some(leaf),
            }
        }

        None
    }

    pub fn path_labels(&self, candidate: &[String]) -> Vec<String> {
        let resolved_path = self.resolved_path(candidate);
        let mut current_nodes = self.root_nodes.as_slice();
        let mut labels = Vec::new();

        for segment in &resolved_path {
            let Some(node) = current_nodes.iter().find(|node| node.id == *segment) else {
                break;
            };
            labels.push(node.label.clone());
            if let ChartFilterNodeKind::Branch { children, .. } = &node.kind {
                current_nodes = children.as_slice();
            }
        }

        labels
    }

    pub fn visible_levels(&self, candidate: &[String]) -> Vec<ChartVisibleLevel> {
        let resolved_path = self.resolved_path(candidate);
        if self.root_nodes.is_empty() {
            return Vec::new();
        }

        let mut levels = Vec::new();
        let mut current_filter = self.root_filter;
        let mut current_nodes = self.root_nodes.as_slice();
        let mut depth = 0;

        loop {
            let selected_id = resolved_path.get(depth).cloned();
            levels.push(ChartVisibleLevel {
                kind: current_filter,
                selected_id: selected_id.clone(),
                options: current_nodes
                    .iter()
                    .map(|node| ChartOption {
                        id: node.id.clone(),
                        label: node.label.clone(),
                    })
                    .collect(),
            });

            let Some(selected_id) = selected_id else {
                break;
            };
            let Some(selected_node) = current_nodes.iter().find(|node| node.id == selected_id)
            else {
                break;
            };

            match &selected_node.kind {
                ChartFilterNodeKind::Branch {
                    next_filter,
                    children,
                    ..
                } => {
                    current_filter = *next_filter;
                    current_nodes = children.as_slice();
                    depth += 1;
                }
                ChartFilterNodeKind::Leaf(_) => break,
            }
        }

        levels
    }

    pub fn select_path(
        &self,
        candidate: &[String],
        level_index: usize,
        option_id: &str,
    ) -> Vec<String> {
        let mut next_candidate = self.resolved_path(candidate);
        if next_candidate.len() > level_index {
            next_candidate[level_index] = option_id.to_string();
            next_candidate.truncate(level_index + 1);
        } else {
            next_candidate.push(option_id.to_string());
        }

        self.resolved_path(&next_candidate)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartVisibleLevel {
    pub kind: ChartFilterKind,
    pub selected_id: Option<String>,
    pub options: Vec<ChartOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChartOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartFilterNode {
    pub id: String,
    pub label: String,
    pub kind: ChartFilterNodeKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ChartFilterNodeKind {
    Branch {
        next_filter: ChartFilterKind,
        children: Vec<ChartFilterNode>,
        default_child_id: Option<String>,
    },
    Leaf(ChartLeaf),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartLeaf {
    pub request: ChartRequest,
    pub entity_kind: ChartEntityKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartPage {
    pub source: ChartSource,
    pub title: String,
    pub subtitle: Option<String>,
    pub request: ChartRequest,
    pub items: ChartPageItems,
}

impl ChartPage {
    pub fn entity_kind(&self) -> ChartEntityKind {
        self.items.entity_kind()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ChartPageItems {
    Tracks(Vec<ChartTrackItem>),
    Albums(Vec<ChartAlbumItem>),
    Artists(Vec<ChartArtistItem>),
}

impl ChartPageItems {
    pub fn entity_kind(&self) -> ChartEntityKind {
        match self {
            Self::Tracks(_) => ChartEntityKind::Tracks,
            Self::Albums(_) => ChartEntityKind::Albums,
            Self::Artists(_) => ChartEntityKind::Artists,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartTrackItem {
    pub rank: usize,
    pub title: String,
    pub artist_name: String,
    pub artist_mbid: Option<String>,
    pub album_title: Option<String>,
    pub album_mbid: Option<String>,
    pub duration_ms: Option<u64>,
    pub recording_mbid: Option<String>,
    pub isrc: Option<String>,
    pub cover_art_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub source_url: Option<String>,
}

impl ChartTrackItem {
    pub fn to_track(&self, source: ChartSource) -> Track {
        Track {
            id: self
                .recording_mbid
                .clone()
                .or_else(|| self.source_url.clone())
                .unwrap_or_else(|| format!("{}:{}:{}", source.id(), self.artist_name, self.title)),
            title: self.title.clone(),
            artists: vec![ArtistSummary {
                name: self.artist_name.clone(),
                id: self.artist_mbid.clone(),
            }],
            album: self.album_title.clone().unwrap_or_default(),
            album_id: self.album_mbid.clone(),
            duration: Duration::from_millis(self.duration_ms.unwrap_or(0)),
            mbid: self.recording_mbid.clone(),
            isrc: self.isrc.clone(),
            available_providers: Vec::new(),
            local_track_id: None,
            provider: source.label().to_string(),
            cover_art_url: self
                .cover_art_url
                .clone()
                .or_else(|| self.thumbnail_url.clone()),
            is_liked: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartAlbumItem {
    pub rank: usize,
    pub title: String,
    pub artist_name: String,
    pub artist_mbid: Option<String>,
    pub release_mbid: Option<String>,
    pub cover_art_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub source_url: Option<String>,
    pub year: Option<String>,
}

impl ChartAlbumItem {
    pub fn to_album(&self, source: ChartSource) -> Album {
        Album {
            id: self
                .release_mbid
                .clone()
                .or_else(|| self.source_url.clone())
                .unwrap_or_else(|| format!("{}:{}:{}", source.id(), self.artist_name, self.title)),
            title: self.title.clone(),
            artists: vec![ArtistSummary {
                name: self.artist_name.clone(),
                id: self.artist_mbid.clone(),
            }],
            cover_art_url: self.cover_art_url.clone(),
            thumbnail_url: self
                .thumbnail_url
                .clone()
                .or_else(|| self.cover_art_url.clone()),
            tracks: Vec::new(),
            mbid: self.release_mbid.clone(),
            available_providers: Vec::new(),
            provider: source.label().to_string(),
            year: self.year.clone(),
            description: None,
            album_type: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChartArtistItem {
    pub rank: usize,
    pub name: String,
    pub mbid: Option<String>,
    pub image_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub source_url: Option<String>,
}

impl ChartArtistItem {
    pub fn to_artist(&self, source: ChartSource) -> Artist {
        Artist {
            id: self
                .mbid
                .clone()
                .or_else(|| self.source_url.clone())
                .unwrap_or_else(|| format!("{}:{}", source.id(), self.name)),
            name: self.name.clone(),
            image_url: self.image_url.clone(),
            thumbnail_url: self
                .thumbnail_url
                .clone()
                .or_else(|| self.image_url.clone()),
            mbid: self.mbid.clone(),
            available_providers: Vec::new(),
            provider: source.label().to_string(),
            biography: None,
            is_followed: false,
            lastfm: None,
        }
    }
}

pub struct ChartService {
    client: reqwest::Client,
}

impl ChartService {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self { client }
    }

    pub fn catalog(&self) -> ChartCatalog {
        ChartCatalog::default()
    }

    pub async fn fetch(&self, request: &ChartRequest) -> Result<ChartPage> {
        match request {
            ChartRequest::LastFm {
                scope,
                chart,
                country,
                limit,
            } => {
                self.fetch_lastfm_chart(*scope, *chart, country.as_deref(), *limit)
                    .await
            }
            ChartRequest::ListenBrainz {
                range,
                chart_type,
                count,
            } => {
                self.fetch_listenbrainz_chart(*range, *chart_type, *count)
                    .await
            }
            ChartRequest::AppleMusic {
                country_code,
                chart_type,
                limit,
            } => {
                self.fetch_apple_chart(country_code, *chart_type, *limit)
                    .await
            }
            ChartRequest::Deezer { chart_type, limit } => {
                self.fetch_deezer_chart(*chart_type, *limit).await
            }
        }
    }

    async fn fetch_lastfm_chart(
        &self,
        scope: ChartScope,
        chart: LastFmChartKind,
        country: Option<&str>,
        limit: usize,
    ) -> Result<ChartPage> {
        let method = chart.method(scope);

        let mut query = vec![
            ("method", method.to_string()),
            ("api_key", LASTFM_API_KEY.to_string()),
            ("format", "json".to_string()),
            ("limit", limit.to_string()),
        ];

        if let Some(country) = country {
            query.push(("country", country.to_string()));
        }

        match chart.entity_kind() {
            ChartEntityKind::Tracks => {
                let response = self
                    .client
                    .get(LASTFM_API_URL)
                    .query(&query)
                    .send()
                    .await
                    .map_err(|error| Error::Network(error.to_string()))?;

                if !response.status().is_success() {
                    return Err(Error::Network(format!(
                        "Last.fm API returned {}",
                        response.status()
                    )));
                }

                let payload: LastFmTracksResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;
                payload.into_result()?;

                let title = chart.label().to_string();
                let subtitle = match scope {
                    ChartScope::Global => Some("Global chart".to_string()),
                    ChartScope::Country => country.map(|country| format!("{}", country)),
                };

                Ok(ChartPage {
                    source: ChartSource::LastFm,
                    title,
                    subtitle,
                    request: ChartRequest::LastFm {
                        scope,
                        chart,
                        country: country.map(ToOwned::to_owned),
                        limit,
                    },
                    items: ChartPageItems::Tracks(
                        payload
                            .tracks
                            .track
                            .into_iter()
                            .enumerate()
                            .map(|(index, track)| ChartTrackItem {
                                rank: index + 1,
                                title: track.name,
                                artist_name: track.artist.name,
                                artist_mbid: track.artist.mbid.filter(|value| !value.is_empty()),
                                album_title: None,
                                album_mbid: None,
                                duration_ms: track.duration.and_then(parse_lastfm_duration_ms),
                                recording_mbid: track.mbid.filter(|value| !value.is_empty()),
                                isrc: None,
                                cover_art_url: pick_lastfm_image(track.image.as_ref()),
                                thumbnail_url: pick_lastfm_image(track.image.as_ref()),
                                source_url: track.url,
                            })
                            .collect(),
                    ),
                })
            }
            ChartEntityKind::Artists => {
                let response = self
                    .client
                    .get(LASTFM_API_URL)
                    .query(&query)
                    .send()
                    .await
                    .map_err(|error| Error::Network(error.to_string()))?;

                if !response.status().is_success() {
                    return Err(Error::Network(format!(
                        "Last.fm API returned {}",
                        response.status()
                    )));
                }

                let subtitle = match scope {
                    ChartScope::Global => Some("Global chart".to_string()),
                    ChartScope::Country => country.map(ToOwned::to_owned),
                };
                let title = chart.label().to_string();

                let artists = if scope == ChartScope::Global {
                    let payload: LastFmGlobalArtistsResponse = response
                        .json()
                        .await
                        .map_err(|error| Error::Serialization(error.to_string()))?;
                    payload.into_result()?;
                    payload.artists.artist
                } else {
                    let payload: LastFmGeoArtistsResponse = response
                        .json()
                        .await
                        .map_err(|error| Error::Serialization(error.to_string()))?;
                    payload.into_result()?;
                    payload.topartists.artist
                };

                Ok(ChartPage {
                    source: ChartSource::LastFm,
                    title,
                    subtitle,
                    request: ChartRequest::LastFm {
                        scope,
                        chart,
                        country: country.map(ToOwned::to_owned),
                        limit,
                    },
                    items: ChartPageItems::Artists(
                        artists
                            .into_iter()
                            .enumerate()
                            .map(|(index, artist)| ChartArtistItem {
                                rank: index + 1,
                                name: artist.name,
                                mbid: artist.mbid.filter(|value| !value.is_empty()),
                                image_url: pick_lastfm_image(artist.image.as_ref()),
                                thumbnail_url: pick_lastfm_image(artist.image.as_ref()),
                                source_url: artist.url,
                            })
                            .collect(),
                    ),
                })
            }
            ChartEntityKind::Albums => Err(Error::NotSupported(
                "Last.fm album charts are not available".to_string(),
            )),
        }
    }

    async fn fetch_listenbrainz_chart(
        &self,
        range: ChartRange,
        chart_type: ListenBrainzChartType,
        count: usize,
    ) -> Result<ChartPage> {
        let url = format!("{}/{}", LISTENBRAINZ_API_URL, chart_type.api_segment());

        let response = self
            .client
            .get(url)
            .query(&[
                ("count", count.to_string()),
                ("range", range.id().to_string()),
            ])
            .send()
            .await
            .map_err(|error| Error::Network(error.to_string()))?;

        if !response.status().is_success() {
            return Err(Error::ListenBrainzApi(format!(
                "ListenBrainz API returned {}",
                response.status()
            )));
        }

        let title = chart_type.label().to_string();
        let subtitle = Some(range.label().to_string());

        match chart_type {
            ListenBrainzChartType::Recordings => {
                let payload: ListenBrainzRecordingsResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;

                Ok(ChartPage {
                    source: ChartSource::ListenBrainz,
                    title,
                    subtitle,
                    request: ChartRequest::ListenBrainz {
                        range,
                        chart_type,
                        count,
                    },
                    items: ChartPageItems::Tracks(
                        payload
                            .payload
                            .recordings
                            .into_iter()
                            .enumerate()
                            .map(|(index, item)| ChartTrackItem {
                                rank: index + 1,
                                title: item.track_name,
                                artist_name: item.artist_name,
                                artist_mbid: item.artist_mbids.first().cloned(),
                                album_title: item.release_name,
                                album_mbid: item.release_mbid.clone(),
                                duration_ms: None,
                                recording_mbid: item.recording_mbid.clone(),
                                isrc: None,
                                cover_art_url: cover_art_url(
                                    item.caa_release_mbid
                                        .as_ref()
                                        .or(item.release_mbid.as_ref())
                                        .map(|value| value.as_str()),
                                    500,
                                ),
                                thumbnail_url: cover_art_url(
                                    item.caa_release_mbid
                                        .as_ref()
                                        .or(item.release_mbid.as_ref())
                                        .map(|value| value.as_str()),
                                    250,
                                ),
                                source_url: item.recording_mbid.clone().as_ref().map(|mbid| {
                                    format!("https://musicbrainz.org/recording/{}", mbid)
                                }),
                            })
                            .collect(),
                    ),
                })
            }
            ListenBrainzChartType::Releases => {
                let payload: ListenBrainzReleasesResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;

                Ok(ChartPage {
                    source: ChartSource::ListenBrainz,
                    title,
                    subtitle,
                    request: ChartRequest::ListenBrainz {
                        range,
                        chart_type,
                        count,
                    },
                    items: ChartPageItems::Albums(
                        payload
                            .payload
                            .releases
                            .into_iter()
                            .enumerate()
                            .map(|(index, item)| ChartAlbumItem {
                                rank: index + 1,
                                title: item.release_name,
                                artist_name: item.artist_name,
                                artist_mbid: item.artist_mbids.first().cloned(),
                                release_mbid: item.release_mbid.clone(),
                                cover_art_url: cover_art_url(
                                    item.caa_release_mbid
                                        .as_ref()
                                        .or(item.release_mbid.as_ref())
                                        .map(|value| value.as_str()),
                                    500,
                                ),
                                thumbnail_url: cover_art_url(
                                    item.caa_release_mbid
                                        .as_ref()
                                        .or(item.release_mbid.as_ref())
                                        .map(|value| value.as_str()),
                                    250,
                                ),
                                source_url: item.release_mbid.as_ref().map(|mbid| {
                                    format!("https://musicbrainz.org/release/{}", mbid)
                                }),
                                year: None,
                            })
                            .collect(),
                    ),
                })
            }
            ListenBrainzChartType::Artists => {
                let payload: ListenBrainzArtistsResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;

                Ok(ChartPage {
                    source: ChartSource::ListenBrainz,
                    title,
                    subtitle,
                    request: ChartRequest::ListenBrainz {
                        range,
                        chart_type,
                        count,
                    },
                    items: ChartPageItems::Artists(
                        payload
                            .payload
                            .artists
                            .into_iter()
                            .enumerate()
                            .map(|(index, item)| ChartArtistItem {
                                rank: index + 1,
                                name: item.artist_name,
                                mbid: item.artist_mbid.clone(),
                                image_url: None,
                                thumbnail_url: None,
                                source_url: item
                                    .artist_mbid
                                    .clone()
                                    .as_ref()
                                    .map(|mbid| format!("https://musicbrainz.org/artist/{}", mbid)),
                            })
                            .collect(),
                    ),
                })
            }
        }
    }

    async fn fetch_apple_chart(
        &self,
        country_code: &str,
        chart_type: AppleChartType,
        limit: usize,
    ) -> Result<ChartPage> {
        let normalized_country = country_code.to_lowercase();
        let url = format!(
            "{}/{}/music/most-played/{}/{}.json",
            APPLE_RSS_BASE_URL,
            normalized_country,
            supported_apple_limit(limit),
            chart_type.feed_path()
        );

        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| Error::Network(error.to_string()))?;

        if !response.status().is_success() {
            return Err(Error::Network(format!(
                "Apple Music charts returned {}",
                response.status()
            )));
        }

        let payload: AppleFeedResponse = response
            .json()
            .await
            .map_err(|error| Error::Serialization(error.to_string()))?;
        let country_label = country_name_for_code(&normalized_country)
            .unwrap_or_else(|| normalized_country.to_uppercase());

        match chart_type {
            AppleChartType::Songs => Ok(ChartPage {
                source: ChartSource::AppleMusic,
                title: "Most Played Songs".to_string(),
                subtitle: Some(country_label),
                request: ChartRequest::AppleMusic {
                    country_code: normalized_country,
                    chart_type,
                    limit,
                },
                items: ChartPageItems::Tracks(
                    payload
                        .feed
                        .results
                        .into_iter()
                        .enumerate()
                        .map(|(index, item)| ChartTrackItem {
                            rank: index + 1,
                            title: item.name,
                            artist_name: item.artist_name,
                            artist_mbid: None,
                            album_title: None,
                            album_mbid: None,
                            duration_ms: None,
                            recording_mbid: None,
                            isrc: None,
                            cover_art_url: item.artwork_url_100.clone(),
                            thumbnail_url: item.artwork_url_100,
                            source_url: Some(item.url),
                        })
                        .collect(),
                ),
            }),
            AppleChartType::Albums => Ok(ChartPage {
                source: ChartSource::AppleMusic,
                title: "Most Played Albums".to_string(),
                subtitle: Some(country_label),
                request: ChartRequest::AppleMusic {
                    country_code: normalized_country,
                    chart_type,
                    limit,
                },
                items: ChartPageItems::Albums(
                    payload
                        .feed
                        .results
                        .into_iter()
                        .enumerate()
                        .map(|(index, item)| ChartAlbumItem {
                            rank: index + 1,
                            title: item.name,
                            artist_name: item.artist_name,
                            artist_mbid: None,
                            release_mbid: None,
                            cover_art_url: item.artwork_url_100.clone(),
                            thumbnail_url: item.artwork_url_100,
                            source_url: Some(item.url),
                            year: item.release_date,
                        })
                        .collect(),
                ),
            }),
        }
    }

    async fn fetch_deezer_chart(
        &self,
        chart_type: DeezerChartType,
        limit: usize,
    ) -> Result<ChartPage> {
        let url = format!(
            "{}/chart/0/{}?limit={}",
            DEEZER_API_URL,
            chart_type.api_segment(),
            limit
        );

        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| Error::Network(error.to_string()))?;

        if !response.status().is_success() {
            return Err(Error::Network(format!(
                "Deezer charts returned {}",
                response.status()
            )));
        }

        match chart_type {
            DeezerChartType::Tracks => {
                let payload: DeezerTrackChartResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;

                Ok(ChartPage {
                    source: ChartSource::Deezer,
                    title: "Top Tracks".to_string(),
                    subtitle: Some("Global chart".to_string()),
                    request: ChartRequest::Deezer { chart_type, limit },
                    items: ChartPageItems::Tracks(
                        payload
                            .data
                            .into_iter()
                            .enumerate()
                            .map(|(index, item)| ChartTrackItem {
                                rank: index + 1,
                                title: item.title,
                                artist_name: item.artist.name,
                                artist_mbid: None,
                                album_title: Some(item.album.title),
                                album_mbid: None,
                                duration_ms: Some(item.duration.saturating_mul(1000)),
                                recording_mbid: None,
                                isrc: None,
                                cover_art_url: item
                                    .album
                                    .cover_big
                                    .or(item.album.cover_medium.clone()),
                                thumbnail_url: item.album.cover_medium,
                                source_url: Some(item.link),
                            })
                            .collect(),
                    ),
                })
            }
            DeezerChartType::Albums => {
                let payload: DeezerAlbumChartResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;

                Ok(ChartPage {
                    source: ChartSource::Deezer,
                    title: "Top Albums".to_string(),
                    subtitle: Some("Global chart".to_string()),
                    request: ChartRequest::Deezer { chart_type, limit },
                    items: ChartPageItems::Albums(
                        payload
                            .data
                            .into_iter()
                            .enumerate()
                            .map(|(index, item)| ChartAlbumItem {
                                rank: index + 1,
                                title: item.title,
                                artist_name: item.artist.name,
                                artist_mbid: None,
                                release_mbid: None,
                                cover_art_url: item.cover_big.or(item.cover_medium.clone()),
                                thumbnail_url: item.cover_medium,
                                source_url: Some(item.link),
                                year: None,
                            })
                            .collect(),
                    ),
                })
            }
            DeezerChartType::Artists => {
                let payload: DeezerArtistChartResponse = response
                    .json()
                    .await
                    .map_err(|error| Error::Serialization(error.to_string()))?;

                Ok(ChartPage {
                    source: ChartSource::Deezer,
                    title: "Top Artists".to_string(),
                    subtitle: Some("Global chart".to_string()),
                    request: ChartRequest::Deezer { chart_type, limit },
                    items: ChartPageItems::Artists(
                        payload
                            .data
                            .into_iter()
                            .enumerate()
                            .map(|(index, item)| ChartArtistItem {
                                rank: index + 1,
                                name: item.name,
                                mbid: None,
                                image_url: item.picture_big.or(item.picture_medium.clone()),
                                thumbnail_url: item.picture_medium,
                                source_url: Some(item.link),
                            })
                            .collect(),
                    ),
                })
            }
        }
    }
}

impl Default for ChartService {
    fn default() -> Self {
        Self::new()
    }
}

fn build_chart_catalog() -> ChartCatalog {
    let countries = chart_countries();
    let lastfm_country_nodes = countries
        .iter()
        .map(|country| ChartFilterNode {
            id: country.code.to_string(),
            label: country.name.to_string(),
            kind: ChartFilterNodeKind::Branch {
                next_filter: ChartFilterKind::Type,
                default_child_id: Some("tracks".to_string()),
                children: vec![
                    ChartFilterNode {
                        id: "tracks".to_string(),
                        label: ChartEntityKind::Tracks.label().to_string(),
                        kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                            request: ChartRequest::LastFm {
                                scope: ChartScope::Country,
                                chart: LastFmChartKind::TopTracks,
                                country: Some(country.name.to_string()),
                                limit: DEFAULT_CHART_LIMIT,
                            },
                            entity_kind: ChartEntityKind::Tracks,
                        }),
                    },
                    ChartFilterNode {
                        id: "artists".to_string(),
                        label: ChartEntityKind::Artists.label().to_string(),
                        kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                            request: ChartRequest::LastFm {
                                scope: ChartScope::Country,
                                chart: LastFmChartKind::TopArtists,
                                country: Some(country.name.to_string()),
                                limit: DEFAULT_CHART_LIMIT,
                            },
                            entity_kind: ChartEntityKind::Artists,
                        }),
                    },
                ],
            },
        })
        .collect();

    let apple_country_nodes = countries
        .iter()
        .map(|country| ChartFilterNode {
            id: country.code.to_string(),
            label: country.name.to_string(),
            kind: ChartFilterNodeKind::Branch {
                next_filter: ChartFilterKind::Type,
                default_child_id: Some("songs".to_string()),
                children: vec![
                    ChartFilterNode {
                        id: AppleChartType::Songs.id().to_string(),
                        label: AppleChartType::Songs.label().to_string(),
                        kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                            request: ChartRequest::AppleMusic {
                                country_code: country.code.to_string(),
                                chart_type: AppleChartType::Songs,
                                limit: DEFAULT_CHART_LIMIT,
                            },
                            entity_kind: AppleChartType::Songs.entity_kind(),
                        }),
                    },
                    ChartFilterNode {
                        id: AppleChartType::Albums.id().to_string(),
                        label: AppleChartType::Albums.label().to_string(),
                        kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                            request: ChartRequest::AppleMusic {
                                country_code: country.code.to_string(),
                                chart_type: AppleChartType::Albums,
                                limit: DEFAULT_CHART_LIMIT,
                            },
                            entity_kind: AppleChartType::Albums.entity_kind(),
                        }),
                    },
                ],
            },
        })
        .collect();

    ChartCatalog {
        default_source_id: ChartSource::LastFm.id().to_string(),
        sources: vec![
            ChartSourceCatalog {
                source: ChartSource::LastFm,
                label: ChartSource::LastFm.label().to_string(),
                root_filter: ChartFilterKind::Scope,
                default_path: vec![
                    ChartScope::Global.id().to_string(),
                    "tracks".to_string(),
                    LastFmChartKind::TopTracks.id().to_string(),
                ],
                root_nodes: vec![
                    ChartFilterNode {
                        id: ChartScope::Global.id().to_string(),
                        label: ChartScope::Global.label().to_string(),
                        kind: ChartFilterNodeKind::Branch {
                            next_filter: ChartFilterKind::Type,
                            default_child_id: Some("tracks".to_string()),
                            children: vec![
                                ChartFilterNode {
                                    id: "tracks".to_string(),
                                    label: ChartEntityKind::Tracks.label().to_string(),
                                    kind: ChartFilterNodeKind::Branch {
                                        next_filter: ChartFilterKind::Chart,
                                        default_child_id: Some(
                                            LastFmChartKind::TopTracks.id().to_string(),
                                        ),
                                        children: vec![ChartFilterNode {
                                            id: LastFmChartKind::TopTracks.id().to_string(),
                                            label: LastFmChartKind::TopTracks.label().to_string(),
                                            kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                                                request: ChartRequest::LastFm {
                                                    scope: ChartScope::Global,
                                                    chart: LastFmChartKind::TopTracks,
                                                    country: None,
                                                    limit: DEFAULT_CHART_LIMIT,
                                                },
                                                entity_kind: ChartEntityKind::Tracks,
                                            }),
                                        }],
                                    },
                                },
                                ChartFilterNode {
                                    id: "artists".to_string(),
                                    label: ChartEntityKind::Artists.label().to_string(),
                                    kind: ChartFilterNodeKind::Branch {
                                        next_filter: ChartFilterKind::Chart,
                                        default_child_id: Some(
                                            LastFmChartKind::TopArtists.id().to_string(),
                                        ),
                                        children: vec![ChartFilterNode {
                                            id: LastFmChartKind::TopArtists.id().to_string(),
                                            label: LastFmChartKind::TopArtists.label().to_string(),
                                            kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                                                request: ChartRequest::LastFm {
                                                    scope: ChartScope::Global,
                                                    chart: LastFmChartKind::TopArtists,
                                                    country: None,
                                                    limit: DEFAULT_CHART_LIMIT,
                                                },
                                                entity_kind: ChartEntityKind::Artists,
                                            }),
                                        }],
                                    },
                                },
                            ],
                        },
                    },
                    ChartFilterNode {
                        id: ChartScope::Country.id().to_string(),
                        label: ChartScope::Country.label().to_string(),
                        kind: ChartFilterNodeKind::Branch {
                            next_filter: ChartFilterKind::Country,
                            default_child_id: Some("us".to_string()),
                            children: lastfm_country_nodes,
                        },
                    },
                ],
            },
            ChartSourceCatalog {
                source: ChartSource::ListenBrainz,
                label: ChartSource::ListenBrainz.label().to_string(),
                root_filter: ChartFilterKind::Range,
                default_path: vec![ChartRange::ThisWeek.id().to_string(), "tracks".to_string()],
                root_nodes: [
                    ChartRange::ThisWeek,
                    ChartRange::ThisMonth,
                    ChartRange::AllTime,
                ]
                .into_iter()
                .map(|range| ChartFilterNode {
                    id: range.id().to_string(),
                    label: range.label().to_string(),
                    kind: ChartFilterNodeKind::Branch {
                        next_filter: ChartFilterKind::Type,
                        default_child_id: Some("tracks".to_string()),
                        children: [
                            ListenBrainzChartType::Recordings,
                            ListenBrainzChartType::Releases,
                            ListenBrainzChartType::Artists,
                        ]
                        .into_iter()
                        .map(|chart_type| ChartFilterNode {
                            id: chart_type.id().to_string(),
                            label: chart_type.label().to_string(),
                            kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                                request: ChartRequest::ListenBrainz {
                                    range,
                                    chart_type,
                                    count: DEFAULT_CHART_LIMIT,
                                },
                                entity_kind: chart_type.entity_kind(),
                            }),
                        })
                        .collect(),
                    },
                })
                .collect(),
            },
            ChartSourceCatalog {
                source: ChartSource::AppleMusic,
                label: ChartSource::AppleMusic.label().to_string(),
                root_filter: ChartFilterKind::Country,
                default_path: vec!["us".to_string(), AppleChartType::Songs.id().to_string()],
                root_nodes: apple_country_nodes,
            },
            ChartSourceCatalog {
                source: ChartSource::Deezer,
                label: ChartSource::Deezer.label().to_string(),
                root_filter: ChartFilterKind::Type,
                default_path: vec![DeezerChartType::Tracks.id().to_string()],
                root_nodes: [
                    DeezerChartType::Tracks,
                    DeezerChartType::Albums,
                    DeezerChartType::Artists,
                ]
                .into_iter()
                .map(|chart_type| ChartFilterNode {
                    id: chart_type.id().to_string(),
                    label: chart_type.label().to_string(),
                    kind: ChartFilterNodeKind::Leaf(ChartLeaf {
                        request: ChartRequest::Deezer {
                            chart_type,
                            limit: DEFAULT_CHART_LIMIT,
                        },
                        entity_kind: chart_type.entity_kind(),
                    }),
                })
                .collect(),
            },
        ],
    }
}

fn complete_path(
    nodes: &[ChartFilterNode],
    candidate: &[String],
    default_path: &[String],
    depth: usize,
    preferred_id: Option<&String>,
) -> Option<Vec<String>> {
    let selected_node = candidate
        .get(depth)
        .and_then(|segment| nodes.iter().find(|node| node.id == *segment))
        .or_else(|| {
            preferred_id.and_then(|preferred_id| nodes.iter().find(|node| node.id == *preferred_id))
        })
        .or_else(|| {
            default_path
                .get(depth)
                .and_then(|segment| nodes.iter().find(|node| node.id == *segment))
        })
        .or_else(|| nodes.first())?;

    let mut path = vec![selected_node.id.clone()];
    if let ChartFilterNodeKind::Branch {
        children,
        default_child_id,
        ..
    } = &selected_node.kind
    {
        let mut child_path = complete_path(
            children,
            candidate,
            default_path,
            depth + 1,
            default_child_id.as_ref(),
        )?;
        path.append(&mut child_path);
    }

    Some(path)
}

fn supported_apple_limit(limit: usize) -> usize {
    match limit {
        0..=10 => 10,
        11..=25 => 25,
        _ => 50,
    }
}

fn parse_lastfm_duration_ms(duration: String) -> Option<u64> {
    duration
        .parse::<u64>()
        .ok()
        .map(|value| if value < 1000 { value * 1000 } else { value })
}

fn pick_lastfm_image(images: Option<&Vec<LastFmImage>>) -> Option<String> {
    let images = images?;
    for size in ["extralarge", "mega", "large", "medium", "small"] {
        if let Some(image) = images.iter().find(|image| image.size == size) {
            if !image.url.is_empty() && !image.url.contains(LASTFM_PLACEHOLDER_IMAGE_ID) {
                return Some(image.url.clone());
            }
        }
    }

    images
        .iter()
        .find(|image| !image.url.is_empty() && !image.url.contains(LASTFM_PLACEHOLDER_IMAGE_ID))
        .map(|image| image.url.clone())
}

fn cover_art_url(release_mbid: Option<&str>, size: u16) -> Option<String> {
    let release_mbid = release_mbid?;
    match size {
        250 => Some(format!(
            "https://nylen-mb.b-cdn.net/caa/release/{}/front-250",
            release_mbid
        )),
        _ => Some(format!(
            "https://nylen-mb.b-cdn.net/caa/release/{}/front",
            release_mbid
        )),
    }
}

#[derive(Debug, Deserialize)]
struct LastFmTracksResponse {
    #[serde(default)]
    tracks: LastFmTrackEnvelope,
    error: Option<i32>,
    message: Option<String>,
}

impl LastFmTracksResponse {
    fn into_result(&self) -> Result<()> {
        if let Some(error_code) = self.error {
            return Err(Error::Network(format!(
                "Last.fm API error {}: {}",
                error_code,
                self.message
                    .clone()
                    .unwrap_or_else(|| "Unknown error".to_string())
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Default)]
struct LastFmTrackEnvelope {
    #[serde(default)]
    track: Vec<LastFmTrackEntry>,
}

#[derive(Debug, Deserialize)]
struct LastFmTrackEntry {
    name: String,
    mbid: Option<String>,
    duration: Option<String>,
    url: Option<String>,
    artist: LastFmArtistRef,
    image: Option<Vec<LastFmImage>>,
}

#[derive(Debug, Deserialize)]
struct LastFmArtistRef {
    name: String,
    mbid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LastFmGlobalArtistsResponse {
    #[serde(default)]
    artists: LastFmArtistEnvelope,
    error: Option<i32>,
    message: Option<String>,
}

impl LastFmGlobalArtistsResponse {
    fn into_result(&self) -> Result<()> {
        if let Some(error_code) = self.error {
            return Err(Error::Network(format!(
                "Last.fm API error {}: {}",
                error_code,
                self.message
                    .clone()
                    .unwrap_or_else(|| "Unknown error".to_string())
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct LastFmGeoArtistsResponse {
    #[serde(default)]
    topartists: LastFmArtistEnvelope,
    error: Option<i32>,
    message: Option<String>,
}

impl LastFmGeoArtistsResponse {
    fn into_result(&self) -> Result<()> {
        if let Some(error_code) = self.error {
            return Err(Error::Network(format!(
                "Last.fm API error {}: {}",
                error_code,
                self.message
                    .clone()
                    .unwrap_or_else(|| "Unknown error".to_string())
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Default)]
struct LastFmArtistEnvelope {
    #[serde(default)]
    artist: Vec<LastFmArtistEntry>,
}

#[derive(Debug, Deserialize)]
struct LastFmArtistEntry {
    name: String,
    mbid: Option<String>,
    url: Option<String>,
    image: Option<Vec<LastFmImage>>,
}

#[derive(Debug, Deserialize)]
struct LastFmImage {
    #[serde(rename = "#text")]
    url: String,
    size: String,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzRecordingsResponse {
    payload: ListenBrainzRecordingsPayload,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzRecordingsPayload {
    #[serde(default)]
    recordings: Vec<ListenBrainzRecordingEntry>,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzRecordingEntry {
    track_name: String,
    artist_name: String,
    #[serde(default)]
    artist_mbids: Vec<String>,
    recording_mbid: Option<String>,
    release_name: Option<String>,
    release_mbid: Option<String>,
    caa_release_mbid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzReleasesResponse {
    payload: ListenBrainzReleasesPayload,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzReleasesPayload {
    #[serde(default)]
    releases: Vec<ListenBrainzReleaseEntry>,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzReleaseEntry {
    release_name: String,
    artist_name: String,
    #[serde(default)]
    artist_mbids: Vec<String>,
    release_mbid: Option<String>,
    caa_release_mbid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzArtistsResponse {
    payload: ListenBrainzArtistsPayload,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzArtistsPayload {
    #[serde(default)]
    artists: Vec<ListenBrainzArtistEntry>,
}

#[derive(Debug, Deserialize)]
struct ListenBrainzArtistEntry {
    artist_name: String,
    artist_mbid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AppleFeedResponse {
    feed: AppleFeed,
}

#[derive(Debug, Deserialize)]
struct AppleFeed {
    #[serde(default)]
    results: Vec<AppleChartEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppleChartEntry {
    artist_name: String,
    name: String,
    artwork_url_100: Option<String>,
    url: String,
    release_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerTrackChartResponse {
    #[serde(default)]
    data: Vec<DeezerTrackEntry>,
}

#[derive(Debug, Deserialize)]
struct DeezerTrackEntry {
    title: String,
    link: String,
    duration: u64,
    artist: DeezerArtistSummary,
    album: DeezerTrackAlbumSummary,
}

#[derive(Debug, Deserialize)]
struct DeezerTrackAlbumSummary {
    title: String,
    cover_medium: Option<String>,
    cover_big: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerAlbumChartResponse {
    #[serde(default)]
    data: Vec<DeezerAlbumEntry>,
}

#[derive(Debug, Deserialize)]
struct DeezerAlbumEntry {
    title: String,
    link: String,
    cover_medium: Option<String>,
    cover_big: Option<String>,
    artist: DeezerArtistSummary,
}

#[derive(Debug, Deserialize)]
struct DeezerArtistChartResponse {
    #[serde(default)]
    data: Vec<DeezerArtistEntry>,
}

#[derive(Debug, Deserialize)]
struct DeezerArtistEntry {
    name: String,
    link: String,
    picture_medium: Option<String>,
    picture_big: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeezerArtistSummary {
    name: String,
}

#[derive(Debug, Clone, Copy)]
struct ChartCountry {
    code: &'static str,
    name: &'static str,
}

fn country_name_for_code(code: &str) -> Option<String> {
    chart_countries()
        .iter()
        .find(|country| country.code == code)
        .map(|country| country.name.to_string())
}

fn chart_countries() -> &'static [ChartCountry] {
    &[
        ChartCountry {
            code: "af",
            name: "Afghanistan",
        },
        ChartCountry {
            code: "al",
            name: "Albania",
        },
        ChartCountry {
            code: "dz",
            name: "Algeria",
        },
        ChartCountry {
            code: "as",
            name: "American Samoa",
        },
        ChartCountry {
            code: "ad",
            name: "Andorra",
        },
        ChartCountry {
            code: "ao",
            name: "Angola",
        },
        ChartCountry {
            code: "ai",
            name: "Anguilla",
        },
        ChartCountry {
            code: "aq",
            name: "Antarctica",
        },
        ChartCountry {
            code: "ag",
            name: "Antigua and Barbuda",
        },
        ChartCountry {
            code: "ar",
            name: "Argentina",
        },
        ChartCountry {
            code: "am",
            name: "Armenia",
        },
        ChartCountry {
            code: "aw",
            name: "Aruba",
        },
        ChartCountry {
            code: "au",
            name: "Australia",
        },
        ChartCountry {
            code: "at",
            name: "Austria",
        },
        ChartCountry {
            code: "az",
            name: "Azerbaijan",
        },
        ChartCountry {
            code: "bs",
            name: "Bahamas",
        },
        ChartCountry {
            code: "bh",
            name: "Bahrain",
        },
        ChartCountry {
            code: "bd",
            name: "Bangladesh",
        },
        ChartCountry {
            code: "bb",
            name: "Barbados",
        },
        ChartCountry {
            code: "by",
            name: "Belarus",
        },
        ChartCountry {
            code: "be",
            name: "Belgium",
        },
        ChartCountry {
            code: "bz",
            name: "Belize",
        },
        ChartCountry {
            code: "bj",
            name: "Benin",
        },
        ChartCountry {
            code: "bm",
            name: "Bermuda",
        },
        ChartCountry {
            code: "bt",
            name: "Bhutan",
        },
        ChartCountry {
            code: "bo",
            name: "Bolivia",
        },
        ChartCountry {
            code: "ba",
            name: "Bosnia and Herzegowina",
        },
        ChartCountry {
            code: "bw",
            name: "Botswana",
        },
        ChartCountry {
            code: "bv",
            name: "Bouvet Island",
        },
        ChartCountry {
            code: "br",
            name: "Brazil",
        },
        ChartCountry {
            code: "io",
            name: "British Indian Ocean Territory",
        },
        ChartCountry {
            code: "bn",
            name: "Brunei Darussalam",
        },
        ChartCountry {
            code: "bg",
            name: "Bulgaria",
        },
        ChartCountry {
            code: "bf",
            name: "Burkina Faso",
        },
        ChartCountry {
            code: "bi",
            name: "Burundi",
        },
        ChartCountry {
            code: "kh",
            name: "Cambodia",
        },
        ChartCountry {
            code: "cm",
            name: "Cameroon",
        },
        ChartCountry {
            code: "ca",
            name: "Canada",
        },
        ChartCountry {
            code: "cv",
            name: "Cape Verde",
        },
        ChartCountry {
            code: "ky",
            name: "Cayman Islands",
        },
        ChartCountry {
            code: "cf",
            name: "Central African Republic",
        },
        ChartCountry {
            code: "td",
            name: "Chad",
        },
        ChartCountry {
            code: "cl",
            name: "Chile",
        },
        ChartCountry {
            code: "cn",
            name: "China",
        },
        ChartCountry {
            code: "cx",
            name: "Christmas Island",
        },
        ChartCountry {
            code: "cc",
            name: "Cocos Islands",
        },
        ChartCountry {
            code: "co",
            name: "Colombia",
        },
        ChartCountry {
            code: "km",
            name: "Comoros",
        },
        ChartCountry {
            code: "cd",
            name: "Democratic Republic of Congo",
        },
        ChartCountry {
            code: "cg",
            name: "Peoples Republic of Congo",
        },
        ChartCountry {
            code: "ck",
            name: "Cook Islands",
        },
        ChartCountry {
            code: "cr",
            name: "Costa Rica",
        },
        ChartCountry {
            code: "ci",
            name: "Ivory Coast",
        },
        ChartCountry {
            code: "hr",
            name: "Croatia",
        },
        ChartCountry {
            code: "cu",
            name: "Cuba",
        },
        ChartCountry {
            code: "cy",
            name: "Cyprus",
        },
        ChartCountry {
            code: "cz",
            name: "Czech Republic",
        },
        ChartCountry {
            code: "dk",
            name: "Denmark",
        },
        ChartCountry {
            code: "dj",
            name: "Djibouti",
        },
        ChartCountry {
            code: "dm",
            name: "Dominica",
        },
        ChartCountry {
            code: "do",
            name: "Dominican Republic",
        },
        ChartCountry {
            code: "tl",
            name: "East Timor",
        },
        ChartCountry {
            code: "ec",
            name: "Ecuador",
        },
        ChartCountry {
            code: "eg",
            name: "Egypt",
        },
        ChartCountry {
            code: "sv",
            name: "El Salvador",
        },
        ChartCountry {
            code: "gq",
            name: "Equatorial Guinea",
        },
        ChartCountry {
            code: "er",
            name: "Eritrea",
        },
        ChartCountry {
            code: "ee",
            name: "Estonia",
        },
        ChartCountry {
            code: "et",
            name: "Ethiopia",
        },
        ChartCountry {
            code: "fk",
            name: "Falkland Islands",
        },
        ChartCountry {
            code: "fo",
            name: "Faroe Islands",
        },
        ChartCountry {
            code: "fj",
            name: "Fiji",
        },
        ChartCountry {
            code: "fi",
            name: "Finland",
        },
        ChartCountry {
            code: "fr",
            name: "France",
        },
        ChartCountry {
            code: "fx",
            name: "Metropolitan France",
        },
        ChartCountry {
            code: "gf",
            name: "French Guiana",
        },
        ChartCountry {
            code: "pf",
            name: "French Polynesia",
        },
        ChartCountry {
            code: "tf",
            name: "French Southern Territories",
        },
        ChartCountry {
            code: "ga",
            name: "Gabon",
        },
        ChartCountry {
            code: "gm",
            name: "Gambia",
        },
        ChartCountry {
            code: "ge",
            name: "Georgia",
        },
        ChartCountry {
            code: "de",
            name: "Germany",
        },
        ChartCountry {
            code: "gh",
            name: "Ghana",
        },
        ChartCountry {
            code: "gi",
            name: "Gibraltar",
        },
        ChartCountry {
            code: "gr",
            name: "Greece",
        },
        ChartCountry {
            code: "gl",
            name: "Greenland",
        },
        ChartCountry {
            code: "gd",
            name: "Grenada",
        },
        ChartCountry {
            code: "gp",
            name: "Guadeloupe",
        },
        ChartCountry {
            code: "gu",
            name: "Guam",
        },
        ChartCountry {
            code: "gt",
            name: "Guatemala",
        },
        ChartCountry {
            code: "gn",
            name: "Guinea",
        },
        ChartCountry {
            code: "gw",
            name: "Guinea Bissau",
        },
        ChartCountry {
            code: "gy",
            name: "Guyana",
        },
        ChartCountry {
            code: "ht",
            name: "Haiti",
        },
        ChartCountry {
            code: "hm",
            name: "Heard and Mc Donald Islands",
        },
        ChartCountry {
            code: "hn",
            name: "Honduras",
        },
        ChartCountry {
            code: "hk",
            name: "Hong Kong",
        },
        ChartCountry {
            code: "hu",
            name: "Hungary",
        },
        ChartCountry {
            code: "is",
            name: "Iceland",
        },
        ChartCountry {
            code: "in",
            name: "India",
        },
        ChartCountry {
            code: "id",
            name: "Indonesia",
        },
        ChartCountry {
            code: "ir",
            name: "Iran",
        },
        ChartCountry {
            code: "iq",
            name: "Iraq",
        },
        ChartCountry {
            code: "ie",
            name: "Ireland",
        },
        ChartCountry {
            code: "il",
            name: "Israel",
        },
        ChartCountry {
            code: "it",
            name: "Italy",
        },
        ChartCountry {
            code: "jm",
            name: "Jamaica",
        },
        ChartCountry {
            code: "jp",
            name: "Japan",
        },
        ChartCountry {
            code: "jo",
            name: "Jordan",
        },
        ChartCountry {
            code: "kz",
            name: "Kazakhstan",
        },
        ChartCountry {
            code: "ke",
            name: "Kenya",
        },
        ChartCountry {
            code: "ki",
            name: "Kiribati",
        },
        ChartCountry {
            code: "kp",
            name: "Democratic Republic of Korea",
        },
        ChartCountry {
            code: "kr",
            name: "Republic of Korea",
        },
        ChartCountry {
            code: "kw",
            name: "Kuwait",
        },
        ChartCountry {
            code: "kg",
            name: "Kyrgyzstan",
        },
        ChartCountry {
            code: "la",
            name: "Lao",
        },
        ChartCountry {
            code: "lv",
            name: "Latvia",
        },
        ChartCountry {
            code: "lb",
            name: "Lebanon",
        },
        ChartCountry {
            code: "ls",
            name: "Lesotho",
        },
        ChartCountry {
            code: "lr",
            name: "Liberia",
        },
        ChartCountry {
            code: "ly",
            name: "Libyan Arab Jamahiriya",
        },
        ChartCountry {
            code: "li",
            name: "Liechtenstein",
        },
        ChartCountry {
            code: "lt",
            name: "Lithuania",
        },
        ChartCountry {
            code: "lu",
            name: "Luxembourg",
        },
        ChartCountry {
            code: "mo",
            name: "Macau",
        },
        ChartCountry {
            code: "mk",
            name: "Macedonia",
        },
        ChartCountry {
            code: "mg",
            name: "Madagascar",
        },
        ChartCountry {
            code: "mw",
            name: "Malawi",
        },
        ChartCountry {
            code: "my",
            name: "Malaysia",
        },
        ChartCountry {
            code: "mv",
            name: "Maldives",
        },
        ChartCountry {
            code: "ml",
            name: "Mali",
        },
        ChartCountry {
            code: "mt",
            name: "Malta",
        },
        ChartCountry {
            code: "mh",
            name: "Marshall Islands",
        },
        ChartCountry {
            code: "mq",
            name: "Martinique",
        },
        ChartCountry {
            code: "mr",
            name: "Mauritania",
        },
        ChartCountry {
            code: "mu",
            name: "Mauritius",
        },
        ChartCountry {
            code: "yt",
            name: "Mayotte",
        },
        ChartCountry {
            code: "mx",
            name: "Mexico",
        },
        ChartCountry {
            code: "fm",
            name: "Micronesia",
        },
        ChartCountry {
            code: "md",
            name: "Moldova",
        },
        ChartCountry {
            code: "mc",
            name: "Monaco",
        },
        ChartCountry {
            code: "mn",
            name: "Mongolia",
        },
        ChartCountry {
            code: "ms",
            name: "Montserrat",
        },
        ChartCountry {
            code: "ma",
            name: "Morocco",
        },
        ChartCountry {
            code: "mz",
            name: "Mozambique",
        },
        ChartCountry {
            code: "mm",
            name: "Myanmar",
        },
        ChartCountry {
            code: "na",
            name: "Namibia",
        },
        ChartCountry {
            code: "nr",
            name: "Nauru",
        },
        ChartCountry {
            code: "np",
            name: "Nepal",
        },
        ChartCountry {
            code: "nl",
            name: "Netherlands",
        },
        ChartCountry {
            code: "an",
            name: "Netherlands Antilles",
        },
        ChartCountry {
            code: "nc",
            name: "New Caledonia",
        },
        ChartCountry {
            code: "nz",
            name: "New Zealand",
        },
        ChartCountry {
            code: "ni",
            name: "Nicaragua",
        },
        ChartCountry {
            code: "ne",
            name: "Niger",
        },
        ChartCountry {
            code: "ng",
            name: "Nigeria",
        },
        ChartCountry {
            code: "nu",
            name: "Niue",
        },
        ChartCountry {
            code: "nf",
            name: "Norfolk Island",
        },
        ChartCountry {
            code: "mp",
            name: "Northern Mariana Islands",
        },
        ChartCountry {
            code: "no",
            name: "Norway",
        },
        ChartCountry {
            code: "om",
            name: "Oman",
        },
        ChartCountry {
            code: "pk",
            name: "Pakistan",
        },
        ChartCountry {
            code: "pw",
            name: "Palau",
        },
        ChartCountry {
            code: "ps",
            name: "Palestinian Territory",
        },
        ChartCountry {
            code: "pa",
            name: "Panama",
        },
        ChartCountry {
            code: "pg",
            name: "Papua New Guinea",
        },
        ChartCountry {
            code: "py",
            name: "Paraguay",
        },
        ChartCountry {
            code: "pe",
            name: "Peru",
        },
        ChartCountry {
            code: "ph",
            name: "Philippines",
        },
        ChartCountry {
            code: "pn",
            name: "Pitcairn",
        },
        ChartCountry {
            code: "pl",
            name: "Poland",
        },
        ChartCountry {
            code: "pt",
            name: "Portugal",
        },
        ChartCountry {
            code: "pr",
            name: "Puerto Rico",
        },
        ChartCountry {
            code: "qa",
            name: "Qatar",
        },
        ChartCountry {
            code: "re",
            name: "Reunion",
        },
        ChartCountry {
            code: "ro",
            name: "Romania",
        },
        ChartCountry {
            code: "ru",
            name: "Russian Federation",
        },
        ChartCountry {
            code: "rw",
            name: "Rwanda",
        },
        ChartCountry {
            code: "kn",
            name: "Saint Kitts and Nevis",
        },
        ChartCountry {
            code: "lc",
            name: "Saint Lucia",
        },
        ChartCountry {
            code: "vc",
            name: "Saint Vincent and the Grenadines",
        },
        ChartCountry {
            code: "ws",
            name: "Samoa",
        },
        ChartCountry {
            code: "sm",
            name: "San Marino",
        },
        ChartCountry {
            code: "st",
            name: "Sao Tome and Principe",
        },
        ChartCountry {
            code: "sa",
            name: "Saudi Arabia",
        },
        ChartCountry {
            code: "sn",
            name: "Senegal",
        },
        ChartCountry {
            code: "sc",
            name: "Seychelles",
        },
        ChartCountry {
            code: "sl",
            name: "Sierra Leone",
        },
        ChartCountry {
            code: "sg",
            name: "Singapore",
        },
        ChartCountry {
            code: "sk",
            name: "Slovakia",
        },
        ChartCountry {
            code: "si",
            name: "Slovenia",
        },
        ChartCountry {
            code: "sb",
            name: "Solomon Islands",
        },
        ChartCountry {
            code: "so",
            name: "Somalia",
        },
        ChartCountry {
            code: "za",
            name: "South Africa",
        },
        ChartCountry {
            code: "gs",
            name: "South Georgia and the South Sandwich Islands",
        },
        ChartCountry {
            code: "es",
            name: "Spain",
        },
        ChartCountry {
            code: "lk",
            name: "Sri Lanka",
        },
        ChartCountry {
            code: "sh",
            name: "Saint Helena",
        },
        ChartCountry {
            code: "pm",
            name: "Saint Pierre and Miquelon",
        },
        ChartCountry {
            code: "sd",
            name: "Sudan",
        },
        ChartCountry {
            code: "sr",
            name: "Suriname",
        },
        ChartCountry {
            code: "sj",
            name: "Svalbard and Jan Mayen Islands",
        },
        ChartCountry {
            code: "sz",
            name: "Swaziland",
        },
        ChartCountry {
            code: "se",
            name: "Sweden",
        },
        ChartCountry {
            code: "ch",
            name: "Switzerland",
        },
        ChartCountry {
            code: "sy",
            name: "Syrian Arab Republic",
        },
        ChartCountry {
            code: "tw",
            name: "Taiwan",
        },
        ChartCountry {
            code: "tj",
            name: "Tajikistan",
        },
        ChartCountry {
            code: "tz",
            name: "Tanzania",
        },
        ChartCountry {
            code: "th",
            name: "Thailand",
        },
        ChartCountry {
            code: "tg",
            name: "Togo",
        },
        ChartCountry {
            code: "tk",
            name: "Tokelau",
        },
        ChartCountry {
            code: "to",
            name: "Tonga",
        },
        ChartCountry {
            code: "tt",
            name: "Trinidad and Tobago",
        },
        ChartCountry {
            code: "tn",
            name: "Tunisia",
        },
        ChartCountry {
            code: "tr",
            name: "Turkey",
        },
        ChartCountry {
            code: "tm",
            name: "Turkmenistan",
        },
        ChartCountry {
            code: "tc",
            name: "Turks and Caicos Islands",
        },
        ChartCountry {
            code: "tv",
            name: "Tuvalu",
        },
        ChartCountry {
            code: "ug",
            name: "Uganda",
        },
        ChartCountry {
            code: "ua",
            name: "Ukraine",
        },
        ChartCountry {
            code: "ae",
            name: "United Arab Emirates",
        },
        ChartCountry {
            code: "gb",
            name: "United Kingdom",
        },
        ChartCountry {
            code: "us",
            name: "United States",
        },
        ChartCountry {
            code: "um",
            name: "United States Minor Outlying Islands",
        },
        ChartCountry {
            code: "uy",
            name: "Uruguay",
        },
        ChartCountry {
            code: "uz",
            name: "Uzbekistan",
        },
        ChartCountry {
            code: "vu",
            name: "Vanuatu",
        },
        ChartCountry {
            code: "va",
            name: "Vatican City State",
        },
        ChartCountry {
            code: "ve",
            name: "Venezuela",
        },
        ChartCountry {
            code: "vn",
            name: "Viet Nam",
        },
        ChartCountry {
            code: "vg",
            name: "British Virgin Islands",
        },
        ChartCountry {
            code: "vi",
            name: "US Virgin Islands",
        },
        ChartCountry {
            code: "wf",
            name: "Wallis and Futuna Islands",
        },
        ChartCountry {
            code: "eh",
            name: "Western Sahara",
        },
        ChartCountry {
            code: "ye",
            name: "Yemen",
        },
        ChartCountry {
            code: "yu",
            name: "Yugoslavia",
        },
        ChartCountry {
            code: "zm",
            name: "Zambia",
        },
        ChartCountry {
            code: "zw",
            name: "Zimbabwe",
        },
        ChartCountry {
            code: "cs",
            name: "Serbia and Montenegro",
        },
        ChartCountry {
            code: "me",
            name: "Montenegro",
        },
        ChartCountry {
            code: "rs",
            name: "Serbia",
        },
        ChartCountry {
            code: "bl",
            name: "Saint Barthelemy",
        },
        ChartCountry {
            code: "mf",
            name: "Saint Martin",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::{ChartCatalog, ChartSource};

    #[test]
    fn lastfm_default_path_resolves_to_a_leaf() {
        let catalog = ChartCatalog::default();
        let source = catalog
            .source_by_id(ChartSource::LastFm.id())
            .expect("last.fm source");

        assert!(!source.default_path.is_empty());
        assert!(source.leaf_for_path(&source.default_path).is_some());
    }

    #[test]
    fn selecting_lastfm_country_preserves_valid_suffix() {
        let catalog = ChartCatalog::default();
        let source = catalog
            .source_by_id(ChartSource::LastFm.id())
            .expect("last.fm source");

        let path = source.select_path(
            &vec![
                "country".to_string(),
                "se".to_string(),
                "tracks".to_string(),
            ],
            1,
            "us",
        );

        assert_eq!(path[0], "country");
        assert_eq!(path[1], "us");
        assert_eq!(path[2], "tracks");
    }

    #[test]
    fn invalid_saved_path_falls_back_to_source_default() {
        let catalog = ChartCatalog::default();
        let source = catalog
            .source_by_id(ChartSource::AppleMusic.id())
            .expect("apple source");

        let path = source.resolved_path(&["zz".to_string(), "oops".to_string()]);
        assert_eq!(path, source.default_path);
    }
}
