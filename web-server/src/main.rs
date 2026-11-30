//! `dioptas-web`: lightweight HTTP + binary WebSocket host for Dioptas.
//!
//! Serves the built React/WebGL2 frontend (`dist/`) and bridges each browser
//! tab to its own native Rust/Dioptrin `dioptas-processor` subprocess over
//! binary WebSocket frames, plus a server-side filesystem API for Open/Save
//! dialogs. Works standalone or behind `jupyter-server-proxy`.

mod fs_api;
mod processor;

use axum::{
    Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, Path as AxumPath, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use dioptas_contract::file_choices;
use flate2::{Compression, write::DeflateEncoder};
use futures_util::{SinkExt, StreamExt};
use processor::{ProcessorConfig, ProcessorSession, metadata_packet, resolve_default_processor};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::mpsc;

#[derive(Clone)]
struct AppState {
    dist_dir: PathBuf,
    processor: ProcessorConfig,
    fs: fs_api::FsConfig,
}

impl axum::extract::FromRef<AppState> for fs_api::FsConfig {
    fn from_ref(state: &AppState) -> Self {
        state.fs.clone()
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
const COMPRESS_MIN_BYTES: usize = 64 * 1024;

#[derive(Deserialize, Default)]
struct WsQuery {
    compress: Option<String>,
}

fn frame_reply(client_id: u64, packet: &[u8], allow_deflate: bool) -> Vec<u8> {
    if allow_deflate && packet.len() >= COMPRESS_MIN_BYTES {
        let mut encoder = DeflateEncoder::new(Vec::with_capacity(packet.len() / 2), Compression::fast());
        if encoder.write_all(packet).is_ok()
            && let Ok(compressed) = encoder.finish()
            && compressed.len() < (packet.len() * 9) / 10
        {
            let mut out = Vec::with_capacity(9 + compressed.len());
            out.extend_from_slice(&client_id.to_le_bytes());
            out.push(FLAG_DEFLATE_RAW);
            out.extend_from_slice(&compressed);
            return out;
        }
    }
    let mut out = Vec::with_capacity(9 + packet.len());
    out.extend_from_slice(&client_id.to_le_bytes());
    out.push(FLAG_RAW);
    out.extend_from_slice(packet);
    out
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
    });
    let snippet = format!("<script>window.__DIOPTAS_WEB__={bootstrap};</script>");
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
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
) -> impl IntoResponse {
    let allow_deflate = query.compress.as_deref() == Some("deflate-raw");
    ws.max_message_size(64 * 1024 * 1024)
        .max_frame_size(64 * 1024 * 1024)
        .on_upgrade(move |socket| handle_socket(socket, state, allow_deflate))
}

async fn handle_socket(socket: WebSocket, state: AppState, allow_deflate: bool) {
    let session = match ProcessorSession::spawn(&state.processor) {
        Ok(session) => Arc::new(session),
        Err(error) => {
            let (mut sender, _) = socket.split();
            let packet = metadata_packet(json!({ "ok": false, "error": error }));
            let _ = sender
                .send(Message::Binary(frame_reply(0, &packet, false).into()))
                .await;
            let _ = sender.close().await;
            return;
        }
    };

    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();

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
                        let _ = out_tx.send(Message::Binary(frame_reply(0, &packet, false).into()));
                        continue;
                    }
                };
                let payload = if req.payload.is_null() {
                    json!({})
                } else {
                    req.payload
                };

                if let Some(chooser) = file_choices::next_choice(&req.action, &payload) {
                    let packet = metadata_packet(json!({
                        "__dioptas_web_chooser": chooser,
                    }));
                    let _ =
                        out_tx.send(Message::Binary(frame_reply(req.id, &packet, false).into()));
                    continue;
                }

                let session = session.clone();
                let out_tx = out_tx.clone();
                tokio::spawn(async move {
                    let packet = match session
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
                    let framed = tokio::task::spawn_blocking(move || {
                        frame_reply(req.id, &packet, allow_deflate)
                    })
                    .await
                    .unwrap_or_else(|_| {
                        frame_reply(
                            req.id,
                            &metadata_packet(json!({ "ok": false, "error": "Compression worker failed" })),
                            false,
                        )
                    });
                    let _ = out_tx.send(Message::Binary(framed.into()));
                });
            }
            Message::Ping(payload) => {
                let _ = out_tx.send(Message::Pong(payload));
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    drop(out_tx);
    let _ = writer.await;
    session.close();
}

struct CliArgs {
    host: String,
    port: u16,
    dist: Option<PathBuf>,
    processor: Option<PathBuf>,
    resource_dir: Option<PathBuf>,
    root: Option<PathBuf>,
    start_dir: Option<PathBuf>,
    example: bool,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut cli = CliArgs {
        host: "127.0.0.1".into(),
        port: 8080,
        dist: None,
        processor: None,
        resource_dir: None,
        root: None,
        start_dir: None,
        example: false,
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
            "-h" | "--help" => {
                println!(
                    "dioptas-web [OPTIONS]\n\
                     \n\
                     OPTIONS:\n\
                     \x20 --host <ADDR>           Bind address (default: 127.0.0.1)\n\
                     \x20 --port <PORT>           Bind port (default: 8080)\n\
                     \x20 --dist <DIR>            Directory containing built dist/index.html\n\
                     \x20 --processor <PATH>      Path to dioptas-processor binary\n\
                     \x20 --resource-dir <DIR>    Packaged resource directory for dioptas-processor\n\
                     \x20 --root <DIR>            Optional root jail for the server file browser\n\
                     \x20 --start-dir <DIR>       Initial directory for the server file browser\n\
                     \x20 --example               Start each session with the CeO2 example image"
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
    let start_dir = cli
        .start_dir
        .or_else(|| cli.root.clone())
        .unwrap_or(cwd);
    let home_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);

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
        .route("/ws", get(ws_upgrade))
        .with_state(state);

    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port)
        .parse()
        .expect("Invalid --host/--port");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("Cannot bind dioptas-web listener");
    eprintln!("Dioptas web server listening on http://{addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("dioptas-web server error");
}
