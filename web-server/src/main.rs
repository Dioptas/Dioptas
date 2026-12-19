//! `dioptas-web`: lightweight HTTP + binary WebSocket host for Dioptas.
//!
//! Serves the built React/WebGL2 frontend (`dist/`) and bridges each browser
//! tab to its own native Rust/Dioptrin `dioptas-processor` subprocess over
//! binary WebSocket frames, plus a server-side filesystem API for Open/Save
//! dialogs. Works standalone or behind `jupyter-server-proxy`.

mod euxfel;
mod fs_api;
mod processor;

use axum::{
    Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, Path as AxumPath, Query, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use dioptas_backend::display::{encode_bf16_block_mean_parallel, encode_bf16_full_parallel};
use dioptas_backend::protocol::EncodedPacket;
use dioptas_contract::{command_contract::MAX_REQUEST_BYTES, file_choices};
use flate2::{Compression, write::DeflateEncoder};
use futures_util::{SinkExt, StreamExt};
use processor::{ProcessorConfig, ProcessorSession, metadata_packet, resolve_default_processor};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const MAX_SESSIONS: usize = 8;
const SESSION_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
const SESSION_SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const CHECKPOINT_MAX_FILES: usize = 24;
const CHECKPOINT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const WS_MAX_INFLIGHT_REQUESTS: usize = 16;
const SESSION_COOKIE_NAME: &str = "dioptas_web_token";

struct LiveSession {
    processor: Arc<ProcessorSession>,
    euxfel: Arc<euxfel::EuxfelSessionBridge>,
    checkpoint_path: Option<PathBuf>,
    checkpoint_lock: Arc<tokio::sync::Mutex<()>>,
    recovery_protected: std::sync::atomic::AtomicBool,
    active_connections: AtomicUsize,
    last_activity: Mutex<Instant>,
}

impl LiveSession {
    fn touch(&self) {
        if let Ok(mut guard) = self.last_activity.lock() {
            *guard = Instant::now();
        }
    }

    fn is_disconnected(&self) -> bool {
        self.active_connections.load(Ordering::SeqCst) == 0
    }

    fn last_activity(&self) -> Instant {
        self.last_activity
            .lock()
            .map(|guard| *guard)
            .unwrap_or_else(|_| Instant::now())
    }
}

struct SessionLease {
    session: Arc<LiveSession>,
}

impl SessionLease {
    fn acquire(session: Arc<LiveSession>) -> Self {
        session.active_connections.fetch_add(1, Ordering::SeqCst);
        session.touch();
        Self { session }
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        self.session
            .active_connections
            .fetch_sub(1, Ordering::SeqCst);
        self.session.touch();
    }
}

struct SessionPool {
    sessions: Mutex<HashMap<String, Arc<LiveSession>>>,
    checkpoint_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    checkpoint_dir: Option<PathBuf>,
    initial_project: Option<PathBuf>,
}

impl SessionPool {
    fn new(checkpoint_dir: Option<PathBuf>, initial_project: Option<PathBuf>) -> Self {
        if let Some(dir) = &checkpoint_dir {
            Self::prune_checkpoints(dir);
        }
        Self {
            sessions: Mutex::new(HashMap::new()),
            checkpoint_locks: Mutex::new(HashMap::new()),
            checkpoint_dir,
            initial_project,
        }
    }

    fn checkpoint_lock_for(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.checkpoint_locks.lock().unwrap();
        locks
            .entry(key.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn sweep_idle(&self) {
        let evicted = {
            let mut map = self.sessions.lock().unwrap();
            Self::sweep_map(&mut map, SESSION_IDLE_TTL)
        };
        Self::close_evicted_async(evicted, true);
        if let Ok(mut locks) = self.checkpoint_locks.lock() {
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
    }

    fn prune_checkpoints(dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let now = std::time::SystemTime::now();
        let mut files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
        let mut history_files: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(now);
            if name.starts_with("session_") && name.ends_with(".dio") {
                files.push((path, modified));
            } else if name.starts_with(".dioptas-recovery-history-") && name.ends_with(".h5") {
                history_files.push((path, modified));
            }
        }
        files.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (idx, (path, modified)) in files.into_iter().enumerate() {
            let too_old = now
                .duration_since(modified)
                .map(|age| age > CHECKPOINT_MAX_AGE)
                .unwrap_or(false);
            if idx >= CHECKPOINT_MAX_FILES || too_old {
                let _ = std::fs::remove_file(&path);
                let history = path.with_extension("dio.history");
                let _ = std::fs::remove_file(history);
            }
        }
        history_files.sort_by_key(|a| std::cmp::Reverse(a.1));
        for (idx, (path, modified)) in history_files.into_iter().enumerate() {
            let too_old = now
                .duration_since(modified)
                .map(|age| age > CHECKPOINT_MAX_AGE)
                .unwrap_or(false);
            if idx >= CHECKPOINT_MAX_FILES || too_old {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    fn checkpoint_path_for(&self, key: &str) -> Option<PathBuf> {
        let dir = self.checkpoint_dir.as_ref()?;
        Some(dir.join(format!("session_{key}.dio")))
    }

    fn close_evicted_async(evicted: Vec<Arc<LiveSession>>, checkpoint: bool) {
        for live in evicted {
            tokio::spawn(async move {
                if checkpoint && live.processor.is_alive() {
                    Self::checkpoint_session(&live).await;
                }
                let _ = tokio::task::spawn_blocking(move || {
                    live.processor.close();
                    live.euxfel.close_worker();
                })
                .await;
            });
        }
    }

    fn sweep_map(
        map: &mut HashMap<String, Arc<LiveSession>>,
        idle_ttl: Duration,
    ) -> Vec<Arc<LiveSession>> {
        let now = Instant::now();
        let stale_keys: Vec<String> = map
            .iter()
            .filter_map(|(k, v)| {
                let dead = !v.processor.is_alive();
                let idle_expired = v.is_disconnected()
                    && now.saturating_duration_since(v.last_activity()) >= idle_ttl;
                (dead || idle_expired).then(|| k.clone())
            })
            .collect();
        let mut evicted = Vec::with_capacity(stale_keys.len());
        for k in stale_keys {
            if let Some(v) = map.remove(&k) {
                evicted.push(v);
            }
        }
        evicted
    }

    fn evict_lru_disconnected(
        map: &mut HashMap<String, Arc<LiveSession>>,
    ) -> Option<Arc<LiveSession>> {
        let lru_key = map
            .iter()
            .filter(|(_, v)| v.is_disconnected())
            .min_by_key(|(_, v)| v.last_activity())
            .map(|(k, _)| k.clone())?;
        map.remove(&lru_key)
    }

    async fn get_or_spawn(
        &self,
        key: &str,
        processor_cfg: &ProcessorConfig,
        euxfel_cfg: &euxfel::EuxfelConfig,
        root: Option<PathBuf>,
    ) -> Result<SessionLease, String> {
        let mut evicted = Vec::new();
        {
            let mut map = self.sessions.lock().unwrap();
            if let Some(existing) = map.get(key).cloned() {
                if existing.processor.is_alive() {
                    let lease = SessionLease::acquire(existing);
                    evicted.extend(Self::sweep_map(&mut map, SESSION_IDLE_TTL));
                    drop(map);
                    Self::close_evicted_async(evicted, true);
                    return Ok(lease);
                }
                if let Some(dead) = map.remove(key) {
                    evicted.push(dead);
                }
            }
            evicted.extend(Self::sweep_map(&mut map, SESSION_IDLE_TTL));
        }
        Self::close_evicted_async(evicted, true);

        let checkpoint_path = self.checkpoint_path_for(key);
        let checkpoint_lock = self.checkpoint_lock_for(key);
        let cfg = processor_cfg.clone();
        let processor = tokio::task::spawn_blocking(move || ProcessorSession::spawn(&cfg))
            .await
            .map_err(|e| e.to_string())??;
        let processor = Arc::new(processor);

        let euxfel = Arc::new(euxfel::EuxfelSessionBridge::new(euxfel_cfg.clone(), root));

        // Restore persisted recovery checkpoint first if present, serialized against
        // any in-flight eviction or disconnect checkpoint for the same session key.
        // Only preload `--project` when no checkpoint file exists on disk, OR when
        // `--project` points to a newer or different base `.dio` than the one that
        // seeded the checkpoint (so beamtime users automatically pick up updated calibrations).
        let mut recovery_failed = false;
        let mut checkpoint_present = false;
        let mut recovered_euxfel_ui: Option<Value> = None;
        let mut recovered_state: Option<Value> = None;
        {
            let _guard = checkpoint_lock.lock().await;
            if let Some(path) = &checkpoint_path
                && path.is_file()
            {
                let prefer_project = self
                    .initial_project
                    .as_deref()
                    .is_some_and(|proj| should_prefer_initial_project(proj, path));
                if !prefer_project {
                    checkpoint_present = true;
                    let restored = call_startup_with_optional_skip_raw(
                        &processor,
                        "recovery_restore",
                        json!({
                            "path": path.to_string_lossy(),
                            "defer_integration": true,
                            "skip_raw_image": true,
                            "requested_products": { "cake": false, "rings": false },
                        }),
                    )
                    .await;
                    let parsed_hdr = restored
                        .ok()
                        .and_then(|pkt| serde_json::from_slice::<Value>(pkt.header_json()?).ok());
                    let ok = parsed_hdr
                        .as_ref()
                        .and_then(|hdr| hdr["result"]["ok"].as_bool())
                        .unwrap_or(false);
                    if ok {
                        if let Some(hdr) = parsed_hdr {
                            let eu = &hdr["result"]["recoveryUi"]["euxfel"];
                            if eu.is_object() {
                                recovered_euxfel_ui = Some(eu.clone());
                            }
                            if hdr["result"]["state"].is_object() {
                                recovered_state = Some(hdr["result"]["state"].clone());
                            }
                        }
                    } else {
                        recovery_failed = true;
                    }
                }
            }
        }

        if checkpoint_present {
            if euxfel.enabled() {
                let restored_from_ui = recovered_euxfel_ui
                    .as_ref()
                    .is_some_and(|snap| euxfel.restore_recovery_snapshot(snap));
                if restored_from_ui {
                    if let Some(st) = recovered_state.as_ref()
                        && let (Some(idx), Some(count)) = (
                            st.get("configurationIndex")
                                .and_then(Value::as_u64)
                                .and_then(|v| usize::try_from(v).ok()),
                            st.get("configurationCount")
                                .and_then(Value::as_u64)
                                .and_then(|v| usize::try_from(v).ok()),
                        )
                    {
                        euxfel.sync_configuration_state(idx, count);
                    }
                } else if let Some(st) = recovered_state.as_ref() {
                    let _ = euxfel.restore_from_processor_state(st);
                }
                if euxfel.has_any_config() {
                    let b = euxfel.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        b.prune_inaccessible_restored_configs()
                    })
                    .await;
                }
            }
        } else if let Some(proj_path) = &self.initial_project {
            if let Some(ckpt) = &checkpoint_path {
                record_initial_project_marker(proj_path, ckpt);
            }
            let mut open_payload = json!({
                "path": proj_path.to_string_lossy(),
                "defer_integration": true,
                "skip_raw_image": true,
                "requested_products": { "cake": false, "rings": false },
            });
            if euxfel.enabled() {
                open_payload["include_euxfel"] = json!(true);
            }
            match call_startup_with_optional_skip_raw(&processor, "open_project", open_payload)
                .await
            {
                Ok(pkt) if euxfel::packet_committed_replacement(&pkt) => {
                    if euxfel.enabled() {
                        let (proj_eu, cleaned_pkt) = euxfel::take_project_euxfel(&pkt);
                        let proc_state = euxfel::packet_state(&cleaned_pkt);
                        let (active_after, count_after) =
                            euxfel::packet_configuration_state(&cleaned_pkt).unwrap_or((0, 1));
                        euxfel.sync_configuration_state(active_after, count_after);
                        let gen0 = euxfel.generation();
                        let b = euxfel.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            b.restore_project_checked(
                                gen0,
                                proj_eu.as_ref(),
                                proc_state.as_ref(),
                                active_after,
                                count_after,
                            )
                        })
                        .await;
                    }
                }
                Ok(pkt) => {
                    let detail = packet_error_message(&pkt)
                        .unwrap_or_else(|| "startup project was rejected".to_owned());
                    eprintln!(
                        "dioptas-web: failed to preload --project {}: {detail}",
                        proj_path.display()
                    );
                }
                Err(err) => {
                    eprintln!(
                        "dioptas-web: failed to preload --project {}: {err}",
                        proj_path.display()
                    );
                }
            }
        }
        let live = Arc::new(LiveSession {
            processor,
            euxfel,
            checkpoint_path,
            checkpoint_lock,
            recovery_protected: std::sync::atomic::AtomicBool::new(recovery_failed),
            active_connections: AtomicUsize::new(0),
            last_activity: Mutex::new(Instant::now()),
        });

        let mut evicted_on_insert = Vec::new();
        let mut discarded_uninserted = Vec::new();
        let result = {
            let mut map = self.sessions.lock().unwrap();
            if let Some(existing) = map.get(key).cloned() {
                if existing.processor.is_alive() {
                    // Another concurrent connect won the race; drop our newly spawned duplicate
                    // without checkpointing so it cannot overwrite `session_<key>.dio`.
                    discarded_uninserted.push(live);
                    Ok(SessionLease::acquire(existing))
                } else {
                    if let Some(dead) = map.remove(key) {
                        evicted_on_insert.push(dead);
                    }
                    let lease = SessionLease::acquire(live.clone());
                    map.insert(key.to_owned(), live);
                    Ok(lease)
                }
            } else {
                evicted_on_insert.extend(Self::sweep_map(&mut map, SESSION_IDLE_TTL));
                while map.len() >= MAX_SESSIONS {
                    if let Some(lru) = Self::evict_lru_disconnected(&mut map) {
                        evicted_on_insert.push(lru);
                    } else {
                        break;
                    }
                }
                if map.len() >= MAX_SESSIONS {
                    discarded_uninserted.push(live);
                    Err(format!(
                        "Maximum concurrent sessions ({MAX_SESSIONS}) reached."
                    ))
                } else {
                    let lease = SessionLease::acquire(live.clone());
                    map.insert(key.to_owned(), live);
                    Ok(lease)
                }
            }
        };
        Self::close_evicted_async(evicted_on_insert, true);
        Self::close_evicted_async(discarded_uninserted, false);
        result
    }

    async fn checkpoint_session(live: &Arc<LiveSession>) {
        if !live.processor.is_alive() || live.recovery_protected.load(Ordering::Acquire) {
            return;
        }
        let Some(path) = &live.checkpoint_path else {
            return;
        };
        let _guard = live.checkpoint_lock.lock().await;
        // Serialize with in-flight EuXFEL steps and image/project replacements so
        // `ui["euxfel"]` and the processor's `.dio` checkpoint describe the same state.
        let Ok(_step_guard) =
            tokio::time::timeout(Duration::from_secs(10), live.euxfel.step_lock.lock()).await
        else {
            return;
        };
        if !live.processor.is_alive() || live.recovery_protected.load(Ordering::Acquire) {
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut ui = serde_json::Map::new();
        if let Some(euxfel_snap) = live.euxfel.recovery_snapshot() {
            ui.insert("euxfel".into(), euxfel_snap);
        }
        let saved = live
            .processor
            .call(
                "recovery_checkpoint",
                json!({ "path": path.to_string_lossy(), "ui": Value::Object(ui) }),
                Vec::new(),
                None,
            )
            .await;
        if saved.is_ok() && path.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            }
            if let Some(parent) = path.parent() {
                Self::prune_checkpoints(parent);
            }
        }
    }

    async fn checkpoint_and_close_all(&self) {
        let sessions: Vec<Arc<LiveSession>> = {
            let mut map = self.sessions.lock().unwrap();
            map.drain().map(|(_, v)| v).collect()
        };
        let tasks = sessions.into_iter().map(|live| async move {
            Self::checkpoint_session(&live).await;
            let _ = tokio::task::spawn_blocking(move || {
                live.processor.close();
                live.euxfel.close_worker();
            })
            .await;
        });
        futures_util::future::join_all(tasks).await;
    }
}

#[derive(Clone, Debug)]
struct AuthConfig {
    tcp_mode: bool,
    token: Option<String>,
    allowed_hosts: Vec<String>,
}

#[derive(Clone)]
struct AppState {
    dist_dir: PathBuf,
    processor: ProcessorConfig,
    fs: fs_api::FsConfig,
    euxfel: euxfel::EuxfelConfig,
    euxfel_meta: Arc<euxfel::EuxfelMetaWorker>,
    glassure_url: Option<String>,
    initial_project_name: Option<String>,
    sessions: Arc<SessionPool>,
    auth: AuthConfig,
    allow_custom_commands: bool,
}

impl axum::extract::FromRef<AppState> for fs_api::FsConfig {
    fn from_ref(state: &AppState) -> Self {
        state.fs.clone()
    }
}

impl axum::extract::FromRef<AppState> for euxfel::EuxfelConfig {
    fn from_ref(state: &AppState) -> Self {
        state.euxfel.clone()
    }
}

impl axum::extract::FromRef<AppState> for Arc<euxfel::EuxfelMetaWorker> {
    fn from_ref(state: &AppState) -> Self {
        state.euxfel_meta.clone()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WsRequest {
    id: u64,
    action: String,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    cached_buffers: Vec<String>,
    #[serde(default)]
    cached_products: Option<Value>,
    #[serde(default)]
    skip_raw_image: bool,
    #[serde(default)]
    progressive: Option<bool>,
}

/// Strip the redundant `rawImage` field and its trailing binary buffer when the
/// client is displaying the processed `image` and both have distinct buffer IDs.
#[cfg(test)]
fn strip_unused_raw_image(packet: EncodedPacket) -> EncodedPacket {
    euxfel::rewrite_packet(packet, None, None, true)
}

const FLAG_RAW: u8 = 0;
const FLAG_DEFLATE_RAW: u8 = 1;
const FLAG_CHUNK_RAW: u8 = 2;
const FLAG_CHUNK_DEFLATE_RAW: u8 = 3;
const FLAG_PROG_RAW: u8 = 4;
const FLAG_PROG_DEFLATE_RAW: u8 = 5;
const FLAG_PROG_CHUNK_RAW: u8 = 6;
const FLAG_PROG_CHUNK_DEFLATE_RAW: u8 = 7;
const COMPRESS_MIN_BYTES: usize = 64 * 1024;
const PROGRESSIVE_MIN_BYTES: usize = 256 * 1024;
/// Bound progressive eligibility per raster so a single reply's in-flight
/// buffers never exceed the client's 128 MiB progressive buffer budget.
const PROGRESSIVE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Keep every WebSocket frame well below Tornado / jupyter-server-proxy's 10 MiB limit
/// (and typical nginx/JupyterHub proxy caps), even for 33-64 MiB Varex/Eiger frames.
const MAX_WS_CHUNK_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize, Default)]
struct WsQuery {
    compress: Option<String>,
    bf16: Option<String>,
    progressive: Option<String>,
    session: Option<String>,
}

#[derive(Clone)]
struct ProgressiveRasterSpec {
    buffer_id: String,
    width: usize,
    height: usize,
    bytes: Arc<Vec<u8>>,
}

fn collect_f32_rasters(
    value: &Value,
    rasters: &mut std::collections::HashMap<String, Option<(usize, usize)>>,
) {
    match value {
        Value::Object(map) => {
            if matches!(
                map.get("dtype").and_then(Value::as_str),
                Some("f32" | "f32le")
            ) && let Some(id) = map.get("bufferId").and_then(Value::as_str)
            {
                let dims = map
                    .get("width")
                    .and_then(Value::as_u64)
                    .zip(map.get("height").and_then(Value::as_u64))
                    .map(|(w, h)| (w as usize, h as usize));
                rasters
                    .entry(id.to_owned())
                    .and_modify(|existing| {
                        if existing.is_none() {
                            *existing = dims;
                        }
                    })
                    .or_insert(dims);
            }
            for v in map.values() {
                collect_f32_rasters(v, rasters);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_f32_rasters(v, rasters);
            }
        }
        _ => {}
    }
}

/// Convert large `f32` display raster buffers in a `dioptas-processor` packet to
/// BFloat16 (`bf16`, top 16 bits of IEEE-754 float32) on the web wire.
/// When `progressive` is true, large 2D rasters emit Pass 1 inline as a block-mean
/// preview (`bf16-p4m` 4x4 for >= 4M px so a 2880x2880 frame + pattern fits in one
/// unchunked frame, `bf16-p2m` 2x2 for smaller rasters) and return
/// `ProgressiveRasterSpec` entries for Pass 2 (full 1x1 `bf16`). Desktop Tauri IPC
/// never runs this path.
fn encode_bf16_packet_with_mode(
    packet: &EncodedPacket,
    progressive: bool,
) -> Option<(Vec<u8>, Vec<ProgressiveRasterSpec>)> {
    let mut header: Value = serde_json::from_slice(packet.header_json()?).ok()?;
    let mut f32_rasters = std::collections::HashMap::new();
    let mut progressive_ids = std::collections::HashSet::new();
    let mut primary_image_id: Option<String> = None;
    if let Some(result) = header.get("result") {
        collect_f32_rasters(result, &mut f32_rasters);
        // Restrict 2-pass progressive streaming to primary detector images
        // rendered by RasterView (which observes progressive updates). Batch
        // matrices, shifted cakes, and small previews stay single-shot bf16.
        for key in ["image", "rawImage"] {
            if let Some(id) = result
                .get(key)
                .and_then(|v| v.get("bufferId"))
                .and_then(Value::as_str)
            {
                if key == "image" {
                    primary_image_id = Some(id.to_owned());
                }
                progressive_ids.insert(id.to_owned());
            }
        }
    }
    if f32_rasters.is_empty() {
        return None;
    }
    let buffers = header.get_mut("buffers")?.as_array_mut()?;
    if buffers.len() != packet.buffers.len() {
        return None;
    }
    let mut any_encoded = false;
    let mut progressive_specs = Vec::new();
    let src_total: usize = packet.buffers.iter().map(|b| b.len()).sum();
    let mut out_payload = Vec::with_capacity(if progressive {
        src_total / 8 + 4096
    } else {
        src_total / 2 + 1024
    });

    for (entry, buf_arc) in buffers.iter_mut().zip(packet.buffers.iter()) {
        let id = entry.get("id").and_then(Value::as_str)?.to_owned();
        let slice = buf_arc.as_slice();
        let len = slice.len();

        let dims = f32_rasters.get(&id).copied().flatten();
        if progressive
            && progressive_ids.contains(&id)
            && let Some((w, h)) = dims
            && w >= 64
            && h >= 64
            && w.checked_mul(h).and_then(|n| n.checked_mul(4)) == Some(len)
            && (PROGRESSIVE_MIN_BYTES..=PROGRESSIVE_MAX_BYTES).contains(&len)
        {
            any_encoded = true;
            let block = if w.saturating_mul(h) >= 4_000_000 {
                4usize
            } else {
                2usize
            };
            let wire_encoding = if block == 4 { "bf16-p4m" } else { "bf16-p2m" };
            let preview = encode_bf16_block_mean_parallel(slice, w, h, block);
            let p1_len = preview.len();
            out_payload.extend_from_slice(&preview);
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("length".into(), json!(p1_len));
                obj.insert("wireEncoding".into(), json!(wire_encoding));
                obj.insert("width".into(), json!(w));
                obj.insert("height".into(), json!(h));
            }
            progressive_specs.push(ProgressiveRasterSpec {
                buffer_id: id,
                width: w,
                height: h,
                bytes: Arc::clone(buf_arc),
            });
        } else if f32_rasters.contains_key(&id) && len >= 65_536 && len.is_multiple_of(4) {
            any_encoded = true;
            let encoded = encode_bf16_full_parallel(slice);
            let enc_len = encoded.len();
            out_payload.extend_from_slice(&encoded);
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("length".into(), json!(enc_len));
                obj.insert("wireEncoding".into(), json!("bf16"));
            }
        } else {
            out_payload.extend_from_slice(slice);
        }
    }

    if !any_encoded {
        return None;
    }
    if let Some(primary_id) = primary_image_id.as_deref()
        && let Some(pos) = progressive_specs
            .iter()
            .position(|spec| spec.buffer_id == primary_id)
        && pos > 0
    {
        let primary = progressive_specs.remove(pos);
        progressive_specs.insert(0, primary);
    }
    let new_header = serde_json::to_vec(&header).ok()?;
    let mut out = Vec::with_capacity(4 + new_header.len() + out_payload.len());
    out.extend_from_slice(&(new_header.len() as u32).to_le_bytes());
    out.extend_from_slice(&new_header);
    out.extend_from_slice(&out_payload);
    Some((out, progressive_specs))
}

#[cfg(test)]
fn encode_bf16_packet(packet: &EncodedPacket) -> Option<Vec<u8>> {
    encode_bf16_packet_with_mode(packet, false).map(|(out, _)| out)
}

fn encode_progressive_pass(spec: &ProgressiveRasterSpec, pass: u8) -> Vec<u8> {
    let w = spec.width;
    let h = spec.height;
    let id_bytes = spec.buffer_id.as_bytes();
    let encoded = encode_bf16_full_parallel(spec.bytes.as_slice());
    let mut out = Vec::with_capacity(11 + id_bytes.len() + encoded.len());
    out.push(pass);
    out.extend_from_slice(&(w as u32).to_le_bytes());
    out.extend_from_slice(&(h as u32).to_le_bytes());
    out.extend_from_slice(&(id_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(id_bytes);
    out.extend_from_slice(&encoded);
    out
}

fn frame_body_timed(
    stream_id: u64,
    effective: &[u8],
    allow_deflate: bool,
    is_progressive: bool,
) -> (Vec<Vec<u8>>, f64, usize) {
    let t1 = std::time::Instant::now();
    let mut compressed_buf: Option<Vec<u8>> = None;
    if allow_deflate && effective.len() >= COMPRESS_MIN_BYTES {
        let mut encoder =
            DeflateEncoder::new(Vec::with_capacity(effective.len() / 2), Compression::fast());
        if encoder.write_all(effective).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() < (effective.len() * 9) / 10
        {
            compressed_buf = Some(compressed);
        }
    }
    let deflate_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let (is_deflate, body): (bool, &[u8]) = match compressed_buf.as_deref() {
        Some(c) => (true, c),
        None => (false, effective),
    };
    let wire_bytes = body.len();

    let (raw_flag, deflate_flag, chunk_raw_flag, chunk_deflate_flag) = if is_progressive {
        (
            FLAG_PROG_RAW,
            FLAG_PROG_DEFLATE_RAW,
            FLAG_PROG_CHUNK_RAW,
            FLAG_PROG_CHUNK_DEFLATE_RAW,
        )
    } else {
        (
            FLAG_RAW,
            FLAG_DEFLATE_RAW,
            FLAG_CHUNK_RAW,
            FLAG_CHUNK_DEFLATE_RAW,
        )
    };

    if body.len() <= MAX_WS_CHUNK_BYTES {
        let mut out = Vec::with_capacity(9 + body.len());
        out.extend_from_slice(&stream_id.to_le_bytes());
        out.push(if is_deflate { deflate_flag } else { raw_flag });
        out.extend_from_slice(body);
        return (vec![out], deflate_ms, wire_bytes);
    }

    let flag = if is_deflate {
        chunk_deflate_flag
    } else {
        chunk_raw_flag
    };
    let total_chunks = body.len().div_ceil(MAX_WS_CHUNK_BYTES) as u32;
    let frames = body
        .chunks(MAX_WS_CHUNK_BYTES)
        .enumerate()
        .map(|(index, chunk)| {
            let mut out = Vec::with_capacity(17 + chunk.len());
            out.extend_from_slice(&stream_id.to_le_bytes());
            out.push(flag);
            out.extend_from_slice(&(index as u32).to_le_bytes());
            out.extend_from_slice(&total_chunks.to_le_bytes());
            out.extend_from_slice(chunk);
            out
        })
        .collect();
    (frames, deflate_ms, wire_bytes)
}

fn frame_reply_timed(
    client_id: u64,
    packet: &EncodedPacket,
    allow_deflate: bool,
    allow_bf16: bool,
    allow_progressive: bool,
) -> (Vec<Vec<u8>>, Vec<ProgressiveRasterSpec>, f64, f64, usize) {
    let t0 = std::time::Instant::now();
    let encoded = if allow_bf16 {
        encode_bf16_packet_with_mode(packet, allow_progressive)
    } else {
        None
    };
    let bf16_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let (bf16_buf, progressive_specs) = match encoded {
        Some((buf, specs)) => (Some(buf), specs),
        None => (None, Vec::new()),
    };
    let fallback_flat;
    let effective = match bf16_buf.as_deref() {
        Some(buf) => buf,
        None => {
            if packet.buffers.is_empty() {
                packet.header.as_slice()
            } else {
                fallback_flat = packet.try_to_vec().unwrap_or_else(|_| {
                    metadata_packet(
                        json!({ "ok": false, "error": "Response exceeds packet size limit." }),
                    )
                    .header
                });
                fallback_flat.as_slice()
            }
        }
    };
    let (frames, deflate_ms, wire_bytes) =
        frame_body_timed(client_id, effective, allow_deflate, false);
    (frames, progressive_specs, bf16_ms, deflate_ms, wire_bytes)
}

fn frame_reply(
    client_id: u64,
    packet: &EncodedPacket,
    allow_deflate: bool,
    allow_bf16: bool,
) -> Vec<Vec<u8>> {
    frame_reply_timed(client_id, packet, allow_deflate, allow_bf16, false).0
}

async fn send_reply_frames(out_tx: &mpsc::Sender<Message>, frames: Vec<Vec<u8>>) {
    for frame in frames {
        if out_tx.send(Message::Binary(frame.into())).await.is_err() {
            break;
        }
    }
}

async fn send_progressive_frames_cancellable(
    prog_tx: &mpsc::Sender<(u64, Message)>,
    frames: Vec<Vec<u8>>,
    generation: &std::sync::atomic::AtomicU64,
    expected_gen: u64,
) -> bool {
    for frame in frames {
        if generation.load(std::sync::atomic::Ordering::Acquire) != expected_gen {
            return false;
        }
        if prog_tx
            .send((expected_gen, Message::Binary(frame.into())))
            .await
            .is_err()
        {
            return false;
        }
    }
    true
}

fn action_supersedes_progressive(action: &str) -> bool {
    // Only explicit read-only / non-image-replacing queries keep an in-flight
    // progressive refinement alive; everything else supersedes it.
    !matches!(
        action,
        "progress"
            | "pixel"
            | "integrate"
            | "validation_position"
            | "image_levels"
            | "map_levels"
            | "batch_levels"
            | "map_display"
            | "map_snapshot"
            | "batch_snapshot"
            | "integration_diagnostics"
            | "integration_phase_guides"
            | "integration_correction_preview"
            | "integration_correction_preload"
            | "integration_glassure_patterns"
            | "integration_overlay"
            | "batch_glassure_profiles"
            | "display_products"
            | "save_project"
            | "save_combined_pattern"
            | "integration_save_pattern"
            | "integration_save_image"
            | "integration_save_cake"
            | "mask_save"
            | "calibration_save_poni"
            | "euxfel_clear_cache"
            | "live_stream_poll"
    )
}

// A failed, cancelled or metadata-only command leaves the same preview on
// screen. Revoke its second pass only for a successful detector replacement.
fn refinement_generation(
    generation: &std::sync::atomic::AtomicU64,
    action: &str,
    packet: &EncodedPacket,
) -> u64 {
    if (action_supersedes_progressive(action) || action == "live_stream_poll")
        && euxfel::packet_replaced_detector(packet)
    {
        generation.fetch_add(1, Ordering::AcqRel) + 1
    } else {
        generation.load(Ordering::Acquire)
    }
}

fn action_replaces_image(action: &str) -> bool {
    matches!(
        action,
        "open_image" | "live_stream_connect" | "live_stream_poll" | "live_stream_control"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NonEuxfelLockMode {
    None,
    ConfigReadLock,
    StepLock,
}

fn non_euxfel_lock_mode(
    action: &str,
    always_step_lock: bool,
    euxfel_active: bool,
) -> NonEuxfelLockMode {
    if matches!(action, "progress" | "cancel_refinement") {
        return NonEuxfelLockMode::None;
    }
    if always_step_lock {
        return NonEuxfelLockMode::StepLock;
    }
    let is_non_blocking_query = matches!(
        action,
        "pixel"
            | "scxrd_pixel"
            | "validation_position"
            | "integration_diagnostics"
            | "integration_phase_guides"
            | "integration_correction_preview"
            | "integration_correction_preload"
            | "integration_overlay"
            | "integration_glassure_patterns"
            | "integration_save_pattern"
    );
    if euxfel_active && !is_non_blocking_query {
        NonEuxfelLockMode::StepLock
    } else {
        NonEuxfelLockMode::ConfigReadLock
    }
}

/// Escape JSON for safe inline `<script>` embedding (prevents `</script>` breakout).
fn safe_inline_json(value: &Value) -> String {
    value
        .to_string()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthSource {
    Exempt,
    Header,
    Query,
    Cookie,
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn generate_random_token() -> String {
    let mut bytes = [0u8; 32];
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut f = std::fs::File::open("/dev/urandom")
            .expect("Cannot open /dev/urandom to generate dioptas-web access token");
        f.read_exact(&mut bytes)
            .expect("Cannot read /dev/urandom to generate dioptas-web access token");
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        assert_eq!(
            status, 0,
            "BCryptGenRandom failed while generating dioptas-web access token"
        );
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Extract a lowercased hostname (preserving brackets for IPv6 literals, stripping `:port`).
fn extract_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'\\' | b'@' | b'?' | b'#'))
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        return Some(format!("[{}]", addr.to_ascii_lowercase()));
    }
    let host = match trimmed.rsplit_once(':') {
        Some((h, port)) if !h.contains(':') => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            h
        }
        _ => trimmed,
    };
    if host.is_empty() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

fn is_loopback_host(raw_host: &str) -> bool {
    extract_hostname(raw_host)
        .is_some_and(|hostname| matches!(hostname.as_str(), "127.0.0.1" | "localhost" | "[::1]"))
}

/// Normalize a `host[:port]` authority for comparison, stripping `:80` / `:443`
/// when it matches `default_port`.
fn normalize_authority(raw: &str, default_port: u16) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'\\' | b'@' | b'?' | b'#'))
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        let host = format!("[{}]", addr.to_ascii_lowercase());
        if after.is_empty() {
            return Some(host);
        }
        let port_str = after.strip_prefix(':')?;
        let port: u16 = port_str.parse().ok()?;
        return if port == default_port {
            Some(host)
        } else {
            Some(format!("{host}:{port}"))
        };
    }
    if let Some((h, port_str)) = trimmed.rsplit_once(':')
        && !h.contains(':')
    {
        if h.is_empty() {
            return None;
        }
        let port: u16 = port_str.parse().ok()?;
        let host = h.to_ascii_lowercase();
        return if port == default_port {
            Some(host)
        } else {
            Some(format!("{host}:{port}"))
        };
    }
    Some(trimmed.to_ascii_lowercase())
}

fn is_host_allowed(raw_host: &str, allowed_hosts: &[String]) -> bool {
    let Some(hostname) = extract_hostname(raw_host) else {
        return false;
    };
    if matches!(hostname.as_str(), "127.0.0.1" | "localhost" | "[::1]") {
        return true;
    }
    allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&hostname))
}

fn validate_tcp_host(headers: &HeaderMap, auth: &AuthConfig) -> Result<(), (StatusCode, String)> {
    if !auth.tcp_mode {
        return Ok(());
    }
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return Err((
            StatusCode::FORBIDDEN,
            "Rejected request without Host header.".into(),
        ));
    };
    if !is_host_allowed(host, &auth.allowed_hosts) {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Rejected request with disallowed Host header: {host}"),
        ));
    }
    Ok(())
}

fn query_token(query: Option<&str>) -> Option<&str> {
    let q = query?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "token"
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    None
}

fn cookie_token(headers: &HeaderMap) -> Option<&str> {
    for raw in headers.get_all(header::COOKIE) {
        let Ok(s) = raw.to_str() else { continue };
        for part in s.split(';') {
            let part = part.trim();
            if let Some((name, value)) = part.split_once('=')
                && name.trim() == SESSION_COOKIE_NAME
            {
                let v = value.trim();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn check_auth(
    headers: &HeaderMap,
    query: Option<&str>,
    auth: &AuthConfig,
) -> Result<AuthSource, (StatusCode, String)> {
    if !auth.tcp_mode {
        return Ok(AuthSource::Exempt);
    }
    let Some(expected) = auth.token.as_deref() else {
        return Ok(AuthSource::Exempt);
    };
    let expected_bytes = expected.as_bytes();

    if let Some(auth_hdr) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(bearer) = auth_hdr
            .strip_prefix("Bearer ")
            .or_else(|| auth_hdr.strip_prefix("bearer "))
        && ct_eq(bearer.trim().as_bytes(), expected_bytes)
    {
        return Ok(AuthSource::Header);
    }
    if let Some(hdr_token) = headers.get("x-dioptas-token").and_then(|v| v.to_str().ok())
        && ct_eq(hdr_token.trim().as_bytes(), expected_bytes)
    {
        return Ok(AuthSource::Header);
    }
    if let Some(q_tok) = query_token(query)
        && ct_eq(q_tok.as_bytes(), expected_bytes)
    {
        return Ok(AuthSource::Query);
    }
    if let Some(c_tok) = cookie_token(headers)
        && ct_eq(c_tok.as_bytes(), expected_bytes)
    {
        return Ok(AuthSource::Cookie);
    }
    Err((
        StatusCode::UNAUTHORIZED,
        "Unauthorized: valid dioptas-web token required.".into(),
    ))
}

async fn tcp_security_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if !state.auth.tcp_mode {
        return next.run(req).await;
    }
    if let Err(err) = validate_tcp_host(req.headers(), &state.auth) {
        return err.into_response();
    }
    let path = req.uri().path().to_owned();
    if matches!(
        path.as_str(),
        "/api/health" | "/favicon.ico" | "/favicon.svg"
    ) {
        return next.run(req).await;
    }
    let auth_source = match check_auth(req.headers(), req.uri().query(), &state.auth) {
        Ok(src) => src,
        Err(err) => return err.into_response(),
    };
    let set_cookie = matches!(path.as_str(), "/" | "/index.html")
        && auth_source == AuthSource::Query
        && state.auth.token.is_some();
    let mut response = next.run(req).await;
    if set_cookie && let Some(token) = &state.auth.token {
        let cookie_val =
            format!("{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Path=/");
        if let Ok(hdr) = HeaderValue::from_str(&cookie_val) {
            response.headers_mut().append(header::SET_COOKIE, hdr);
        }
    }
    response
}

/// Verify that a browser WebSocket upgrade's `Origin` matches the request's `Host`
/// (or `X-Forwarded-Host` behind JupyterHub) to block Cross-Site WebSocket Hijacking
/// and DNS rebinding.
fn check_ws_origin(
    headers: &HeaderMap,
    auth: &AuthConfig,
    auth_source: AuthSource,
) -> Result<(), (StatusCode, String)> {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        if auth.tcp_mode && auth_source == AuthSource::Cookie {
            return Err((
                StatusCode::FORBIDDEN,
                "Rejected WebSocket without Origin header.".into(),
            ));
        }
        return Ok(());
    };
    let Some((scheme, rest)) = origin.split_once("://") else {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Rejected malformed Origin header: {origin}"),
        ));
    };
    let default_port = if scheme.eq_ignore_ascii_case("http") {
        80
    } else if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Rejected cross-origin WebSocket from {origin}"),
        ));
    };
    let raw_origin_host = rest.split('/').next().unwrap_or("");
    let Some(origin_host) = normalize_authority(raw_origin_host, default_port) else {
        return Err((
            StatusCode::FORBIDDEN,
            format!("Rejected cross-origin WebSocket from {origin}"),
        ));
    };

    if auth.tcp_mode {
        // Server-to-server proxies (such as `jupyter-server-proxy` over TCP on Windows
        // or with DIOPTAS_WEB_TCP=1) authenticate with an explicit header token
        // (`X-Dioptas-Token` / `Authorization: Bearer`) and forward the browser's
        // Origin alongside X-Forwarded-Host.
        let header_forwarded_matches = auth_source == AuthSource::Header
            && headers
                .get("x-forwarded-host")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|raw| {
                    raw.split(',').any(|h| {
                        normalize_authority(h, default_port).is_some_and(|norm| norm == origin_host)
                    })
                });
        if header_forwarded_matches {
            return Ok(());
        }
        if !is_host_allowed(&origin_host, &auth.allowed_hosts) {
            return Err((
                StatusCode::FORBIDDEN,
                format!("Rejected WebSocket Origin outside allowed hosts: {origin}"),
            ));
        }
        let host_matches = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| normalize_authority(raw, default_port))
            .is_some_and(|h| h == origin_host);
        let forwarded_matches = headers
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|raw| {
                raw.split(',').any(|h| {
                    normalize_authority(h, default_port).is_some_and(|norm| {
                        norm == origin_host && is_host_allowed(&norm, &auth.allowed_hosts)
                    })
                })
            });
        // Server-to-server proxies (such as `jupyter-server-proxy` over TCP) authenticate
        // with an explicit header token (`X-Dioptas-Token` / `Authorization: Bearer`) and
        // rewrite `Host` to `127.0.0.1:<ephemeral>`, while forwarding the browser's
        // loopback `Origin` (e.g. `http://localhost:8888`).
        let header_proxy_loopback =
            auth_source == AuthSource::Header && is_loopback_host(&origin_host);
        if host_matches || forwarded_matches || header_proxy_loopback {
            return Ok(());
        }
        return Err((
            StatusCode::FORBIDDEN,
            format!("Rejected cross-origin WebSocket from {origin}"),
        ));
    }

    let host_matches = |header_name: &str| -> bool {
        headers
            .get(header_name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|raw| {
                raw.split(',')
                    .any(|h| normalize_authority(h, default_port).is_some_and(|n| n == origin_host))
            })
    };

    if host_matches("host") || host_matches("x-forwarded-host") {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        format!("Rejected cross-origin WebSocket from {origin}"),
    ))
}

fn is_blocked_custom_command(action: &str, payload: &Value, allow_custom_commands: bool) -> bool {
    if allow_custom_commands || action != "custom_command" {
        return false;
    }
    matches!(
        payload["operation"].as_str(),
        Some("save" | "run" | "delete")
    )
}

fn is_blocked_ws_action(action: &str) -> bool {
    action.starts_with("recovery_") || action.starts_with("development_")
}

async fn index_html(State(state): State<AppState>) -> Result<Html<String>, (StatusCode, String)> {
    let index_path = state.dist_dir.join("index.html");
    let raw = tokio::fs::read_to_string(&index_path).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(
                "Cannot read {}: {e}. Run `npm run build` first or pass --dist <dir>.",
                index_path.display()
            ),
        )
    })?;
    let bootstrap = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "startDir": state.fs.start_dir.to_string_lossy(),
        "rootDir": state.fs.root.as_ref().map(|r| r.to_string_lossy().into_owned()),
        "euxfel": state.euxfel.enabled,
        "glassureUrl": state.glassure_url,
        "initialProject": state.initial_project_name,
    });
    let snippet = format!(
        "<script>window.__DIOPTAS_WEB__={};</script>",
        safe_inline_json(&bootstrap)
    );
    let html = if let Some(pos) = raw.find("</head>") {
        format!("{}{snippet}{}", &raw[..pos], &raw[pos..])
    } else {
        format!("{snippet}{raw}")
    };
    Ok(Html(html))
}

async fn license_asset(
    State(state): State<AppState>,
    AxumPath(rel): AxumPath<String>,
) -> Result<Response, (StatusCode, String)> {
    let rel_path = Path::new(&rel);
    if rel.is_empty()
        || !rel_path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid asset path".into()));
    }
    let path = state.dist_dir.join("licenses").join(rel_path);
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| (StatusCode::NOT_FOUND, "Asset not found".into()))?;
    let mut response = Response::new(Body::from(bytes));
    let content_type = if rel.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if rel.ends_with(".json") {
        "application/json; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    };
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    Ok(response.into_response())
}

async fn favicon_svg() -> Response {
    let mut response = Response::new(Body::from(include_str!("../../src-tauri/icons/icon.svg")));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml; charset=utf-8"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    response
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    uri: axum::http::Uri,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let auth_source = check_auth(&headers, uri.query(), &state.auth)?;
    check_ws_origin(&headers, &state.auth, auth_source)?;
    let allow_deflate = query.compress.as_deref() == Some("deflate-raw");
    let allow_bf16 = query.bf16.as_deref() == Some("1");
    let allow_progressive = allow_bf16 && query.progressive.as_deref() == Some("1");
    let session_key = query
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .unwrap_or("default")
        .to_owned();
    Ok(ws
        .max_message_size(MAX_REQUEST_BYTES)
        .max_frame_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |socket| {
            handle_socket(
                socket,
                state,
                allow_deflate,
                allow_bf16,
                allow_progressive,
                session_key,
            )
        }))
}

enum EuxfelAction {
    Direct(Value),
    StepFrame { direction: i64, step: i64 },
    JumpFrame { frame: u64 },
    SelectSource { dataset: String },
    StepRun { direction: i64 },
}

#[allow(clippy::too_many_arguments)]
async fn send_encoded_reply(
    req_id: u64,
    action: &str,
    packet: EncodedPacket,
    proc_ms: f64,
    allow_deflate: bool,
    allow_bf16: bool,
    use_progressive: bool,
    pass_gen: u64,
    out_tx: &mpsc::Sender<Message>,
    prog_tx: &mpsc::Sender<(u64, Message)>,
    progressive_gen: &Arc<std::sync::atomic::AtomicU64>,
    progressive_msg_id: &Arc<std::sync::atomic::AtomicU64>,
    progressive_send_lock: &Arc<tokio::sync::Mutex<()>>,
    trace: bool,
) {
    let raw_bytes = packet.total_len();
    let (framed, progressive_specs, bf16_ms, deflate_ms, wire_bytes) =
        tokio::task::spawn_blocking(move || {
            frame_reply_timed(req_id, &packet, allow_deflate, allow_bf16, use_progressive)
        })
        .await
        .unwrap_or_else(|_| {
            (
                frame_reply(
                    req_id,
                    &metadata_packet(json!({ "ok": false, "error": "Compression worker failed" })),
                    false,
                    false,
                ),
                Vec::new(),
                0.0,
                0.0,
                0,
            )
        });
    let chunks = framed.len();
    let t_send = std::time::Instant::now();
    send_reply_frames(out_tx, framed).await;
    let send_ms = t_send.elapsed().as_secs_f64() * 1000.0;
    if trace && raw_bytes >= 32 * 1024 {
        eprintln!(
            "[dioptas-web] action={} proc={:.1}ms bf16={:.1}ms deflate={:.1}ms queue={:.1}ms raw={:.2}MB wire={:.2}MB chunks={} prog={}",
            action,
            proc_ms,
            bf16_ms,
            deflate_ms,
            send_ms,
            raw_bytes as f64 / (1024.0 * 1024.0),
            wire_bytes as f64 / (1024.0 * 1024.0),
            chunks,
            !progressive_specs.is_empty(),
        );
    }
    if !progressive_specs.is_empty() {
        // Dispatch Pass 2 onto the low-priority progressive channel in the
        // background so Pass 1 returns immediately, releases inflight permits,
        // and lets small primary replies (patterns, clicks, previews) preempt
        // large full-res image chunks on the WebSocket writer.
        let prog_tx = prog_tx.clone();
        let progressive_gen = progressive_gen.clone();
        let progressive_msg_id = progressive_msg_id.clone();
        let progressive_send_lock = progressive_send_lock.clone();
        tokio::spawn(async move {
            let pass = 2u8;
            let _send_guard = loop {
                if progressive_gen.load(std::sync::atomic::Ordering::Acquire) != pass_gen {
                    if trace {
                        eprintln!(
                            "[dioptas-web] progressive pass={} cancelled (superseded)",
                            pass
                        );
                    }
                    return;
                }
                if let Ok(guard) = progressive_send_lock.try_lock() {
                    break guard;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
            if progressive_gen.load(std::sync::atomic::Ordering::Acquire) != pass_gen {
                if trace {
                    eprintln!(
                        "[dioptas-web] progressive pass={} cancelled (superseded)",
                        pass
                    );
                }
                return;
            }
            for spec in progressive_specs {
                if progressive_gen.load(std::sync::atomic::Ordering::Acquire) != pass_gen {
                    break;
                }
                let stream_id =
                    progressive_msg_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Ok((p_frames, p_deflate_ms, p_wire)) = tokio::task::spawn_blocking(move || {
                    let body = encode_progressive_pass(&spec, pass);
                    frame_body_timed(stream_id, &body, allow_deflate, true)
                })
                .await
                else {
                    break;
                };
                let p_chunks = p_frames.len();
                if !send_progressive_frames_cancellable(
                    &prog_tx,
                    p_frames,
                    &progressive_gen,
                    pass_gen,
                )
                .await
                {
                    break;
                }
                if trace {
                    eprintln!(
                        "[dioptas-web] progressive pass={} deflate={:.1}ms wire={:.2}MB chunks={}",
                        pass,
                        p_deflate_ms,
                        p_wire as f64 / (1024.0 * 1024.0),
                        p_chunks,
                    );
                }
            }
        });
    }
}

fn packet_error_message(packet: &EncodedPacket) -> Option<String> {
    let header: Value = serde_json::from_slice(packet.header_json()?).ok()?;
    header["result"]["error"].as_str().map(str::to_owned)
}

async fn call_startup_with_optional_skip_raw(
    processor: &ProcessorSession,
    action: &str,
    mut payload: Value,
) -> Result<EncodedPacket, String> {
    let pkt = processor
        .call(action, payload.clone(), Vec::new(), None)
        .await?;
    if packet_error_message(&pkt)
        .is_some_and(|msg| msg.contains("Argument skip_raw_image is not supported"))
        && let Some(obj) = payload.as_object_mut()
    {
        obj.remove("skip_raw_image");
        return processor.call(action, payload, Vec::new(), None).await;
    }
    Ok(pkt)
}

fn merge_companion_warnings(meta: &mut Value, extra: &[String]) {
    if extra.is_empty() {
        return;
    }
    if !meta.is_object() {
        *meta = json!({});
    }
    let Some(obj) = meta.as_object_mut() else {
        return;
    };
    let mut merged: Vec<String> = obj
        .get("companionWarnings")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    for warn in extra {
        if !merged.contains(warn) {
            merged.push(warn.clone());
        }
    }
    obj.insert("companionWarnings".to_owned(), json!(merged));
}

// Forward only the metadata needed to identify the saved exposure and
// apply a per-pulse dark. Never serialize the entire run browser into a frame.
fn run_frame_meta(meta: &Value) -> Value {
    json!({
        "proposal": meta["proposal"], "run": meta["run"], "trainId": meta["trainId"],
        "averageRun": meta["averageRun"], "averageShots": meta["averageShots"],
        "averageTrains": meta["averageTrains"], "darkScale": meta["darkScale"],
        "pulseMode": meta["pulseMode"], "darkFrames": meta["autoDark"]["usedFrames"],
        "darkBasis": meta["autoDark"]["basis"]
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_euxfel_step(
    euxfel_bridge: Arc<euxfel::EuxfelSessionBridge>,
    session: Arc<ProcessorSession>,
    progressive_gen: Arc<std::sync::atomic::AtomicU64>,
    action: EuxfelAction,
    expected_gen: u64,
    defer_integration: bool,
    requested_products: Option<Value>,
    cached_buffers: Vec<String>,
    cached_products: Option<Value>,
    skip_raw_image: bool,
) -> (EncodedPacket, Option<u64>) {
    // Hold per-session lock across (worker temp write -> processor open_external_frame)
    // so rapid clicks compute from the latest frame and never unlink an unread temp file.
    let _guard = euxfel_bridge.step_lock.lock().await;
    if euxfel_bridge.generation() != expected_gen {
        return (
            metadata_packet(json!({ "ok": true, "cancelled": true })),
            None,
        );
    }

    let active_cfg = euxfel_bridge.selected_config();
    let mut worker_req = match action {
        EuxfelAction::Direct(val) => val,
        EuxfelAction::StepFrame { direction, step } => {
            let Some(act) = euxfel_bridge.active() else {
                return (
                    metadata_packet(json!({ "ok": false, "error": "No EuXFEL run is active." })),
                    None,
                );
            };
            let target =
                (act.frame as i64 + direction * step).clamp(0, act.frames.saturating_sub(1) as i64);
            json!({ "op": "get_frame", "source": act.selected_source, "frame": target })
        }
        EuxfelAction::JumpFrame { frame } => {
            let Some(act) = euxfel_bridge.active() else {
                return (
                    metadata_packet(json!({ "ok": false, "error": "No EuXFEL run is active." })),
                    None,
                );
            };
            json!({ "op": "get_frame", "source": act.selected_source, "frame": frame })
        }
        EuxfelAction::SelectSource { dataset } => {
            let Some(act) = euxfel_bridge.active() else {
                return (
                    metadata_packet(json!({ "ok": false, "error": "No EuXFEL run is active." })),
                    None,
                );
            };
            let source = if dataset.is_empty() {
                act.selected_source
            } else {
                dataset
            };
            json!({ "op": "get_frame", "source": source, "frame": act.frame })
        }
        EuxfelAction::StepRun { direction } => {
            json!({ "op": "step_run", "direction": direction })
        }
    };
    if let Some(obj) = worker_req.as_object_mut() {
        obj.insert("activeConfig".to_owned(), json!(active_cfg));
    }

    let copy_dark = worker_req["copyAutoDark"] == true;
    if copy_dark
        && (worker_req["op"] != "configure"
            || worker_req["configIndex"] != json!(active_cfg)
            || euxfel_bridge.meta_for(active_cfg).is_none_or(|meta| {
                meta["autoDark"]["enabled"] != true
                    || meta["averageRun"] == true
                    || meta["autoDark"]["usedFrames"].as_u64().unwrap_or(0) == 0
                    || meta["selectedSource"] != worker_req["source"]
                    || meta["frame"] != worker_req["frame"]
                    || meta["run"] != worker_req["run"]
                    || meta["proposal"] != worker_req["proposal"]
            }))
    {
        return (
            metadata_packet(json!({"ok":false,"error":"The selected run or Auto dark changed."})),
            None,
        );
    }
    let bridge_clone = euxfel_bridge.clone();
    let reply = match tokio::task::spawn_blocking(move || bridge_clone.call(worker_req)).await {
        Ok(Ok(val)) => val,
        Ok(Err(error)) => {
            return (
                metadata_packet(json!({ "ok": false, "error": error })),
                None,
            );
        }
        Err(error) => {
            return (
                metadata_packet(json!({ "ok": false, "error": error.to_string() })),
                None,
            );
        }
    };

    if reply["ok"].as_bool() != Some(true) || reply["unchanged"].as_bool() == Some(true) {
        return (metadata_packet(reply), None);
    }
    // Re-check generation right before mutating dioptas-processor so a slow poll
    // can never overwrite a local file or project opened while GPFS was busy.
    if euxfel_bridge.generation() != expected_gen {
        return (
            metadata_packet(json!({ "ok": true, "cancelled": true })),
            None,
        );
    }

    if copy_dark {
        let Some(active) = euxfel_bridge.active() else {
            return (
                metadata_packet(json!({"ok":false,"error":"Select a run first."})),
                None,
            );
        };
        // Only the worker supplies the temporary path. Store the reference
        // without replacing the displayed shot or re-integrating it.
        let payload = json!({
            "data_path": reply["darkReference"]["path"],
            "dark_reference": reply["darkReference"]["label"],
            "configuration_index": active_cfg,
            "display_path": active.display_path,
            "selected_source": active.selected_source,
            "frame": active.frame,
        });
        let packet = session
            .call(
                "open_external_frame",
                payload,
                cached_buffers,
                cached_products,
            )
            .await
            .unwrap_or_else(|error| metadata_packet(json!({"ok":false,"error":error})));
        return (packet, None);
    }

    let keep_active_image = reply["keepActiveImage"].as_bool() == Some(true);
    let mut companion_errors: Vec<String> = Vec::new();
    let mut restored_active_packet: Option<EncodedPacket> = None;

    // Update companion configurations FIRST so the active configuration's final
    // `open_external_frame` (or restored snapshot) immediately computes up-to-date
    // Combine Patterns / Cakes once without serializing discarded intermediate rasters.
    if let Some(companions) = reply["companionFrames"].as_array()
        && !companions.is_empty()
    {
        // Hold write guard across companion updates so concurrent read-only queries
        // (`pixel`, `validation_position`, etc.) wait until companion updates finish.
        let _swap_guard = euxfel_bridge.config_swap_lock.write().await;
        for comp in companions {
            let Some(comp_idx) = comp["configIndex"].as_u64().map(|v| v as usize) else {
                continue;
            };
            if comp_idx == active_cfg || euxfel_bridge.is_config_suspended(comp_idx) {
                continue;
            }
            let comp_label = comp["euxfel"]["lockedLabel"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| comp["selectedSource"].as_str().filter(|s| !s.is_empty()))
                .unwrap_or("detector");
            let c_data_path = comp["dataPath"].as_str().unwrap_or("").to_owned();
            let c_display_path = comp["displayPath"].as_str().unwrap_or("").to_owned();
            let c_selected_source = comp["selectedSource"].as_str().unwrap_or("").to_owned();
            let c_frame = comp["frame"].as_u64().unwrap_or(0) as usize;
            let c_frames = comp["frames"].as_u64().unwrap_or(1).max(1) as usize;
            let c_ext_payload = json!({
                "data_path": c_data_path,
                "display_path": c_display_path,
                "frame": c_frame,
                "frames": c_frames,
                "sources": comp["sources"],
                "selected_source": c_selected_source,
                "file_info": comp["fileInfo"],
                "run_frame": run_frame_meta(&comp["euxfel"]),
                "auto_dark": comp["euxfel"]["autoDark"]["enabled"] == true,
                "defer_integration": false,
                "configuration_index": comp_idx,
                "silent": true,
                "requested_products": { "cake": false },
            });
            match session
                .call("open_external_frame", c_ext_payload, Vec::new(), None)
                .await
            {
                Ok(c_packet) if euxfel::packet_committed_replacement(&c_packet) => {
                    let _ = euxfel_bridge.set_config_if_generation(
                        expected_gen,
                        comp_idx,
                        euxfel::ActiveEuxfel {
                            display_path: c_display_path,
                            selected_source: c_selected_source,
                            frame: c_frame,
                            frames: c_frames,
                        },
                        comp["euxfel"].clone(),
                    );
                }
                Ok(c_packet) => {
                    let detail = packet_error_message(&c_packet)
                        .unwrap_or_else(|| "frame could not be loaded".to_owned());
                    companion_errors
                        .push(format!("Config {} ({comp_label}): {detail}", comp_idx + 1));
                }
                Err(err) => {
                    companion_errors.push(format!("Config {} ({comp_label}): {err}", comp_idx + 1));
                }
            }
        }
        if keep_active_image {
            let mut restore_payload = json!({ "operation": "select", "index": active_cfg });
            if let Some(products) = requested_products.clone() {
                restore_payload["requested_products"] = products;
            }
            let restore_res = session
                .call(
                    "configuration",
                    restore_payload,
                    cached_buffers.clone(),
                    cached_products.clone(),
                )
                .await;
            let restore_pkt = match restore_res {
                Ok(pkt)
                    if euxfel::packet_configuration_state(&pkt)
                        .is_some_and(|(idx, _)| idx == active_cfg) =>
                {
                    pkt
                }
                Ok(pkt) => {
                    let detail = packet_error_message(&pkt)
                        .map(|e| format!(" ({e})"))
                        .unwrap_or_default();
                    return (
                        metadata_packet(json!({
                            "ok": false,
                            "error": format!("Failed to refresh active configuration {} after companion sync{detail}.", active_cfg + 1)
                        })),
                        None,
                    );
                }
                Err(err) => {
                    return (
                        metadata_packet(json!({
                            "ok": false,
                            "error": format!("Failed to refresh active configuration {} after companion sync: {err}", active_cfg + 1)
                        })),
                        None,
                    );
                }
            };
            restored_active_packet = Some(restore_pkt);
        }
    }

    if keep_active_image {
        let packet = if let Some(pkt) = restored_active_packet {
            pkt
        } else {
            let mut state_payload = json!({});
            if let Some(products) = requested_products {
                state_payload["requested_products"] = products;
            }
            match session
                .call("state", state_payload, cached_buffers, cached_products)
                .await
            {
                Ok(pkt) => pkt,
                Err(error) => {
                    return (
                        metadata_packet(json!({ "ok": false, "error": error })),
                        None,
                    );
                }
            }
        };
        if let Some(cache) = reply
            .get("euxfel")
            .and_then(|ex| ex.get("cache"))
            .filter(|v| v.is_object())
        {
            let _ = euxfel_bridge.update_cache_stats(cache.clone());
        }
        let mut active_meta = euxfel_bridge
            .meta_for(active_cfg)
            .unwrap_or_else(|| json!({}));
        let mut warnings: Vec<String> = reply["companionWarnings"]
            .as_array()
            .or_else(|| reply["euxfel"]["companionWarnings"].as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for w in &companion_errors {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
        merge_companion_warnings(&mut active_meta, &warnings);
        let remembered = euxfel_bridge.remembered_summary();
        let out =
            euxfel::rewrite_packet(packet, Some(active_meta), Some(remembered), skip_raw_image);
        return (out, Some(progressive_gen.load(Ordering::Acquire)));
    }

    let data_path = reply["dataPath"].as_str().unwrap_or("").to_owned();
    let display_path = reply["displayPath"].as_str().unwrap_or("").to_owned();
    let selected_source = reply["selectedSource"].as_str().unwrap_or("").to_owned();
    let frame = reply["frame"].as_u64().unwrap_or(0) as usize;
    let frames = reply["frames"].as_u64().unwrap_or(1).max(1) as usize;

    let mut ext_payload = json!({
        "data_path": data_path,
        "display_path": display_path,
        "frame": frame,
        "frames": frames,
        "sources": reply["sources"],
        "selected_source": selected_source,
        "file_info": reply["fileInfo"],
        "run_frame": run_frame_meta(&reply["euxfel"]),
        "auto_dark": reply["euxfel"]["autoDark"]["enabled"] == true,
    });
    if defer_integration {
        ext_payload["defer_integration"] = json!(true);
    }
    if skip_raw_image {
        ext_payload["skip_raw_image"] = json!(true);
    }
    if let Some(products) = requested_products {
        ext_payload["requested_products"] = products;
    }

    let packet = match session
        .call(
            "open_external_frame",
            ext_payload,
            cached_buffers,
            cached_products,
        )
        .await
    {
        Ok(packet) => packet,
        Err(error) => {
            return (
                metadata_packet(json!({ "ok": false, "error": error })),
                None,
            );
        }
    };

    if !euxfel::packet_committed_replacement(&packet) {
        return (packet, None);
    }

    let mut final_euxfel = reply["euxfel"].clone();
    merge_companion_warnings(&mut final_euxfel, &companion_errors);
    let mut stored_euxfel = final_euxfel.clone();
    if let Some(obj) = stored_euxfel.as_object_mut() {
        obj.remove("companionWarnings");
    }

    if !euxfel_bridge.set_config_if_generation(
        expected_gen,
        active_cfg,
        euxfel::ActiveEuxfel {
            display_path,
            selected_source,
            frame,
            frames,
        },
        stored_euxfel,
    ) {
        return (
            metadata_packet(json!({ "ok": true, "cancelled": true })),
            None,
        );
    }

    if let Some(latest_cache) = euxfel_bridge.latest_cache()
        && let Some(obj) = final_euxfel.as_object_mut()
    {
        obj.insert("cache".into(), latest_cache);
    }
    let remembered = euxfel_bridge.remembered_summary();
    let out = euxfel::rewrite_packet(packet, Some(final_euxfel), Some(remembered), skip_raw_image);
    (
        out,
        Some(progressive_gen.fetch_add(1, Ordering::AcqRel) + 1),
    )
}

/// Pick up to 5 sibling run indices to prefetch based on browse direction:
/// - `dir > 0` (browsing up): 4 ahead (`pos+1..=pos+4`) + 1 behind (`pos-1`),
///   filling remaining slots from further neighbors when near a boundary.
/// - `dir < 0` (browsing down): 4 ahead (`pos-1..=pos-4`) + 1 behind (`pos+1`).
/// - `dir == 0` (initial/direct jump): interleaved `pos-1, pos+1, pos-2, pos+2, pos-3`
///   (or 5 below when starting at the latest run).
fn select_prefetch_run_indices(pos: usize, total: usize, dir: i8) -> Vec<usize> {
    const MAX_RUNS: usize = 5;
    if total <= 1 || pos >= total {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(MAX_RUNS);
    let mut push_if = |idx: Option<usize>| {
        if let Some(i) = idx
            && i < total
            && i != pos
            && !out.contains(&i)
            && out.len() < MAX_RUNS
        {
            out.push(i);
        }
    };
    if dir < 0 {
        for d in 1..=4 {
            push_if(pos.checked_sub(d));
        }
        for d in 1..=MAX_RUNS {
            push_if(pos.checked_add(d));
        }
    } else if dir > 0 {
        for d in 1..=4 {
            push_if(pos.checked_add(d));
        }
        for d in 1..=MAX_RUNS {
            push_if(pos.checked_sub(d));
        }
    } else {
        for d in 1..=MAX_RUNS {
            push_if(pos.checked_sub(d));
            push_if(pos.checked_add(d));
        }
    }
    out
}

/// Pick up to 4 frame indices to prefetch based on browse direction (`+1`, `-1`, or `0`).
fn select_prefetch_frame_targets(cur_frame: usize, total_frames: usize, dir: i8) -> Vec<usize> {
    const MAX_FRAMES: usize = 4;
    if total_frames <= 1 || cur_frame >= total_frames {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(MAX_FRAMES);
    let mut push_if = |idx: Option<usize>| {
        if let Some(i) = idx
            && i < total_frames
            && i != cur_frame
            && !out.contains(&i)
            && out.len() < MAX_FRAMES
        {
            out.push(i);
        }
    };
    if dir < 0 {
        for d in 1..=MAX_FRAMES {
            push_if(cur_frame.checked_sub(d));
        }
    } else if dir > 0 {
        for d in 1..=MAX_FRAMES {
            push_if(cur_frame.checked_add(d));
        }
    } else {
        for d in 1..=MAX_FRAMES {
            push_if(cur_frame.checked_add(d));
            push_if(cur_frame.checked_sub(d));
        }
    }
    out
}

fn spawn_euxfel_prefetch(
    euxfel_bridge: Arc<euxfel::EuxfelSessionBridge>,
    expected_gen: u64,
    prev_run: Option<u64>,
    prev_frame: Option<usize>,
) {
    if !euxfel_bridge.has_worker() || euxfel_bridge.prefetch_gen() != expected_gen {
        return;
    }
    let active_cfg = euxfel_bridge.selected_config();
    let Some(active) = euxfel_bridge.active() else {
        return;
    };
    let Some(meta) = euxfel_bridge.meta_for(active_cfg) else {
        return;
    };
    let average_run = meta["averageRun"].as_bool().unwrap_or(false);
    let proposal = meta["proposal"].as_u64();
    let cur_run = meta["run"].as_u64();
    let data_type = meta["data"].as_str().unwrap_or("all").to_owned();
    let run_dir: i8 = match (prev_run, cur_run) {
        (Some(pr), Some(cr)) if cr < pr => -1,
        (Some(pr), Some(cr)) if cr > pr => 1,
        _ => 0,
    };
    let frame_dir: i8 = if prev_run == cur_run {
        match prev_frame {
            Some(pf) if active.frame < pf => -1,
            Some(pf) if active.frame > pf => 1,
            _ => 0,
        }
    } else {
        0
    };
    let frame_targets = if average_run {
        Vec::new()
    } else {
        select_prefetch_frame_targets(active.frame, active.frames, frame_dir)
    };
    let mut next_runs: Vec<(u64, Option<String>)> = Vec::new();
    if let (Some(cur), Some(siblings)) = (cur_run, meta["siblingRuns"].as_array())
        && let Some(pos) = siblings.iter().position(|r| r["run"].as_u64() == Some(cur))
    {
        for idx in select_prefetch_run_indices(pos, siblings.len(), run_dir) {
            if let Some(entry) = siblings.get(idx)
                && let Some(rnum) = entry["run"].as_u64()
            {
                let rpath = entry["path"].as_str().map(str::to_owned);
                next_runs.push((rnum, rpath));
            }
        }
    }
    let had_frame_targets = !frame_targets.is_empty();
    let run_ctx = euxfel_bridge.prefetch_run_context(active_cfg);
    tokio::spawn(async move {
        for target_frame in frame_targets {
            if euxfel_bridge.prefetch_gen() != expected_gen {
                break;
            }
            let b = euxfel_bridge.clone();
            let _ = tokio::task::spawn_blocking(move || {
                b.call_prefetch(
                    expected_gen,
                    json!({
                        "op": "prefetch_frame",
                        "activeConfig": active_cfg,
                        "frame": target_frame,
                    }),
                )
            })
            .await;
        }
        if next_runs.is_empty() || euxfel_bridge.prefetch_gen() != expected_gen {
            return;
        }
        let delay_ms = if had_frame_targets && run_dir == 0 {
            300
        } else {
            75
        };
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        for (next_run, next_path) in next_runs {
            if euxfel_bridge.prefetch_gen() != expected_gen {
                break;
            }
            let b = euxfel_bridge.clone();
            let dt = data_type.clone();
            let ctx = run_ctx.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let mut req = json!({
                    "op": "prefetch_run",
                    "standalone": true,
                    "activeConfig": active_cfg,
                    "run": next_run,
                    "data": dt,
                });
                if let Some(prop) = proposal {
                    req["proposal"] = json!(prop);
                } else if let Some(p) = next_path {
                    req["path"] = json!(p);
                }
                if let Some(ctx_obj) = ctx.as_ref().and_then(Value::as_object)
                    && let Some(req_obj) = req.as_object_mut()
                {
                    for (k, v) in ctx_obj {
                        if k != "data" {
                            req_obj.insert(k.clone(), v.clone());
                        }
                    }
                }
                b.call_prefetch_run(expected_gen, req)
            })
            .await;
        }
    });
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    allow_deflate: bool,
    allow_bf16: bool,
    allow_progressive: bool,
    session_key: String,
) {
    let lease = match state
        .sessions
        .get_or_spawn(
            &session_key,
            &state.processor,
            &state.euxfel,
            state.fs.root.clone(),
        )
        .await
    {
        Ok(lease) => lease,
        Err(error) => {
            let (mut sender, _) = socket.split();
            let packet = metadata_packet(json!({ "ok": false, "error": error }));
            for frame in frame_reply(0, &packet, false, false) {
                let _ = sender.send(Message::Binary(frame.into())).await;
            }
            let _ = sender.close().await;
            return;
        }
    };
    let live = lease.session.clone();
    let session = live.processor.clone();
    let euxfel_bridge = live.euxfel.clone();

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);
    let (prog_tx, mut prog_rx) = mpsc::channel::<(u64, Message)>(4);
    let progressive_gen = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let progressive_gen_writer = progressive_gen.clone();
    let progressive_msg_id = Arc::new(std::sync::atomic::AtomicU64::new(0x4000_0000));
    let progressive_send_lock = Arc::new(tokio::sync::Mutex::new(()));
    let inflight_permits = Arc::new(tokio::sync::Semaphore::new(WS_MAX_INFLIGHT_REQUESTS));
    let awaiting_pong = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let awaiting_pong_writer = awaiting_pong.clone();

    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(Duration::from_secs(30));
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping.tick().await;
        loop {
            tokio::select! {
                biased;
                maybe_msg = out_rx.recv() => {
                    let Some(msg) = maybe_msg else { break };
                    if ws_tx.send(msg).await.is_err() {
                        break;
                    }
                    ping.reset();
                }
                maybe_prog = prog_rx.recv() => {
                    let Some((prog_gen, msg)) = maybe_prog else { continue };
                    if progressive_gen_writer.load(std::sync::atomic::Ordering::Acquire) != prog_gen {
                        continue;
                    }
                    if ws_tx.send(msg).await.is_err() {
                        break;
                    }
                    ping.reset();
                }
                _ = ping.tick() => {
                    if awaiting_pong_writer.swap(true, std::sync::atomic::Ordering::AcqRel) {
                        // Peer did not respond to the previous keepalive Ping.
                        break;
                    }
                    if ws_tx.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    loop {
        let incoming = tokio::select! {
            _ = out_tx.closed() => break,
            maybe = ws_rx.next() => match maybe {
                Some(item) => item,
                None => break,
            },
        };
        let Ok(msg) = incoming else { break };
        awaiting_pong.store(false, std::sync::atomic::Ordering::Release);
        match msg {
            Message::Text(text) => {
                let req: WsRequest = match serde_json::from_str(&text) {
                    Ok(req) => req,
                    Err(error) => {
                        let packet = metadata_packet(json!({
                            "ok": false,
                            "error": format!("Invalid request JSON: {error}")
                        }));
                        send_reply_frames(&out_tx, frame_reply(0, &packet, false, false)).await;
                        continue;
                    }
                };
                let payload = if req.payload.is_null() {
                    json!({})
                } else {
                    req.payload
                };
                live.touch();

                // 0a. Block host-internal recovery/development actions over WebSocket.
                if is_blocked_ws_action(&req.action) {
                    let packet = metadata_packet(json!({
                        "ok": false,
                        "error": format!("Action '{}' is not permitted over WebSocket.", req.action)
                    }));
                    send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false)).await;
                    continue;
                }

                // 0b. Block custom_command save/run/delete unless explicitly enabled.
                if is_blocked_custom_command(&req.action, &payload, state.allow_custom_commands) {
                    let packet = metadata_packet(json!({
                        "ok": false,
                        "error": "Custom commands are disabled on this web server. Start dioptas-web with --allow-custom-commands to enable them."
                    }));
                    send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false)).await;
                    continue;
                }

                // 0c. Enforce --root jail on all path-bearing fields in WS command payloads.
                if let Some(root) = state.fs.root.as_deref()
                    && let Err(error) = fs_api::validate_ws_payload_paths(&payload, root)
                {
                    let packet = metadata_packet(json!({
                        "ok": false,
                        "error": error
                    }));
                    send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false)).await;
                    continue;
                }

                // 1. Explicit EuXFEL commands (only when enabled).
                let defer_integration = payload["defer_integration"].as_bool().unwrap_or(false);
                let requested_products = payload.get("requested_products").cloned();
                let mut euxfel_action: Option<EuxfelAction> = None;
                match req.action.as_str() {
                    "euxfel_clear_cache" => {
                        let _ = euxfel_bridge.bump_prefetch_gen();
                        if !euxfel_bridge.enabled() {
                            let packet = metadata_packet(json!({
                                "ok": false,
                                "error": "EXtra-data integration is not enabled on this server."
                            }));
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                            continue;
                        }
                        let euxfel_bridge = euxfel_bridge.clone();
                        let out_tx = out_tx.clone();
                        let Ok(permit) = inflight_permits.clone().acquire_owned().await else {
                            break;
                        };
                        tokio::spawn(async move {
                            let _permit = permit;
                            let step_guard = euxfel_bridge.step_lock.lock().await;
                            let bridge_for_call = euxfel_bridge.clone();
                            let call_res =
                                tokio::task::spawn_blocking(move || bridge_for_call.clear_cache())
                                    .await;
                            let packet = match call_res {
                                Ok(Ok(reply)) if reply["ok"].as_bool().unwrap_or(false) => {
                                    let raw_cache =
                                        reply.get("cache").cloned().unwrap_or(Value::Null);
                                    let updated_meta = if raw_cache.is_object() {
                                        euxfel_bridge.update_cache_stats(raw_cache)
                                    } else {
                                        euxfel_bridge.last_meta()
                                    };
                                    let stamped_cache =
                                        euxfel_bridge.latest_cache().unwrap_or(Value::Null);
                                    let mut obj = json!({
                                        "ok": true,
                                        "unchanged": true,
                                        "cache": stamped_cache,
                                    });
                                    if let Some(meta) = updated_meta
                                        && let Some(map) = obj.as_object_mut()
                                    {
                                        map.insert("euxfel".into(), meta);
                                    }
                                    metadata_packet(obj)
                                }
                                Ok(Ok(reply)) => metadata_packet(json!({
                                    "ok": false,
                                    "error": reply["error"]
                                        .as_str()
                                        .unwrap_or("Failed to clear EuXFEL cache.")
                                })),
                                Ok(Err(err)) => metadata_packet(json!({
                                    "ok": false,
                                    "error": err
                                })),
                                Err(err) => metadata_packet(json!({
                                    "ok": false,
                                    "error": format!("EuXFEL cache clear task failed: {err}")
                                })),
                            };
                            drop(step_guard);
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                        });
                        continue;
                    }
                    "euxfel_live_dark" => {
                        let operation = payload["operation"]
                            .as_str()
                            .unwrap_or("load_latest")
                            .to_owned();
                        if !matches!(operation.as_str(), "load_latest" | "toggle" | "clear") {
                            let packet = metadata_packet(json!({
                                "ok": false,
                                "error": format!("Unsupported euxfel_live_dark operation '{operation}'.")
                            }));
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                            continue;
                        }
                        if operation == "load_latest" && !euxfel_bridge.enabled() {
                            let packet = metadata_packet(json!({
                                "ok": false,
                                "error": "EXtra-data integration is not enabled on this server."
                            }));
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                            continue;
                        }
                        let cfg_idx_override =
                            payload["configuration_index"].as_u64().map(|v| v as usize);
                        let euxfel_bridge = euxfel_bridge.clone();
                        let session = session.clone();
                        let out_tx = out_tx.clone();
                        let prog_tx = prog_tx.clone();
                        let progressive_gen = progressive_gen.clone();
                        let progressive_msg_id = progressive_msg_id.clone();
                        let progressive_send_lock = progressive_send_lock.clone();
                        let payload_owned = payload.clone();
                        let cached_buffers = req.cached_buffers;
                        let cached_products = req.cached_products;
                        let skip_raw_image = req.skip_raw_image;
                        let use_progressive =
                            allow_bf16 && req.progressive.unwrap_or(allow_progressive);
                        let req_id = req.id;
                        let trace = std::env::var_os("DIOPTAS_WEB_TRACE").is_some();
                        let Ok(permit) = inflight_permits.clone().acquire_owned().await else {
                            break;
                        };
                        tokio::spawn(async move {
                            let _permit = permit;
                            let t_start = std::time::Instant::now();
                            let start_topo = euxfel_bridge.topology_generation();
                            // Serialize frame/dark-producing worker calls consistently with
                            // `run_euxfel_step` so temp-file lifecycle stays strictly ordered.
                            let _step_guard = euxfel_bridge.step_lock.lock().await;
                            let prev_cfg = euxfel_bridge.selected_config();
                            let cfg_idx = cfg_idx_override.unwrap_or(prev_cfg);
                            let (packet, updated_cfgs, prev_cfg) = if euxfel_bridge
                                .topology_generation()
                                != start_topo
                            {
                                drop(_step_guard);
                                (
                                    metadata_packet(json!({ "ok": true, "cancelled": true })),
                                    None,
                                    prev_cfg,
                                )
                            } else {
                                let ctrl_result: Result<Value, String> = if operation
                                    == "load_latest"
                                {
                                    let mut worker_req = json!({
                                        "op": "get_latest_dark",
                                        "activeConfig": cfg_idx,
                                        "data": payload_owned.get("data").and_then(Value::as_str).unwrap_or("all"),
                                    });
                                    if let Some(p) =
                                        payload_owned.get("proposal").filter(|v| !v.is_null())
                                    {
                                        worker_req["proposal"] = p.clone();
                                    }
                                    if let Some(r) =
                                        payload_owned.get("run").filter(|v| !v.is_null())
                                    {
                                        worker_req["run"] = r.clone();
                                    }
                                    if let Some(s) =
                                        payload_owned.get("source").filter(|v| !v.is_null())
                                    {
                                        worker_req["source"] = s.clone();
                                    }
                                    if let Some(f) =
                                        payload_owned.get("frames").filter(|v| !v.is_null())
                                    {
                                        worker_req["frames"] = f.clone();
                                    }
                                    if let Some(l) =
                                        payload_owned.get("latest").filter(|v| !v.is_null())
                                    {
                                        worker_req["latest"] = l.clone();
                                    }
                                    let bridge_for_call = euxfel_bridge.clone();
                                    match tokio::task::spawn_blocking(move || {
                                        bridge_for_call.call(worker_req)
                                    })
                                    .await
                                    {
                                        Ok(Ok(reply)) if reply["ok"].as_bool().unwrap_or(false) => {
                                            let mut ctrl = json!({
                                                "operation": "set_live_dark",
                                                "configuration_index": cfg_idx,
                                                "data_path": reply["dataPath"],
                                                "enabled": payload_owned.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                                                "label": reply["label"],
                                                "run": reply["run"],
                                                "proposal": reply["proposal"],
                                                "used_frames": reply["usedFrames"],
                                                "basis": reply["basis"],
                                                "source": payload_owned
                                                    .get("source")
                                                    .and_then(Value::as_str)
                                                    .map(str::trim)
                                                    .filter(|s| !s.is_empty())
                                                    .map(|s| json!(s))
                                                    .unwrap_or_else(|| reply["source"].clone()),
                                            });
                                            if payload_owned.get("defer_integration").is_some() {
                                                ctrl["defer_integration"] =
                                                    payload_owned["defer_integration"].clone();
                                            }
                                            if let Some(rp) = requested_products.clone() {
                                                ctrl["requested_products"] = rp;
                                            }
                                            Ok(ctrl)
                                        }
                                        Ok(Ok(reply)) => Err(reply["error"]
                                            .as_str()
                                            .unwrap_or(
                                                "Failed to extract latest EuXFEL dark frame.",
                                            )
                                            .to_owned()),
                                        Ok(Err(err)) => Err(err),
                                        Err(err) => {
                                            Err(format!("EuXFEL live dark task failed: {err}"))
                                        }
                                    }
                                } else {
                                    let mut ctrl = json!({
                                        "operation": "set_live_dark",
                                        "configuration_index": cfg_idx,
                                    });
                                    if operation == "toggle" {
                                        ctrl["enabled"] = payload_owned
                                            .get("enabled")
                                            .cloned()
                                            .unwrap_or(Value::Bool(true));
                                    }
                                    if payload_owned.get("defer_integration").is_some() {
                                        ctrl["defer_integration"] =
                                            payload_owned["defer_integration"].clone();
                                    }
                                    if let Some(rp) = requested_products.clone() {
                                        ctrl["requested_products"] = rp;
                                    }
                                    Ok(ctrl)
                                };
                                match ctrl_result {
                                    Ok(ctrl) => {
                                        let packet = match session
                                            .call(
                                                "live_stream_control",
                                                ctrl,
                                                cached_buffers,
                                                cached_products,
                                            )
                                            .await
                                        {
                                            Ok(bytes) => bytes,
                                            Err(err) => metadata_packet(
                                                json!({ "ok": false, "error": err }),
                                            ),
                                        };
                                        let updated_cfgs =
                                            euxfel::packet_live_stream_updated_configs(&packet);
                                        let mut inject_euxfel = None;
                                        let mut inject_remembered = None;
                                        if let Some(ref cfgs) = updated_cfgs {
                                            let mut suspended_any = false;
                                            let mut suspended_active = false;
                                            for &idx in cfgs {
                                                if euxfel_bridge.suspend_config(idx) {
                                                    suspended_any = true;
                                                    if idx == prev_cfg {
                                                        suspended_active = true;
                                                    }
                                                }
                                            }
                                            if suspended_any {
                                                let _ = euxfel_bridge.bump_prefetch_gen();
                                                inject_remembered =
                                                    Some(euxfel_bridge.remembered_summary());
                                            }
                                            if suspended_active {
                                                inject_euxfel = Some(Value::Null);
                                            }
                                        }
                                        let packet = euxfel::rewrite_packet(
                                            packet,
                                            inject_euxfel,
                                            inject_remembered,
                                            skip_raw_image,
                                        );
                                        drop(_step_guard);
                                        (packet, updated_cfgs, prev_cfg)
                                    }
                                    Err(err) => {
                                        drop(_step_guard);
                                        (
                                            metadata_packet(json!({ "ok": false, "error": err })),
                                            None,
                                            prev_cfg,
                                        )
                                    }
                                }
                            };
                            let proc_ms = t_start.elapsed().as_secs_f64() * 1000.0;
                            let my_gen = if euxfel::packet_committed_replacement(&packet)
                                && updated_cfgs
                                    .as_ref()
                                    .is_some_and(|cfgs| cfgs.contains(&prev_cfg))
                            {
                                progressive_gen.fetch_add(1, std::sync::atomic::Ordering::AcqRel)
                                    + 1
                            } else {
                                progressive_gen.load(std::sync::atomic::Ordering::Acquire)
                            };
                            send_encoded_reply(
                                req_id,
                                "euxfel_live_dark",
                                packet,
                                proc_ms,
                                allow_deflate,
                                allow_bf16,
                                use_progressive,
                                my_gen,
                                &out_tx,
                                &prog_tx,
                                &progressive_gen,
                                &progressive_msg_id,
                                &progressive_send_lock,
                                trace,
                            )
                            .await;
                        });
                        continue;
                    }
                    "euxfel_open_run" | "euxfel_configure" | "euxfel_step_run"
                    | "euxfel_open_latest" | "euxfel_poll_latest" => {
                        if !euxfel_bridge.enabled() {
                            let packet = metadata_packet(json!({
                                "ok": false,
                                "error": "EXtra-data integration is not enabled on this server."
                            }));
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                            continue;
                        }
                        if !payload.is_object() {
                            let packet = metadata_packet(json!({
                                "ok": false,
                                "error": "EuXFEL command payload must be a JSON object."
                            }));
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                            continue;
                        }
                        let mut obj = payload.clone();
                        match req.action.as_str() {
                            "euxfel_open_run" => {
                                obj["op"] = json!("open_run");
                            }
                            "euxfel_configure" => {
                                obj["op"] = json!("configure");
                            }
                            "euxfel_step_run" => {
                                obj["op"] = json!("step_run");
                            }
                            "euxfel_open_latest" => {
                                if euxfel_bridge.active().is_none() {
                                    let packet = metadata_packet(json!({
                                        "ok": false,
                                        "error": "No EuXFEL run is active."
                                    }));
                                    send_reply_frames(
                                        &out_tx,
                                        frame_reply(req.id, &packet, false, false),
                                    )
                                    .await;
                                    continue;
                                }
                                obj["op"] = json!("open_latest");
                                obj["onlyIfNewer"] = json!(false);
                            }
                            _ => {
                                if euxfel_bridge.active().is_none() {
                                    let packet = metadata_packet(json!({
                                        "ok": true,
                                        "unchanged": true
                                    }));
                                    send_reply_frames(
                                        &out_tx,
                                        frame_reply(req.id, &packet, false, false),
                                    )
                                    .await;
                                    continue;
                                }
                                obj["op"] = json!("open_latest");
                                obj["onlyIfNewer"] = json!(true);
                            }
                        }
                        euxfel_action = Some(EuxfelAction::Direct(obj));
                    }
                    "select_image_source" if euxfel_bridge.active().is_some() => {
                        let dataset = payload["dataset"].as_str().unwrap_or("").to_owned();
                        euxfel_action = Some(EuxfelAction::SelectSource { dataset });
                    }
                    "next_image" if euxfel_bridge.active().is_some() => {
                        let direction = payload["direction"].as_i64().unwrap_or(1);
                        let step = payload["step"].as_i64().unwrap_or(1).max(1);
                        if payload["files_only"].as_bool().unwrap_or(false) {
                            euxfel_action = Some(EuxfelAction::StepRun { direction });
                        } else {
                            euxfel_action = Some(EuxfelAction::StepFrame { direction, step });
                        }
                    }
                    "integration_navigation" if euxfel_bridge.active().is_some() => {
                        if let Some(frame) = payload["frame"].as_u64() {
                            // `integration_navigation.frame` is 1-based (`1..=frames`),
                            // while `euxfel_worker.py` uses 0-based frame indices.
                            euxfel_action = Some(EuxfelAction::JumpFrame {
                                frame: frame.saturating_sub(1),
                            });
                        } else if let Some(direction) = payload["direction"].as_i64() {
                            let step = payload["step"].as_i64().unwrap_or(1).max(1);
                            euxfel_action = Some(EuxfelAction::StepFrame { direction, step });
                        }
                    }
                    "configuration_navigation" if euxfel_bridge.active().is_some() => {
                        let direction = payload["direction"].as_i64().unwrap_or(1);
                        let step = payload["step"].as_i64().unwrap_or(1).max(1);
                        if payload["target"].as_str() == Some("folder") {
                            euxfel_action = Some(EuxfelAction::StepRun { direction });
                        } else {
                            euxfel_action = Some(EuxfelAction::StepFrame { direction, step });
                        }
                    }
                    "open_image" => {
                        if let Some(act) = euxfel_bridge.active() {
                            let same_or_no_path = payload.get("path").is_none()
                                || payload["path"].is_null()
                                || payload["path"].as_str() == Some(&act.display_path);
                            if same_or_no_path && let Some(frame) = payload["frame"].as_u64() {
                                euxfel_action = Some(EuxfelAction::JumpFrame { frame });
                            }
                        }
                    }
                    _ => {}
                }

                if let Some(action) = euxfel_action {
                    let is_live_poll = req.action == "euxfel_poll_latest";
                    // Cancel stale navigation immediately, but retain refinement of
                    // the visible image until a replacement has committed.
                    let expected_gen = if is_live_poll {
                        euxfel_bridge.generation()
                    } else {
                        euxfel_bridge.bump_generation()
                    };
                    let my_prefetch_gen = if is_live_poll {
                        euxfel_bridge.prefetch_gen()
                    } else {
                        euxfel_bridge.bump_prefetch_gen()
                    };
                    let euxfel_bridge = euxfel_bridge.clone();
                    let live_for_task = live.clone();
                    let session = session.clone();
                    let progressive_gen = progressive_gen.clone();
                    let progressive_msg_id = progressive_msg_id.clone();
                    let progressive_send_lock = progressive_send_lock.clone();
                    let out_tx = out_tx.clone();
                    let prog_tx = prog_tx.clone();
                    let action_name = req.action.clone();
                    let trace = std::env::var_os("DIOPTAS_WEB_TRACE").is_some();
                    let Ok(permit) = inflight_permits.clone().acquire_owned().await else {
                        break;
                    };
                    tokio::spawn(async move {
                        let _permit = permit;
                        let t_start = std::time::Instant::now();
                        let prev_cfg = euxfel_bridge.selected_config();
                        let prev_run = euxfel_bridge
                            .meta_for(prev_cfg)
                            .and_then(|m| m["run"].as_u64());
                        let prev_frame = euxfel_bridge.active().map(|a| a.frame);
                        let (packet, pass_gen) = run_euxfel_step(
                            euxfel_bridge.clone(),
                            session,
                            progressive_gen.clone(),
                            action,
                            expected_gen,
                            defer_integration,
                            requested_products,
                            req.cached_buffers,
                            req.cached_products,
                            req.skip_raw_image,
                        )
                        .await;
                        let proc_ms = t_start.elapsed().as_secs_f64() * 1000.0;
                        let committed = euxfel::packet_committed_replacement(&packet);
                        if committed {
                            live_for_task
                                .recovery_protected
                                .store(false, Ordering::Release);
                        }
                        let use_progressive = allow_bf16
                            && req.progressive.unwrap_or(allow_progressive)
                            && pass_gen.is_some();
                        send_encoded_reply(
                            req.id,
                            &action_name,
                            packet,
                            proc_ms,
                            allow_deflate,
                            allow_bf16,
                            use_progressive,
                            pass_gen.unwrap_or(0),
                            &out_tx,
                            &prog_tx,
                            &progressive_gen,
                            &progressive_msg_id,
                            &progressive_send_lock,
                            trace,
                        )
                        .await;
                        if committed && pass_gen.is_some() {
                            let target_prefetch_gen = if is_live_poll {
                                euxfel_bridge.bump_prefetch_gen()
                            } else {
                                my_prefetch_gen
                            };
                            spawn_euxfel_prefetch(
                                euxfel_bridge,
                                target_prefetch_gen,
                                prev_run,
                                prev_frame,
                            );
                        }
                    });
                    continue;
                }

                // 2. Check file/folder chooser BEFORE clearing EuXFEL state, so a cancelled
                // Open Image / Open Project dialog leaves the active EuXFEL run untouched.
                if let Some(chooser) = file_choices::next_choice(&req.action, &payload) {
                    let packet = metadata_packet(json!({
                        "__dioptas_web_chooser": chooser,
                    }));
                    send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false)).await;
                    continue;
                }

                // 3. Serialize non-EuXFEL image/project/configuration changes with
                // `euxfel_bridge.step_lock` so an in-flight `open_external_frame` cannot
                // overwrite a newly opened local file or wrong configuration.
                let is_config_cmd = matches!(
                    req.action.as_str(),
                    "configuration" | "configuration_select"
                );
                let config_op = if req.action == "configuration_select" {
                    Some("select".to_owned())
                } else if req.action == "configuration" {
                    Some(payload["operation"].as_str().unwrap_or("select").to_owned())
                } else {
                    None
                };
                let replaces_image = action_replaces_image(&req.action);
                let replaces_project =
                    matches!(req.action.as_str(), "new_project" | "open_project");
                if (replaces_image && req.action != "live_stream_poll")
                    || replaces_project
                    || is_config_cmd
                {
                    let _ = euxfel_bridge.bump_prefetch_gen();
                }
                // Whenever an EuXFEL worker is active, serialize all non-read-only
                // processor calls with `step_lock` so edits (masks, calibration,
                // integration settings, etc.) cannot interleave while `run_euxfel_step`
                // temporarily selects a companion configuration.
                // Read-only config-dependent queries take `config_swap_lock.read()`
                // instead so they remain unblocked during slow GPFS worker reads while
                // still never observing a temporarily selected companion configuration.
                let lock_mode = non_euxfel_lock_mode(
                    &req.action,
                    replaces_image
                        || replaces_project
                        || req.action == "save_project"
                        || is_config_cmd,
                    euxfel_bridge.has_any_config() || euxfel_bridge.has_worker(),
                );

                let session = session.clone();
                let live_for_task = live.clone();
                let euxfel_bridge_for_task = euxfel_bridge.clone();
                let out_tx = out_tx.clone();
                let prog_tx = prog_tx.clone();
                let progressive_gen = progressive_gen.clone();
                let progressive_msg_id = progressive_msg_id.clone();
                let progressive_send_lock = progressive_send_lock.clone();
                let supersedes = action_supersedes_progressive(&req.action);
                let use_progressive = allow_bf16
                    && req.progressive.unwrap_or(allow_progressive)
                    && !matches!(
                        req.action.as_str(),
                        "progress" | "integrate" | "display_products"
                    );
                let trace = std::env::var_os("DIOPTAS_WEB_TRACE").is_some();
                // Exempt out-of-band progress/cancel control requests from the in-flight
                // permit semaphore so progress polling and cancellation can never stall.
                let permit = if matches!(req.action.as_str(), "progress" | "cancel_refinement") {
                    None
                } else {
                    match inflight_permits.clone().acquire_owned().await {
                        Ok(p) => Some(p),
                        Err(_) => break,
                    }
                };
                tokio::spawn(async move {
                    let _permit = permit;
                    let t_start = std::time::Instant::now();
                    let _step_guard = if lock_mode == NonEuxfelLockMode::StepLock {
                        Some(euxfel_bridge_for_task.step_lock.lock().await)
                    } else {
                        None
                    };
                    let _config_read_guard = if lock_mode == NonEuxfelLockMode::ConfigReadLock {
                        Some(euxfel_bridge_for_task.config_swap_lock.read().await)
                    } else {
                        None
                    };
                    let prev_cfg = euxfel_bridge_for_task.selected_config();
                    let mut payload = payload;
                    if req.action == "save_project"
                        && let Some(obj) = payload.as_object_mut()
                    {
                        if euxfel_bridge_for_task.enabled() {
                            let snap = euxfel_bridge_for_task
                                .recovery_snapshot()
                                .unwrap_or(Value::Null);
                            obj.insert("euxfel".into(), snap);
                        } else {
                            obj.remove("euxfel");
                        }
                    } else if req.action == "open_project"
                        && let Some(obj) = payload.as_object_mut()
                    {
                        if euxfel_bridge_for_task.enabled() {
                            obj.insert("include_euxfel".into(), json!(true));
                        } else {
                            obj.remove("include_euxfel");
                        }
                    }
                    if req.skip_raw_image
                        && matches!(
                            req.action.as_str(),
                            "live_stream_poll" | "state" | "open_project"
                        )
                        && let Some(obj) = payload.as_object_mut()
                    {
                        obj.insert("skip_raw_image".into(), json!(true));
                    }
                    let mut packet = match session
                        .call(
                            &req.action,
                            payload,
                            req.cached_buffers,
                            req.cached_products,
                        )
                        .await
                    {
                        Ok(bytes) => bytes,
                        Err(error) => metadata_packet(json!({ "ok": false, "error": error })),
                    };
                    let proc_ms = t_start.elapsed().as_secs_f64() * 1000.0;
                    let my_gen = refinement_generation(&progressive_gen, &req.action, &packet);
                    if supersedes
                        && req.action != "state"
                        && euxfel::packet_committed_replacement(&packet)
                    {
                        live_for_task
                            .recovery_protected
                            .store(false, Ordering::Release);
                    }
                    let mut inject_euxfel: Option<Value> = None;
                    let mut inject_remembered: Option<Value> = None;
                    if replaces_project && euxfel::packet_committed_replacement(&packet) {
                        let (project_euxfel, cleaned_packet) = euxfel::take_project_euxfel(&packet);
                        packet = cleaned_packet;
                        euxfel_bridge_for_task.clear_active();
                        let (active_after, count_after) =
                            euxfel::packet_configuration_state(&packet).unwrap_or((0, 1));
                        euxfel_bridge_for_task.sync_configuration_state(active_after, count_after);
                        let gen_after_clear = euxfel_bridge_for_task.generation();
                        if euxfel_bridge_for_task.has_worker() {
                            let b = euxfel_bridge_for_task.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                b.call(json!({
                                    "op": "sync_config",
                                    "action": "clear_all",
                                    "activeConfig": active_after,
                                }))
                            })
                            .await;
                        }
                        let restored_meta =
                            if req.action == "open_project" && euxfel_bridge_for_task.enabled() {
                                let proc_state = euxfel::packet_state(&packet);
                                let b = euxfel_bridge_for_task.clone();
                                tokio::task::spawn_blocking(move || {
                                    b.restore_project_checked(
                                        gen_after_clear,
                                        project_euxfel.as_ref(),
                                        proc_state.as_ref(),
                                        active_after,
                                        count_after,
                                    )
                                })
                                .await
                                .ok()
                                .flatten()
                                .unwrap_or(Value::Null)
                            } else {
                                Value::Null
                            };
                        inject_euxfel = Some(restored_meta);
                        if euxfel_bridge_for_task.enabled() {
                            inject_remembered = Some(euxfel_bridge_for_task.remembered_summary());
                        }
                    } else if matches!(
                        req.action.as_str(),
                        "live_stream_connect" | "live_stream_poll" | "live_stream_control"
                    ) || (matches!(
                        req.action.as_str(),
                        "next_image" | "integration_navigation" | "select_image_source"
                    ) && euxfel::packet_live_stream_updated_configs(&packet)
                        .is_some())
                    {
                        if let Some(updated_cfgs) =
                            euxfel::packet_live_stream_updated_configs(&packet)
                        {
                            let mut suspended_any = false;
                            let mut suspended_active = false;
                            for &cfg_idx in &updated_cfgs {
                                if euxfel_bridge_for_task.suspend_config(cfg_idx) {
                                    suspended_any = true;
                                    if cfg_idx == prev_cfg {
                                        suspended_active = true;
                                    }
                                }
                            }
                            if suspended_any {
                                let _ = euxfel_bridge_for_task.bump_prefetch_gen();
                                inject_remembered =
                                    Some(euxfel_bridge_for_task.remembered_summary());
                            }
                            if suspended_active {
                                inject_euxfel = Some(Value::Null);
                            }
                        }
                    } else if replaces_image && euxfel::packet_committed_replacement(&packet) {
                        if euxfel_bridge_for_task.has_config(prev_cfg) {
                            euxfel_bridge_for_task.clear_active_config();
                            if euxfel_bridge_for_task.has_worker() {
                                let b = euxfel_bridge_for_task.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    b.call(json!({
                                        "op": "sync_config",
                                        "action": "clear_config",
                                        "index": prev_cfg,
                                    }))
                                })
                                .await;
                            }
                            inject_euxfel = Some(Value::Null);
                            if euxfel_bridge_for_task.enabled() {
                                inject_remembered =
                                    Some(euxfel_bridge_for_task.remembered_summary());
                            }
                        }
                    } else if let Some(op) = config_op
                        && let Some((new_cfg, new_count)) =
                            euxfel::packet_configuration_state(&packet)
                    {
                        let prev_count = euxfel_bridge_for_task.config_count();
                        let from_suspended = euxfel_bridge_for_task.is_config_suspended(prev_cfg);
                        let (meta, sync_req) = match op.as_str() {
                            // `euxfel_worker.py` lazily syncs `activeConfig` on the next EuXFEL
                            // request via `req["activeConfig"]`, so `select` does not need to
                            // block the UI waiting on a synchronous Python worker round-trip.
                            "select" => (
                                euxfel_bridge_for_task.on_config_selected(new_cfg, new_count),
                                None,
                            ),
                            "add" | "duplicate" => {
                                let meta = euxfel_bridge_for_task
                                    .on_config_added(prev_cfg, new_cfg, new_count);
                                let sync = (new_count > prev_count).then(|| {
                                    if from_suspended {
                                        json!({
                                            "op": "sync_config",
                                            "action": "select",
                                            "index": new_cfg,
                                        })
                                    } else {
                                        json!({
                                            "op": "sync_config",
                                            "action": op,
                                            "fromIndex": prev_cfg,
                                            "newIndex": new_cfg,
                                        })
                                    }
                                });
                                (meta, sync)
                            }
                            "remove" => {
                                let (meta, removed) = euxfel_bridge_for_task
                                    .on_config_removed(prev_cfg, new_cfg, new_count);
                                let sync = removed.then(|| {
                                    json!({
                                        "op": "sync_config",
                                        "action": "remove",
                                        "removedIndex": prev_cfg,
                                        "newIndex": new_cfg,
                                    })
                                });
                                (meta, sync)
                            }
                            _ => (euxfel_bridge_for_task.last_meta(), None),
                        };
                        if let Some(sync_payload) = sync_req
                            && euxfel_bridge_for_task.has_worker()
                        {
                            let b = euxfel_bridge_for_task.clone();
                            let _ = tokio::task::spawn_blocking(move || b.call(sync_payload)).await;
                        }
                        inject_euxfel = Some(meta.unwrap_or(Value::Null));
                        if euxfel_bridge_for_task.enabled() {
                            inject_remembered = Some(euxfel_bridge_for_task.remembered_summary());
                        }
                    } else if req.action == "state" {
                        let parsed_cfg = euxfel::packet_configuration_state(&packet);
                        let cfg_idx = if let Some((idx, count)) = parsed_cfg {
                            euxfel_bridge_for_task.sync_configuration_state(idx, count);
                            idx
                        } else {
                            euxfel_bridge_for_task.selected_config()
                        };
                        if let Some(meta) = euxfel_bridge_for_task.meta_for(cfg_idx) {
                            inject_euxfel = Some(meta);
                        } else if euxfel_bridge_for_task.enabled() && parsed_cfg.is_some() {
                            inject_euxfel = Some(Value::Null);
                        }
                        if euxfel_bridge_for_task.enabled() {
                            inject_remembered = Some(euxfel_bridge_for_task.remembered_summary());
                        }
                    }
                    drop(_config_read_guard);
                    drop(_step_guard);
                    let packet = euxfel::rewrite_packet(
                        packet,
                        inject_euxfel,
                        inject_remembered,
                        req.skip_raw_image,
                    );
                    send_encoded_reply(
                        req.id,
                        &req.action,
                        packet,
                        proc_ms,
                        allow_deflate,
                        allow_bf16,
                        use_progressive,
                        my_gen,
                        &out_tx,
                        &prog_tx,
                        &progressive_gen,
                        &progressive_msg_id,
                        &progressive_send_lock,
                        trace,
                    )
                    .await;
                });
            }
            Message::Ping(payload) => {
                let _ = out_tx.send(Message::Pong(payload)).await;
            }
            Message::Pong(_) => {}
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Keep `dioptas-processor` alive in `state.sessions` for instant tab reloads,
    // and write a background recovery `.dio` checkpoint so work also survives
    // JupyterHub server restarts.
    drop(lease);
    let live_checkpoint = live.clone();
    tokio::spawn(async move {
        SessionPool::checkpoint_session(&live_checkpoint).await;
    });
    drop(prog_tx);
    drop(out_tx);
    writer.abort();
}

struct CliArgs {
    host: String,
    port: u16,
    unix_socket: Option<PathBuf>,
    dist: Option<PathBuf>,
    processor: Option<PathBuf>,
    subprocess_processor: bool,
    in_process_processor: bool,
    resource_dir: Option<PathBuf>,
    root: Option<PathBuf>,
    start_dir: Option<PathBuf>,
    token: Option<String>,
    allow_unauthenticated_local: bool,
    allowed_hosts: Vec<String>,
    allow_custom_commands: bool,
    euxfel: bool,
    euxfel_python: Option<PathBuf>,
    euxfel_worker: Option<PathBuf>,
    glassure_url: Option<String>,
    project: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut cli = CliArgs {
        host: "127.0.0.1".into(),
        port: 8080,
        unix_socket: None,
        dist: None,
        processor: None,
        subprocess_processor: false,
        in_process_processor: false,
        resource_dir: None,
        root: None,
        start_dir: None,
        token: None,
        allow_unauthenticated_local: false,
        allowed_hosts: Vec::new(),
        allow_custom_commands: false,
        euxfel: false,
        euxfel_python: None,
        euxfel_worker: None,
        glassure_url: None,
        project: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--host" => {
                cli.host = args.next().ok_or("--host requires a value")?;
            }
            "--port" => {
                let val = args.next().ok_or("--port requires a value")?;
                cli.port = val.parse().map_err(|_| format!("Invalid port: {val}"))?;
            }
            "--unix-socket" => {
                cli.unix_socket = Some(PathBuf::from(
                    args.next().ok_or("--unix-socket requires a value")?,
                ));
            }
            "--dist" => {
                cli.dist = Some(PathBuf::from(args.next().ok_or("--dist requires a value")?));
            }
            "--processor" => {
                cli.processor = Some(PathBuf::from(
                    args.next().ok_or("--processor requires a value")?,
                ));
            }
            "--subprocess-processor" => cli.subprocess_processor = true,
            "--in-process-processor" => cli.in_process_processor = true,
            "--resource-dir" => {
                cli.resource_dir = Some(PathBuf::from(
                    args.next().ok_or("--resource-dir requires a value")?,
                ));
            }
            "--root" => {
                cli.root = Some(PathBuf::from(args.next().ok_or("--root requires a value")?));
            }
            "--start-dir" => {
                cli.start_dir = Some(PathBuf::from(
                    args.next().ok_or("--start-dir requires a value")?,
                ));
            }
            "--token" => {
                cli.token = Some(args.next().ok_or("--token requires a value")?);
            }
            "--allow-unauthenticated-local" => cli.allow_unauthenticated_local = true,
            "--allowed-host" => {
                let val = args.next().ok_or("--allowed-host requires a value")?;
                for item in val.split(',') {
                    if let Some(host) = extract_hostname(item) {
                        cli.allowed_hosts.push(host);
                    }
                }
            }
            "--allow-custom-commands" => cli.allow_custom_commands = true,
            "--euxfel" => cli.euxfel = true,
            "--euxfel-python" => {
                cli.euxfel_python = Some(PathBuf::from(
                    args.next().ok_or("--euxfel-python requires a value")?,
                ));
            }
            "--euxfel-worker" => {
                cli.euxfel_worker = Some(PathBuf::from(
                    args.next().ok_or("--euxfel-worker requires a value")?,
                ));
            }
            "--glassure-url" => {
                cli.glassure_url = Some(args.next().ok_or("--glassure-url requires a value")?);
            }
            "--project" => {
                cli.project = Some(PathBuf::from(
                    args.next().ok_or("--project requires a value")?,
                ));
            }
            "-h" | "--help" => {
                println!(
                    "dioptas-web [OPTIONS]\n\
                     \n\
                     OPTIONS:\n\
                     \x20 --host <ADDR>                  Bind address (default: 127.0.0.1)\n\
                     \x20 --port <PORT>                  Bind port (default: 8080)\n\
                     \x20 --unix-socket <PATH>           Bind a private Unix domain socket (Unix only)\n\
                     \x20 --dist <DIR>                   Directory containing built dist/index.html\n\
                     \x20 --processor <PATH>             Path to dioptas-processor binary (implies subprocess mode unless --in-process-processor)\n\
                     \x20 --subprocess-processor         Run dioptas-processor in a subprocess instead of in-process\n\
                     \x20 --in-process-processor         Force in-process native backend inside dioptas-web\n\
                     \x20 --resource-dir <DIR>           Packaged resource directory for dioptas-processor (or DIOPTAS_RESOURCE_DIR)\n\
                     \x20 --root <DIR>                   Optional root jail for /api/fs and WS command paths (or DIOPTAS_WEB_ROOT)\n\
                     \x20 --start-dir <DIR>              Initial directory for the server file browser\n\
                     \x20 --project <PATH>               Optional .dio project preloaded on fresh sessions (or DIOPTAS_PROJECT)\n\
                     \x20 --token <SECRET>               Explicit access token for TCP mode (or DIOPTAS_WEB_TOKEN)\n\
                     \x20 --allow-unauthenticated-local  Disable token auth in TCP mode (local dev only)\n\
                     \x20 --allowed-host <HOST>          Additional allowed Host/Origin hostname in TCP mode\n\
                     \x20 --allow-custom-commands        Allow custom_command save/run/delete over WebSocket\n\
                     \x20 --euxfel                       Enable EuXFEL EXtra-data integration\n\
                     \x20 --euxfel-python <PATH>         Python interpreter with extra_data installed\n\
                     \x20 --euxfel-worker <PATH>         Path to euxfel_worker.py\n\
                     \x20 --glassure-url <URL>           Optional paired Glassure URL (or DIOPTAS_GLASSURE_URL)"
                );
                std::process::exit(0);
            }
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    Ok(cli)
}

fn resolve_in_process_mode(
    cli_subprocess: bool,
    cli_in_process: bool,
    cli_explicit_processor: bool,
    env_subprocess: Option<&std::ffi::OsStr>,
    env_in_process: Option<&std::ffi::OsStr>,
    env_native_processor: Option<&std::ffi::OsStr>,
) -> bool {
    let is_true =
        |v: Option<&std::ffi::OsStr>| v.is_some_and(|s| s == "1" || s.eq_ignore_ascii_case("true"));
    if cli_subprocess || is_true(env_subprocess) {
        return false;
    }
    if cli_in_process || is_true(env_in_process) {
        return true;
    }
    if cli_explicit_processor || env_native_processor.is_some() {
        return false;
    }
    true
}

fn source_root() -> PathBuf {
    std::env::var_os("DIOPTAS_SOURCE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .to_path_buf()
        })
}

fn resolve_env_path(
    explicit: Option<PathBuf>,
    env_key: &str,
    env_get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    explicit.or_else(|| {
        env_get(env_key)
            .filter(|v| !v.to_string_lossy().trim().is_empty())
            .map(PathBuf::from)
    })
}

fn initial_project_marker_path(checkpoint_path: &Path) -> PathBuf {
    let mut os = checkpoint_path.as_os_str().to_os_string();
    os.push(".project");
    PathBuf::from(os)
}

fn record_initial_project_marker(proj_path: &Path, checkpoint_path: &Path) {
    let marker = initial_project_marker_path(checkpoint_path);
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(marker, proj_path.to_string_lossy().as_bytes());
}

/// Returns `true` when `--project <proj_path>` should supersede an existing
/// recovery checkpoint: either `<proj_path>` was modified more recently than
/// the checkpoint, or `--project` now points to a different base `.dio` than
/// the one that originally seeded this checkpoint.
fn should_prefer_initial_project(proj_path: &Path, checkpoint_path: &Path) -> bool {
    if !proj_path.is_file() {
        return false;
    }
    if let (Ok(proj_meta), Ok(ckpt_meta)) = (
        std::fs::metadata(proj_path),
        std::fs::metadata(checkpoint_path),
    ) && let (Ok(proj_mtime), Ok(ckpt_mtime)) = (proj_meta.modified(), ckpt_meta.modified())
        && proj_mtime > ckpt_mtime
    {
        return true;
    }
    let marker = initial_project_marker_path(checkpoint_path);
    if let Ok(saved) = std::fs::read_to_string(marker)
        && saved.trim() != proj_path.to_string_lossy().trim()
    {
        return true;
    }
    false
}

fn resolve_initial_project(
    explicit: Option<PathBuf>,
    web_root: Option<&Path>,
    env_get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Result<Option<PathBuf>, String> {
    let Some(p) = resolve_env_path(explicit, "DIOPTAS_PROJECT", env_get) else {
        return Ok(None);
    };
    let canonical = std::fs::canonicalize(&p)
        .map_err(|e| format!("cannot resolve --project {}: {e}", p.display()))?;
    if !canonical.is_file() {
        return Err(format!(
            "--project is not a regular file: {}",
            canonical.display()
        ));
    }
    if let Some(root) = web_root {
        let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if !canonical.starts_with(&canon_root) {
            return Err(format!(
                "--project {} lies outside --root {}",
                canonical.display(),
                canon_root.display()
            ));
        }
    }
    Ok(Some(canonical))
}

fn resolve_dist(explicit: Option<PathBuf>, source_root: &Path) -> PathBuf {
    if let Some(dir) = explicit {
        return dir;
    }
    if let Some(dir) = std::env::var_os("DIOPTAS_WEB_DIST") {
        return PathBuf::from(dir);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join("dist");
        if sibling.join("index.html").is_file() {
            return sibling;
        }
    }
    source_root.join("dist")
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

#[tokio::main]
async fn main() {
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("dioptas-web: {error}");
            std::process::exit(2);
        }
    };

    let root_dir = source_root();
    let dist_dir = resolve_dist(cli.dist, &root_dir);
    let in_process = resolve_in_process_mode(
        cli.subprocess_processor,
        cli.in_process_processor,
        cli.processor.is_some(),
        std::env::var_os("DIOPTAS_WEB_SUBPROCESS_PROCESSOR").as_deref(),
        std::env::var_os("DIOPTAS_WEB_IN_PROCESS_PROCESSOR").as_deref(),
        std::env::var_os("DIOPTAS_NATIVE_PROCESSOR").as_deref(),
    );
    let processor_binary = cli
        .processor
        .unwrap_or_else(|| resolve_default_processor(&root_dir));
    let web_root = resolve_env_path(cli.root, "DIOPTAS_WEB_ROOT", |k| std::env::var_os(k));
    let resource_dir = resolve_env_path(cli.resource_dir, "DIOPTAS_RESOURCE_DIR", |k| {
        std::env::var_os(k)
    });
    let cwd = std::env::current_dir().unwrap_or_else(|_| root_dir.clone());
    let start_dir = cli.start_dir.or_else(|| web_root.clone()).unwrap_or(cwd);
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);

    let euxfel =
        euxfel::EuxfelConfig::detect(cli.euxfel_python, cli.euxfel_worker, cli.euxfel, &root_dir);

    let initial_project =
        match resolve_initial_project(cli.project, web_root.as_deref(), |k| std::env::var_os(k)) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("dioptas-web: {err}");
                std::process::exit(2);
            }
        };
    let initial_project_name = initial_project.as_ref().map(|p| {
        p.file_name()
            .unwrap_or(p.as_os_str())
            .to_string_lossy()
            .into_owned()
    });

    // Namespace checkpoints by a deterministic FNV-1a 64-bit hash of deployment
    // scope (root/start_dir + project + transport) so independent servers under the
    // same OS account do not collide and the path stays stable across Rust upgrades.
    let scope_id = {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |bytes: &[u8]| {
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x100000001b3);
            }
        };
        mix(web_root
            .as_ref()
            .unwrap_or(&start_dir)
            .to_string_lossy()
            .as_bytes());
        if let Some(proj) = &initial_project {
            mix(b"\0project:");
            mix(proj.to_string_lossy().as_bytes());
        }
        #[cfg(unix)]
        mix(if cli.unix_socket.is_some() {
            b"\0unix"
        } else {
            b"\0tcp"
        });
        #[cfg(not(unix))]
        mix(b"\0tcp");
        format!("{h:016x}")
    };
    let checkpoint_dir = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir.as_ref().map(|h| h.join(".cache")))
        .map(|base| base.join("dioptas-web").join(scope_id));
    let sessions = Arc::new(SessionPool::new(checkpoint_dir, initial_project));
    let sweeper_sessions = sessions.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SESSION_SWEEP_INTERVAL);
        interval.tick().await;
        loop {
            interval.tick().await;
            sweeper_sessions.sweep_idle();
        }
    });
    let shutdown_sessions = sessions.clone();

    #[cfg(unix)]
    let tcp_mode = cli.unix_socket.is_none();
    #[cfg(not(unix))]
    let tcp_mode = true;

    let mut allowed_hosts = cli.allowed_hosts;
    if let Ok(env_hosts) = std::env::var("DIOPTAS_WEB_ALLOWED_HOSTS") {
        for item in env_hosts.split(',') {
            if let Some(host) = extract_hostname(item) {
                allowed_hosts.push(host);
            }
        }
    }

    let explicit_token = cli
        .token
        .or_else(|| std::env::var("DIOPTAS_WEB_TOKEN").ok())
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty());

    let (token, generated_token) = if !tcp_mode || cli.allow_unauthenticated_local {
        (None, false)
    } else if let Some(tok) = explicit_token {
        (Some(tok), false)
    } else {
        (Some(generate_random_token()), true)
    };

    let auth = AuthConfig {
        tcp_mode,
        token: token.clone(),
        allowed_hosts,
    };

    let euxfel_meta = Arc::new(euxfel::EuxfelMetaWorker::new(
        euxfel.clone(),
        start_dir.clone(),
        web_root.clone(),
    ));
    let shutdown_euxfel_meta = euxfel_meta.clone();

    let glassure_url = cli
        .glassure_url
        .or_else(|| std::env::var("DIOPTAS_GLASSURE_URL").ok())
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());

    let state = AppState {
        dist_dir,
        processor: ProcessorConfig {
            binary: processor_binary,
            resource_dir,
            source_root: Some(root_dir),
            in_process,
        },
        fs: fs_api::FsConfig {
            root: web_root,
            start_dir,
            home_dir,
        },
        euxfel,
        euxfel_meta,
        glassure_url,
        initial_project_name,
        sessions,
        auth,
        allow_custom_commands: cli.allow_custom_commands,
    };

    let app = Router::new()
        .route("/", get(index_html))
        .route("/index.html", get(index_html))
        .route("/favicon.svg", get(favicon_svg))
        .route("/favicon.ico", get(favicon_svg))
        .route("/licenses/{*path}", get(license_asset))
        .route("/api/health", get(health))
        .route("/api/fs", get(fs_api::list_directory))
        .route("/api/fs/stat", get(fs_api::stat_path))
        .route("/api/fs/mkdir", post(fs_api::create_directory))
        .route("/api/download", get(fs_api::download_file))
        .route(
            "/api/upload",
            post(fs_api::upload_file).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route("/api/euxfel/proposals", get(euxfel::list_proposals))
        .route("/api/euxfel/runs", get(euxfel::list_runs))
        .route("/api/euxfel/run-sources", get(euxfel::inspect_run))
        .route("/ws", get(ws_upgrade))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            tcp_security_middleware,
        ))
        .with_state(state);

    let shutdown = shutdown_signal();

    #[cfg(unix)]
    if let Some(socket_path) = cli.unix_socket {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_file(&socket_path);
        let listener = tokio::net::UnixListener::bind(&socket_path)
            .expect("Cannot bind dioptas-web Unix socket");
        let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));
        eprintln!(
            "Dioptas web server listening on unix://{}",
            socket_path.display()
        );
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await
            .expect("dioptas-web server error");
        shutdown_sessions.checkpoint_and_close_all().await;
        let _ = tokio::task::spawn_blocking(move || shutdown_euxfel_meta.close()).await;
        let _ = std::fs::remove_file(&socket_path);
        return;
    }

    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port)
        .parse()
        .expect("Invalid --host/--port");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Cannot bind dioptas-web listener");
    if generated_token && let Some(tok) = &token {
        eprintln!("Dioptas web server listening on http://{addr}/?token={tok}");
    } else {
        eprintln!("Dioptas web server listening on http://{addr}");
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .expect("dioptas-web server error");
    shutdown_sessions.checkpoint_and_close_all().await;
    let _ = tokio::task::spawn_blocking(move || shutdown_euxfel_meta.close()).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioptas_backend::display::f32_bits_to_bf16;

    #[test]
    fn refinement_survives_failed_cancelled_and_metadata_only_navigation() {
        let generation = std::sync::atomic::AtomicU64::new(7);
        for result in [
            json!({"ok":false,"error":"file unavailable"}),
            json!({"ok":true,"cancelled":true}),
            json!({"ok":true,"unchanged":true}),
            json!({"ok":true,"needsDecision":true}),
            json!({"ok":true,"state":{}}),
        ] {
            assert_eq!(
                refinement_generation(&generation, "open_image", &metadata_packet(result)),
                7
            );
        }
        let replaced = metadata_packet(json!({"ok":true,"image":{"bufferId":"replacement"}}));
        assert_eq!(
            refinement_generation(&generation, "open_image", &replaced),
            8
        );
    }

    #[test]
    fn inline_json_escapes_script_breakout() {
        let val = json!({ "startDir": "/tmp/</script><script>alert(1)</script>" });
        let escaped = safe_inline_json(&val);
        assert!(!escaped.contains("</script>"));
        assert!(escaped.contains("\\u003c/script\\u003e"));
    }

    #[test]
    fn ws_origin_check_allows_same_host_and_rejects_foreign_and_rebinding_origins() {
        let tcp_auth = AuthConfig {
            tcp_mode: true,
            token: Some("secret".into()),
            allowed_hosts: vec![],
        };
        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        ok_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8080"),
        );
        assert!(check_ws_origin(&ok_headers, &tcp_auth, AuthSource::Cookie).is_ok());

        // Foreign Origin rejected.
        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        bad_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(check_ws_origin(&bad_headers, &tcp_auth, AuthSource::Cookie).is_err());
        assert!(check_ws_origin(&bad_headers, &tcp_auth, AuthSource::Header).is_err());

        // DNS rebinding: Origin matches attacker Host, but Host is not loopback/allowed.
        let mut rebind_headers = HeaderMap::new();
        rebind_headers.insert(header::HOST, HeaderValue::from_static("evil.example:8080"));
        rebind_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.example:8080"),
        );
        assert!(check_ws_origin(&rebind_headers, &tcp_auth, AuthSource::Cookie).is_err());
        assert!(validate_tcp_host(&rebind_headers, &tcp_auth).is_err());

        // Missing Origin rejected in TCP mode when authenticated via cookie.
        let mut no_origin = HeaderMap::new();
        no_origin.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        assert!(check_ws_origin(&no_origin, &tcp_auth, AuthSource::Cookie).is_err());
        // Allowed for non-cookie (e.g. Bearer header) WS clients.
        assert!(check_ws_origin(&no_origin, &tcp_auth, AuthSource::Header).is_ok());

        // jupyter-server-proxy TCP mode: browser Origin is `localhost:8888`, upstream Host
        // is `127.0.0.1:<ephemeral>`, and proxy authenticates via `X-Dioptas-Token` header.
        let mut jsp_headers = HeaderMap::new();
        jsp_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:54321"));
        jsp_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:8888"),
        );
        jsp_headers.insert("x-dioptas-token", HeaderValue::from_static("secret"));
        let jsp_auth_src = check_auth(&jsp_headers, None, &tcp_auth).unwrap();
        assert_eq!(jsp_auth_src, AuthSource::Header);
        assert!(check_ws_origin(&jsp_headers, &tcp_auth, jsp_auth_src).is_ok());
        // Same cross-port loopback Origin without X-Forwarded-Host is still rejected for cookies.
        assert!(check_ws_origin(&jsp_headers, &tcp_auth, AuthSource::Cookie).is_err());

        // Loopback X-Forwarded-Host passes in TCP mode even when allowed_hosts is empty.
        let mut loopback_fwd = HeaderMap::new();
        loopback_fwd.insert(header::HOST, HeaderValue::from_static("127.0.0.1:54321"));
        loopback_fwd.insert(
            "x-forwarded-host",
            HeaderValue::from_static("localhost:8888"),
        );
        loopback_fwd.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:8888"),
        );
        assert!(check_ws_origin(&loopback_fwd, &tcp_auth, AuthSource::Cookie).is_ok());

        // Default :80 / :443 port normalization works for Host and X-Forwarded-Host.
        let mut http_default_port = HeaderMap::new();
        http_default_port.insert(header::HOST, HeaderValue::from_static("localhost"));
        http_default_port.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://localhost:80"),
        );
        assert!(check_ws_origin(&http_default_port, &tcp_auth, AuthSource::Cookie).is_ok());

        // Explicitly allowed proxy host passes in TCP mode (including :443 normalization).
        let proxy_auth = AuthConfig {
            tcp_mode: true,
            token: Some("secret".into()),
            allowed_hosts: vec!["hub.example.org".into()],
        };
        let mut proxy_headers = HeaderMap::new();
        proxy_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        proxy_headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("hub.example.org:443"),
        );
        proxy_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://hub.example.org"),
        );
        assert!(check_ws_origin(&proxy_headers, &proxy_auth, AuthSource::Cookie).is_ok());

        // Non-matching scheme default port (http:// with :443 vs bare host) is rejected.
        let mut bad_port = HeaderMap::new();
        bad_port.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        bad_port.insert(
            "x-forwarded-host",
            HeaderValue::from_static("hub.example.org"),
        );
        bad_port.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://hub.example.org:443"),
        );
        assert!(check_ws_origin(&bad_port, &proxy_auth, AuthSource::Cookie).is_err());

        // Unix-socket mode allows JupyterHub X-Forwarded-Host seamlessly.
        let unix_auth = AuthConfig {
            tcp_mode: false,
            token: None,
            allowed_hosts: vec![],
        };
        assert!(check_ws_origin(&proxy_headers, &unix_auth, AuthSource::Exempt).is_ok());
    }

    #[test]
    fn tcp_host_and_token_auth_enforce_loopback_and_secret() {
        let tcp_auth = AuthConfig {
            tcp_mode: true,
            token: Some("top-secret-token".into()),
            allowed_hosts: vec![],
        };
        assert!(is_host_allowed("127.0.0.1:8080", &[]));
        assert!(is_host_allowed("localhost:8080", &[]));
        assert!(is_host_allowed("[::1]:8080", &[]));
        assert!(!is_host_allowed("evil.example:8080", &[]));
        assert!(is_host_allowed(
            "hub.example.org:443",
            &["hub.example.org".into()]
        ));

        // Missing auth rejected.
        let empty = HeaderMap::new();
        assert_eq!(
            check_auth(&empty, None, &tcp_auth).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );

        // Query token accepted and tagged as AuthSource::Query.
        assert_eq!(
            check_auth(&empty, Some("session=a&token=top-secret-token"), &tcp_auth).unwrap(),
            AuthSource::Query
        );

        // Bearer and X-Dioptas-Token headers accepted and tagged as AuthSource::Header.
        let mut bearer = HeaderMap::new();
        bearer.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer top-secret-token"),
        );
        assert_eq!(
            check_auth(&bearer, None, &tcp_auth).unwrap(),
            AuthSource::Header
        );

        let mut x_hdr = HeaderMap::new();
        x_hdr.insert(
            "x-dioptas-token",
            HeaderValue::from_static("top-secret-token"),
        );
        assert_eq!(
            check_auth(&x_hdr, None, &tcp_auth).unwrap(),
            AuthSource::Header
        );

        // Cookie accepted and tagged as AuthSource::Cookie.
        let mut cookie = HeaderMap::new();
        cookie.insert(
            header::COOKIE,
            HeaderValue::from_static("other=1; dioptas_web_token=top-secret-token"),
        );
        assert_eq!(
            check_auth(&cookie, None, &tcp_auth).unwrap(),
            AuthSource::Cookie
        );

        // Random token generator produces 64 unique hex chars.
        let t1 = generate_random_token();
        let t2 = generate_random_token();
        assert_eq!(t1.len(), 64);
        assert_ne!(t1, t2);
    }

    #[test]
    fn custom_command_blocks_save_run_and_delete_by_default() {
        assert!(is_blocked_custom_command(
            "custom_command",
            &json!({"operation": "save"}),
            false
        ));
        assert!(is_blocked_custom_command(
            "custom_command",
            &json!({"operation": "run"}),
            false
        ));
        assert!(is_blocked_custom_command(
            "custom_command",
            &json!({"operation": "delete"}),
            false
        ));
        assert!(!is_blocked_custom_command(
            "custom_command",
            &json!({"operation": "list"}),
            false
        ));
        assert!(!is_blocked_custom_command(
            "custom_command",
            &json!({"operation": "run"}),
            true
        ));
        assert!(!is_blocked_custom_command(
            "custom_command",
            &json!({"operation": "delete"}),
            true
        ));
        assert!(!is_blocked_custom_command(
            "open_image",
            &json!({"operation": "run"}),
            false
        ));
    }

    #[test]
    fn host_internal_recovery_and_development_ws_actions_are_blocked() {
        assert!(is_blocked_ws_action("recovery_checkpoint"));
        assert!(is_blocked_ws_action("recovery_restore"));
        assert!(is_blocked_ws_action("development_dump"));
        assert!(!is_blocked_ws_action("open_image"));
        assert!(!is_blocked_ws_action("state"));
    }

    #[test]
    fn resolve_env_path_reads_web_root_and_resource_dir_with_cli_precedence() {
        let env = |key: &str| -> Option<std::ffi::OsString> {
            match key {
                "DIOPTAS_WEB_ROOT" => Some("/srv/data".into()),
                "DIOPTAS_RESOURCE_DIR" => Some("/opt/dioptas/resources".into()),
                "EMPTY_VAR" => Some("   ".into()),
                _ => None,
            }
        };

        assert_eq!(
            resolve_env_path(None, "DIOPTAS_WEB_ROOT", env),
            Some(PathBuf::from("/srv/data"))
        );
        assert_eq!(
            resolve_env_path(Some(PathBuf::from("/cli/root")), "DIOPTAS_WEB_ROOT", env),
            Some(PathBuf::from("/cli/root"))
        );
        assert_eq!(
            resolve_env_path(None, "DIOPTAS_RESOURCE_DIR", env),
            Some(PathBuf::from("/opt/dioptas/resources"))
        );
        assert_eq!(
            resolve_env_path(Some(PathBuf::from("/cli/res")), "DIOPTAS_RESOURCE_DIR", env),
            Some(PathBuf::from("/cli/res"))
        );
        assert_eq!(resolve_env_path(None, "EMPTY_VAR", env), None);
        assert_eq!(resolve_env_path(None, "UNSET_VAR", env), None);
    }

    #[test]
    fn resolve_initial_project_validates_file_env_and_root_jail() {
        let tmp =
            std::env::temp_dir().join(format!("dioptas_web_project_test_{}", std::process::id()));
        let root_dir = tmp.join("root");
        let outside_dir = tmp.join("outside");
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        let inside_proj = root_dir.join("calib.dio");
        let outside_proj = outside_dir.join("other.dio");
        std::fs::write(&inside_proj, b"stub").unwrap();
        std::fs::write(&outside_proj, b"stub").unwrap();

        let no_env = |_: &str| -> Option<std::ffi::OsString> { None };
        let env_inside = |k: &str| -> Option<std::ffi::OsString> {
            (k == "DIOPTAS_PROJECT").then(|| inside_proj.as_os_str().to_owned())
        };

        assert_eq!(resolve_initial_project(None, None, no_env).unwrap(), None);
        assert_eq!(
            resolve_initial_project(None, Some(&root_dir), env_inside).unwrap(),
            Some(std::fs::canonicalize(&inside_proj).unwrap())
        );
        assert_eq!(
            resolve_initial_project(Some(inside_proj.clone()), Some(&root_dir), no_env).unwrap(),
            Some(std::fs::canonicalize(&inside_proj).unwrap())
        );
        assert!(resolve_initial_project(Some(root_dir.clone()), None, no_env).is_err());
        assert!(
            resolve_initial_project(Some(outside_proj.clone()), Some(&root_dir), no_env).is_err()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn frame_reply_chunks_large_payloads_under_two_mib() {
        let payload = vec![42u8; 5 * 1024 * 1024];
        let pkt = EncodedPacket {
            header: payload.clone(),
            buffers: Vec::new(),
        };
        let frames = frame_reply(7, &pkt, false, false);
        assert_eq!(frames.len(), 3);
        let mut reassembled = Vec::new();
        for (i, frame) in frames.iter().enumerate() {
            assert!(frame.len() <= MAX_WS_CHUNK_BYTES + 17);
            assert_eq!(u64::from_le_bytes(frame[..8].try_into().unwrap()), 7);
            assert_eq!(frame[8], FLAG_CHUNK_RAW);
            assert_eq!(
                u32::from_le_bytes(frame[9..13].try_into().unwrap()),
                i as u32
            );
            assert_eq!(u32::from_le_bytes(frame[13..17].try_into().unwrap()), 3);
            reassembled.extend_from_slice(&frame[17..]);
        }
        assert_eq!(reassembled, payload);
    }

    #[test]
    fn bf16_encoding_halves_f32_raster_and_preserves_dynamic_range() {
        let count = 20_000usize; // > 65,536 bytes as f32
        let mut raw = Vec::with_capacity(count * 4);
        for i in 0..count {
            let v: f32 = match i {
                0 => -123.45,
                1 => 0.0,
                2 => 1_500_000.0,
                3 => f32::NAN,
                _ => (i as f32) * 0.25,
            };
            raw.extend_from_slice(&v.to_le_bytes());
        }
        let header = json!({
            "result": { "ok": true, "image": { "bufferId": "img1", "dtype": "f32le", "width": 200, "height": 100 } },
            "buffers": [{ "id": "img1", "length": raw.len() }]
        })
        .to_string()
        .into_bytes();
        let mut packet = (header.len() as u32).to_le_bytes().to_vec();
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&raw);
        let packet = EncodedPacket::from_flat_bytes(&packet).unwrap();

        let encoded = encode_bf16_packet(&packet).expect("expected bf16 encoding");
        let enc_hdr_len = u32::from_le_bytes(encoded[..4].try_into().unwrap()) as usize;
        let enc_hdr: Value = serde_json::from_slice(&encoded[4..4 + enc_hdr_len]).unwrap();
        assert_eq!(enc_hdr["buffers"][0]["wireEncoding"], "bf16");
        assert_eq!(enc_hdr["buffers"][0]["length"], (count * 2) as u64);

        let body = &encoded[4 + enc_hdr_len..];
        let decode = |idx: usize| -> f32 {
            let hi = u16::from_le_bytes([body[idx * 2], body[idx * 2 + 1]]) as u32;
            f32::from_bits(hi << 16)
        };
        assert!((decode(0) - (-123.45)).abs() < 1.0);
        assert_eq!(decode(1), 0.0);
        assert!((decode(2) - 1_500_000.0).abs() / 1_500_000.0 < 0.01);
        assert!(decode(3).is_nan());
    }

    #[test]
    fn progressive_two_pass_block_mean_and_full_refinement() {
        let w = 263usize;
        let h = 259usize;
        let count = w * h; // 272,468 bytes > PROGRESSIVE_MIN_BYTES
        let mut values = Vec::with_capacity(count);
        for i in 0..count {
            values.push((i as f32) * 0.5 - 100.0);
        }
        // Inject one NaN in the first 2x2 block and an all-NaN second 2x2 block to verify NaN handling.
        values[0] = f32::NAN;
        values[2] = f32::NAN;
        values[3] = f32::NAN;
        values[w + 2] = f32::NAN;
        values[w + 3] = f32::NAN;
        let mut raw = Vec::with_capacity(count * 4);
        for v in &values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        let header = json!({
            "result": { "ok": true, "image": { "bufferId": "img-prog", "dtype": "f32le", "width": w, "height": h } },
            "buffers": [{ "id": "img-prog", "length": raw.len() }]
        })
        .to_string()
        .into_bytes();
        let mut packet = (header.len() as u32).to_le_bytes().to_vec();
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&raw);
        let packet = EncodedPacket::from_flat_bytes(&packet).unwrap();

        let (p1_pkt, specs) =
            encode_bf16_packet_with_mode(&packet, true).expect("expected progressive encoding");
        assert_eq!(specs.len(), 1);
        let p1_hdr_len = u32::from_le_bytes(p1_pkt[..4].try_into().unwrap()) as usize;
        let p1_hdr: Value = serde_json::from_slice(&p1_pkt[4..4 + p1_hdr_len]).unwrap();
        assert_eq!(p1_hdr["buffers"][0]["wireEncoding"], "bf16-p2m");
        let p1_bytes = &p1_pkt[4 + p1_hdr_len..];
        let pw = w.div_ceil(2);
        let ph = h.div_ceil(2);
        assert_eq!(p1_bytes.len(), pw * ph * 2);

        // First 2x2 block had 1 NaN + 3 finite pixels: mean ignores the NaN.
        let expected_b0 = (values[1] + values[w] + values[w + 1]) / 3.0;
        let actual_b0 = u16::from_le_bytes([p1_bytes[0], p1_bytes[1]]);
        assert_eq!(actual_b0, f32_bits_to_bf16(expected_b0.to_bits()));

        // Second 2x2 block was all-NaN: stays canonical quiet NaN.
        let actual_b1 = u16::from_le_bytes([p1_bytes[2], p1_bytes[3]]);
        assert!(f32::from_bits((actual_b1 as u32) << 16).is_nan());

        // Bottom-right odd edge 1x1 block equals that single pixel.
        let last_off = (pw * ph - 1) * 2;
        let actual_last = u16::from_le_bytes([p1_bytes[last_off], p1_bytes[last_off + 1]]);
        assert_eq!(actual_last, f32_bits_to_bf16(values[count - 1].to_bits()));

        // Pass 2 must equal contiguous 1x1 bf16 bit-for-bit.
        let p2_pkt = encode_progressive_pass(&specs[0], 2);
        assert_eq!(p2_pkt[0], 2);
        let p2_id_len = u16::from_le_bytes([p2_pkt[9], p2_pkt[10]]) as usize;
        let p2_bytes = &p2_pkt[11 + p2_id_len..];
        assert_eq!(p2_bytes.len(), count * 2);
        for (idx, chunk) in raw.as_chunks::<4>().0.iter().enumerate() {
            let got = u16::from_le_bytes([p2_bytes[idx * 2], p2_bytes[idx * 2 + 1]]);
            assert_eq!(got, f32_bits_to_bf16(u32::from_le_bytes(*chunk)));
        }

        // Per-request progressive flag deserializes cleanly.
        let req_default: WsRequest =
            serde_json::from_str(r#"{"id":1,"action":"open_image"}"#).unwrap();
        assert_eq!(req_default.progressive, None);
        let req_on: WsRequest =
            serde_json::from_str(r#"{"id":2,"action":"open_image","progressive":true}"#).unwrap();
        assert_eq!(req_on.progressive, Some(true));
        let req_off: WsRequest =
            serde_json::from_str(r#"{"id":3,"action":"open_image","progressive":false}"#).unwrap();
        assert_eq!(req_off.progressive, Some(false));
    }

    #[test]
    fn progressive_encoding_uses_p4m_for_large_rasters_under_two_mib() {
        let (w, h) = (2048usize, 2048usize);
        let count = w * h;
        let mut raw = vec![0u8; count * 4];
        for (i, chunk) in raw.chunks_exact_mut(4).enumerate() {
            chunk.copy_from_slice(&(i as f32).to_le_bytes());
        }
        let header = json!({
            "result": { "ok": true, "image": { "bufferId": "big-prog", "dtype": "f32le", "width": w, "height": h } },
            "buffers": [{ "id": "big-prog", "length": raw.len() }]
        })
        .to_string()
        .into_bytes();
        let mut packet = (header.len() as u32).to_le_bytes().to_vec();
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&raw);
        let packet = EncodedPacket::from_flat_bytes(&packet).unwrap();

        let (p1_pkt, specs) =
            encode_bf16_packet_with_mode(&packet, true).expect("expected p4m encoding");
        assert_eq!(specs.len(), 1);
        let p1_hdr_len = u32::from_le_bytes(p1_pkt[..4].try_into().unwrap()) as usize;
        let p1_hdr: Value = serde_json::from_slice(&p1_pkt[4..4 + p1_hdr_len]).unwrap();
        assert_eq!(p1_hdr["buffers"][0]["wireEncoding"], "bf16-p4m");
        let p1_bytes = &p1_pkt[4 + p1_hdr_len..];
        assert_eq!(p1_bytes.len(), (w.div_ceil(4) * h.div_ceil(4)) * 2);
        assert!(p1_pkt.len() < MAX_WS_CHUNK_BYTES);
    }

    #[test]
    fn processor_mode_precedence_respects_explicit_processor_flag() {
        use std::ffi::OsStr;
        // Default: in-process
        assert!(resolve_in_process_mode(
            false, false, false, None, None, None
        ));
        // --processor <PATH> alone selects subprocess
        assert!(!resolve_in_process_mode(
            false, false, true, None, None, None
        ));
        // DIOPTAS_NATIVE_PROCESSOR alone selects subprocess
        assert!(!resolve_in_process_mode(
            false,
            false,
            false,
            None,
            None,
            Some(OsStr::new("/tmp/p"))
        ));
        // --in-process-processor overrides --processor
        assert!(resolve_in_process_mode(false, true, true, None, None, None));
        // --subprocess-processor wins over everything
        assert!(!resolve_in_process_mode(
            true, true, false, None, None, None
        ));
        assert!(!resolve_in_process_mode(
            false,
            true,
            false,
            Some(OsStr::new("1")),
            None,
            None
        ));
    }

    #[test]
    fn glassure_queries_do_not_supersede_progressive_transfers() {
        assert!(!action_supersedes_progressive(
            "integration_glassure_patterns"
        ));
        assert!(!action_supersedes_progressive("batch_glassure_profiles"));
        assert!(action_supersedes_progressive("open_image"));
    }

    #[test]
    fn bf16_encoding_preserves_f64le_buffers_at_full_precision() {
        let f64_values = [0.0f64, -1.2345678901234567e-12, 9876543.210987654, 1e200];
        let mut f64_bytes = Vec::with_capacity(f64_values.len() * 8 * 2500);
        for _ in 0..2500 {
            for val in f64_values {
                f64_bytes.extend_from_slice(&val.to_le_bytes());
            }
        }
        let header = json!({
            "result": {
                "ok": true,
                "frames": [{
                    "index": 0,
                    "intensity": {
                        "bufferId": "batch-f64",
                        "dtype": "f64le",
                        "count": f64_values.len() * 2500,
                        "offset": 0,
                        "length": f64_values.len() * 2500
                    }
                }]
            },
            "buffers": [{ "id": "batch-f64", "length": f64_bytes.len() }]
        })
        .to_string()
        .into_bytes();
        let mut f64_only_pkt = (header.len() as u32).to_le_bytes().to_vec();
        f64_only_pkt.extend_from_slice(&header);
        f64_only_pkt.extend_from_slice(&f64_bytes);
        let f64_only_pkt = EncodedPacket::from_flat_bytes(&f64_only_pkt).unwrap();
        assert!(
            encode_bf16_packet(&f64_only_pkt).is_none(),
            "f64le-only Glassure packets must bypass bf16 encoding untouched"
        );

        let f32_count = 20_000usize;
        let f32_bytes: Vec<u8> = (0..f32_count)
            .flat_map(|i| ((i as f32) * 0.5).to_le_bytes())
            .collect();
        let mixed_hdr = json!({
            "result": {
                "ok": true,
                "image": { "bufferId": "img-f32", "dtype": "f32le", "width": 200, "height": 100 },
                "intensity": { "bufferId": "batch-f64", "dtype": "f64le", "count": f64_values.len() * 2500, "offset": 0, "length": f64_values.len() * 2500 }
            },
            "buffers": [
                { "id": "img-f32", "length": f32_bytes.len() },
                { "id": "batch-f64", "length": f64_bytes.len() }
            ]
        })
        .to_string()
        .into_bytes();
        let mut mixed_pkt = (mixed_hdr.len() as u32).to_le_bytes().to_vec();
        mixed_pkt.extend_from_slice(&mixed_hdr);
        mixed_pkt.extend_from_slice(&f32_bytes);
        mixed_pkt.extend_from_slice(&f64_bytes);
        let mixed_pkt = EncodedPacket::from_flat_bytes(&mixed_pkt).unwrap();

        let encoded = encode_bf16_packet(&mixed_pkt).expect("f32 raster triggers bf16");
        let enc_hdr_len = u32::from_le_bytes(encoded[..4].try_into().unwrap()) as usize;
        let enc_hdr: Value = serde_json::from_slice(&encoded[4..4 + enc_hdr_len]).unwrap();
        assert_eq!(enc_hdr["buffers"][0]["wireEncoding"], "bf16");
        assert!(enc_hdr["buffers"][1].get("wireEncoding").is_none());
        let f32_enc_len = enc_hdr["buffers"][0]["length"].as_u64().unwrap() as usize;
        let f64_enc_len = enc_hdr["buffers"][1]["length"].as_u64().unwrap() as usize;
        assert_eq!(f64_enc_len, f64_bytes.len());
        let body = &encoded[4 + enc_hdr_len..];
        assert_eq!(&body[f32_enc_len..f32_enc_len + f64_enc_len], f64_bytes);
    }

    #[test]
    fn progressive_specs_prioritize_image_before_raw_image() {
        let width = 512usize;
        let height = 512usize;
        let raster_bytes: Vec<u8> = (0..(width * height))
            .flat_map(|i| ((i as f32) * 0.25).to_le_bytes())
            .collect();
        let header = json!({
            "result": {
                "ok": true,
                "rawImage": { "bufferId": "raw-buf", "dtype": "f32le", "width": width, "height": height },
                "image": { "bufferId": "img-buf", "dtype": "f32le", "width": width, "height": height }
            },
            "buffers": [
                { "id": "raw-buf", "length": raster_bytes.len() },
                { "id": "img-buf", "length": raster_bytes.len() }
            ]
        })
        .to_string()
        .into_bytes();
        let mut pkt = (header.len() as u32).to_le_bytes().to_vec();
        pkt.extend_from_slice(&header);
        pkt.extend_from_slice(&raster_bytes);
        pkt.extend_from_slice(&raster_bytes);
        let pkt = EncodedPacket::from_flat_bytes(&pkt).unwrap();

        let (_encoded, progressive) = encode_bf16_packet_with_mode(&pkt, true)
            .expect("large f32 rasters produce progressive specs");
        assert_eq!(progressive.len(), 2);
        assert_eq!(progressive[0].buffer_id, "img-buf");
        assert_eq!(progressive[1].buffer_id, "raw-buf");
    }

    #[test]
    fn display_products_preserves_progressive_and_header_proxy_allows_forwarded_origin() {
        assert!(
            !action_supersedes_progressive("display_products"),
            "display_products omits detector pixels and must not strand progressive passes"
        );
        assert!(
            !action_supersedes_progressive("save_project"),
            "save_project must not strand in-flight progressive passes"
        );
        let auth = AuthConfig {
            tcp_mode: true,
            token: Some("secret".into()),
            allowed_hosts: Vec::new(),
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "127.0.0.1:8080".parse().unwrap());
        headers.insert("x-forwarded-host", "hub.example.org".parse().unwrap());
        headers.insert(header::ORIGIN, "https://hub.example.org".parse().unwrap());
        assert!(
            check_ws_origin(&headers, &auth, AuthSource::Header).is_ok(),
            "TCP proxy with header token and matching X-Forwarded-Host should be allowed"
        );
        assert!(
            check_ws_origin(&headers, &auth, AuthSource::Cookie).is_err(),
            "Cookie auth in TCP mode must still reject non-allowlisted external origins"
        );
    }

    #[tokio::test]
    async fn pixel_uses_config_read_lock_to_avoid_companion_swap_race_without_blocking_on_gpfs() {
        assert_eq!(
            non_euxfel_lock_mode("progress", false, true),
            NonEuxfelLockMode::None
        );
        assert_eq!(
            non_euxfel_lock_mode("cancel_refinement", false, true),
            NonEuxfelLockMode::None
        );
        assert_eq!(
            non_euxfel_lock_mode("pixel", false, true),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("scxrd_pixel", false, true),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("validation_position", false, true),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("integration_overlay", false, true),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("integration_glassure_patterns", false, true),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("integration_save_pattern", false, true),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("integration_settings", false, true),
            NonEuxfelLockMode::StepLock
        );
        assert_eq!(
            non_euxfel_lock_mode("integration_settings", false, false),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("pixel", false, false),
            NonEuxfelLockMode::ConfigReadLock
        );
        assert_eq!(
            non_euxfel_lock_mode("save_project", true, false),
            NonEuxfelLockMode::StepLock
        );
        assert_eq!(
            non_euxfel_lock_mode("configuration", true, false),
            NonEuxfelLockMode::StepLock
        );

        let bridge = euxfel::EuxfelSessionBridge::new(
            euxfel::EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: false,
            },
            None,
        );
        // Holding step_lock alone (e.g. during a slow GPFS worker read) must NOT block
        // read-only pixel queries.
        let _step_guard = bridge.step_lock.lock().await;
        assert!(
            bridge.config_swap_lock.try_read().is_ok(),
            "config_swap_lock read must succeed while only step_lock is held"
        );
        // Holding config_swap_lock write (during temporary companion-config switch) MUST
        // block read-only pixel queries until the active configuration is restored.
        let swap_guard = bridge.config_swap_lock.write().await;
        assert!(
            bridge.config_swap_lock.try_read().is_err(),
            "config_swap_lock read must wait while companion config swap is active"
        );
        drop(swap_guard);
        assert!(
            bridge.config_swap_lock.try_read().is_ok(),
            "config_swap_lock read must proceed once active config is restored"
        );
    }

    #[test]
    fn strip_unused_raw_image_removes_distinct_raw_buffer_and_keeps_shared_buffer() {
        let raw_bytes = vec![1u8; 32];
        let proc_bytes = vec![2u8; 32];
        let hdr = serde_json::to_vec(&json!({
            "id": 7,
            "result": {
                "ok": true,
                "rawImage": { "bufferId": "raw-id", "dtype": "f32le", "width": 2, "height": 4 },
                "image": { "bufferId": "proc-id", "dtype": "f32le", "width": 2, "height": 4 }
            },
            "buffers": [
                { "id": "raw-id", "length": raw_bytes.len() },
                { "id": "proc-id", "length": proc_bytes.len() }
            ]
        }))
        .unwrap();
        let mut pkt = (hdr.len() as u32).to_le_bytes().to_vec();
        pkt.extend_from_slice(&hdr);
        pkt.extend_from_slice(&raw_bytes);
        pkt.extend_from_slice(&proc_bytes);
        let pkt = EncodedPacket::from_flat_bytes(&pkt).unwrap();
        let proc_arc = Arc::clone(&pkt.buffers[1]);

        let stripped = strip_unused_raw_image(pkt);
        assert!(Arc::ptr_eq(&stripped.buffers[0], &proc_arc));
        let parsed: Value = serde_json::from_slice(stripped.header_json().unwrap()).unwrap();
        assert!(parsed["result"].get("rawImage").is_none());
        assert_eq!(parsed["result"]["image"]["bufferId"], "proc-id");
        assert_eq!(parsed["buffers"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["buffers"][0]["id"], "proc-id");
        assert_eq!(stripped.buffers[0].as_slice(), proc_bytes.as_slice());

        // When rawImage and image share the same bufferId, packet is untouched.
        let shared_hdr = serde_json::to_vec(&json!({
            "id": 8,
            "result": {
                "ok": true,
                "rawImage": { "bufferId": "same-id", "dtype": "f32le", "width": 2, "height": 4 },
                "image": { "bufferId": "same-id", "dtype": "f32le", "width": 2, "height": 4 }
            },
            "buffers": [
                { "id": "same-id", "length": raw_bytes.len() }
            ]
        }))
        .unwrap();
        let mut shared_pkt = (shared_hdr.len() as u32).to_le_bytes().to_vec();
        shared_pkt.extend_from_slice(&shared_hdr);
        shared_pkt.extend_from_slice(&raw_bytes);
        let shared_pkt = EncodedPacket::from_flat_bytes(&shared_pkt).unwrap();
        let shared_arc = Arc::clone(&shared_pkt.buffers[0]);
        let kept = strip_unused_raw_image(shared_pkt);
        assert!(Arc::ptr_eq(&kept.buffers[0], &shared_arc));
        assert_eq!(kept.buffers.len(), 1);
    }

    #[test]
    fn rewrite_packet_injects_metadata_and_strips_raw_image_in_one_pass() {
        let raw_bytes = vec![1u8; 32];
        let proc_bytes = vec![2u8; 32];
        let hdr = serde_json::to_vec(&json!({
            "id": 9,
            "result": {
                "ok": true,
                "rawImage": { "bufferId": "raw-id", "dtype": "f32le", "width": 2, "height": 4 },
                "image": { "bufferId": "proc-id", "dtype": "f32le", "width": 2, "height": 4 }
            },
            "buffers": [
                { "id": "raw-id", "length": raw_bytes.len() },
                { "id": "proc-id", "length": proc_bytes.len() }
            ]
        }))
        .unwrap();
        let mut pkt = (hdr.len() as u32).to_le_bytes().to_vec();
        pkt.extend_from_slice(&hdr);
        pkt.extend_from_slice(&raw_bytes);
        pkt.extend_from_slice(&proc_bytes);
        let pkt = EncodedPacket::from_flat_bytes(&pkt).unwrap();
        let proc_arc = Arc::clone(&pkt.buffers[1]);

        let rewritten = euxfel::rewrite_packet(
            pkt,
            Some(json!({ "run": 100 })),
            Some(json!([{ "configIndex": 0 }])),
            true,
        );
        assert!(Arc::ptr_eq(&rewritten.buffers[0], &proc_arc));
        let hlen = u32::from_le_bytes(rewritten.header[..4].try_into().unwrap()) as usize;
        assert_eq!(hlen % 4, 0);
        let parsed: Value = serde_json::from_slice(rewritten.header_json().unwrap()).unwrap();
        assert!(parsed["result"].get("rawImage").is_none());
        assert_eq!(parsed["result"]["euxfel"]["run"], json!(100));
        assert_eq!(
            parsed["result"]["euxfelRemembered"],
            json!([{ "configIndex": 0 }])
        );
        assert_eq!(parsed["buffers"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["buffers"][0]["id"], "proc-id");
        assert_eq!(rewritten.buffers[0].as_slice(), proc_bytes.as_slice());

        // Shared buffer retains rawImage and its buffer alongside injected metadata.
        let shared_hdr = serde_json::to_vec(&json!({
            "id": 10,
            "result": {
                "ok": true,
                "rawImage": { "bufferId": "same-id", "dtype": "f32le", "width": 2, "height": 4 },
                "image": { "bufferId": "same-id", "dtype": "f32le", "width": 2, "height": 4 }
            },
            "buffers": [{ "id": "same-id", "length": raw_bytes.len() }]
        }))
        .unwrap();
        let mut shared_pkt = (shared_hdr.len() as u32).to_le_bytes().to_vec();
        shared_pkt.extend_from_slice(&shared_hdr);
        shared_pkt.extend_from_slice(&raw_bytes);
        let shared_pkt = EncodedPacket::from_flat_bytes(&shared_pkt).unwrap();
        let shared_arc = Arc::clone(&shared_pkt.buffers[0]);
        let shared_rewritten =
            euxfel::rewrite_packet(shared_pkt, Some(Value::Null), Some(json!([])), true);
        assert!(Arc::ptr_eq(&shared_rewritten.buffers[0], &shared_arc));
        let sp: Value = serde_json::from_slice(shared_rewritten.header_json().unwrap()).unwrap();
        assert_eq!(sp["result"]["rawImage"]["bufferId"], "same-id");
        assert_eq!(sp["result"]["euxfel"], Value::Null);
        assert_eq!(sp["result"]["euxfelRemembered"], json!([]));
        assert_eq!(sp["buffers"].as_array().unwrap().len(), 1);
        assert_eq!(shared_rewritten.buffers[0].as_slice(), raw_bytes.as_slice());
    }

    #[test]
    fn directional_prefetch_selects_up_down_and_bidirectional_neighbors() {
        // Browsing down prefetches 4 lower runs + 1 above; near oldest falls back upward.
        assert_eq!(select_prefetch_run_indices(5, 10, -1), vec![4, 3, 2, 1, 6]);
        assert_eq!(select_prefetch_run_indices(1, 10, -1), vec![0, 2, 3, 4, 5]);
        assert_eq!(select_prefetch_run_indices(0, 10, -1), vec![1, 2, 3, 4, 5]);

        // Browsing up prefetches 4 higher runs + 1 below; at latest falls back downward.
        assert_eq!(select_prefetch_run_indices(4, 10, 1), vec![5, 6, 7, 8, 3]);
        assert_eq!(select_prefetch_run_indices(9, 10, 1), vec![8, 7, 6, 5, 4]);

        // Direct open / neutral direction interleaves down & up (or 5 below when at latest).
        assert_eq!(select_prefetch_run_indices(5, 10, 0), vec![4, 6, 3, 7, 2]);
        assert_eq!(select_prefetch_run_indices(9, 10, 0), vec![8, 7, 6, 5, 4]);
        assert_eq!(select_prefetch_run_indices(0, 10, 0), vec![1, 2, 3, 4, 5]);

        // Frames prefetch up to 4 in the active browse direction.
        assert_eq!(select_prefetch_frame_targets(5, 10, -1), vec![4, 3, 2, 1]);
        assert_eq!(select_prefetch_frame_targets(4, 10, 1), vec![5, 6, 7, 8]);
        assert_eq!(select_prefetch_frame_targets(4, 10, 0), vec![5, 3, 6, 2]);
        assert_eq!(select_prefetch_frame_targets(0, 10, 0), vec![1, 2, 3, 4]);
        assert_eq!(select_prefetch_frame_targets(9, 10, 0), vec![8, 7, 6, 5]);
    }

    #[test]
    fn initial_project_supersedes_older_or_different_checkpoint() {
        let dir = std::env::temp_dir().join(format!(
            "dioptas-web-ckpt-project-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let proj_a = dir.join("base_a.dio");
        let proj_b = dir.join("base_b.dio");
        let ckpt = dir.join("default.dio");
        std::fs::write(&proj_a, b"a").unwrap();
        std::fs::write(&proj_b, b"b").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&ckpt, b"checkpoint").unwrap();
        record_initial_project_marker(&proj_a, &ckpt);

        // Same base project older than checkpoint -> keep checkpoint.
        assert!(!should_prefer_initial_project(&proj_a, &ckpt));
        // Different base project -> supersede checkpoint.
        assert!(should_prefer_initial_project(&proj_b, &ckpt));
        // Same base project updated after checkpoint -> supersede checkpoint.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&proj_a, b"a-updated").unwrap();
        assert!(should_prefer_initial_project(&proj_a, &ckpt));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_stream_routing_clears_euxfel_only_on_committed_replacement() {
        for action in [
            "open_image",
            "live_stream_connect",
            "live_stream_poll",
            "live_stream_control",
        ] {
            assert!(
                action_replaces_image(action),
                "{action} should replace image"
            );
        }
        assert!(!action_replaces_image("state"));
        assert!(!action_replaces_image("pixel"));
        assert!(!action_supersedes_progressive("live_stream_poll"));

        let packet_for = |val: Value| {
            let hdr = serde_json::to_vec(&json!({ "id": 1, "result": val })).unwrap();
            let mut pkt = (hdr.len() as u32).to_le_bytes().to_vec();
            pkt.extend_from_slice(&hdr);
            EncodedPacket::metadata_only(pkt)
        };
        assert!(!euxfel::packet_committed_replacement(&packet_for(json!({
            "ok": true,
            "unchanged": true,
            "liveStream": { "status": "live" }
        }))));
        assert!(euxfel::packet_committed_replacement(&packet_for(json!({
            "ok": true,
            "state": { "hasImage": true }
        }))));

        // Background-only stream updates identify updated configs so web-server clears only
        // those configs' EuXFEL slots while keeping the active EuXFEL config intact.
        assert_eq!(
            euxfel::packet_live_stream_updated_configs(&packet_for(json!({
                "ok": true,
                "unchanged": true,
                "liveStreamUpdatedConfigs": [2, 3],
                "liveStream": { "status": "live" }
            }))),
            Some(vec![2, 3])
        );
        let bridge = euxfel::EuxfelSessionBridge::new(
            euxfel::EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: true,
            },
            None,
        );
        assert!(bridge.restore_recovery_snapshot(&json!({
            "selectedConfig": 0,
            "configCount": 3,
            "configs": {
                "0": {
                    "active": { "displayPath": "/r100", "selectedSource": "DET/0", "frame": 0, "frames": 1 },
                    "meta": { "run": 100 }
                },
                "2": {
                    "active": { "displayPath": "/r100", "selectedSource": "DET/2", "frame": 0, "frames": 1 },
                    "meta": { "run": 100 }
                }
            }
        })));
        assert!(bridge.suspend_config(2));
        assert!(!bridge.suspend_config(2));
        assert_eq!(bridge.remembered_summary()["2"]["run"], json!(100));
        assert!(
            bridge.active().is_some(),
            "config 0 EuXFEL state must remain"
        );
    }
}
