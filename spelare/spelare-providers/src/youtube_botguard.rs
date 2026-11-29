use serde::{Deserialize, Serialize};
use std::env;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
pub struct PoTokenPair {
    pub player_request_po_token: String,
    pub streaming_data_po_token: String,
}

#[derive(Clone, Default)]
pub struct BotGuardHelperClient {
    inner: Arc<Mutex<Option<HelperProcess>>>,
}

impl BotGuardHelperClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn mint_tokens(
        &self,
        session_id: &str,
        video_id: &str,
        force_refresh: bool,
    ) -> Result<PoTokenPair, String> {
        let session_id = session_id.to_string();
        let video_id = video_id.to_string();
        let inner = Arc::clone(&self.inner);

        tokio::task::spawn_blocking(move || {
            let request = HelperRequest::MintTokens {
                session_id,
                video_id,
                force_refresh,
            };

            let mut guard = inner
                .lock()
                .map_err(|_| "BotGuard helper lock poisoned".to_string())?;
            for attempt in 0..2 {
                if guard.is_none() {
                    *guard = Some(HelperProcess::spawn()?);
                }

                let Some(process) = guard.as_mut() else {
                    return Err("BotGuard helper could not be started".to_string());
                };

                match process.request(&request) {
                    Ok(response) => {
                        return Ok(PoTokenPair {
                            player_request_po_token: response.player_request_po_token,
                            streaming_data_po_token: response.streaming_data_po_token,
                        });
                    }
                    Err(error) => {
                        log::warn!(
                            "BotGuard helper request failed on attempt {}: {}",
                            attempt + 1,
                            error
                        );
                        *guard = None;
                        if attempt == 1 {
                            return Err(error);
                        }
                    }
                }
            }

            Err("BotGuard helper request failed".to_string())
        })
        .await
        .map_err(|error| format!("BotGuard helper task failed: {}", error))?
    }

    pub fn reset(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = None;
        }
    }
}

struct HelperProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl HelperProcess {
    fn spawn() -> Result<Self, String> {
        let helper_path = resolve_helper_path()?;
        let mut child = Command::new(&helper_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                format!(
                    "Failed to start BotGuard helper at {}: {}",
                    helper_path.display(),
                    error
                )
            })?;

        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines() {
                    match line {
                        Ok(line) => log::debug!("botguard-helper: {}", line),
                        Err(error) => {
                            log::debug!("botguard-helper stderr read failed: {}", error);
                            break;
                        }
                    }
                }
            });
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "BotGuard helper stdin was unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "BotGuard helper stdout was unavailable".to_string())?;

        Ok(Self {
            child,
            stdin: BufWriter::new(stdin),
            stdout: BufReader::new(stdout),
        })
    }

    fn request(&mut self, request: &HelperRequest) -> Result<HelperSuccessResponse, String> {
        let payload = serde_json::to_string(request)
            .map_err(|error| format!("Failed to serialize BotGuard helper request: {}", error))?;
        self.stdin
            .write_all(payload.as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .and_then(|_| self.stdin.flush())
            .map_err(|error| format!("Failed to send BotGuard helper request: {}", error))?;

        let mut line = String::new();
        let read = self
            .stdout
            .read_line(&mut line)
            .map_err(|error| format!("Failed to read BotGuard helper response: {}", error))?;
        if read == 0 {
            let status = self
                .child
                .try_wait()
                .map_err(|error| format!("Failed to inspect BotGuard helper status: {}", error))?;
            return Err(format!(
                "BotGuard helper closed its stdout unexpectedly (status: {:?})",
                status
            ));
        }

        let response: HelperResponse = serde_json::from_str(line.trim())
            .map_err(|error| format!("Failed to parse BotGuard helper response: {}", error))?;

        match response {
            HelperResponse::Success(success) => Ok(success),
            HelperResponse::Error { error } => Err(error),
        }
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn resolve_helper_path() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("SPELARE_BOTGUARD_HELPER_PATH") {
        return Ok(PathBuf::from(path));
    }

    let current_exe = env::current_exe()
        .map_err(|error| format!("Failed to resolve current executable path: {}", error))?;
    let sibling = current_exe.with_file_name(format!("spelare-botguard-helper{}", env::consts::EXE_SUFFIX));
    if sibling.exists() {
        return Ok(sibling);
    }

    let current_profile = current_exe
        .parent()
        .and_then(|path| path.file_name())
        .and_then(|value| value.to_str())
        .unwrap_or("debug");

    let mut helper_roots = Vec::new();
    if let Ok(current_dir) = env::current_dir() {
        helper_roots.push(current_dir);
    }
    helper_roots.extend(current_exe.ancestors().map(PathBuf::from));

    for helper_root in helper_roots {
        let manifest_path = helper_root.join("spelare-botguard-helper/Cargo.toml");
        let debug_candidate =
            helper_root.join("spelare-botguard-helper/target/debug/spelare-botguard-helper");
        let release_candidate =
            helper_root.join("spelare-botguard-helper/target/release/spelare-botguard-helper");

        for candidate in [&debug_candidate, &release_candidate] {
            if candidate.exists() {
                return Ok(candidate.clone());
            }
        }

        if !manifest_path.exists() {
            continue;
        }

        let mut command = Command::new("cargo");
        command
            .arg("build")
            .arg("--manifest-path")
            .arg(&manifest_path);
        if current_profile == "release" {
            command.arg("--release");
        }

        match command.status() {
            Ok(status) if status.success() => {
                let built_candidate = if current_profile == "release" {
                    release_candidate
                } else {
                    debug_candidate
                };
                if built_candidate.exists() {
                    return Ok(built_candidate);
                }
            }
            Ok(status) => {
                log::warn!(
                    "Building spelare-botguard-helper failed with status {}",
                    status
                );
            }
            Err(error) => {
                log::warn!(
                    "Failed to invoke cargo for spelare-botguard-helper: {}",
                    error
                );
            }
        }
    }

    Err(format!(
        "Could not locate spelare-botguard-helper next to {}. Set SPELARE_BOTGUARD_HELPER_PATH to override the helper path.",
        current_exe.display()
    ))
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HelperRequest {
    MintTokens {
        session_id: String,
        video_id: String,
        force_refresh: bool,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum HelperResponse {
    Success(HelperSuccessResponse),
    Error { error: String },
}

#[derive(Deserialize)]
struct HelperSuccessResponse {
    player_request_po_token: String,
    streaming_data_po_token: String,
}
