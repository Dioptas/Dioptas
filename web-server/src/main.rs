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
        DefaultBodyLimit, Path as AxumPath, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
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
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

struct LiveSession {
    processor: Arc<ProcessorSession>,
    euxfel: Arc<euxfel::EuxfelSessionBridge>,
    checkpoint_path: Option<PathBuf>,
}

struct SessionPool {
    sessions: Mutex<HashMap<String, Arc<LiveSession>>>,
    checkpoint_dir: Option<PathBuf>,
}

const MAX_SESSIONS: usize = 8;

impl SessionPool {
    fn new(checkpoint_dir: Option<PathBuf>) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            checkpoint_dir,
        }
    }

    fn checkpoint_path_for(&self, key: &str) -> Option<PathBuf> {
        let dir = self.checkpoint_dir.as_ref()?;
        Some(dir.join(format!("session_{key}.dio")))
    }

    async fn get_or_spawn(
        &self,
        key: &str,
        processor_cfg: &ProcessorConfig,
        euxfel_cfg: &euxfel::EuxfelConfig,
    ) -> Result<Arc<LiveSession>, String> {
        if let Some(existing) = self.sessions.lock().unwrap().get(key).cloned() {
            return Ok(existing);
        }
        let checkpoint_path = self.checkpoint_path_for(key);
        let cfg = processor_cfg.clone();
        let processor = tokio::task::spawn_blocking(move || ProcessorSession::spawn(&cfg))
            .await
            .map_err(|e| e.to_string())??;
        let processor = Arc::new(processor);

        // Restore persisted recovery checkpoint if present (and not launched with --example).
        if !processor_cfg.example
            && let Some(path) = &checkpoint_path
            && path.is_file()
        {
            let _ = processor
                .call(
                    "open_project",
                    json!({ "path": path.to_string_lossy() }),
                    Vec::new(),
                    None,
                )
                .await;
        }

        let euxfel = Arc::new(euxfel::EuxfelSessionBridge::new(euxfel_cfg.clone()));
        let live = Arc::new(LiveSession {
            processor,
            euxfel,
            checkpoint_path,
        });

        let mut map = self.sessions.lock().unwrap();
        if let Some(existing) = map.get(key) {
            // Another concurrent connect won the race; drop our newly spawned duplicate.
            let dup = live.clone();
            tokio::task::spawn_blocking(move || {
                dup.processor.close();
                dup.euxfel.close_worker();
            });
            return Ok(existing.clone());
        }
        if map.len() >= MAX_SESSIONS {
            let dup = live.clone();
            tokio::task::spawn_blocking(move || {
                dup.processor.close();
                dup.euxfel.close_worker();
            });
            return Err(format!(
                "Maximum concurrent sessions ({MAX_SESSIONS}) reached."
            ));
        }
        map.insert(key.to_owned(), live.clone());
        Ok(live)
    }

    async fn checkpoint_session(live: &Arc<LiveSession>) {
        let Some(path) = &live.checkpoint_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = tokio::fs::create_dir_all(parent).await;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let tmp = path.with_extension("dio.tmp");
        let saved = live
            .processor
            .call(
                "save_project",
                json!({ "path": tmp.to_string_lossy() }),
                Vec::new(),
                None,
            )
            .await;
        if saved.is_ok() && tmp.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            let _ = tokio::fs::rename(&tmp, path).await;
        } else {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
    }

    async fn checkpoint_and_close_all(&self) {
        let sessions: Vec<Arc<LiveSession>> = {
            let mut map = self.sessions.lock().unwrap();
            map.drain().map(|(_, v)| v).collect()
        };
        for live in sessions {
            Self::checkpoint_session(&live).await;
            let _ = tokio::task::spawn_blocking(move || {
                live.processor.close();
                live.euxfel.close_worker();
            })
            .await;
        }
    }
}

#[derive(Clone)]
struct AppState {
    dist_dir: PathBuf,
    processor: ProcessorConfig,
    fs: fs_api::FsConfig,
    euxfel: euxfel::EuxfelConfig,
    sessions: Arc<SessionPool>,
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
}

const FLAG_RAW: u8 = 0;
const FLAG_DEFLATE_RAW: u8 = 1;
const FLAG_CHUNK_RAW: u8 = 2;
const FLAG_CHUNK_DEFLATE_RAW: u8 = 3;
const COMPRESS_MIN_BYTES: usize = 64 * 1024;
/// Keep every WebSocket frame well below Tornado / jupyter-server-proxy's 10 MiB limit
/// (and typical nginx/JupyterHub proxy caps), even for 33-64 MiB Varex/Eiger frames.
const MAX_WS_CHUNK_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize, Default)]
struct WsQuery {
    compress: Option<String>,
    bf16: Option<String>,
    session: Option<String>,
}

fn collect_f32_buffer_ids(value: &Value, ids: &mut std::collections::HashSet<String>) {
    match value {
        Value::Object(map) => {
            if map.get("dtype").and_then(Value::as_str) == Some("f32")
                && let Some(id) = map.get("bufferId").and_then(Value::as_str)
            {
                ids.insert(id.to_owned());
            }
            for v in map.values() {
                collect_f32_buffer_ids(v, ids);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_f32_buffer_ids(v, ids);
            }
        }
        _ => {}
    }
}

/// Convert large `f32` display raster buffers in a `dioptas-processor` packet to
/// BFloat16 (`bf16`, top 16 bits of IEEE-754 float32) on the web wire.
/// Preserves exact float32 dynamic range (±3.4e38, negatives, 0, NaN) while
/// halving raw size and removing noisy low mantissa bits so deflate compresses 3-6x better.
/// Desktop Tauri IPC never runs this path.
fn encode_bf16_packet(packet: &[u8]) -> Option<Vec<u8>> {
    if packet.len() < 4 {
        return None;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().ok()?) as usize;
    if 4 + header_len > packet.len() {
        return None;
    }
    let mut header: Value = serde_json::from_slice(&packet[4..4 + header_len]).ok()?;
    let mut f32_ids = std::collections::HashSet::new();
    if let Some(result) = header.get("result") {
        collect_f32_buffer_ids(result, &mut f32_ids);
    }
    if f32_ids.is_empty() {
        return None;
    }
    let buffers = header.get_mut("buffers")?.as_array_mut()?;
    let mut any_encoded = false;
    let mut src_offset = 4 + header_len;
    let mut out_payload = Vec::with_capacity((packet.len() - src_offset) / 2 + 1024);

    for entry in buffers.iter_mut() {
        let id = entry.get("id").and_then(Value::as_str)?;
        let len = entry.get("length").and_then(Value::as_u64)? as usize;
        if src_offset + len > packet.len() {
            return None;
        }
        let slice = &packet[src_offset..src_offset + len];
        src_offset += len;

        if f32_ids.contains(id) && len >= 65_536 && len.is_multiple_of(4) {
            any_encoded = true;
            for chunk in slice.as_chunks::<4>().0 {
                let bits = u32::from_le_bytes(*chunk);
                let bf16: u16 = if (bits & 0x7f80_0000) == 0x7f80_0000 && (bits & 0x007f_ffff) != 0
                {
                    0x7fc0 // canonical quiet NaN
                } else {
                    let round = bits.wrapping_add(0x7fff + ((bits >> 16) & 1));
                    (round >> 16) as u16
                };
                out_payload.extend_from_slice(&bf16.to_le_bytes());
            }
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("length".into(), json!(len / 2));
                obj.insert("wireEncoding".into(), json!("bf16"));
            }
        } else {
            out_payload.extend_from_slice(slice);
        }
    }

    if !any_encoded {
        return None;
    }
    let new_header = serde_json::to_vec(&header).ok()?;
    let mut out = Vec::with_capacity(4 + new_header.len() + out_payload.len());
    out.extend_from_slice(&(new_header.len() as u32).to_le_bytes());
    out.extend_from_slice(&new_header);
    out.extend_from_slice(&out_payload);
    Some(out)
}

fn frame_reply(
    client_id: u64,
    packet: &[u8],
    allow_deflate: bool,
    allow_bf16: bool,
) -> Vec<Vec<u8>> {
    let bf16_buf = if allow_bf16 {
        encode_bf16_packet(packet)
    } else {
        None
    };
    let effective = bf16_buf.as_deref().unwrap_or(packet);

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

    let (is_deflate, body): (bool, &[u8]) = match compressed_buf.as_deref() {
        Some(c) => (true, c),
        None => (false, effective),
    };

    if body.len() <= MAX_WS_CHUNK_BYTES {
        let mut out = Vec::with_capacity(9 + body.len());
        out.extend_from_slice(&client_id.to_le_bytes());
        out.push(if is_deflate {
            FLAG_DEFLATE_RAW
        } else {
            FLAG_RAW
        });
        out.extend_from_slice(body);
        return vec![out];
    }

    let flag = if is_deflate {
        FLAG_CHUNK_DEFLATE_RAW
    } else {
        FLAG_CHUNK_RAW
    };
    let total_chunks = body.len().div_ceil(MAX_WS_CHUNK_BYTES) as u32;
    body.chunks(MAX_WS_CHUNK_BYTES)
        .enumerate()
        .map(|(index, chunk)| {
            let mut out = Vec::with_capacity(17 + chunk.len());
            out.extend_from_slice(&client_id.to_le_bytes());
            out.push(flag);
            out.extend_from_slice(&(index as u32).to_le_bytes());
            out.extend_from_slice(&total_chunks.to_le_bytes());
            out.extend_from_slice(chunk);
            out
        })
        .collect()
}

async fn send_reply_frames(out_tx: &mpsc::Sender<Message>, frames: Vec<Vec<u8>>) {
    for frame in frames {
        if out_tx.send(Message::Binary(frame.into())).await.is_err() {
            break;
        }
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

/// Verify that a browser WebSocket upgrade's `Origin` matches the request's `Host`
/// (or `X-Forwarded-Host` behind JupyterHub) to block Cross-Site WebSocket Hijacking.
fn check_ws_origin(headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let origin_host = origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(origin)
        .split('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    let host_matches = |header_name: &str| -> bool {
        headers
            .get(header_name)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|raw| {
                raw.split(',')
                    .any(|h| h.trim().eq_ignore_ascii_case(&origin_host))
            })
    };

    if !origin_host.is_empty() && (host_matches("host") || host_matches("x-forwarded-host")) {
        return Ok(());
    }
    Err((
        StatusCode::FORBIDDEN,
        format!("Rejected cross-origin WebSocket from {origin}"),
    ))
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
    if rel.contains("..") || rel.starts_with('/') || rel.contains('\\') {
        return Err((StatusCode::BAD_REQUEST, "Invalid asset path".into()));
    }
    let path = state.dist_dir.join("licenses").join(&rel);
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

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") }))
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    check_ws_origin(&headers)?;
    let allow_deflate = query.compress.as_deref() == Some("deflate-raw");
    let allow_bf16 = query.bf16.as_deref() == Some("1");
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
            handle_socket(socket, state, allow_deflate, allow_bf16, session_key)
        }))
}

enum EuxfelAction {
    Direct(Value),
    StepFrame { direction: i64, step: i64 },
    JumpFrame { frame: u64 },
    SelectSource { dataset: String },
    StepRun { direction: i64 },
}

async fn run_euxfel_step(
    euxfel_bridge: Arc<euxfel::EuxfelSessionBridge>,
    session: Arc<ProcessorSession>,
    action: EuxfelAction,
    expected_gen: u64,
    defer_integration: bool,
    cached_buffers: Vec<String>,
    cached_products: Option<Value>,
) -> Vec<u8> {
    // Hold per-session lock across (worker temp write -> processor open_external_frame)
    // so rapid clicks compute from the latest frame and never unlink an unread temp file.
    let _guard = euxfel_bridge.step_lock.lock().await;
    if euxfel_bridge.generation() != expected_gen {
        return metadata_packet(json!({ "ok": true, "cancelled": true }));
    }

    let worker_req = match action {
        EuxfelAction::Direct(val) => val,
        EuxfelAction::StepFrame { direction, step } => {
            let Some(act) = euxfel_bridge.active() else {
                return metadata_packet(
                    json!({ "ok": false, "error": "No EuXFEL run is active." }),
                );
            };
            let target =
                (act.frame as i64 + direction * step).clamp(0, act.frames.saturating_sub(1) as i64);
            json!({ "op": "get_frame", "source": act.selected_source, "frame": target })
        }
        EuxfelAction::JumpFrame { frame } => {
            let Some(act) = euxfel_bridge.active() else {
                return metadata_packet(
                    json!({ "ok": false, "error": "No EuXFEL run is active." }),
                );
            };
            json!({ "op": "get_frame", "source": act.selected_source, "frame": frame })
        }
        EuxfelAction::SelectSource { dataset } => {
            let Some(act) = euxfel_bridge.active() else {
                return metadata_packet(
                    json!({ "ok": false, "error": "No EuXFEL run is active." }),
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

    let bridge_clone = euxfel_bridge.clone();
    let reply = match tokio::task::spawn_blocking(move || bridge_clone.call(worker_req)).await {
        Ok(Ok(val)) => val,
        Ok(Err(error)) => return metadata_packet(json!({ "ok": false, "error": error })),
        Err(error) => return metadata_packet(json!({ "ok": false, "error": error.to_string() })),
    };

    if reply["ok"].as_bool() != Some(true) {
        return metadata_packet(reply);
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
    });
    if defer_integration {
        ext_payload["defer_integration"] = json!(true);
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
        Err(error) => return metadata_packet(json!({ "ok": false, "error": error })),
    };

    if !euxfel_bridge.set_active_if_generation(
        expected_gen,
        euxfel::ActiveEuxfel {
            display_path,
            selected_source,
            frame,
            frames,
        },
        reply["euxfel"].clone(),
    ) {
        return metadata_packet(json!({ "ok": true, "cancelled": true }));
    }

    euxfel::inject_euxfel_metadata(&packet, reply["euxfel"].clone()).unwrap_or(packet)
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    allow_deflate: bool,
    allow_bf16: bool,
    session_key: String,
) {
    let live = match state
        .sessions
        .get_or_spawn(&session_key, &state.processor, &state.euxfel)
        .await
    {
        Ok(live) => live,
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
    let session = live.processor.clone();
    let euxfel_bridge = live.euxfel.clone();

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);

    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(msg).await.is_err() {
                break;
            }
        }
    });

    while let Some(incoming) = ws_rx.next().await {
        let Ok(msg) = incoming else { break };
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

                // 1. Explicit EuXFEL commands (only when enabled).
                let defer_integration = payload["defer_integration"].as_bool().unwrap_or(false);
                let mut euxfel_action: Option<EuxfelAction> = None;
                match req.action.as_str() {
                    "euxfel_open_run" | "euxfel_configure" | "euxfel_step_run" => {
                        if !euxfel_bridge.enabled() {
                            let packet = metadata_packet(json!({
                                "ok": false,
                                "error": "EXtra-data integration is not enabled on this server."
                            }));
                            send_reply_frames(&out_tx, frame_reply(req.id, &packet, false, false))
                                .await;
                            continue;
                        }
                        let mut obj = payload.clone();
                        obj["op"] = json!(match req.action.as_str() {
                            "euxfel_open_run" => "open_run",
                            "euxfel_configure" => "configure",
                            _ => "step_run",
                        });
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
                        let target = payload["target"].as_str().unwrap_or("image");
                        if target == "frame" {
                            if let Some(frame) = payload["frame"].as_u64() {
                                euxfel_action = Some(EuxfelAction::JumpFrame { frame });
                            } else {
                                let direction = payload["direction"].as_i64().unwrap_or(1);
                                let step = payload["step"].as_i64().unwrap_or(1).max(1);
                                euxfel_action = Some(EuxfelAction::StepFrame { direction, step });
                            }
                        } else {
                            let direction = payload["direction"].as_i64().unwrap_or(1);
                            euxfel_action = Some(EuxfelAction::StepRun { direction });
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
                    let expected_gen = euxfel_bridge.generation();
                    let euxfel_bridge = euxfel_bridge.clone();
                    let session = session.clone();
                    let out_tx = out_tx.clone();
                    tokio::spawn(async move {
                        let packet = run_euxfel_step(
                            euxfel_bridge,
                            session,
                            action,
                            expected_gen,
                            defer_integration,
                            req.cached_buffers,
                            req.cached_products,
                        )
                        .await;
                        let framed = tokio::task::spawn_blocking(move || {
                            frame_reply(req.id, &packet, allow_deflate, allow_bf16)
                        })
                        .await
                        .unwrap_or_else(|_| {
                            frame_reply(
                                req.id,
                                &metadata_packet(
                                    json!({ "ok": false, "error": "Compression worker failed" }),
                                ),
                                false,
                                false,
                            )
                        });
                        send_reply_frames(&out_tx, framed).await;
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

                // 3. Dispatching a real non-EuXFEL image/project clears the active EuXFEL run.
                let mut cleared_euxfel = false;
                if euxfel_bridge.active().is_some()
                    && matches!(
                        req.action.as_str(),
                        "open_image" | "new_project" | "open_project" | "example"
                    )
                {
                    euxfel_bridge.clear_active();
                    cleared_euxfel = true;
                }

                let state_euxfel_meta = if req.action == "state" {
                    euxfel_bridge.last_meta()
                } else {
                    None
                };

                let session = session.clone();
                let out_tx = out_tx.clone();
                tokio::spawn(async move {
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
                    if cleared_euxfel {
                        packet =
                            euxfel::inject_euxfel_metadata(&packet, Value::Null).unwrap_or(packet);
                    } else if let Some(meta) = state_euxfel_meta {
                        packet = euxfel::inject_euxfel_metadata(&packet, meta).unwrap_or(packet);
                    }
                    let framed = tokio::task::spawn_blocking(move || {
                        frame_reply(req.id, &packet, allow_deflate, allow_bf16)
                    })
                    .await
                    .unwrap_or_else(|_| {
                        frame_reply(
                            req.id,
                            &metadata_packet(
                                json!({ "ok": false, "error": "Compression worker failed" }),
                            ),
                            false,
                            false,
                        )
                    });
                    send_reply_frames(&out_tx, framed).await;
                });
            }
            Message::Ping(payload) => {
                let _ = out_tx.send(Message::Pong(payload)).await;
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    // Keep `dioptas-processor` alive in `state.sessions` for instant tab reloads,
    // and write a background recovery `.dio` checkpoint so work also survives
    // JupyterHub server restarts.
    let live_checkpoint = live.clone();
    tokio::spawn(async move {
        SessionPool::checkpoint_session(&live_checkpoint).await;
    });
    drop(out_tx);
    writer.abort();
}

struct CliArgs {
    host: String,
    port: u16,
    unix_socket: Option<PathBuf>,
    dist: Option<PathBuf>,
    processor: Option<PathBuf>,
    resource_dir: Option<PathBuf>,
    root: Option<PathBuf>,
    start_dir: Option<PathBuf>,
    example: bool,
    euxfel: bool,
    euxfel_python: Option<PathBuf>,
    euxfel_worker: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut cli = CliArgs {
        host: "127.0.0.1".into(),
        port: 8080,
        unix_socket: None,
        dist: None,
        processor: None,
        resource_dir: None,
        root: None,
        start_dir: None,
        example: false,
        euxfel: false,
        euxfel_python: None,
        euxfel_worker: None,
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
            "--example" => cli.example = true,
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
            "-h" | "--help" => {
                println!(
                    "dioptas-web [OPTIONS]\n\
                     \n\
                     OPTIONS:\n\
                     \x20 --host <ADDR>           Bind address (default: 127.0.0.1)\n\
                     \x20 --port <PORT>           Bind port (default: 8080)\n\
                     \x20 --unix-socket <PATH>    Bind a private Unix domain socket (Unix only)\n\
                     \x20 --dist <DIR>            Directory containing built dist/index.html\n\
                     \x20 --processor <PATH>      Path to dioptas-processor binary\n\
                     \x20 --resource-dir <DIR>    Packaged resource directory for dioptas-processor\n\
                     \x20 --root <DIR>            Optional root jail for /api/fs browsing & uploads\n\
                     \x20 --start-dir <DIR>       Initial directory for the server file browser\n\
                     \x20 --example               Start each session with the CeO2 example image\n\
                     \x20 --euxfel                Enable EuXFEL EXtra-data integration\n\
                     \x20 --euxfel-python <PATH>  Python interpreter with extra_data installed\n\
                     \x20 --euxfel-worker <PATH>  Path to euxfel_worker.py"
                );
                std::process::exit(0);
            }
            other => return Err(format!("Unknown argument: {other}")),
        }
    }
    Ok(cli)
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
    let processor_binary = cli
        .processor
        .unwrap_or_else(|| resolve_default_processor(&root_dir));
    let cwd = std::env::current_dir().unwrap_or_else(|_| root_dir.clone());
    let start_dir = cli.start_dir.or_else(|| cli.root.clone()).unwrap_or(cwd);
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);

    let euxfel =
        euxfel::EuxfelConfig::detect(cli.euxfel_python, cli.euxfel_worker, cli.euxfel, &root_dir);

    let checkpoint_dir = if cli.example {
        None
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| home_dir.as_ref().map(|h| h.join(".cache")))
            .map(|base| base.join("dioptas-web"))
    };
    let sessions = Arc::new(SessionPool::new(checkpoint_dir));
    let shutdown_sessions = sessions.clone();

    let state = AppState {
        dist_dir,
        processor: ProcessorConfig {
            binary: processor_binary,
            resource_dir: cli.resource_dir,
            source_root: Some(root_dir),
            example: cli.example,
        },
        fs: fs_api::FsConfig {
            root: cli.root,
            start_dir,
            home_dir,
        },
        euxfel,
        sessions,
    };

    let app = Router::new()
        .route("/", get(index_html))
        .route("/index.html", get(index_html))
        .route("/licenses/{*path}", get(license_asset))
        .route("/api/health", get(health))
        .route("/api/fs", get(fs_api::list_directory))
        .route("/api/fs/mkdir", post(fs_api::create_directory))
        .route("/api/download", get(fs_api::download_file))
        .route(
            "/api/upload",
            post(fs_api::upload_file).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route("/api/euxfel/runs", get(euxfel::list_runs))
        .route("/ws", get(ws_upgrade))
        .with_state(state);

    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };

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
        let _ = std::fs::remove_file(&socket_path);
        return;
    }

    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port)
        .parse()
        .expect("Invalid --host/--port");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Cannot bind dioptas-web listener");
    eprintln!("Dioptas web server listening on http://{addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
        .expect("dioptas-web server error");
    shutdown_sessions.checkpoint_and_close_all().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_json_escapes_script_breakout() {
        let val = json!({ "startDir": "/tmp/</script><script>alert(1)</script>" });
        let escaped = safe_inline_json(&val);
        assert!(!escaped.contains("</script>"));
        assert!(escaped.contains("\\u003c/script\\u003e"));
    }

    #[test]
    fn ws_origin_check_allows_same_host_and_rejects_foreign_origin() {
        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        ok_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8080"),
        );
        assert!(check_ws_origin(&ok_headers).is_ok());

        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        bad_headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(check_ws_origin(&bad_headers).is_err());
    }

    #[test]
    fn frame_reply_chunks_large_payloads_under_two_mib() {
        let payload = vec![42u8; 5 * 1024 * 1024];
        let frames = frame_reply(7, &payload, false, false);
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
            "result": { "ok": true, "image": { "bufferId": "img1", "dtype": "f32", "width": 200, "height": 100 } },
            "buffers": [{ "id": "img1", "length": raw.len() }]
        })
        .to_string()
        .into_bytes();
        let mut packet = (header.len() as u32).to_le_bytes().to_vec();
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&raw);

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
}
