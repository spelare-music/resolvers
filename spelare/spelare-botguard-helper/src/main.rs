use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
#[cfg(target_os = "linux")]
use gtk::Window as HelperWindow;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::time::{Duration, Instant};
#[cfg(not(target_os = "linux"))]
use winit::{
    event::{Event, WindowEvent},
    event_loop::ControlFlow,
    window::Window as HelperWindow,
};
#[cfg(not(target_os = "linux"))]
type EventProxy = winit::event_loop::EventLoopProxy<UserEvent>;

#[cfg(target_os = "linux")]
#[derive(Clone)]
struct EventProxy(std::sync::mpsc::Sender<UserEvent>);

#[cfg(target_os = "linux")]
impl EventProxy {
    fn send_event(&self, event: UserEvent) -> Result<(), std::sync::mpsc::SendError<UserEvent>> {
        self.0.send(event)
    }
}
use wry::{PageLoadEvent, WebView, WebViewBuilder};

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.3";
const GOOGLE_API_KEY: &str = "AIzaSyDyT5W0Jh49F30Pqqtyfdf7pDLFKLJoAnw";
const REQUEST_KEY: &str = "O43z0dpjhgX20SCx4KAo";

const PO_TOKEN_HTML: &str = r#"<!DOCTYPE html>
<html lang="en"><head><title></title><script>
function loadBotGuard(challengeData) {
  this.vm = this[challengeData.globalName];
  this.program = challengeData.program;
  this.vmFunctions = {};
  this.syncSnapshotFunction = null;

  if (!this.vm) throw new Error('[BotGuardClient]: VM not found in the global object');
  if (!this.vm.a) throw new Error('[BotGuardClient]: Could not load program');

  const vmFunctionsCallback = function(asyncSnapshotFunction, shutdownFunction, passEventFunction, checkCameraFunction) {
    this.vmFunctions = {
      asyncSnapshotFunction: asyncSnapshotFunction,
      shutdownFunction: shutdownFunction,
      passEventFunction: passEventFunction,
      checkCameraFunction: checkCameraFunction
    };
  };

  this.syncSnapshotFunction = this.vm.a(this.program, vmFunctionsCallback, true, this.userInteractionElement, function () {}, [ [], [] ])[0];

  return new Promise(function (resolve, reject) {
    let i = 0;
    const refreshIntervalId = setInterval(function () {
      if (!!this.vmFunctions.asyncSnapshotFunction) {
        resolve(this);
        clearInterval(refreshIntervalId);
      }
      if (i >= 10000) {
        reject('asyncSnapshotFunction is null even after 10 seconds');
        clearInterval(refreshIntervalId);
      }
      i += 1;
    }, 1);
  })
}

function snapshot(args) {
  return new Promise(function (resolve, reject) {
    if (!this.vmFunctions.asyncSnapshotFunction) {
      return reject(new Error('[BotGuardClient]: Async snapshot function not found'));
    }

    this.vmFunctions.asyncSnapshotFunction(function (response) { resolve(response) }, [
      args.contentBinding,
      args.signedTimestamp,
      args.webPoSignalOutput,
      args.skipPrivacyBuffer,
    ]);
  });
}

function runBotGuard(challengeData) {
  const interpreterJavascript = challengeData.interpreterJavascript.privateDoNotAccessOrElseSafeScriptWrappedValue;

  if (interpreterJavascript) {
    new Function(interpreterJavascript)();
  } else {
    throw new Error('Could not load VM');
  }

  const webPoSignalOutput = [];
  return loadBotGuard({
    globalName: challengeData.globalName,
    globalObj: this,
    program: challengeData.program
  }).then(function (botguard) {
    return botguard.snapshot({ webPoSignalOutput: webPoSignalOutput });
  }).then(function (botguardResponse) {
    return { webPoSignalOutput: webPoSignalOutput, botguardResponse: botguardResponse };
  });
}

function obtainPoToken(webPoSignalOutput, integrityToken, identifier) {
  const getMinter = webPoSignalOutput[0];
  if (!getMinter) throw new Error('PMD:Undefined');

  const mintCallback = getMinter(integrityToken);
  if (!(mintCallback instanceof Function)) throw new Error('APF:Failed');

  const result = mintCallback(identifier);
  if (!result) throw new Error('YNJ:Undefined');
  if (!(result instanceof Uint8Array)) throw new Error('ODM:Invalid');
  return result;
}
</script></head><body></body></html>"#;

fn main() -> Result<()> {
    env_logger::Builder::from_default_env()
        .filter_level(log::LevelFilter::Info)
        .init();

    run()
}

#[cfg(target_os = "linux")]
fn run() -> Result<()> {
    gtk::init().context("failed to initialize GTK for BotGuard")?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let proxy = EventProxy(sender);
    spawn_stdin_reader(proxy.clone());
    let window = HelperWindow::new(gtk::WindowType::Toplevel);
    let webview = build_webview(&window, proxy.clone())?;
    let mut state = HelperState::new(window, webview);
    gtk::glib::timeout_add_local(Duration::from_millis(20), move || {
        while let Ok(event) = receiver.try_recv() {
            let closing = matches!(event, UserEvent::Shutdown);
            if let Err(error) = state.handle_user_event(event, &proxy, gtk::main_quit) {
                log::error!("BotGuard helper error: {}", error);
                state.respond_error(error.to_string());
            }
            if closing {
                return gtk::glib::ControlFlow::Break;
            }
        }
        gtk::glib::ControlFlow::Continue
    });
    gtk::main();
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn run() -> Result<()> {
    #[allow(unused_mut)]
    let mut event_loop_builder = winit::event_loop::EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};

        event_loop_builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false)
            .with_activate_ignoring_other_apps(false);
    }

    let event_loop = event_loop_builder.build()?;
    let proxy = event_loop.create_proxy();
    spawn_stdin_reader(proxy.clone());

    let window = event_loop
        .create_window(
            HelperWindow::default_attributes()
                .with_title("Spelare BotGuard Helper")
                .with_visible(false)
                .with_decorations(false)
                .with_resizable(false)
                .with_inner_size(winit::dpi::LogicalSize::new(1.0, 1.0)),
        )
        .context("failed to create hidden helper window")?;

    let webview = build_webview(&window, proxy.clone())?;
    let mut state = HelperState::new(window, webview);

    event_loop.run(move |event, event_loop| {
        event_loop.set_control_flow(ControlFlow::Wait);

        match event {
            Event::UserEvent(user_event) => {
                if let Err(error) =
                    state.handle_user_event(user_event, &proxy, || event_loop.exit())
                {
                    log::error!("BotGuard helper error: {}", error);
                    state.respond_error(error.to_string());
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                event_loop.exit();
            }
            Event::AboutToWait => {
                if state.page_loaded {
                    state.process_next_request(&proxy);
                }
            }
            _ => {}
        }
    })?;

    Ok(())
}

#[derive(Debug, Deserialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HelperRequest {
    MintTokens {
        session_id: String,
        video_id: String,
        force_refresh: bool,
    },
}

#[derive(Debug, Serialize)]
struct HelperSuccessResponse {
    player_request_po_token: String,
    streaming_data_po_token: String,
}

#[derive(Debug)]
enum UserEvent {
    Request(HelperRequest),
    RequestError(String),
    Shutdown,
    PageLoaded,
    CreateFinished(Result<ChallengePayload, String>),
    GenerateFinished(Result<IntegrityPayload, String>),
    IpcMessage(String),
}

#[derive(Debug)]
struct PendingMintRequest {
    session_id: String,
    video_id: String,
    force_refresh: bool,
}

#[derive(Debug)]
struct ChallengePayload {
    challenge_json: String,
}

#[derive(Debug)]
struct IntegrityPayload {
    integrity_token_bytes: Vec<u8>,
    expires_in_seconds: u64,
}

#[derive(Debug, Deserialize)]
struct IpcPayload {
    kind: String,
    #[serde(default)]
    botguard_response: Option<String>,
    #[serde(default)]
    player: Option<String>,
    #[serde(default)]
    streaming: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

struct HelperState {
    _window: HelperWindow,
    webview: WebView,
    stdout: BufWriter<std::io::Stdout>,
    page_loaded: bool,
    pending_requests: VecDeque<PendingMintRequest>,
    current_request: Option<PendingMintRequest>,
    current_session_id: Option<String>,
    current_integrity_token: Option<Vec<u8>>,
    current_expires_at: Option<Instant>,
}

impl HelperState {
    fn new(window: HelperWindow, webview: WebView) -> Self {
        Self {
            _window: window,
            webview,
            stdout: BufWriter::new(std::io::stdout()),
            page_loaded: false,
            pending_requests: VecDeque::new(),
            current_request: None,
            current_session_id: None,
            current_integrity_token: None,
            current_expires_at: None,
        }
    }

    fn handle_user_event(
        &mut self,
        event: UserEvent,
        proxy: &EventProxy,
        exit: impl FnOnce(),
    ) -> Result<()> {
        match event {
            UserEvent::Request(request) => {
                match request {
                    HelperRequest::MintTokens {
                        session_id,
                        video_id,
                        force_refresh,
                    } => self.pending_requests.push_back(PendingMintRequest {
                        session_id,
                        video_id,
                        force_refresh,
                    }),
                }
                self.process_next_request(proxy);
            }
            UserEvent::RequestError(error) => {
                self.respond_error(error);
            }
            UserEvent::Shutdown => {
                exit();
            }
            UserEvent::PageLoaded => {
                self.page_loaded = true;
                self.process_next_request(proxy);
            }
            UserEvent::CreateFinished(result) => match result {
                Ok(challenge) => self.run_botguard(proxy, &challenge.challenge_json)?,
                Err(error) => self.finish_with_error(error),
            },
            UserEvent::GenerateFinished(result) => match result {
                Ok(integrity) => {
                    if let Some(current_request) = self.current_request.as_ref() {
                        self.current_session_id = Some(current_request.session_id.clone());
                        self.current_expires_at = Some(
                            Instant::now() + Duration::from_secs(integrity.expires_in_seconds),
                        );
                        self.current_integrity_token =
                            Some(integrity.integrity_token_bytes.clone());
                        self.mint_tokens_in_webview(
                            &current_request.session_id,
                            &current_request.video_id,
                            &integrity.integrity_token_bytes,
                        )?;
                    } else {
                        self.finish_with_error(
                            "GenerateIT completed without an active request".to_string(),
                        );
                    }
                }
                Err(error) => self.finish_with_error(error),
            },
            UserEvent::IpcMessage(message) => self.handle_ipc_message(proxy, &message)?,
        }

        Ok(())
    }

    fn process_next_request(&mut self, proxy: &EventProxy) {
        if !self.page_loaded || self.current_request.is_some() {
            return;
        }

        let Some(request) = self.pending_requests.pop_front() else {
            return;
        };

        let reuse_existing = !request.force_refresh
            && self
                .current_session_id
                .as_ref()
                .map(|session_id| session_id == &request.session_id)
                .unwrap_or(false)
            && self
                .current_expires_at
                .map(|expires_at| Instant::now() < expires_at)
                .unwrap_or(false)
            && self.current_integrity_token.is_some();

        self.current_request = Some(request);

        if reuse_existing {
            let current_request = self.current_request.as_ref().expect("request set");
            let integrity_token = self.current_integrity_token.clone().expect("token set");
            if let Err(error) = self.mint_tokens_in_webview(
                &current_request.session_id,
                &current_request.video_id,
                &integrity_token,
            ) {
                self.finish_with_error(error.to_string());
            }
            return;
        }

        self.current_session_id = None;
        self.current_integrity_token = None;
        self.current_expires_at = None;

        let proxy = proxy.clone();
        std::thread::spawn(move || {
            let result = fetch_create_payload().map_err(|error| error.to_string());
            let _ = proxy.send_event(UserEvent::CreateFinished(result));
        });
    }

    fn run_botguard(&self, proxy: &EventProxy, challenge_json: &str) -> Result<()> {
        let script = format!(
            r#"(function() {{
                try {{
                    const data = {challenge_json};
                    runBotGuard(data).then(function(result) {{
                        window.__webPoSignalOutput = result.webPoSignalOutput;
                        window.ipc.postMessage(JSON.stringify({{ kind: "botguard_result", botguard_response: result.botguardResponse }}));
                    }}, function(error) {{
                        const message = String(error) + "\n" + (error && error.stack ? error.stack : "");
                        window.ipc.postMessage(JSON.stringify({{ kind: "botguard_error", error: message }}));
                    }});
                }} catch (error) {{
                    const message = String(error) + "\n" + (error && error.stack ? error.stack : "");
                    window.ipc.postMessage(JSON.stringify({{ kind: "botguard_error", error: message }}));
                }}
            }})();"#,
        );

        self.webview
            .evaluate_script(&script)
            .map_err(|error| anyhow!("failed to evaluate BotGuard script: {}", error))?;

        let _ = proxy;
        Ok(())
    }

    fn mint_tokens_in_webview(
        &self,
        session_id: &str,
        video_id: &str,
        integrity_token_bytes: &[u8],
    ) -> Result<()> {
        let integrity_token = js_u8_array(integrity_token_bytes);
        let session_identifier = js_u8_array(session_id.as_bytes());
        let video_identifier = js_u8_array(video_id.as_bytes());

        let script = format!(
            r#"(function() {{
                try {{
                    const integrityToken = {integrity_token};
                    const sessionIdentifier = {session_identifier};
                    const videoIdentifier = {video_identifier};
                    const streaming = obtainPoToken(window.__webPoSignalOutput, integrityToken, sessionIdentifier);
                    const player = obtainPoToken(window.__webPoSignalOutput, integrityToken, videoIdentifier);
                    window.ipc.postMessage(JSON.stringify({{
                        kind: "mint_result",
                        player: Array.from(player).join(","),
                        streaming: Array.from(streaming).join(",")
                    }}));
                }} catch (error) {{
                    const message = String(error) + "\n" + (error && error.stack ? error.stack : "");
                    window.ipc.postMessage(JSON.stringify({{ kind: "mint_error", error: message }}));
                }}
            }})();"#,
        );

        self.webview
            .evaluate_script(&script)
            .map_err(|error| anyhow!("failed to evaluate poToken mint script: {}", error))?;

        Ok(())
    }

    fn handle_ipc_message(&mut self, proxy: &EventProxy, message: &str) -> Result<()> {
        let payload: IpcPayload = serde_json::from_str(message)
            .with_context(|| format!("failed to parse IPC payload: {}", message))?;

        match payload.kind.as_str() {
            "botguard_result" => {
                let botguard_response = payload
                    .botguard_response
                    .ok_or_else(|| anyhow!("missing botguard response from webview"))?;
                let proxy = proxy.clone();
                std::thread::spawn(move || {
                    let result = fetch_generate_it_payload(&botguard_response)
                        .map_err(|error| error.to_string());
                    let _ = proxy.send_event(UserEvent::GenerateFinished(result));
                });
            }
            "botguard_error" | "mint_error" => {
                self.finish_with_error(
                    payload
                        .error
                        .unwrap_or_else(|| "unknown webview error".to_string()),
                );
            }
            "mint_result" => {
                let player = payload
                    .player
                    .ok_or_else(|| anyhow!("missing player token bytes"))?;
                let streaming = payload
                    .streaming
                    .ok_or_else(|| anyhow!("missing streaming token bytes"))?;
                self.finish_with_tokens(player, streaming)?;
            }
            other => {
                self.finish_with_error(format!("unknown IPC payload kind: {}", other));
            }
        }

        Ok(())
    }

    fn finish_with_tokens(&mut self, player_csv: String, streaming_csv: String) -> Result<()> {
        let response = HelperSuccessResponse {
            player_request_po_token: csv_u8_to_base64url(&player_csv)?,
            streaming_data_po_token: csv_u8_to_base64url(&streaming_csv)?,
        };
        self.write_response(&response)?;
        self.current_request = None;
        Ok(())
    }

    fn finish_with_error(&mut self, error: String) {
        self.respond_error(error);
        self.current_request = None;
    }

    fn write_response(&mut self, response: &HelperSuccessResponse) -> Result<()> {
        let payload = serde_json::to_string(response)?;
        self.stdout.write_all(payload.as_bytes())?;
        self.stdout.write_all(b"\n")?;
        self.stdout.flush()?;
        Ok(())
    }

    fn respond_error(&mut self, error: String) {
        let payload = json!({ "error": error });
        let _ = self.stdout.write_all(payload.to_string().as_bytes());
        let _ = self.stdout.write_all(b"\n");
        let _ = self.stdout.flush();
    }
}

fn build_webview(window: &HelperWindow, proxy: EventProxy) -> Result<WebView> {
    let proxy_for_load = proxy.clone();
    let builder = WebViewBuilder::new()
        .with_html(PO_TOKEN_HTML)
        .with_visible(false)
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(UserEvent::IpcMessage(request.body().to_string()));
        })
        .with_on_page_load_handler(move |event, _url| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = proxy_for_load.send_event(UserEvent::PageLoaded);
            }
        });
    #[cfg(target_os = "linux")]
    let webview = wry::WebViewBuilderExtUnix::build_gtk(builder, window);
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(window);
    webview.context("failed to build helper webview")
}

fn spawn_stdin_reader(proxy: EventProxy) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let mut line = String::new();

        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = proxy.send_event(UserEvent::Shutdown);
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }

                    match serde_json::from_str::<HelperRequest>(trimmed) {
                        Ok(request) => {
                            let _ = proxy.send_event(UserEvent::Request(request));
                        }
                        Err(error) => {
                            let _ = proxy.send_event(UserEvent::RequestError(format!(
                                "invalid helper request: {}",
                                error
                            )));
                        }
                    }
                }
                Err(error) => {
                    let _ = proxy.send_event(UserEvent::RequestError(format!(
                        "failed to read helper request: {}",
                        error
                    )));
                    let _ = proxy.send_event(UserEvent::Shutdown);
                    break;
                }
            }
        }
    });
}

fn fetch_create_payload() -> Result<ChallengePayload> {
    let response = botguard_client()
        .post("https://www.youtube.com/api/jnn/v1/Create")
        .body(format!("[ \"{}\" ]", REQUEST_KEY))
        .send()
        .context("Create request failed")?
        .error_for_status()
        .context("Create request returned error status")?
        .text()
        .context("Create response body was unreadable")?;

    Ok(ChallengePayload {
        challenge_json: parse_challenge_data(&response)?,
    })
}

fn fetch_generate_it_payload(botguard_response: &str) -> Result<IntegrityPayload> {
    let body = serde_json::to_string(&vec![
        Value::String(REQUEST_KEY.to_string()),
        Value::String(botguard_response.to_string()),
    ])?;
    let response = botguard_client()
        .post("https://www.youtube.com/api/jnn/v1/GenerateIT")
        .body(body)
        .send()
        .context("GenerateIT request failed")?
        .error_for_status()
        .context("GenerateIT request returned error status")?
        .text()
        .context("GenerateIT response body was unreadable")?;

    parse_integrity_token_data(&response)
}

fn botguard_client() -> Client {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json+protobuf"),
    );
    headers.insert(
        reqwest::header::HeaderName::from_static("x-goog-api-key"),
        reqwest::header::HeaderValue::from_static(GOOGLE_API_KEY),
    );
    headers.insert(
        reqwest::header::HeaderName::from_static("x-user-agent"),
        reqwest::header::HeaderValue::from_static("grpc-web-javascript/0.1"),
    );

    Client::builder()
        .user_agent(USER_AGENT)
        .default_headers(headers)
        .build()
        .expect("botguard client should build")
}

fn parse_challenge_data(raw_challenge_data: &str) -> Result<String> {
    let scrambled: Value =
        serde_json::from_str(raw_challenge_data).context("Create response was not valid JSON")?;
    let scrambled = scrambled
        .as_array()
        .ok_or_else(|| anyhow!("Create response was not a JSON array"))?;

    let challenge_data = if scrambled.len() > 1 && scrambled[1].is_string() {
        let descrambled = descramble(scrambled[1].as_str().unwrap())?;
        serde_json::from_str::<Value>(&descrambled)
            .context("descrambled challenge was not valid JSON")?
    } else {
        scrambled
            .first()
            .cloned()
            .ok_or_else(|| anyhow!("Create response did not contain challenge data"))?
    };

    let challenge_data = challenge_data
        .as_array()
        .ok_or_else(|| anyhow!("challenge payload was not an array"))?;

    let message_id = challenge_data
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing challenge message id"))?;
    let interpreter_hash = challenge_data
        .get(3)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing interpreter hash"))?;
    let program = challenge_data
        .get(4)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing interpreter program"))?;
    let global_name = challenge_data
        .get(5)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing BotGuard global name"))?;
    let client_experiments_state_blob = challenge_data
        .get(7)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing client experiments state blob"))?;

    let interpreter_js = challenge_data
        .get(1)
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| item.is_string()).cloned())
        .unwrap_or(Value::Null);
    let trusted_resource_url = challenge_data
        .get(2)
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| item.is_string()).cloned())
        .unwrap_or(Value::Null);

    Ok(serde_json::to_string(&json!({
        "messageId": message_id,
        "interpreterJavascript": {
            "privateDoNotAccessOrElseSafeScriptWrappedValue": interpreter_js,
            "privateDoNotAccessOrElseTrustedResourceUrlWrappedValue": trusted_resource_url,
        },
        "interpreterHash": interpreter_hash,
        "program": program,
        "globalName": global_name,
        "clientExperimentsStateBlob": client_experiments_state_blob,
    }))?)
}

fn parse_integrity_token_data(raw_integrity_token_data: &str) -> Result<IntegrityPayload> {
    let integrity_data: Value = serde_json::from_str(raw_integrity_token_data)
        .context("GenerateIT response was not valid JSON")?;
    let integrity_data = integrity_data
        .as_array()
        .ok_or_else(|| anyhow!("GenerateIT response was not an array"))?;

    let token = integrity_data
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("GenerateIT response did not contain an integrity token"))?;
    let expires_in_seconds = integrity_data
        .get(1)
        .and_then(Value::as_u64)
        .ok_or_else(|| anyhow!("GenerateIT response did not contain an expiration"))?;

    Ok(IntegrityPayload {
        integrity_token_bytes: decode_youtube_base64(token)?,
        expires_in_seconds,
    })
}

fn descramble(scrambled_challenge: &str) -> Result<String> {
    let bytes = decode_youtube_base64(scrambled_challenge)?;
    let descrambled = bytes
        .into_iter()
        .map(|byte| byte.wrapping_add(97))
        .collect::<Vec<_>>();
    Ok(String::from_utf8(descrambled).context("descrambled challenge was not UTF-8")?)
}

fn decode_youtube_base64(value: &str) -> Result<Vec<u8>> {
    let normalized = value.replace('-', "+").replace('_', "/").replace('.', "=");
    Ok(STANDARD
        .decode(normalized)
        .context("failed to base64 decode YouTube payload")?)
}

fn js_u8_array(bytes: &[u8]) -> String {
    format!(
        "new Uint8Array([{}])",
        bytes
            .iter()
            .map(|byte| byte.to_string())
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn csv_u8_to_base64url(csv: &str) -> Result<String> {
    let bytes = csv
        .split(',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.trim()
                .parse::<u8>()
                .with_context(|| format!("invalid poToken byte value: {}", part))
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(STANDARD
        .encode(bytes)
        .replace('+', "-")
        .replace('/', "_")
        .trim_end_matches('=')
        .to_string())
}
