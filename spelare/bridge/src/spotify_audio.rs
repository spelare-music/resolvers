use super::{App, Backend, Service};
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};
use librespot_playback::{
    audio_backend::{Sink, SinkError, SinkResult},
    convert::Converter,
    decoder::AudioPacket,
    player::PlayerEvent,
};
use spelare_providers::spotify::ResolverSink;
use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use tokio_stream::{wrappers::ReceiverStream, StreamExt};
use uuid::Uuid;

type Sender = mpsc::Sender<Result<Bytes, io::Error>>;

#[derive(Clone, Default)]
pub struct Output(Arc<Mutex<Option<Sender>>>);

impl Output {
    pub fn sink(&self) -> ResolverSink {
        let output = self.clone();
        Arc::new(move || Box::new(PcmSink(output.clone())))
    }

    fn open(&self, sender: Sender) -> Result<(), StatusCode> {
        let mut current = self.0.lock().unwrap();
        if current.is_some() {
            return Err(StatusCode::CONFLICT);
        }
        *current = Some(sender);
        Ok(())
    }

    fn close(&self) {
        *self.0.lock().unwrap() = None;
    }
}

struct PcmSink(Output);

impl Sink for PcmSink {
    fn write(&mut self, packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        let sender = self
            .0
             .0
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| SinkError::NotConnected("No Spotify playback request".into()))?;
        let samples = packet
            .samples()
            .map_err(|error| SinkError::OnWrite(error.to_string()))?;
        let data: Vec<_> = converter
            .f64_to_s16(samples)
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        sender
            .blocking_send(Ok(Bytes::from(data)))
            .map_err(|_| SinkError::NotConnected("Spotify listener disconnected".into()))
    }
}

pub async fn stream(
    State(app): State<App>,
    Path((key, file)): Path<(String, String)>,
) -> Result<Response, StatusCode> {
    let id = file
        .strip_suffix(".wav")
        .filter(|id| Service::Spotify.track_id(id))
        .ok_or(StatusCode::NOT_FOUND)?;
    if Uuid::parse_str(&key).ok() != Some(app.stream_key) {
        return Err(StatusCode::NOT_FOUND);
    }
    let Backend::Spotify(provider) = app.backend.as_ref() else {
        return Err(StatusCode::NOT_FOUND);
    };
    let mut provider = provider.lock().await;
    let (sender, mut receiver) = mpsc::channel(8);
    let player = timeout(Duration::from_secs(15), provider.resolver_player())
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    app.audio.open(sender.clone())?;
    let mut events = player.get_player_event_channel();
    if provider.play_track(id).await.is_err() {
        app.audio.close();
        return Err(StatusCode::BAD_GATEWAY);
    }
    drop(provider);
    tokio::spawn(async move {
        let mut request_id = None;
        loop {
            tokio::select! {
                _ = sender.closed() => {
                    player.stop();
                    break;
                }
                event = events.recv() => match event {
                    Some(PlayerEvent::PlayRequestIdChanged { play_request_id }) => {
                        request_id = Some(play_request_id);
                    }
                    Some(PlayerEvent::EndOfTrack { play_request_id, .. })
                    | Some(PlayerEvent::Stopped { play_request_id, .. })
                        if Some(play_request_id) == request_id => break,
                    Some(PlayerEvent::Unavailable { play_request_id, .. })
                        if Some(play_request_id) == request_id => {
                        let _ = sender.send(Err(io::Error::other("Spotify audio unavailable"))).await;
                        break;
                    }
                    None => break,
                    _ => {}
                }
            }
        }
        app.audio.close();
    });
    let first = match timeout(Duration::from_secs(15), receiver.recv()).await {
        Ok(Some(Ok(data))) => data,
        _ => return Err(StatusCode::BAD_GATEWAY),
    };
    let wav = Bytes::from_static(b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data\xff\xff\xff\xff");
    let body = Body::from_stream(
        tokio_stream::iter([Ok(wav), Ok(first)]).chain(ReceiverStream::new(receiver)),
    );
    Ok((
        [
            (header::CONTENT_TYPE, "audio/wav"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response())
}
