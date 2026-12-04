//! Optional EXtra-data worker bridge for `dioptas-web` (JupyterLab / EuXFEL only).

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Mutex, mpsc},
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
    let (tx, rx) = mpsc::channel::<bool>();
    thread::spawn(move || {
        let mut line = String::new();
        let available = BufReader::new(stdout)
            .read_line(&mut line)
            .ok()
            .and_then(|_| serde_json::from_str::<Value>(&line).ok())
            .and_then(|val| val["available"].as_bool())
            .unwrap_or(false);
        let _ = tx.send(available);
    });
    match rx.recv_timeout(Duration::from_secs(8)) {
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
        for _ in 0..16 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        // Send SIGTERM before SIGKILL on Unix so blocked GPFS reads still invoke Python's SIGTERM cleanup.
        #[cfg(unix)]
        {
            let pid = self.child.id().to_string();
            let _ = Command::new("kill")
                .args(["-TERM", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            for _ in 0..12 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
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

#[derive(Clone, Debug)]
struct ConfigEuxfel {
    active: ActiveEuxfel,
    meta: Value,
}

struct BridgeState {
    generation: u64,
    selected_config: usize,
    config_count: usize,
    configs: HashMap<usize, ConfigEuxfel>,
}

pub struct EuxfelSessionBridge {
    config: EuxfelConfig,
    root: Option<PathBuf>,
    worker: Mutex<Option<EuxfelWorker>>,
    state: Mutex<BridgeState>,
    /// Serializes (worker frame write -> processor open_external_frame) and local file opens per WS session.
    pub step_lock: tokio::sync::Mutex<()>,
}

impl EuxfelSessionBridge {
    pub fn new(config: EuxfelConfig, root: Option<PathBuf>) -> Self {
        Self {
            config,
            root,
            worker: Mutex::new(None),
            state: Mutex::new(BridgeState {
                generation: 1,
                selected_config: 0,
                config_count: 1,
                configs: HashMap::new(),
            }),
            step_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn has_worker(&self) -> bool {
        self.worker.lock().unwrap().is_some()
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn selected_config(&self) -> usize {
        self.state.lock().unwrap().selected_config
    }

    pub fn config_count(&self) -> usize {
        self.state.lock().unwrap().config_count
    }

    pub fn sync_configuration_state(&self, selected_config: usize, config_count: usize) {
        let mut guard = self.state.lock().unwrap();
        guard.selected_config = selected_config;
        guard.config_count = config_count.max(1);
    }

    pub fn active(&self) -> Option<ActiveEuxfel> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&guard.selected_config)
            .map(|c| c.active.clone())
    }

    pub fn last_meta(&self) -> Option<Value> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&guard.selected_config)
            .map(|c| c.meta.clone())
    }

    pub fn meta_for(&self, config_index: usize) -> Option<Value> {
        self.state
            .lock()
            .unwrap()
            .configs
            .get(&config_index)
            .map(|c| c.meta.clone())
    }

    pub fn set_config_if_generation(
        &self,
        expected_gen: u64,
        config_index: usize,
        active: ActiveEuxfel,
        meta: Value,
    ) -> bool {
        let mut guard = self.state.lock().unwrap();
        if guard.generation != expected_gen {
            return false;
        }
        guard
            .configs
            .insert(config_index, ConfigEuxfel { active, meta });
        true
    }

    pub fn on_config_selected(&self, new_index: usize, new_count: usize) -> Option<Value> {
        let mut guard = self.state.lock().unwrap();
        if guard.selected_config != new_index || guard.config_count != new_count.max(1) {
            guard.generation = guard.generation.wrapping_add(1);
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        guard.configs.get(&new_index).map(|c| c.meta.clone())
    }

    pub fn on_config_added(
        &self,
        from_index: usize,
        new_index: usize,
        new_count: usize,
    ) -> Option<Value> {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        if new_count > guard.config_count
            && let Some(cloned) = guard.configs.get(&from_index).cloned()
        {
            guard.configs.insert(new_index, cloned);
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        guard.configs.get(&new_index).map(|c| c.meta.clone())
    }

    pub fn on_config_removed(
        &self,
        removed_index: usize,
        new_index: usize,
        new_count: usize,
    ) -> (Option<Value>, bool) {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        let actually_removed = new_count < guard.config_count;
        if actually_removed {
            guard.configs.remove(&removed_index);
            let old = std::mem::take(&mut guard.configs);
            for (k, v) in old {
                let shifted = if k > removed_index { k - 1 } else { k };
                guard.configs.insert(shifted, v);
            }
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        (
            guard.configs.get(&new_index).map(|c| c.meta.clone()),
            actually_removed,
        )
    }

    pub fn clear_active_config(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        let idx = guard.selected_config;
        guard.configs.remove(&idx);
    }

    pub fn clear_active(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.selected_config = 0;
        guard.config_count = 1;
        guard.configs.clear();
    }

    pub fn close_worker(&self) {
        self.clear_active();
        let _ = self.worker.lock().unwrap().take();
    }

    pub fn call(&self, mut request: Value) -> Result<Value, String> {
        if let Some(root) = &self.root
            && let Some(obj) = request.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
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

/// Inspect a processor packet to check whether an `open_image` / `open_project` / `new_project`
/// call actually committed a replacement (not an error, cancellation, or deferred modal prompt).
pub fn packet_committed_replacement(packet: &[u8]) -> bool {
    if packet.len() < 4 {
        return false;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    if 4 + header_len > packet.len() {
        return false;
    }
    let Ok(header) = serde_json::from_slice::<Value>(&packet[4..4 + header_len]) else {
        return false;
    };
    let Some(result) = header.get("result") else {
        return false;
    };
    if result["ok"].as_bool() != Some(true) {
        return false;
    }
    if result["cancelled"].as_bool() == Some(true)
        || result["needsSourceSelection"].as_bool() == Some(true)
        || result["confirmCalibrationReset"].as_bool() == Some(true)
        || result["needsDecision"].as_bool() == Some(true)
    {
        return false;
    }
    true
}

/// Extract `(configurationIndex, configurationCount)` from a successful `dioptas-processor` reply packet.
pub fn packet_configuration_state(packet: &[u8]) -> Option<(usize, usize)> {
    if packet.len() < 4 {
        return None;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().ok()?) as usize;
    if 4 + header_len > packet.len() {
        return None;
    }
    let header: Value = serde_json::from_slice(&packet[4..4 + header_len]).ok()?;
    let result = header.get("result")?;
    if result["ok"].as_bool() != Some(true) {
        return None;
    }
    let state = result.get("state")?;
    let idx = state["configurationIndex"].as_u64()? as usize;
    let count = state["configurationCount"].as_u64()? as usize;
    Some((idx, count))
}

pub struct EuxfelMetaWorker {
    config: EuxfelConfig,
    start_dir: PathBuf,
    root: Option<PathBuf>,
    worker: Mutex<Option<EuxfelWorker>>,
}

impl EuxfelMetaWorker {
    pub fn new(config: EuxfelConfig, start_dir: PathBuf, root: Option<PathBuf>) -> Self {
        Self {
            config,
            start_dir,
            root,
            worker: Mutex::new(None),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn start_dir(&self) -> &Path {
        &self.start_dir
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn call(&self, mut request: Value) -> Result<Value, String> {
        if let Some(root) = &self.root
            && let Some(obj) = request.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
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

    pub fn close(&self) {
        let _ = self.worker.lock().unwrap().take();
    }
}

fn validate_data_type(raw: Option<String>) -> Result<String, (StatusCode, String)> {
    let data = raw
        .unwrap_or_else(|| "all".into())
        .trim()
        .to_ascii_lowercase();
    if data != "all" && data != "proc" && data != "raw" {
        return Err((
            StatusCode::BAD_REQUEST,
            "data must be 'all', 'proc', or 'raw'.".into(),
        ));
    }
    Ok(data)
}

async fn call_meta_worker(
    meta: std::sync::Arc<EuxfelMetaWorker>,
    request: Value,
    fallback_err: &'static str,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !meta.enabled() {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "EXtra-data integration is not enabled on this server.".into(),
        ));
    }
    let reply = tokio::task::spawn_blocking(move || meta.call(request))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    if reply["ok"].as_bool() != Some(true) {
        let msg = reply["error"].as_str().unwrap_or(fallback_err).to_owned();
        let status = if reply["forbidden"].as_bool() == Some(true) {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::BAD_REQUEST
        };
        return Err((status, msg));
    }
    Ok(Json(reply))
}

pub async fn list_proposals(
    State(meta): State<std::sync::Arc<EuxfelMetaWorker>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let start_dir = meta.start_dir().to_string_lossy().into_owned();
    call_meta_worker(
        meta,
        json!({
            "op": "list_proposals",
            "startDir": start_dir,
        }),
        "Failed to list EuXFEL proposals.",
    )
    .await
}

#[derive(Deserialize)]
pub struct ListRunsQuery {
    pub proposal: u64,
    pub data: Option<String>,
}

pub async fn list_runs(
    State(meta): State<std::sync::Arc<EuxfelMetaWorker>>,
    Query(query): Query<ListRunsQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let data = validate_data_type(query.data)?;
    call_meta_worker(
        meta,
        json!({
            "op": "list_runs",
            "proposal": query.proposal,
            "data": data,
        }),
        "Failed to list EuXFEL runs.",
    )
    .await
}

#[derive(Deserialize)]
pub struct InspectRunQuery {
    pub proposal: Option<u64>,
    pub run: Option<u64>,
    pub data: Option<String>,
    pub path: Option<String>,
}

pub async fn inspect_run(
    State(meta): State<std::sync::Arc<EuxfelMetaWorker>>,
    Query(query): Query<InspectRunQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let data = validate_data_type(query.data)?;
    let mut req = json!({
        "op": "inspect_run",
        "data": data,
    });
    if let Some(proposal) = query.proposal {
        req["proposal"] = json!(proposal);
    }
    if let Some(run) = query.run {
        req["run"] = json!(run);
    }
    if let Some(path) = query.path {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if trimmed.contains('\0') {
                return Err((StatusCode::BAD_REQUEST, "Path contains NUL byte.".into()));
            }
            if let Some(root) = meta.root() {
                let validated = crate::fs_api::validate_path_within_root(trimmed, root)?;
                req["path"] = json!(validated.to_string_lossy());
            } else {
                req["path"] = json!(trimmed);
            }
        }
    }
    call_meta_worker(meta, req, "Failed to inspect EuXFEL run.").await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disabled_config() -> EuxfelConfig {
        EuxfelConfig {
            python: None,
            worker_script: None,
            enabled: false,
        }
    }

    #[test]
    fn set_active_if_generation_is_atomic_against_clear_active() {
        let bridge = EuxfelSessionBridge::new(disabled_config(), None);
        let gen0 = bridge.generation();
        assert!(bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "VAREX::image".into(),
                frame: 0,
                frames: 10,
            },
            json!({ "run": 500 }),
        ));
        assert!(bridge.active().is_some());
        bridge.clear_active();
        assert!(bridge.active().is_none());
        assert!(bridge.last_meta().is_none());
        // Stale generation must not resurrect cleared state.
        assert!(!bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "VAREX::image".into(),
                frame: 1,
                frames: 10,
            },
            json!({ "run": 500 }),
        ));
        assert!(bridge.active().is_none());
    }

    #[test]
    fn inject_euxfel_metadata_preserves_trailing_binary_buffers() {
        let header = serde_json::to_vec(&json!({
            "result": { "ok": true },
            "buffers": [{ "id": "b1", "length": 4 }]
        }))
        .unwrap();
        let mut packet = Vec::new();
        packet.extend_from_slice(&(header.len() as u32).to_le_bytes());
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&[1, 2, 3, 4]);

        let out = inject_euxfel_metadata(&packet, json!({ "run": 42 })).unwrap();
        let hlen = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let parsed: Value = serde_json::from_slice(&out[4..4 + hlen]).unwrap();
        assert_eq!(parsed["result"]["euxfel"]["run"], json!(42));
        assert_eq!(&out[4 + hlen..], &[1, 2, 3, 4]);
    }

    #[test]
    fn packet_committed_replacement_distinguishes_deferred_prompts() {
        let make = |res: Value| {
            let hdr = serde_json::to_vec(&json!({ "result": res, "buffers": [] })).unwrap();
            let mut pkt = Vec::new();
            pkt.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
            pkt.extend_from_slice(&hdr);
            pkt
        };
        assert!(packet_committed_replacement(&make(json!({ "ok": true }))));
        assert!(!packet_committed_replacement(&make(json!({ "ok": false }))));
        assert!(!packet_committed_replacement(&make(
            json!({ "ok": true, "needsSourceSelection": true })
        )));
        assert!(!packet_committed_replacement(&make(
            json!({ "ok": true, "confirmCalibrationReset": true })
        )));
        assert!(!packet_committed_replacement(&make(
            json!({ "ok": true, "cancelled": true })
        )));
    }

    #[tokio::test]
    async fn inspect_run_rejects_paths_outside_root_jail() {
        let tmp = std::env::temp_dir().join(format!("dioptas-euxfel-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let meta = std::sync::Arc::new(EuxfelMetaWorker::new(
            disabled_config(),
            tmp.clone(),
            Some(tmp.clone()),
        ));
        let err = inspect_run(
            State(meta),
            Query(InspectRunQuery {
                proposal: None,
                run: None,
                data: Some("all".into()),
                path: Some("/etc/passwd".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn multi_configuration_bridge_tracks_per_config_detectors_and_lifecycle() {
        let bridge = EuxfelSessionBridge::new(disabled_config(), None);
        let gen0 = bridge.generation();

        // Config 0 -> Varex
        assert!(bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "VAREX::image".into(),
                frame: 0,
                frames: 10,
            },
            json!({ "run": 500, "selectedSource": "VAREX::image" }),
        ));

        // Add Config 1 -> clones Config 0 initially, bumps generation, then selects Jungfrau on Config 1.
        let cloned = bridge.on_config_added(0, 1, 2);
        assert_eq!(bridge.selected_config(), 1);
        assert_eq!(cloned.unwrap()["selectedSource"], json!("VAREX::image"));
        let gen1 = bridge.generation();
        assert_ne!(gen1, gen0);
        assert!(bridge.set_config_if_generation(
            gen1,
            1,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "JNGFR::adc".into(),
                frame: 0,
                frames: 10,
            },
            json!({ "run": 500, "selectedSource": "JNGFR::adc" }),
        ));

        // Switch back to Config 0 -> sees Varex; Config 1 still remembers Jungfrau,
        // and generation advances so queued actions for Config 1 are cancelled.
        let gen_before_select = bridge.generation();
        let m0 = bridge.on_config_selected(0, 2).unwrap();
        assert_ne!(bridge.generation(), gen_before_select);
        assert_eq!(m0["selectedSource"], json!("VAREX::image"));
        assert_eq!(bridge.active().unwrap().selected_source, "VAREX::image");
        assert_eq!(
            bridge.meta_for(1).unwrap()["selectedSource"],
            json!("JNGFR::adc")
        );

        // Local file open on Config 0 clears ONLY Config 0; Config 1 stays intact.
        bridge.clear_active_config();
        assert!(bridge.active().is_none());
        let m1 = bridge.on_config_selected(1, 2).unwrap();
        assert_eq!(m1["selectedSource"], json!("JNGFR::adc"));

        // Remove Config 0 (actually removed: count 2 -> 1) shifts Config 1 down to index 0.
        let (after_remove, removed) = bridge.on_config_removed(0, 0, 1);
        assert!(removed);
        assert_eq!(after_remove.unwrap()["selectedSource"], json!("JNGFR::adc"));

        // No-op remove when count is already 1 must NOT wipe Config 0.
        let (after_noop, removed_noop) = bridge.on_config_removed(0, 0, 1);
        assert!(!removed_noop);
        assert_eq!(after_noop.unwrap()["selectedSource"], json!("JNGFR::adc"));
    }

    #[test]
    fn packet_configuration_state_reads_index_and_count() {
        let hdr = serde_json::to_vec(&json!({
            "result": {
                "ok": true,
                "state": { "configurationIndex": 1, "configurationCount": 3 }
            },
            "buffers": []
        }))
        .unwrap();
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        pkt.extend_from_slice(&hdr);
        assert_eq!(packet_configuration_state(&pkt), Some((1, 3)));
    }
}
