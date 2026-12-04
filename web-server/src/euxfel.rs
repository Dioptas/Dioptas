//! Optional EXtra-data worker bridge for `dioptas-web` (JupyterLab / EuXFEL only).

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct EuxfelConfig {
    pub python: Option<PathBuf>,
    pub worker_script: Option<PathBuf>,
    pub enabled: bool,
}

impl EuxfelConfig {
    pub fn detect(
        explicit_python: Option<PathBuf>,
        explicit_worker: Option<PathBuf>,
        force_enable: bool,
        source_root: &Path,
    ) -> Self {
        let python = explicit_python
            .or_else(|| std::env::var_os("DIOPTAS_EUXFEL_PYTHON").map(PathBuf::from));
        let worker_script = explicit_worker
            .or_else(|| std::env::var_os("DIOPTAS_EUXFEL_WORKER").map(PathBuf::from))
            .or_else(|| {
                let candidate = source_root
                    .join("jupyter")
                    .join("dioptas_jupyter")
                    .join("euxfel_worker.py");
                candidate.is_file().then_some(candidate)
            });

        let enabled = if force_enable {
            python.is_some() && worker_script.as_ref().is_some_and(|p| p.is_file())
        } else if let (Some(py), Some(script)) = (&python, &worker_script)
            && script.is_file()
        {
            probe_extra_data(py, script)
        } else {
            false
        };

        Self {
            python,
            worker_script,
            enabled,
        }
    }
}

fn probe_extra_data(python: &Path, script: &Path) -> bool {
    let Ok(mut child) = Command::new(python)
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, r#"{{"op":"probe"}}"#);
    }
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let available = BufReader::new(stdout)
            .read_line(&mut line)
            .ok()
            .and_then(|_| serde_json::from_str::<Value>(&line).ok())
            .and_then(|val| val["available"].as_bool())
            .unwrap_or(false);
        let _ = tx.send(available);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(available) => {
            let _ = child.wait();
            available
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            false
        }
    }
}

pub struct EuxfelWorker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl EuxfelWorker {
    pub fn spawn(config: &EuxfelConfig) -> Result<Self, String> {
        let python = config
            .python
            .as_ref()
            .ok_or("EuXFEL Python interpreter is not configured.")?;
        let script = config
            .worker_script
            .as_ref()
            .ok_or("EuXFEL worker script is not configured.")?;
        let mut cmd = Command::new(python);
        cmd.arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if config.enabled {
            cmd.env("DIOPTAS_EUXFEL_ENABLE", "1");
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Cannot start EXtra-data worker: {e}"))?;
        let stdin = child.stdin.take().ok_or("Missing worker stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("Missing worker stdout")?);
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
        })
    }

    pub fn call(&mut self, request: &Value) -> Result<Value, String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or("EXtra-data worker stdin is closed.")?;
        let line = serde_json::to_string(request).map_err(|e| e.to_string())?;
        writeln!(stdin, "{line}").map_err(|e| format!("EXtra-data write failed: {e}"))?;
        stdin
            .flush()
            .map_err(|e| format!("EXtra-data flush failed: {e}"))?;
        let mut reply = String::new();
        let n = self
            .stdout
            .read_line(&mut reply)
            .map_err(|e| format!("EXtra-data read failed: {e}"))?;
        if n == 0 {
            return Err("EXtra-data worker exited unexpectedly.".into());
        }
        serde_json::from_str(&reply).map_err(|e| format!("Invalid EXtra-data reply: {e}"))
    }
}

impl Drop for EuxfelWorker {
    fn drop(&mut self) {
        // Close stdin first so Python's `finally: session.cleanup()` removes `/dev/shm` temp files.
        let _ = self.stdin.take();
        for _ in 0..20 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug)]
pub struct ActiveEuxfel {
    pub display_path: String,
    pub selected_source: String,
    pub frame: usize,
    pub frames: usize,
}

pub struct EuxfelSessionBridge {
    config: EuxfelConfig,
    worker: Mutex<Option<EuxfelWorker>>,
    active: Mutex<Option<ActiveEuxfel>>,
    last_meta: Mutex<Option<Value>>,
    generation: AtomicU64,
    /// Serializes (worker frame write -> processor open_external_frame) per WS session.
    pub step_lock: tokio::sync::Mutex<()>,
}

impl EuxfelSessionBridge {
    pub fn new(config: EuxfelConfig) -> Self {
        Self {
            config,
            worker: Mutex::new(None),
            active: Mutex::new(None),
            last_meta: Mutex::new(None),
            generation: AtomicU64::new(1),
            step_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn active(&self) -> Option<ActiveEuxfel> {
        self.active.lock().unwrap().clone()
    }

    pub fn last_meta(&self) -> Option<Value> {
        self.last_meta.lock().unwrap().clone()
    }

    pub fn set_active_if_generation(
        &self,
        expected_gen: u64,
        state: ActiveEuxfel,
        meta: Value,
    ) -> bool {
        if self.generation.load(Ordering::SeqCst) != expected_gen {
            return false;
        }
        *self.active.lock().unwrap() = Some(state);
        *self.last_meta.lock().unwrap() = Some(meta);
        true
    }

    pub fn clear_active(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        *self.active.lock().unwrap() = None;
        *self.last_meta.lock().unwrap() = None;
    }

    pub fn close_worker(&self) {
        self.clear_active();
        let _ = self.worker.lock().unwrap().take();
    }

    pub fn call(&self, request: Value) -> Result<Value, String> {
        let mut guard = self.worker.lock().unwrap();
        if guard.is_none() {
            *guard = Some(EuxfelWorker::spawn(&self.config)?);
        }
        let result = guard.as_mut().unwrap().call(&request);
        if result.is_err() {
            *guard = None;
        }
        result
    }
}

/// Inject `result["euxfel"] = euxfel_meta` into a `dioptas-processor` binary packet
/// without touching the trailing raw pixel buffers.
pub fn inject_euxfel_metadata(packet: &[u8], euxfel_meta: Value) -> Result<Vec<u8>, String> {
    if packet.len() < 4 {
        return Err("Truncated processor packet".into());
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    if 4 + header_len > packet.len() {
        return Err("Truncated processor packet header".into());
    }
    let mut header: Value =
        serde_json::from_slice(&packet[4..4 + header_len]).map_err(|e| e.to_string())?;
    if let Some(result) = header.get_mut("result").and_then(Value::as_object_mut) {
        result.insert("euxfel".into(), euxfel_meta);
    }
    let new_header = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    let trailing = &packet[4 + header_len..];
    let mut out = Vec::with_capacity(4 + new_header.len() + trailing.len());
    out.extend_from_slice(&(new_header.len() as u32).to_le_bytes());
    out.extend_from_slice(&new_header);
    out.extend_from_slice(trailing);
    Ok(out)
}

#[derive(Deserialize)]
pub struct ListRunsQuery {
    pub proposal: u64,
    pub data: Option<String>,
}

pub async fn list_runs(
    State(config): State<EuxfelConfig>,
    Query(query): Query<ListRunsQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !config.enabled {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "EXtra-data integration is not enabled on this server.".into(),
        ));
    }
    let data = query
        .data
        .unwrap_or_else(|| "proc".into())
        .trim()
        .to_ascii_lowercase();
    if data != "proc" && data != "raw" {
        return Err((
            StatusCode::BAD_REQUEST,
            "data must be 'proc' or 'raw'.".into(),
        ));
    }
    let proposal = query.proposal;
    let reply = tokio::task::spawn_blocking(move || {
        let mut worker = EuxfelWorker::spawn(&config)?;
        worker.call(&json!({
            "op": "list_runs",
            "proposal": proposal,
            "data": data,
        }))
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    if reply["ok"].as_bool() != Some(true) {
        return Err((
            StatusCode::BAD_REQUEST,
            reply["error"]
                .as_str()
                .unwrap_or("Failed to list EuXFEL runs.")
                .to_owned(),
        ));
    }
    Ok(Json(reply))
}
