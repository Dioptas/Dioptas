//! Pure-Rust live ZeroMQ stream receiver (Karabo Bridge v2.2 & v1.0) and
//! bounded ring buffer for real-time detector inspection without Python or disk I/O.

use half::f16;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    io::{ErrorKind, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_FRAME_BYTES: usize = 512 * 1024 * 1024;
const MAX_MULTIPART_PARTS: usize = 256;
const READ_CHUNK_BYTES: usize = 1024 * 1024;
const DEFAULT_MAX_FRAMES: usize = 50;
const MIN_MAX_FRAMES: usize = 1;
const MAX_MAX_FRAMES: usize = 500;
const DEFAULT_MAX_MEMORY_MB: usize = 512;
const MIN_MAX_MEMORY_MB: usize = 32;
const MAX_MAX_MEMORY_MB: usize = 4096;
const READ_POLL_TIMEOUT: Duration = Duration::from_millis(250);
const MULTIPART_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const REQ_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const RATE_WINDOW: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StreamProtocol {
    #[default]
    KaraboBridge,
    Metro,
}

impl StreamProtocol {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "karabo_bridge" | "karabo-bridge" | "karabo" => Ok(Self::KaraboBridge),
            "metro" => Ok(Self::Metro),
            other => Err(format!("Unsupported stream protocol '{other}'.")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::KaraboBridge => "karabo_bridge",
            Self::Metro => "metro",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SocketKind {
    #[default]
    Req,
    Sub,
    Pull,
}

impl SocketKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "" | "REQ" => Ok(Self::Req),
            "SUB" => Ok(Self::Sub),
            "PULL" => Ok(Self::Pull),
            other => Err(format!(
                "Unsupported ZMQ socket type '{other}'. Use REQ, SUB, or PULL."
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Req => "REQ",
            Self::Sub => "SUB",
            Self::Pull => "PULL",
        }
    }

    fn ready_socket_type(self) -> &'static str {
        self.as_str()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PulseReduction {
    #[default]
    First,
    Mean,
    Sum,
}

impl PulseReduction {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "first" | "step" => Ok(Self::First),
            "mean" => Ok(Self::Mean),
            "sum" => Ok(Self::Sum),
            other => Err(format!(
                "Unsupported pulse reduction '{other}'. Use first, mean, or sum."
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::First => "first",
            Self::Mean => "mean",
            Self::Sum => "sum",
        }
    }
}

#[derive(Clone)]
pub struct BufferedPlane {
    pub shape: [usize; 2],
    pub dtype: String,
    pub data: Arc<Vec<f32>>,
    pub pulses: usize,
}

impl BufferedPlane {
    fn byte_len(&self) -> usize {
        self.data.len() * std::mem::size_of::<f32>()
    }
}

#[derive(Clone)]
pub struct BufferedTrain {
    // Explicit navigation may update its own paused configuration.
    pub(crate) manual_config: Option<usize>,
    // Only populated on read, when a neighbouring Varex exposure is included.
    source_ids: BTreeMap<String, u64>,
    // Each plane keeps its receipt sequence across coalescing and Varex matching.
    source_seqs: BTreeMap<String, u64>,
    pub source_arrivals: BTreeMap<String, u64>,
    pub seq: u64,
    pub train_id: Option<u64>,
    pub received_ms: u64,
    pub planes: BTreeMap<String, BufferedPlane>,
}

pub(crate) fn is_varex(source: &str) -> bool {
    source
        .as_bytes()
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b"varex"))
}

pub(crate) const VAREX_TRAIN_OFFSET: u64 = 2;

impl BufferedTrain {
    pub fn source_train_id(&self, source: &str) -> Option<u64> {
        self.source_ids.get(source).copied().or(self.train_id)
    }

    fn byte_len(&self) -> usize {
        self.planes.values().map(BufferedPlane::byte_len).sum()
    }
}

#[derive(Clone)]
pub struct LiveStreamConnectOptions {
    pub endpoint: String,
    pub protocol: StreamProtocol,
    pub socket_type: SocketKind,
    pub topic: String,
    pub pulse_mode: PulseReduction,
    pub max_frames: usize,
    pub max_memory_mb: usize,
    pub selected_source: Option<String>,
    pub config_sources: BTreeMap<usize, String>,
    pub primary_config: Option<usize>,
}

impl LiveStreamConnectOptions {
    pub fn normalize(mut self) -> Result<Self, String> {
        let endpoints = parse_endpoints(&self.endpoint)?;
        self.endpoint = endpoints.join(", ");
        if self.protocol == StreamProtocol::Metro {
            self.socket_type = SocketKind::Sub;
        }
        self.max_frames = self.max_frames.clamp(MIN_MAX_FRAMES, MAX_MAX_FRAMES);
        self.max_memory_mb = self
            .max_memory_mb
            .clamp(MIN_MAX_MEMORY_MB, MAX_MAX_MEMORY_MB);
        Ok(self)
    }
}

pub fn parse_endpoints(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in raw.split([',', ';', '\n', '\r']) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        parse_tcp_endpoint(trimmed)?;
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    if out.is_empty() {
        return Err("Enter at least one ZeroMQ endpoint (for example tcp://host:4545).".into());
    }
    if out.len() > 8 {
        return Err("At most 8 concurrent ZeroMQ endpoints are supported.".into());
    }
    Ok(out)
}

pub fn parse_tcp_endpoint(endpoint: &str) -> Result<String, String> {
    let trimmed = endpoint.trim();
    let rest = trimmed
        .strip_prefix("tcp://")
        .ok_or("Live stream endpoint must start with tcp:// (for example tcp://host:4545).")?;
    if rest.is_empty() || rest.contains('/') {
        return Err("Invalid TCP endpoint; expected tcp://host:port.".into());
    }
    let (host, port_str) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let (h, p) = after_bracket
            .split_once("]:")
            .ok_or("Invalid IPv6 TCP endpoint; expected tcp://[host]:port.")?;
        (h, p)
    } else {
        rest.rsplit_once(':')
            .ok_or("TCP endpoint must include a port (for example tcp://host:4545).")?
    };
    if host.trim().is_empty() {
        return Err("TCP endpoint host cannot be empty.".into());
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("Invalid TCP port '{port_str}' in endpoint."))?;
    if port == 0 {
        return Err("TCP endpoint port must be between 1 and 65535.".into());
    }
    Ok(rest.to_owned())
}

mod decoder;
mod zmtp;
pub use decoder::live_dark_matches_source;
use decoder::{
    DecodedTrain, MetroMessage, decode_karabo_bridge_multipart, decode_metro_message,
    metro_view_matches_filters, parse_metro_topic_filters,
};
use zmtp::ZmtpClient;

// ---------------------------------------------------------------------------
// Ring Buffer & Live Stream Manager
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct LiveDarkPlane {
    pub enabled: bool,
    pub shape: [usize; 2],
    pub data: Arc<Vec<f32>>,
    pub label: String,
    pub run: Option<u64>,
    pub proposal: Option<u64>,
    pub used_frames: usize,
    pub basis: String,
    pub source: Option<String>,
}

#[derive(Default)]
struct DisplayedSource {
    seq: u64,
    seen_through: u64,
    seen_train: Option<u64>,
    train_id: Option<u64>,
    received_ms: u64,
}

#[derive(Default)]
struct LiveStreamShared {
    preset_sources: Option<BTreeMap<usize, String>>,
    // Some only while automatically checking a preset. Manual review keeps
    // the last confirmed mapping available for saving without activating it.
    preset_buffer_only: Option<bool>,
    active: bool,
    connected: bool,
    status: String,
    paused: bool,
    unlinked: bool,
    held: HashSet<usize>,
    endpoint: String,
    endpoints: Vec<String>,
    endpoint_statuses: BTreeMap<String, String>,
    endpoint_errors: BTreeMap<String, String>,
    protocol: StreamProtocol,
    socket_type: SocketKind,
    topic: String,
    pulse_mode: PulseReduction,
    max_frames: usize,
    max_memory_mb: usize,
    selected_source: Option<String>,
    config_sources: BTreeMap<usize, String>,
    config_darks: BTreeMap<usize, LiveDarkPlane>,
    primary_config: Option<usize>,
    frames: VecDeque<BufferedTrain>,
    total_bytes: usize,
    next_seq: u64,
    last_applied_seq: u64,
    pinned_seq: Option<u64>,
    viewed_seq: Option<u64>,
    received_count: u64,
    dropped_count: u64,
    arrival_times: VecDeque<Instant>,
    known_sources: Vec<String>,
    displayed_sources: BTreeMap<String, DisplayedSource>,
    error: Option<String>,
}

#[derive(Clone)]
pub struct LiveStreamViewRollback {
    paused: bool,
    unlinked: bool,
    held: HashSet<usize>,
    pinned_seq: Option<u64>,
    viewed_seq: Option<u64>,
    selected_source: Option<String>,
    pub(crate) primary_config: Option<usize>,
}

impl LiveStreamShared {
    fn route_sources(
        &mut self,
        primary: usize,
        mapping: BTreeMap<usize, String>,
        single: bool,
        buffer_only: bool,
    ) {
        self.preset_sources = None;
        self.preset_buffer_only = None;
        self.selected_source = mapping
            .get(&primary)
            .or_else(|| mapping.values().next())
            .cloned();
        self.primary_config = mapping.contains_key(&primary).then_some(primary);
        if buffer_only {
            self.held.extend(mapping.keys().copied());
        } else {
            self.held.retain(|idx| !mapping.contains_key(idx));
        }
        if !single {
            self.config_sources = mapping;
        }
        self.paused = false;
        self.error = None;
    }

    fn reset_defaults_if_needed(&mut self) {
        if self.status.is_empty() {
            self.status = "disconnected".into();
        }
        if self.max_frames == 0 {
            self.max_frames = DEFAULT_MAX_FRAMES;
        }
        if self.max_memory_mb == 0 {
            self.max_memory_mb = DEFAULT_MAX_MEMORY_MB;
        }
    }

    fn routed_sources(&self) -> impl Iterator<Item = &String> {
        self.config_sources.values().chain(
            self.selected_source
                .iter()
                .filter(|_| self.config_sources.is_empty() && self.primary_config.is_some()),
        )
    }

    fn current_view_index(&self) -> usize {
        if self.frames.is_empty() {
            return 0;
        }
        if let Some(pin) = self.pinned_seq
            && let Some(pos) = self.frames.iter().position(|t| t.seq == pin)
        {
            return pos;
        }
        if let Some(viewed) = self.viewed_seq
            && let Some(pos) = self.frames.iter().position(|t| t.seq == viewed)
        {
            return pos;
        }
        if let Some(pos) = self
            .frames
            .iter()
            .position(|t| t.seq == self.last_applied_seq)
        {
            return pos;
        }
        self.frames.len() - 1
    }

    fn update_endpoint_state(&mut self, endpoint: &str, status: &str, err: Option<String>) {
        self.endpoint_statuses
            .insert(endpoint.to_owned(), status.to_owned());
        if let Some(e) = err {
            self.endpoint_errors.insert(endpoint.to_owned(), e);
        } else {
            self.endpoint_errors.remove(endpoint);
        }
        if self.endpoint_statuses.values().any(|s| s == "live") {
            self.status = "live".into();
        } else if self.endpoint_statuses.values().any(|s| s == "connecting") {
            self.status = "connecting".into();
        } else if !self.endpoint_statuses.is_empty() {
            self.status = "reconnecting".into();
        }
    }

    fn rate_hz(&mut self) -> f64 {
        let now = Instant::now();
        while self
            .arrival_times
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > RATE_WINDOW)
        {
            self.arrival_times.pop_front();
        }
        if self.arrival_times.len() < 2 {
            return 0.0;
        }
        let span = now
            .saturating_duration_since(*self.arrival_times.front().unwrap())
            .as_secs_f64();
        if span <= 0.05 {
            0.0
        } else {
            ((self.arrival_times.len() - 1) as f64 / span * 10.0).round() / 10.0
        }
    }

    fn awaiting_sources(&self) -> bool {
        self.connected && self.primary_config.is_none() && self.config_sources.is_empty()
    }

    fn source_shapes(&self) -> BTreeMap<&str, [usize; 2]> {
        let mut shapes = BTreeMap::new();
        for train in &self.frames {
            for (key, plane) in &train.planes {
                shapes.insert(key.as_str(), plane.shape);
            }
        }
        shapes
    }

    fn snapshot_json(&mut self) -> Value {
        self.reset_defaults_if_needed();
        let rate_hz = if self.connected { self.rate_hz() } else { 0.0 };
        let buffer_count = self.frames.len();
        let view_idx = self.current_view_index();
        let current = self.frames.get(view_idx);
        let matched = current.map(|_| self.matched_train(view_idx));
        let mut missing = Vec::new();
        if self.config_sources.is_empty() {
            if let (Some(idx), Some(src)) = (self.primary_config, self.selected_source.as_ref())
                && matched.as_ref().is_none_or(|t| !t.planes.contains_key(src))
            {
                missing.push(idx);
            }
        } else {
            for (&idx, src) in &self.config_sources {
                if matched.as_ref().is_none_or(|t| !t.planes.contains_key(src)) {
                    missing.push(idx);
                }
            }
        }
        let cfg_map: BTreeMap<String, String> = self
            .config_sources
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        let dark_map: BTreeMap<String, Value> = self
            .config_darks
            .iter()
            .map(|(k, d)| {
                (
                    k.to_string(),
                    json!({
                        "enabled": d.enabled,
                        "label": d.label,
                        "shape": d.shape,
                        "run": d.run,
                        "proposal": d.proposal,
                        "usedFrames": d.used_frames,
                        "basis": d.basis,
                        "source": d.source,
                    }),
                )
            })
            .collect();
        json!({
            "active": self.active || buffer_count > 0,
            "connected": self.connected,
            "status": self.status,
            "paused": self.paused,
            "playbackLinked": !self.unlinked,
            "endpoint": self.endpoint,
            "endpoints": if self.endpoints.is_empty() && !self.endpoint.is_empty() {
                vec![self.endpoint.clone()]
            } else {
                self.endpoints.clone()
            },
            "protocol": self.protocol.as_str(),
            "socketType": self.socket_type.as_str(),
            "topic": self.topic,
            "pulseMode": self.pulse_mode.as_str(),
            "maxFrames": self.max_frames,
            "maxMemoryMb": self.max_memory_mb,
            "bufferCount": buffer_count,
            "bufferIndex": if buffer_count > 0 { view_idx + 1 } else { 0 },
            "bufferMb": (self.total_bytes as f64 / (1024.0 * 1024.0) * 10.0).round() / 10.0,
            "seq": current.map_or(0, |t| t.seq),
            "trainId": current.and_then(|t| t.train_id),
            "receivedMs": current.map_or(0, |t| t.received_ms),
            "rateHz": rate_hz,
            "receivedCount": self.received_count,
            "droppedCount": self.dropped_count,
            "sourceViews": self.source_views(),
            "sources": self.known_sources,
            "awaitingSources":self.awaiting_sources(),
            "presetSources":self.preset_sources,
            "checkingPreset":self.preset_buffer_only.is_some(),
            "sourceShapes":if self.awaiting_sources(){Some(self.source_shapes())} else {None},
            "selectedSource": self.selected_source,
            "configSources": cfg_map,
            "missingConfigs": missing,
            "configDarks": dark_map,
            "primaryConfig": self.primary_config,
            "error": self.error.clone().or_else(|| match self.endpoint_errors.len() {
                0 => None,
                1 => self.endpoint_errors.values().next().cloned(),
                _ => Some(self.endpoint_errors.iter().map(|(ep,msg)| format!("{ep}: {msg}")).collect::<Vec<_>>().join(" · ")),
            }),
        })
    }
}

pub struct LiveStreamManager {
    shared: Arc<Mutex<LiveStreamShared>>,
    stop: Arc<AtomicBool>,
    active_streams: Vec<Arc<Mutex<Option<TcpStream>>>>,
    workers: Vec<JoinHandle<()>>,
}

impl Default for LiveStreamManager {
    fn default() -> Self {
        let mut init = LiveStreamShared::default();
        init.reset_defaults_if_needed();
        Self {
            shared: Arc::new(Mutex::new(init)),
            stop: Arc::new(AtomicBool::new(false)),
            active_streams: Vec::new(),
            workers: Vec::new(),
        }
    }
}

impl Drop for LiveStreamManager {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

impl LiveStreamManager {
    fn stop_worker(&mut self) {
        self.stop.store(true, Ordering::Release);
        for slot in self.active_streams.drain(..) {
            if let Some(sock) = slot.lock().unwrap().take() {
                let _ = sock.shutdown(Shutdown::Both);
            }
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }

    pub fn connect(&mut self, opts: LiveStreamConnectOptions) -> Result<Value, String> {
        let opts = opts.normalize()?;
        let endpoints = parse_endpoints(&opts.endpoint)?;
        self.stop_worker();

        {
            let mut st = self.shared.lock().unwrap();
            let prev_endpoints = if st.endpoints.is_empty() && !st.endpoint.is_empty() {
                parse_endpoints(&st.endpoint).unwrap_or_default()
            } else {
                st.endpoints.clone()
            };
            let same_connection = prev_endpoints == endpoints
                && st.protocol == opts.protocol
                && st.socket_type == opts.socket_type
                && st.topic == opts.topic;
            let same_stream = same_connection && st.pulse_mode == opts.pulse_mode;
            let discovery = opts.primary_config.is_none() && opts.config_sources.is_empty();
            let keep_paused = same_connection && st.connected && st.paused && !discovery;
            let prev_sources = st.config_sources.clone();
            let prev_selected = st.selected_source.clone();
            let prev_primary = st.primary_config;
            if !same_stream {
                st.frames.clear();
                st.total_bytes = 0;
                st.known_sources.clear();
                st.config_darks.clear();
                st.last_applied_seq = 0;
                st.pinned_seq = None;
                st.viewed_seq = None;
                st.received_count = 0;
                st.dropped_count = 0;
                st.arrival_times.clear();
                st.displayed_sources.clear();
            }
            // Pulse reduction changes invalidate pixels and darks, not the
            // user's choice of Runs, Pause or independent playback.
            if !same_connection {
                st.held.clear();
                st.unlinked = false;
            }
            if !same_connection || !discovery {
                st.preset_sources = None;
            }
            st.preset_buffer_only = None;
            st.active = true;
            st.connected = true;
            st.paused = keep_paused;
            if !keep_paused {
                st.pinned_seq = None;
                st.viewed_seq = None;
            }
            st.status = "connecting".into();
            st.endpoint = opts.endpoint.clone();
            st.endpoints = endpoints.clone();
            st.endpoint_statuses.clear();
            st.endpoint_errors.clear();
            for ep in &endpoints {
                st.endpoint_statuses.insert(ep.clone(), "connecting".into());
            }
            st.protocol = opts.protocol;
            st.socket_type = opts.socket_type;
            st.topic = opts.topic.clone();
            st.pulse_mode = opts.pulse_mode;
            st.max_frames = opts.max_frames;
            st.max_memory_mb = opts.max_memory_mb;
            if same_stream {
                st.enforce_budget();
            }
            if opts
                .selected_source
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            {
                st.selected_source = opts.selected_source.clone();
            } else if !same_stream || discovery {
                st.selected_source = None;
            }
            st.config_sources = opts.config_sources.clone();
            st.primary_config = if opts.config_sources.is_empty() {
                opts.primary_config
            } else {
                opts.primary_config
                    .filter(|cfg| opts.config_sources.contains_key(cfg))
            };
            if same_stream {
                let next_sources = st.config_sources.clone();
                let next_selected = st.selected_source.clone();
                let next_primary = st.primary_config;
                let prev_eff = |cfg: usize| -> Option<&str> {
                    if !prev_sources.is_empty() {
                        prev_sources.get(&cfg).map(String::as_str)
                    } else if prev_primary == Some(cfg) {
                        prev_selected.as_deref()
                    } else {
                        None
                    }
                };
                let next_eff = |cfg: usize| -> Option<&str> {
                    if !next_sources.is_empty() {
                        next_sources.get(&cfg).map(String::as_str)
                    } else if next_primary == Some(cfg) {
                        next_selected.as_deref()
                    } else {
                        None
                    }
                };
                st.config_darks.retain(|&cfg, dark| {
                    let Some(new_src) = next_eff(cfg) else {
                        return false;
                    };
                    match dark.source.as_deref().filter(|s| !s.trim().is_empty()) {
                        Some(ds) => live_dark_matches_source(new_src, Some(ds)),
                        None => prev_eff(cfg) == Some(new_src),
                    }
                });
            }
            st.error = None;
        }

        let stop = Arc::new(AtomicBool::new(false));
        self.stop = stop.clone();
        for (idx, ep) in endpoints.into_iter().enumerate() {
            let active_stream = Arc::new(Mutex::new(None));
            let shared = self.shared.clone();
            let stop_ep = stop.clone();
            let stream_slot = active_stream.clone();
            let mut ep_opts = opts.clone();
            ep_opts.endpoint = ep.clone();
            let handle = thread::Builder::new()
                .name(if idx == 0 {
                    "dioptas-zmq-stream".into()
                } else {
                    format!("dioptas-zmq-stream-{idx}")
                })
                .spawn(move || receiver_loop(shared, stop_ep, stream_slot, ep_opts))
                .map_err(|e| {
                    self.stop_worker();
                    let mut st = self.shared.lock().unwrap();
                    st.connected = false;
                    st.status = "disconnected".into();
                    st.endpoint_statuses.clear();
                    st.endpoint_errors.clear();
                    format!("Failed to start live ZMQ receiver thread for '{ep}': {e}")
                })?;
            self.active_streams.push(active_stream);
            self.workers.push(handle);
        }
        Ok(self.snapshot_json())
    }

    pub fn disconnect(&mut self, clear_buffer: bool) -> Value {
        self.stop_worker();
        let mut st = self.shared.lock().unwrap();
        let discovering = st.awaiting_sources();
        st.preset_buffer_only = None;
        st.connected = false;
        st.paused = false;
        st.arrival_times.clear();
        st.endpoint_statuses.clear();
        st.endpoint_errors.clear();
        if clear_buffer {
            if discovering {
                st.selected_source = None;
                st.known_sources.clear();
            } else {
                st.preset_sources = None;
            }
            st.active = false;
            st.frames.clear();
            st.total_bytes = 0;
            st.pinned_seq = None;
            st.viewed_seq = None;
            st.last_applied_seq = 0;
            st.primary_config = None;
            st.config_darks.clear();
            st.displayed_sources.clear();
            st.held.clear();
            st.status = "disconnected".into();
            st.error = None;
        } else {
            st.active = !st.frames.is_empty();
            st.status = if st.frames.is_empty() {
                "disconnected".into()
            } else {
                "buffered".into()
            };
        }
        st.snapshot_json()
    }

    pub fn is_following(&self) -> bool {
        let st = self.shared.lock().unwrap();
        st.connected && !st.paused
    }

    pub fn buffer_count(&self) -> usize {
        self.shared.lock().unwrap().frames.len()
    }

    pub fn pause(&self) {
        let mut st = self.shared.lock().unwrap();
        if st.connected && !st.paused {
            st.paused = true;
            if st.pinned_seq.is_none() && st.last_applied_seq > 0 {
                st.pinned_seq = st.viewed_seq.or(Some(st.last_applied_seq));
            }
        }
    }

    // Holding one display must not stop other mapped detectors.
    pub fn is_held(&self, cfg: usize) -> bool {
        self.shared.lock().unwrap().held.contains(&cfg)
    }

    pub fn hold_config(&self, cfg: usize, pin: bool) {
        let mut st = self.shared.lock().unwrap();
        st.held.insert(cfg);
        if pin {
            st.pinned_seq = st.viewed_seq;
        } else if st.config_sources.len() <= 1 {
            st.pinned_seq = None;
        }
    }

    pub fn pause_with_error(&self, message: String) {
        let mut st = self.shared.lock().unwrap();
        if st.connected {
            st.paused = true;
        }
        if st.pinned_seq.is_none() && st.last_applied_seq > 0 {
            st.pinned_seq = st.viewed_seq.or(Some(st.last_applied_seq));
        }
        st.error = Some(message);
    }

    #[cfg(test)]
    pub fn resume(&self) {
        self.resume_config(None);
    }

    pub fn resume_config(&self, cfg: Option<usize>) {
        let mut st = self.shared.lock().unwrap();
        if let Some(cfg) = cfg {
            st.held.remove(&cfg);
        } else {
            st.held.clear();
        }
        if st.connected {
            st.paused = false;
            st.pinned_seq = None;
            st.viewed_seq = None;
            st.error = None;
        }
    }

    pub fn clear_buffer(&self) {
        let mut st = self.shared.lock().unwrap();
        st.frames.clear();
        st.arrival_times.clear();
        st.total_bytes = 0;
        st.pinned_seq = None;
        st.viewed_seq = None;
        st.last_applied_seq = 0;
        st.dropped_count = 0;
        // The session still owns the displayed pixels and their provenance.
        if !st.connected {
            st.active = false;
            st.status = "disconnected".into();
        }
    }

    pub fn on_configuration_removed(&self, removed: usize) {
        let mut st = self.shared.lock().unwrap();
        if let Some(sources) = st.preset_sources.take() {
            st.preset_sources = Some(
                sources
                    .into_iter()
                    .filter(|(i, _)| *i != removed)
                    .map(|(i, key)| (if i > removed { i - 1 } else { i }, key))
                    .collect(),
            );
        }
        let next = st
            .config_sources
            .iter()
            .filter_map(|(&idx, src)| {
                if idx == removed {
                    None
                } else if idx > removed {
                    Some((idx - 1, src.clone()))
                } else {
                    Some((idx, src.clone()))
                }
            })
            .collect();
        st.config_sources = next;
        st.held = st
            .held
            .iter()
            .copied()
            .filter(|&idx| idx != removed)
            .map(|idx| if idx > removed { idx - 1 } else { idx })
            .collect();
        let next_darks = st
            .config_darks
            .iter()
            .filter_map(|(&idx, dark)| {
                if idx == removed {
                    None
                } else if idx > removed {
                    Some((idx - 1, dark.clone()))
                } else {
                    Some((idx, dark.clone()))
                }
            })
            .collect();
        st.config_darks = next_darks;
        st.primary_config = match st.primary_config {
            Some(idx) if idx == removed => None,
            Some(idx) if idx > removed => Some(idx - 1),
            other => other,
        };
    }

    // Only publish routing after all detector assignments have been checked.
    // The receiver and the buffered shot are preserved throughout discovery.
    pub fn assign_sources(
        &self,
        primary: usize,
        mapping: BTreeMap<usize, String>,
        single: bool,
        buffer_only: bool,
        check: impl Fn(usize, [usize; 2]) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut st = self.shared.lock().unwrap();
        if !st.awaiting_sources() || mapping.is_empty() {
            return Err("Connect and select a stream source first.".into());
        }
        let shapes = st.source_shapes();
        for (&idx, key) in &mapping {
            if !st.known_sources.contains(key) {
                return Err("Select a source from the current stream.".into());
            }
            let Some(&shape) = shapes.get(key.as_str()) else {
                return Err(format!(
                    "Waiting for a buffered image from {key} to check detector dimensions."
                ));
            };
            if let Err(error) = check(idx, shape) {
                st.error = Some(error);
                return Ok(());
            }
        }
        st.route_sources(primary, mapping, single, buffer_only);
        Ok(())
    }

    pub fn source_matches_config(&self, idx: usize, source: Option<&str>) -> bool {
        let st = self.shared.lock().unwrap();
        !st.active
            || st
                .config_sources
                .get(&idx)
                .is_none_or(|expected| Some(expected.as_str()) == source)
    }

    pub fn owns_config(&self, cfg_idx: usize) -> bool {
        let st = self.shared.lock().unwrap();
        if !st.config_sources.is_empty() {
            st.config_sources.contains_key(&cfg_idx)
        } else {
            st.primary_config == Some(cfg_idx)
        }
    }

    pub fn target_configs(&self, train: &BufferedTrain) -> Vec<(usize, String)> {
        let st = self.shared.lock().unwrap();
        let accepts = |cfg: usize| !st.held.contains(&cfg) || train.manual_config == Some(cfg);
        if !st.config_sources.is_empty() {
            st.config_sources
                .iter()
                .filter(|&(cfg, src_key)| accepts(*cfg) && train.planes.contains_key(src_key))
                .map(|(&cfg_idx, src_key)| (cfg_idx, src_key.clone()))
                .collect()
        } else if let Some(target_cfg) = st.primary_config.filter(|&cfg| accepts(cfg)) {
            let key = st
                .selected_source
                .as_deref()
                .or_else(|| train.planes.keys().next().map(String::as_str))
                .filter(|k| train.planes.contains_key(*k))
                .map(str::to_owned);
            key.into_iter().map(|k| (target_cfg, k)).collect()
        } else {
            Vec::new()
        }
    }

    pub fn save_view_state(&self) -> LiveStreamViewRollback {
        let st = self.shared.lock().unwrap();
        LiveStreamViewRollback {
            paused: st.paused,
            unlinked: st.unlinked,
            held: st.held.clone(),
            pinned_seq: st.pinned_seq,
            viewed_seq: st.viewed_seq,
            selected_source: st.selected_source.clone(),
            primary_config: st.primary_config,
        }
    }

    pub fn restore_view_state(&self, saved: LiveStreamViewRollback, restore_pause_and_pin: bool) {
        let mut st = self.shared.lock().unwrap();
        st.selected_source = saved.selected_source;
        st.primary_config = saved.primary_config;
        if restore_pause_and_pin {
            st.paused = saved.paused;
            st.unlinked = saved.unlinked;
            st.held = saved.held;
            st.pinned_seq = saved.pinned_seq;
            st.viewed_seq = saved.viewed_seq;
        }
    }

    pub fn current_train_for_reapply(&self) -> Option<(BufferedTrain, usize, usize)> {
        let st = self.shared.lock().unwrap();
        let count = st.frames.len();
        if count == 0 {
            return None;
        }
        let idx = st.current_view_index();
        Some((st.matched_train(idx), idx, count))
    }

    pub fn select_source(&self, source: Option<String>) -> Option<(BufferedTrain, usize, usize)> {
        let mut st = self.shared.lock().unwrap();
        let clean = source.filter(|s| !s.trim().is_empty());
        if clean.is_some() {
            st.selected_source = clean;
        } else {
            st.selected_source = st.known_sources.first().cloned();
        }
        let count = st.frames.len();
        if count == 0 {
            return None;
        }
        let idx = st.current_view_index();
        Some((st.matched_train(idx), idx, count))
    }

    pub fn set_config_source(&self, cfg_idx: usize, source: Option<String>) {
        let mut st = self.shared.lock().unwrap();
        if let Some(s) = source.filter(|s| !s.is_empty()) {
            st.config_sources.insert(cfg_idx, s);
        } else {
            st.config_sources.remove(&cfg_idx);
            if st.config_sources.is_empty() {
                st.primary_config = None;
            }
        }
    }

    pub fn set_primary_config(&self, cfg_idx: Option<usize>) {
        self.shared.lock().unwrap().primary_config = cfg_idx;
    }

    pub fn set_config_dark(&self, cfg_idx: usize, dark: Option<LiveDarkPlane>) {
        let mut st = self.shared.lock().unwrap();
        if let Some(d) = dark {
            st.config_darks.insert(cfg_idx, d);
        } else {
            st.config_darks.remove(&cfg_idx);
        }
    }

    pub fn set_config_dark_enabled(&self, cfg_idx: usize, enabled: bool) -> Result<(), String> {
        let mut st = self.shared.lock().unwrap();
        let entry = st
            .config_darks
            .get_mut(&cfg_idx)
            .ok_or("No live-stream dark image loaded for this configuration.")?;
        entry.enabled = enabled;
        Ok(())
    }

    pub fn config_dark_for(&self, cfg_idx: usize) -> Option<LiveDarkPlane> {
        self.shared
            .lock()
            .unwrap()
            .config_darks
            .get(&cfg_idx)
            .cloned()
    }

    /// Resolve navigation against the current ring under one lock. A numeric
    /// index from the last UI poll can shift as new frames evict old ones.
    pub fn source_frame(
        &self,
        cfg: usize,
        delta: Option<i64>,
    ) -> Option<(BufferedTrain, usize, usize)> {
        let mut st = self.shared.lock().unwrap();
        let key = st.source_for_config(cfg)?;
        let positions = st.source_positions(key);
        let idx = if let Some(delta) = delta {
            let shown = st.displayed_sources.get(key)?.seq;
            let current = positions
                .iter()
                .position(|&i| st.frames[i].source_seqs[key] == shown)?;
            positions[(current as i64 + delta).clamp(0, positions.len() as i64 - 1) as usize]
        } else {
            *positions.last()?
        };
        let mut train = st.matched_train(idx);
        train.manual_config = Some(cfg);
        if delta.is_some() && st.connected {
            st.held.insert(cfg);
        }
        if delta.is_some() || !st.connected {
            st.pinned_seq = Some(train.seq);
            st.viewed_seq = Some(train.seq);
        }
        Some((train, idx, st.frames.len()))
    }

    pub fn select_buffer_frame(
        &self,
        one_based: usize,
    ) -> Result<(BufferedTrain, usize, usize), String> {
        let mut st = self.shared.lock().unwrap();
        let count = st.frames.len();
        if count == 0 {
            return Err("Live stream buffer is empty.".into());
        }
        let idx = one_based.saturating_sub(1).min(count - 1);
        let train = st.matched_train(idx);
        if st.connected {
            st.paused = true;
        }
        st.pinned_seq = Some(train.seq);
        st.viewed_seq = Some(train.seq);
        Ok((train, idx, count))
    }

    pub fn step_buffer_frame(
        &self,
        direction: i64,
        step: usize,
    ) -> Result<(BufferedTrain, usize, usize), String> {
        let mut st = self.shared.lock().unwrap();
        let count = st.frames.len();
        if count == 0 {
            return Err("Live stream buffer is empty.".into());
        }
        let cur = st.current_view_index() as i64;
        let delta = if direction < 0 { -1 } else { 1 } * (step.max(1) as i64);
        let next_idx = (cur + delta).clamp(0, (count - 1) as i64) as usize;
        let train = st.matched_train(next_idx);
        if st.connected {
            st.paused = true;
        }
        st.pinned_seq = Some(train.seq);
        st.viewed_seq = Some(train.seq);
        Ok((train, next_idx, count))
    }

    /// Peek without consuming anything until Session commits the images.
    pub fn take_latest_for_poll(&self, force: bool) -> Option<(BufferedTrain, usize, usize)> {
        let st = self.shared.lock().unwrap();
        if (!force && (!st.connected || st.paused)) || st.frames.is_empty() {
            return None;
        }
        // Only the newest buffered occurrence of each source is eligible.
        // Prefer the least recently displayed detector so a faster stream
        // cannot starve it. On resume or ties prefer the newest train.
        let candidate = |key: &String| {
            if !st.follows_source(key) {
                return None;
            }
            let idx = *st.source_positions(key).last()?;
            let shown = st.displayed_sources.get(key).map_or(0, |v| v.seq);
            let receipt = st.frames[idx].source_seqs[key];
            (force || receipt != shown).then_some((
                if force { 0 } else { shown },
                std::cmp::Reverse(st.frames[idx].seq),
                idx,
            ))
        };
        let (_, _, idx) = st.routed_sources().filter_map(candidate).min()?;
        let mut train = st.matched_train(idx);
        if !force {
            // A late companion must not rewind a detector already showing
            // a more recent train or republish an unchanged plane.
            train.planes.retain(|key, _| {
                let seq = train.source_seqs[key];
                let Some(shown) = st.displayed_sources.get(key).map(|v| v.seq) else {
                    return true;
                };
                seq != shown
                    && st
                        .source_positions(key)
                        .iter()
                        .rev()
                        .map(|&idx| st.frames[idx].source_seqs[key])
                        .find(|&id| id == seq || id == shown)
                        == Some(seq)
            });
        }
        Some((train, idx, st.frames.len()))
    }

    pub fn mark_applied(&self, train: &BufferedTrain) {
        let mut st = self.shared.lock().unwrap();
        st.last_applied_seq = st.last_applied_seq.max(train.seq);
        st.viewed_seq = Some(train.seq);
        for key in train.planes.keys() {
            if !st.follows_source(key)
                && !train
                    .manual_config
                    .is_some_and(|cfg| st.source_for_config(cfg) == Some(key))
            {
                continue;
            }
            let view = st.displayed_sources.entry(key.clone()).or_default();
            view.seq = train.source_seqs[key];
            view.seen_through = view.seen_through.max(view.seq);
            view.train_id = train.source_train_id(key);
            view.seen_train = view.seen_train.max(view.train_id);
            view.received_ms = train.source_arrivals[key];
        }
    }

    pub fn metadata_snapshot(&self) -> (String, Option<String>, BTreeMap<usize, String>) {
        let st = self.shared.lock().unwrap();
        (
            st.endpoint.clone(),
            st.selected_source.clone(),
            st.config_sources.clone(),
        )
    }

    pub fn pulse_mode(&self) -> PulseReduction {
        self.shared.lock().unwrap().pulse_mode
    }

    pub fn snapshot_for_config(&self, cfg: usize) -> Value {
        let mut st = self.shared.lock().unwrap();
        let mut snapshot = st.snapshot_json();
        if let Some(view) = st.playback_view(cfg) {
            snapshot["playbackView"] = view;
        }
        if st.connected && st.held.contains(&cfg) {
            snapshot["paused"] = json!(true);
        }
        snapshot
    }

    pub fn snapshot_json(&self) -> Value {
        self.shared.lock().unwrap().snapshot_json()
    }

    #[cfg(test)]
    pub(crate) fn push_test_train(
        &self,
        train_id: Option<u64>,
        planes: BTreeMap<String, BufferedPlane>,
    ) {
        let mut st = self.shared.lock().unwrap();
        st.active = true;
        st.connected = true;
        st.status = "live".into();
        if st.primary_config.is_none() && st.config_sources.is_empty() {
            st.primary_config = Some(0);
        }
        st.push_train(DecodedTrain {
            train_id,
            planes,
            ..Default::default()
        });
    }
}

mod buffer;
mod playback;
mod preset;
pub(crate) use playback::Playback;
mod dark;
mod receiver;
use receiver::receiver_loop;

#[cfg(test)]
mod tests;
