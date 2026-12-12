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
    pub seq: u64,
    pub train_id: Option<u64>,
    pub received_ms: u64,
    pub planes: BTreeMap<String, BufferedPlane>,
}

impl BufferedTrain {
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

// ---------------------------------------------------------------------------
// Minimal Pure-Rust ZMTP 3.0/3.1 Client (NULL mechanism, TCP)
// ---------------------------------------------------------------------------

pub struct ZmtpClient {
    stream: TcpStream,
    stop: Arc<AtomicBool>,
}

impl ZmtpClient {
    pub fn connect(
        endpoint: &str,
        socket_type: SocketKind,
        topic: &str,
        connect_timeout: Duration,
        stop: Arc<AtomicBool>,
        active_stream: Option<&Arc<Mutex<Option<TcpStream>>>>,
    ) -> Result<Self, String> {
        if stop.load(Ordering::Acquire) {
            return Err("Live stream connection cancelled.".into());
        }
        let addr_str = parse_tcp_endpoint(endpoint)?;
        let addrs: Vec<_> = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Failed to resolve '{endpoint}': {e}"))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("No socket addresses resolved for '{endpoint}'."));
        }
        let overall_deadline = Instant::now() + connect_timeout;
        let mut last_err = None;
        let mut stream = None;
        for addr in addrs {
            if stop.load(Ordering::Acquire) {
                return Err("Live stream connection cancelled.".into());
            }
            let remaining = overall_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let step_timeout = remaining.min(Duration::from_secs(1));
            match TcpStream::connect_timeout(&addr, step_timeout) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(err) => last_err = Some(err),
            }
        }
        let stream = stream.ok_or_else(|| {
            format!(
                "Failed to connect to '{endpoint}': {}",
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "connection timed out".into())
            )
        })?;
        let _ = stream.set_nodelay(true);
        stream
            .set_read_timeout(Some(READ_POLL_TIMEOUT))
            .map_err(|e| format!("Failed to set ZMQ read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(WRITE_TIMEOUT))
            .map_err(|e| format!("Failed to set ZMQ write timeout: {e}"))?;
        if let Some(slot) = active_stream
            && let Ok(dup) = stream.try_clone()
        {
            *slot.lock().unwrap() = Some(dup);
        }

        let mut client = Self { stream, stop };
        client.exchange_greeting()?;
        client.exchange_ready(socket_type)?;
        if socket_type == SocketKind::Sub {
            client.send_subscribe(topic.as_bytes())?;
        }
        Ok(client)
    }

    fn exchange_greeting(&mut self) -> Result<(), String> {
        let mut greeting = [0u8; 64];
        greeting[0] = 0xFF;
        greeting[9] = 0x7F;
        // ZMTP 3.0
        greeting[10] = 3;
        greeting[11] = 0;
        // Mechanism: "NULL" padded with zeroes in bytes 12..32
        greeting[12..16].copy_from_slice(b"NULL");
        // as-server = 0 (byte 32)
        self.stream
            .write_all(&greeting)
            .map_err(|e| format!("ZMTP greeting write failed: {e}"))?;
        self.stream
            .flush()
            .map_err(|e| format!("ZMTP greeting flush failed: {e}"))?;

        let mut peer = [0u8; 64];
        self.read_exact_retry(&mut peer, CONNECT_TIMEOUT)?;
        if peer[0] != 0xFF || (peer[9] & 0x01) != 0x01 {
            return Err("Remote peer did not send a valid ZMTP greeting signature.".into());
        }
        if peer[10] < 3 {
            return Err(format!(
                "Unsupported ZMTP protocol version {}.{} (need >= 3.0).",
                peer[10], peer[11]
            ));
        }
        let mech_end = peer[12..32].iter().position(|&b| b == 0).unwrap_or(20);
        let mech = std::str::from_utf8(&peer[12..12 + mech_end]).unwrap_or("");
        if mech != "NULL" {
            return Err(format!(
                "Unsupported ZMTP security mechanism '{mech}' (only NULL is supported)."
            ));
        }
        Ok(())
    }

    fn exchange_ready(&mut self, socket_type: SocketKind) -> Result<(), String> {
        let ready = encode_zmtp_ready(socket_type.ready_socket_type());
        self.write_zmtp_frame(0x04, &ready)?;
        self.stream
            .flush()
            .map_err(|e| format!("ZMTP READY flush failed: {e}"))?;

        let deadline = Instant::now() + CONNECT_TIMEOUT;
        loop {
            match self.read_raw_frame(Some(deadline), MAX_FRAME_BYTES)? {
                None => {
                    if self.stop.load(Ordering::Acquire) {
                        return Err("Live stream stopped during handshake.".into());
                    }
                    if Instant::now() >= deadline {
                        return Err(
                            "Timed out waiting for ZMTP READY handshake from server.".into()
                        );
                    }
                }
                Some((flags, body)) => {
                    if (flags & 0x04) == 0 {
                        return Err("Unexpected data frame before ZMTP READY command.".into());
                    }
                    let (name, rest) = parse_zmtp_command(&body)?;
                    match name {
                        "READY" => return Ok(()),
                        "PING" => {
                            self.send_pong(rest)?;
                        }
                        "ERROR" => {
                            let reason = parse_zmtp_error(rest);
                            return Err(format!("ZMTP handshake rejected by server: {reason}"));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn send_subscribe(&mut self, prefix: &[u8]) -> Result<(), String> {
        // ZMTP 3.0 / 3.1 SUBSCRIBE frame is a normal message (flags=0x00) with leading 0x01 byte.
        let mut payload = Vec::with_capacity(1 + prefix.len());
        payload.push(0x01);
        payload.extend_from_slice(prefix);
        self.write_zmtp_frame(0x00, &payload)?;
        self.stream
            .flush()
            .map_err(|e| format!("ZMTP subscribe flush failed: {e}"))
    }

    pub fn send_req_next(&mut self) -> Result<(), String> {
        // ZMTP REQ sends an empty identity delimiter frame (MORE = 0x01) followed by payload `b"next"` (0x00).
        self.write_zmtp_frame(0x01, &[])?;
        self.write_zmtp_frame(0x00, b"next")?;
        self.stream
            .flush()
            .map_err(|e| format!("ZMQ REQ write failed: {e}"))
    }

    fn send_pong(&mut self, ping_rest: &[u8]) -> Result<(), String> {
        // PING command body after name is 2-byte TTL + up to 16-byte optional context (RFC 23).
        let raw_ctx = ping_rest.get(2..).unwrap_or(&[]);
        let ctx = &raw_ctx[..raw_ctx.len().min(16)];
        let mut body = Vec::with_capacity(5 + ctx.len());
        body.push(4);
        body.extend_from_slice(b"PONG");
        body.extend_from_slice(ctx);
        self.write_zmtp_frame(0x04, &body)?;
        let _ = self.stream.flush();
        Ok(())
    }

    fn write_zmtp_frame(&mut self, base_flags: u8, body: &[u8]) -> Result<(), String> {
        let len = body.len();
        if len <= 255 {
            let hdr = [base_flags & !0x02, len as u8];
            self.stream
                .write_all(&hdr)
                .map_err(|e| format!("ZMTP write failed: {e}"))?;
        } else {
            let mut hdr = [0u8; 9];
            hdr[0] = base_flags | 0x02;
            hdr[1..9].copy_from_slice(&(len as u64).to_be_bytes());
            self.stream
                .write_all(&hdr)
                .map_err(|e| format!("ZMTP write failed: {e}"))?;
        }
        if !body.is_empty() {
            self.stream
                .write_all(body)
                .map_err(|e| format!("ZMTP body write failed: {e}"))?;
        }
        Ok(())
    }

    fn read_exact_retry(&mut self, buf: &mut [u8], max_wait: Duration) -> Result<(), String> {
        let deadline = Instant::now() + max_wait;
        let mut offset = 0;
        while offset < buf.len() {
            if self.stop.load(Ordering::Acquire) {
                return Err("Live stream stopped.".into());
            }
            match self.stream.read(&mut buf[offset..]) {
                Ok(0) => return Err("ZMTP peer closed connection unexpectedly.".into()),
                Ok(n) => offset += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    if Instant::now() >= deadline {
                        return Err("Timed out reading from ZMQ peer.".into());
                    }
                }
                Err(e) => return Err(format!("ZMTP read error: {e}")),
            }
        }
        Ok(())
    }

    fn read_chunked_body(&mut self, len: usize, max_wait: Duration) -> Result<Vec<u8>, String> {
        if len == 0 {
            return Ok(Vec::new());
        }
        if len <= READ_CHUNK_BYTES {
            let mut body = vec![0u8; len];
            self.read_exact_retry(&mut body, max_wait)?;
            return Ok(body);
        }
        // Grow incrementally in bounded chunks so a truncated oversized frame header
        // hits EOF or timeout without committing a large allocation up front.
        let mut body = Vec::with_capacity(READ_CHUNK_BYTES);
        let deadline = Instant::now() + max_wait;
        let mut scratch = vec![0u8; 64 * 1024];
        while body.len() < len {
            if self.stop.load(Ordering::Acquire) {
                return Err("Live stream stopped.".into());
            }
            let need = (len - body.len()).min(scratch.len());
            match self.stream.read(&mut scratch[..need]) {
                Ok(0) => return Err("ZMTP peer closed connection mid-frame.".into()),
                Ok(n) => body.extend_from_slice(&scratch[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    if Instant::now() >= deadline {
                        return Err("Timed out reading large ZMQ payload.".into());
                    }
                }
                Err(e) => return Err(format!("ZMTP payload read error: {e}")),
            }
        }
        Ok(body)
    }

    fn read_raw_frame(
        &mut self,
        deadline: Option<Instant>,
        max_allowed: usize,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let mut flag_buf = [0u8; 1];
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Ok(None);
            }
            match self.stream.read(&mut flag_buf) {
                Ok(0) => return Err("ZMQ server closed connection.".into()),
                Ok(_) => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    match deadline {
                        None => return Ok(None),
                        Some(dl) if Instant::now() >= dl => {
                            return Err("Timed out waiting for ZMQ multipart frame.".into());
                        }
                        Some(_) => continue,
                    }
                }
                Err(e) => return Err(format!("ZMQ read error: {e}")),
            }
        }
        let flags = flag_buf[0];
        if (flags & 0xF8) != 0 {
            return Err(format!("Invalid ZMTP frame flags (0x{flags:02x})."));
        }
        let body_len = if (flags & 0x02) != 0 {
            let mut len_buf = [0u8; 8];
            self.read_exact_retry(&mut len_buf, CONNECT_TIMEOUT)?;
            let raw = u64::from_be_bytes(len_buf);
            usize::try_from(raw).map_err(|_| {
                "Incoming ZMTP frame size exceeds platform pointer width.".to_owned()
            })?
        } else {
            let mut len_buf = [0u8; 1];
            self.read_exact_retry(&mut len_buf, CONNECT_TIMEOUT)?;
            len_buf[0] as usize
        };
        if body_len > max_allowed {
            return Err(format!(
                "Incoming ZMQ frame ({:.1} MiB) exceeds remaining 512 MiB message limit.",
                body_len as f64 / (1024.0 * 1024.0)
            ));
        }
        let body = self.read_chunked_body(body_len, Duration::from_secs(30))?;
        Ok(Some((flags, body)))
    }

    /// Read one complete multipart message, transparently replying to ZMTP commands
    /// (`PING` -> `PONG`). Returns `Ok(None)` when no frame arrived within the read poll timeout
    /// or when cancellation is requested.
    pub fn read_multipart(&mut self) -> Result<Option<Vec<Vec<u8>>>, String> {
        let mut parts: Vec<Vec<u8>> = Vec::new();
        let mut total_bytes = 0usize;
        let mut msg_deadline: Option<Instant> = None;
        loop {
            if self.stop.load(Ordering::Acquire) {
                return Ok(None);
            }
            let remaining_bytes = MAX_FRAME_BYTES.saturating_sub(total_bytes);
            let Some((flags, body)) = self.read_raw_frame(msg_deadline, remaining_bytes)? else {
                if parts.is_empty() || self.stop.load(Ordering::Acquire) {
                    return Ok(None);
                }
                return Err("Interrupted mid-multipart ZMQ message.".into());
            };
            if (flags & 0x04) != 0 {
                let (name, rest) = parse_zmtp_command(&body)?;
                match name {
                    "PING" => self.send_pong(rest)?,
                    "ERROR" => {
                        return Err(format!("ZMQ protocol error: {}", parse_zmtp_error(rest)));
                    }
                    _ => {}
                }
                continue;
            }
            total_bytes = total_bytes
                .checked_add(body.len())
                .ok_or("Incoming ZMQ multipart message size overflowed.")?;
            let has_more = (flags & 0x01) != 0;
            parts.push(body);
            if parts.len() > MAX_MULTIPART_PARTS {
                return Err(format!(
                    "Incoming ZMQ multipart message exceeds {MAX_MULTIPART_PARTS} parts."
                ));
            }
            if msg_deadline.is_none() {
                msg_deadline = Some(Instant::now() + MULTIPART_TIMEOUT);
            }
            if !has_more {
                return Ok(Some(parts));
            }
        }
    }
}

fn encode_zmtp_ready(socket_type: &str) -> Vec<u8> {
    let mut body = Vec::with_capacity(32);
    body.push(5);
    body.extend_from_slice(b"READY");
    // Property: "Socket-Type"
    body.push(11);
    body.extend_from_slice(b"Socket-Type");
    body.extend_from_slice(&(socket_type.len() as u32).to_be_bytes());
    body.extend_from_slice(socket_type.as_bytes());
    body
}

fn parse_zmtp_command(body: &[u8]) -> Result<(&str, &[u8]), String> {
    let &name_len = body.first().ok_or("Malformed empty ZMTP command frame.")?;
    let end = 1 + (name_len as usize);
    let name_bytes = body.get(1..end).ok_or("Truncated ZMTP command name.")?;
    let name = std::str::from_utf8(name_bytes).map_err(|_| "Non-UTF8 ZMTP command name.")?;
    Ok((name, &body[end..]))
}

fn parse_zmtp_error(rest: &[u8]) -> String {
    if let Some(&len) = rest.first()
        && let Some(slice) = rest.get(1..1 + (len as usize))
        && let Ok(s) = std::str::from_utf8(slice)
    {
        return s.to_owned();
    }
    "unknown error".into()
}

// ---------------------------------------------------------------------------
// Karabo Bridge Wire Protocol Decoder (v2.2 multipart + v1.0 legacy msgpack)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum MsgVal {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    Array(Vec<MsgVal>),
    Map(Vec<(MsgVal, MsgVal)>),
}

impl MsgVal {
    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Uint(v) => Some(*v),
            Self::Int(v) if *v >= 0 => Some(*v as u64),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    fn as_key_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Str(s) => Some(s.as_bytes()),
            Self::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    fn as_slice(&self) -> Option<&[u8]> {
        match self {
            Self::Bytes(b) => Some(b.as_slice()),
            Self::Str(s) => Some(s.as_bytes()),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[MsgVal]> {
        match self {
            Self::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    fn as_map(&self) -> Option<&[(MsgVal, MsgVal)]> {
        match self {
            Self::Map(m) => Some(m.as_slice()),
            _ => None,
        }
    }
}

impl Serialize for MsgVal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(v) => serializer.serialize_bool(*v),
            Self::Int(v) => serializer.serialize_i64(*v),
            Self::Uint(v) => serializer.serialize_u64(*v),
            Self::Float(v) => serializer.serialize_f64(*v),
            Self::Str(s) => serializer.serialize_str(s),
            Self::Bytes(b) => serializer.serialize_bytes(b),
            Self::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Map(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (k, v) in entries {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for MsgVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MsgVisitor;
        impl<'de> serde::de::Visitor<'de> for MsgVisitor {
            type Value = MsgVal;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a MessagePack value")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<MsgVal, E> {
                Ok(MsgVal::Null)
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<MsgVal, E> {
                Ok(MsgVal::Null)
            }
            fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<MsgVal, D2::Error> {
                Deserialize::deserialize(d)
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<MsgVal, E> {
                Ok(MsgVal::Bool(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<MsgVal, E> {
                Ok(MsgVal::Int(v))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<MsgVal, E> {
                Ok(MsgVal::Uint(v))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<MsgVal, E> {
                Ok(MsgVal::Float(v))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<MsgVal, E> {
                Ok(MsgVal::Str(v.to_owned()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<MsgVal, E> {
                Ok(MsgVal::Str(v))
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<MsgVal, E> {
                Ok(MsgVal::Bytes(v.to_vec()))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<MsgVal, E> {
                Ok(MsgVal::Bytes(v))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<MsgVal, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(256));
                while let Some(el) = seq.next_element()? {
                    items.push(el);
                }
                Ok(MsgVal::Array(items))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<MsgVal, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0).min(256));
                while let Some((k, v)) = map.next_entry()? {
                    entries.push((k, v));
                }
                Ok(MsgVal::Map(entries))
            }
        }
        deserializer.deserialize_any(MsgVisitor)
    }
}

#[derive(Deserialize)]
struct KaraboHeader {
    source: String,
    content: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default, alias = "type")]
    dtype: Option<String>,
    #[serde(default)]
    shape: Option<Vec<usize>>,
    #[serde(default)]
    metadata: Option<MsgVal>,
}

pub struct DecodedTrain {
    pub train_id: Option<u64>,
    pub planes: BTreeMap<String, BufferedPlane>,
}

fn msg_text(val: &MsgVal) -> Option<&str> {
    match val {
        MsgVal::Str(s) => Some(s.as_str()),
        MsgVal::Bytes(b) => std::str::from_utf8(b).ok(),
        _ => None,
    }
}

fn extract_train_id_from_msg(meta: &MsgVal) -> Option<u64> {
    let map = meta.as_map()?;
    for (k, v) in map {
        let Some(key) = msg_text(k) else { continue };
        if key == "timestamp.tid" || key == "tid" || key == "trainId" || key == "train_id" {
            if let Some(id) = v.as_u64() {
                return Some(id);
            }
            if let Some(s) = msg_text(v)
                && let Ok(id) = s.trim().parse::<u64>()
            {
                return Some(id);
            }
        }
    }
    None
}

#[derive(Clone, Copy)]
enum SampleKind {
    F32,
    F64,
    F16,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    U8,
    I8,
    Bool,
}

fn parse_dtype_spec(dtype: &str) -> Result<(SampleKind, bool, &'static str, usize), String> {
    let dt = dtype.trim();
    let big_endian = dt.starts_with('>');
    let norm = dt
        .trim_start_matches(['<', '>', '|', '='])
        .to_ascii_lowercase();
    match norm.as_str() {
        "float32" | "f4" | "f32" => Ok((SampleKind::F32, big_endian, "F32", 4)),
        "float64" | "f8" | "f64" => Ok((SampleKind::F64, big_endian, "F64", 8)),
        "float16" | "f2" | "f16" => Ok((SampleKind::F16, big_endian, "F16", 2)),
        "uint16" | "u2" | "u16" => Ok((SampleKind::U16, big_endian, "U16", 2)),
        "int16" | "i2" | "i16" => Ok((SampleKind::I16, big_endian, "I16", 2)),
        "uint32" | "u4" | "u32" => Ok((SampleKind::U32, big_endian, "U32", 4)),
        "int32" | "i4" | "i32" => Ok((SampleKind::I32, big_endian, "I32", 4)),
        // NumPy `<u8` / `<i8` (and `u8` / `i8` when 8-byte) match `f8`=64-bit, `u4`=32-bit, `u2`=16-bit, `u1`=8-bit.
        "uint64" | "u8" | "u64" => Ok((SampleKind::U64, big_endian, "U64", 8)),
        "int64" | "i8" | "i64" => Ok((SampleKind::I64, big_endian, "I64", 8)),
        "uint8" | "u1" => Ok((SampleKind::U8, false, "U8", 1)),
        "int8" | "i1" => Ok((SampleKind::I8, false, "I8", 1)),
        "bool" | "b1" | "bool_" => Ok((SampleKind::Bool, false, "BOOL", 1)),
        other => Err(format!("Unsupported Karabo Bridge array dtype '{other}'.")),
    }
}

fn decode_slice_f32(kind: SampleKind, big_endian: bool, slice: &[u8], out: &mut Vec<f32>) {
    out.clear();
    match kind {
        SampleKind::F32 => {
            for &b in slice.as_chunks::<4>().0 {
                out.push(if big_endian {
                    f32::from_be_bytes(b)
                } else {
                    f32::from_le_bytes(b)
                });
            }
        }
        SampleKind::F64 => {
            for &b in slice.as_chunks::<8>().0 {
                let v = if big_endian {
                    f64::from_be_bytes(b)
                } else {
                    f64::from_le_bytes(b)
                };
                out.push(v as f32);
            }
        }
        SampleKind::F16 => {
            for &b in slice.as_chunks::<2>().0 {
                let bits = if big_endian {
                    u16::from_be_bytes(b)
                } else {
                    u16::from_le_bytes(b)
                };
                out.push(f16::from_bits(bits).to_f32());
            }
        }
        SampleKind::U16 => {
            for &b in slice.as_chunks::<2>().0 {
                out.push(
                    (if big_endian {
                        u16::from_be_bytes(b)
                    } else {
                        u16::from_le_bytes(b)
                    }) as f32,
                );
            }
        }
        SampleKind::I16 => {
            for &b in slice.as_chunks::<2>().0 {
                out.push(
                    (if big_endian {
                        i16::from_be_bytes(b)
                    } else {
                        i16::from_le_bytes(b)
                    }) as f32,
                );
            }
        }
        SampleKind::U32 => {
            for &b in slice.as_chunks::<4>().0 {
                out.push(
                    (if big_endian {
                        u32::from_be_bytes(b)
                    } else {
                        u32::from_le_bytes(b)
                    }) as f32,
                );
            }
        }
        SampleKind::I32 => {
            for &b in slice.as_chunks::<4>().0 {
                out.push(
                    (if big_endian {
                        i32::from_be_bytes(b)
                    } else {
                        i32::from_le_bytes(b)
                    }) as f32,
                );
            }
        }
        SampleKind::U64 => {
            for &b in slice.as_chunks::<8>().0 {
                out.push(
                    (if big_endian {
                        u64::from_be_bytes(b)
                    } else {
                        u64::from_le_bytes(b)
                    }) as f32,
                );
            }
        }
        SampleKind::I64 => {
            for &b in slice.as_chunks::<8>().0 {
                out.push(
                    (if big_endian {
                        i64::from_be_bytes(b)
                    } else {
                        i64::from_le_bytes(b)
                    }) as f32,
                );
            }
        }
        SampleKind::U8 => out.extend(slice.iter().map(|&b| b as f32)),
        SampleKind::I8 => out.extend(slice.iter().map(|&b| (b as i8) as f32)),
        SampleKind::Bool => out.extend(slice.iter().map(|&b| if b != 0 { 1.0 } else { 0.0 })),
    }
}

pub fn live_dark_matches_source(plane_source: &str, dark_source: Option<&str>) -> bool {
    let Some(dark) = dark_source.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let normalize = |raw: &str| -> String {
        let dev = raw.trim().split("::").next().unwrap_or("").trim();
        let lower = dev.to_ascii_lowercase();
        for suffix in [":daqoutput", ":output"] {
            if let Some(prefix) = lower.strip_suffix(suffix) {
                return prefix.to_owned();
            }
        }
        lower
    };
    let norm_plane = normalize(plane_source);
    let norm_dark = normalize(dark);
    norm_plane.is_empty() || norm_dark.is_empty() || norm_plane == norm_dark
}

fn reduce_plane(
    shape: &[usize],
    dtype: &str,
    payload: &[u8],
    pulse_mode: PulseReduction,
) -> Result<Option<BufferedPlane>, String> {
    // Squeeze trailing singleton channel (e.g. Karabo ImageData grayscale [H, W, 1]).
    let eff_shape = if shape.len() >= 3 && shape.last() == Some(&1) {
        &shape[..shape.len() - 1]
    } else {
        shape
    };
    if eff_shape.len() < 2 {
        return Ok(None);
    }
    let color_channels = if eff_shape.len() == 3
        && eff_shape[0] >= 16
        && eff_shape[1] >= 16
        && matches!(eff_shape[2], 3 | 4)
    {
        Some(eff_shape[2])
    } else {
        None
    };
    let (h, w) = if color_channels.is_some() {
        (eff_shape[0], eff_shape[1])
    } else {
        (
            eff_shape[eff_shape.len() - 2],
            eff_shape[eff_shape.len() - 1],
        )
    };
    if h < 2 || w < 2 {
        return Ok(None);
    }
    let plane_elems = h
        .checked_mul(w)
        .ok_or("Karabo Bridge plane dimensions overflowed.")?;
    if plane_elems > 64 * 1024 * 1024 {
        return Err("Incoming Karabo Bridge plane exceeds 64M pixels.".into());
    }
    let mut pulses = 1usize;
    if color_channels.is_none() {
        for &dim in &eff_shape[..eff_shape.len() - 2] {
            pulses = pulses
                .checked_mul(dim)
                .ok_or("Karabo Bridge pulse dimension overflowed.")?;
        }
    }
    if pulses == 0 {
        return Ok(None);
    }
    let (kind, big_endian, dtype_label, elem_size) = parse_dtype_spec(dtype)?;
    let sample_factor = color_channels.unwrap_or(pulses);
    let total_elems = sample_factor
        .checked_mul(plane_elems)
        .ok_or("Karabo Bridge tensor element count overflowed.")?;
    let expected_bytes = total_elems
        .checked_mul(elem_size)
        .ok_or("Karabo Bridge payload byte size overflowed.")?;
    if payload.len() != expected_bytes {
        return Err(format!(
            "{dtype_label} payload size mismatch: {} vs {expected_bytes}",
            payload.len()
        ));
    }
    if let Some(channels) = color_channels {
        let mut scratch = Vec::with_capacity(total_elems);
        decode_slice_f32(kind, big_endian, payload, &mut scratch);
        let plane = scratch
            .chunks_exact(channels)
            .map(|px| 0.299 * px[0] + 0.587 * px[1] + 0.114 * px[2])
            .collect();
        return Ok(Some(BufferedPlane {
            shape: [h, w],
            dtype: dtype_label.into(),
            data: Arc::new(plane),
            pulses: 1,
        }));
    }
    let plane_bytes = plane_elems
        .checked_mul(elem_size)
        .ok_or("Karabo Bridge plane byte size overflowed.")?;

    let mut scratch = Vec::with_capacity(plane_elems);
    let plane = if pulses == 1 || pulse_mode == PulseReduction::First {
        decode_slice_f32(kind, big_endian, &payload[..plane_bytes], &mut scratch);
        scratch
    } else if pulse_mode == PulseReduction::Sum {
        let mut acc = vec![0.0f64; plane_elems];
        let mut any_finite = vec![false; plane_elems];
        for p in 0..pulses {
            decode_slice_f32(
                kind,
                big_endian,
                &payload[p * plane_bytes..(p + 1) * plane_bytes],
                &mut scratch,
            );
            for (i, &v) in scratch.iter().enumerate() {
                if v.is_finite() {
                    acc[i] += v as f64;
                    any_finite[i] = true;
                }
            }
        }
        acc.into_iter()
            .zip(any_finite)
            .map(|(v, ok)| if ok { v as f32 } else { f32::NAN })
            .collect()
    } else {
        let mut acc = vec![0.0f64; plane_elems];
        let mut counts = vec![0u32; plane_elems];
        for p in 0..pulses {
            decode_slice_f32(
                kind,
                big_endian,
                &payload[p * plane_bytes..(p + 1) * plane_bytes],
                &mut scratch,
            );
            for (i, &v) in scratch.iter().enumerate() {
                if v.is_finite() {
                    acc[i] += v as f64;
                    counts[i] += 1;
                }
            }
        }
        acc.into_iter()
            .zip(counts)
            .map(|(v, n)| {
                if n > 0 {
                    (v / f64::from(n)) as f32
                } else {
                    f32::NAN
                }
            })
            .collect()
    };

    Ok(Some(BufferedPlane {
        shape: [h, w],
        dtype: dtype_label.into(),
        data: Arc::new(plane),
        pulses,
    }))
}

fn msg_map_get<'a>(map: &'a [(MsgVal, MsgVal)], target: &str) -> Option<&'a MsgVal> {
    map.iter()
        .find(|(k, _)| msg_text(k) == Some(target))
        .map(|(_, v)| v)
}

fn decode_v1_msgpack_numpy_array(
    val: &MsgVal,
    pulse_mode: PulseReduction,
) -> Result<Option<BufferedPlane>, String> {
    let Some(map) = val.as_map() else {
        return Ok(None);
    };
    let is_nd = map
        .iter()
        .any(|(k, v)| k.as_key_bytes() == Some(b"nd") && v.as_bool() == Some(true));
    if !is_nd {
        return Ok(None);
    }
    let dtype = map
        .iter()
        .find(|(k, _)| k.as_key_bytes() == Some(b"type"))
        .and_then(|(_, v)| msg_text(v))
        .ok_or("Missing dtype in Karabo v1 array.")?;
    let shape_vals = map
        .iter()
        .find(|(k, _)| k.as_key_bytes() == Some(b"shape"))
        .and_then(|(_, v)| v.as_array())
        .ok_or("Missing shape in Karabo v1 array.")?;
    let mut shape = Vec::with_capacity(shape_vals.len().min(16));
    for s in shape_vals {
        shape.push(s.as_u64().ok_or("Invalid shape dimension in v1 array.")? as usize);
    }
    let payload = map
        .iter()
        .find(|(k, _)| k.as_key_bytes() == Some(b"data"))
        .and_then(|(_, v)| v.as_slice())
        .ok_or("Missing binary data in Karabo v1 array.")?;
    reduce_plane(&shape, dtype, payload, pulse_mode)
}

/// Decode one Karabo Bridge multipart message (supports both v2.2 header/payload pairs
/// and legacy v1.0 single-frame msgpack dicts).
pub fn decode_karabo_bridge_multipart(
    frames: &[Vec<u8>],
    pulse_mode: PulseReduction,
) -> Result<DecodedTrain, String> {
    if frames.is_empty() {
        return Err("Empty Karabo Bridge message.".into());
    }
    let mut train_id: Option<u64> = None;
    let mut planes = BTreeMap::new();
    let mut first_plane_err: Option<String> = None;

    if frames.len() == 1 {
        // Legacy v1.0 single-frame msgpack payload
        let val: MsgVal = rmp_serde::from_slice(&frames[0])
            .map_err(|e| format!("Invalid Karabo Bridge v1 msgpack: {e}"))?;
        let Some(root_map) = val.as_map() else {
            return Err("Karabo Bridge v1 payload is not a map.".into());
        };
        for (src_k, src_v) in root_map {
            let Some(src_name) = msg_text(src_k) else {
                continue;
            };
            let Some(props) = src_v.as_map() else {
                continue;
            };
            if train_id.is_none()
                && let Some(meta) = msg_map_get(props, "metadata")
            {
                train_id = extract_train_id_from_msg(meta);
            }
            for (prop_k, prop_v) in props {
                let Some(prop_name) = msg_text(prop_k) else {
                    continue;
                };
                if prop_name == "metadata" {
                    continue;
                }
                match decode_v1_msgpack_numpy_array(prop_v, pulse_mode) {
                    Ok(Some(plane)) => {
                        planes.insert(format!("{src_name}::{prop_name}"), plane);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        if first_plane_err.is_none() {
                            first_plane_err = Some(err);
                        }
                    }
                }
            }
        }
        if planes.is_empty()
            && let Some(err) = first_plane_err
        {
            return Err(err);
        }
        return Ok(DecodedTrain { train_id, planes });
    }

    if !frames.len().is_multiple_of(2) {
        return Err(format!(
            "Karabo Bridge v2.2 expected even frame count (header/payload pairs), got {}.",
            frames.len()
        ));
    }

    for [hdr_bytes, payload] in frames.as_chunks::<2>().0 {
        let header: KaraboHeader = rmp_serde::from_slice(hdr_bytes)
            .map_err(|e| format!("Invalid Karabo Bridge v2 header: {e}"))?;
        if train_id.is_none()
            && let Some(meta) = header.metadata.as_ref()
        {
            train_id = extract_train_id_from_msg(meta);
        }
        match header.content.as_str() {
            "msgpack" => {
                if train_id.is_none()
                    && let Ok(msg_val) = rmp_serde::from_slice::<MsgVal>(payload)
                {
                    train_id = extract_train_id_from_msg(&msg_val).or_else(|| {
                        msg_val
                            .as_map()
                            .and_then(|m| msg_map_get(m, "metadata"))
                            .and_then(extract_train_id_from_msg)
                    });
                }
            }
            "array" | "ImageData" => {
                let path = header.path.as_deref().unwrap_or("data");
                let dtype = header.dtype.as_deref().unwrap_or("float32");
                let shape = header.shape.as_deref().unwrap_or(&[]);
                match reduce_plane(shape, dtype, payload, pulse_mode) {
                    Ok(Some(plane)) => {
                        planes.insert(format!("{}::{}", header.source, path), plane);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        if first_plane_err.is_none() {
                            first_plane_err = Some(err);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if planes.is_empty()
        && let Some(err) = first_plane_err
    {
        return Err(err);
    }
    Ok(DecodedTrain { train_id, planes })
}

// ---------------------------------------------------------------------------
// Metro (metropc 1.4/1.5) Wire Protocol Decoder
// ---------------------------------------------------------------------------

enum MetroMessage {
    Index(Vec<String>),
    View {
        view_name: String,
        train_id: Option<u64>,
        plane: BufferedPlane,
    },
    Ignored,
}

enum MetroVal<'a> {
    Bytes(&'a [u8]),
    Int(i64),
    Plane(Option<BufferedPlane>),
    Other,
}

fn consume_metro_ndarray(
    frames: &[Vec<u8>],
    idx: &mut usize,
    decode_plane: bool,
    pulse_mode: PulseReduction,
) -> Result<Option<BufferedPlane>, String> {
    let hdr_frame = frames
        .get(*idx)
        .ok_or("Truncated Metro ndarray header frame.")?;
    *idx += 1;
    let hdr: MsgVal = rmp_serde::from_slice(hdr_frame)
        .map_err(|e| format!("Invalid Metro ndarray header msgpack: {e}"))?;
    let items = hdr
        .as_array()
        .filter(|arr| arr.len() >= 2)
        .ok_or("Malformed Metro ndarray header tuple.")?;
    match &items[1] {
        MsgVal::Str(dtype_str) => {
            let data_frame = frames
                .get(*idx)
                .ok_or("Truncated Metro ndarray data frame.")?;
            *idx += 1;
            if !decode_plane {
                return Ok(None);
            }
            let shape_arr = items[0]
                .as_array()
                .ok_or("Malformed Metro ndarray shape tuple.")?;
            let mut shape = Vec::with_capacity(shape_arr.len().min(16));
            for dim in shape_arr {
                shape.push(dim.as_u64().ok_or("Invalid Metro shape dimension.")? as usize);
            }
            reduce_plane(&shape, dtype_str, data_frame, pulse_mode)
        }
        MsgVal::Null => {
            // metropc >= 1.4.2 structured dtype: cached enc_dtype frame + data frame
            if *idx + 2 > frames.len() {
                return Err("Truncated Metro structured ndarray frames.".into());
            }
            *idx += 2;
            Ok(None)
        }
        _ => {
            // Pre-1.4.2 structured dtype: inline field descriptors + data frame
            if *idx + 1 > frames.len() {
                return Err("Truncated Metro structured ndarray data frame.".into());
            }
            *idx += 1;
            Ok(None)
        }
    }
}

fn consume_metro_value<'a>(
    type_id: u8,
    frames: &'a [Vec<u8>],
    idx: &mut usize,
    want_plane: bool,
    pulse_mode: PulseReduction,
) -> Result<MetroVal<'a>, String> {
    match type_id {
        b'b' => {
            let f = frames.get(*idx).ok_or("Truncated Metro bytes frame.")?;
            *idx += 1;
            Ok(MetroVal::Bytes(f.as_slice()))
        }
        b'?' | b'f' | b'o' => {
            if *idx >= frames.len() {
                return Err("Truncated Metro scalar/object frame.".into());
            }
            *idx += 1;
            Ok(MetroVal::Other)
        }
        b'i' => {
            let f = frames.get(*idx).ok_or("Truncated Metro int32 frame.")?;
            *idx += 1;
            let bytes: [u8; 4] = f
                .as_slice()
                .try_into()
                .map_err(|_| "Invalid Metro int32 payload length.")?;
            Ok(MetroVal::Int(i64::from(i32::from_le_bytes(bytes))))
        }
        b'q' => {
            let f = frames.get(*idx).ok_or("Truncated Metro int64 frame.")?;
            *idx += 1;
            let bytes: [u8; 8] = f
                .as_slice()
                .try_into()
                .map_err(|_| "Invalid Metro int64 payload length.")?;
            Ok(MetroVal::Int(i64::from_le_bytes(bytes)))
        }
        b'n' => {
            let plane = consume_metro_ndarray(frames, idx, want_plane, pulse_mode)?;
            Ok(MetroVal::Plane(plane))
        }
        b'x' => {
            // xarray.DataArray: msgpack [name, dims, coord_names], pickled attrs, value ndarray, coords...
            let meta_frame = frames
                .get(*idx)
                .ok_or("Truncated Metro DataArray header frame.")?;
            *idx += 1;
            let meta: MsgVal = rmp_serde::from_slice(meta_frame)
                .map_err(|e| format!("Invalid Metro DataArray header msgpack: {e}"))?;
            let meta_items = meta
                .as_array()
                .filter(|arr| arr.len() >= 3)
                .ok_or("Malformed Metro DataArray header tuple.")?;
            let coord_count = meta_items[2]
                .as_array()
                .map(|arr| arr.len())
                .ok_or("Invalid Metro DataArray coords list.")?;
            // Skip pickled attrs frame without executing Python pickle opcodes.
            if *idx >= frames.len() {
                return Err("Truncated Metro DataArray attrs frame.".into());
            }
            *idx += 1;
            let plane = consume_metro_ndarray(frames, idx, want_plane, pulse_mode)?;
            for _ in 0..coord_count {
                let _ = consume_metro_ndarray(frames, idx, false, pulse_mode)?;
            }
            Ok(MetroVal::Plane(plane))
        }
        b'0' => Ok(MetroVal::Other),
        other => Err(format!("Unsupported Metro type ID byte 0x{other:02x}.")),
    }
}

fn decode_metro_message(
    frames: &[Vec<u8>],
    pulse_mode: PulseReduction,
) -> Result<MetroMessage, String> {
    if frames.len() < 2 {
        return Err("Metro message must contain at least opcode and type_ids frames.".into());
    }
    let opcode = std::str::from_utf8(&frames[0]).unwrap_or("");
    let is_index = opcode == "index";
    let view_name = opcode.strip_prefix("view#");
    if !is_index && view_name.is_none() {
        return Ok(MetroMessage::Ignored);
    }

    let type_ids = &frames[1];
    let mut tpos = 0usize;
    let mut fpos = 2usize;

    let mut image_views = Vec::new();
    let mut train_id: Option<u64> = None;
    let mut view_plane: Option<BufferedPlane> = None;

    while tpos < type_ids.len() {
        let arity = type_ids[tpos] as usize;
        tpos += 1;
        if tpos + arity > type_ids.len() {
            return Err("Malformed Metro type_ids header.".into());
        }
        let key_bytes = frames.get(fpos).ok_or("Truncated Metro key frame.")?;
        fpos += 1;
        let key = std::str::from_utf8(key_bytes).unwrap_or("");

        if arity == 0 {
            continue;
        }
        if arity == 1 {
            let tid_byte = type_ids[tpos];
            tpos += 1;
            let want_plane = view_name.is_some() && key == "data";
            match consume_metro_value(tid_byte, frames, &mut fpos, want_plane, pulse_mode)? {
                MetroVal::Bytes(raw) if is_index && key.starts_with("view#") => {
                    // IndexViewEntry layout: <qfbb -> output enum byte at index 12 (3 == MATRIX / IMAGE)
                    if raw.len() >= 14
                        && raw[12] == 3
                        && let Some(name) = key.strip_prefix("view#")
                        && !name.is_empty()
                    {
                        image_views.push(name.to_owned());
                    }
                }
                MetroVal::Int(v)
                    if view_name.is_some() && matches!(key, "train_id" | "event_id") =>
                {
                    if v >= 0 {
                        train_id = Some(v as u64);
                    }
                }
                MetroVal::Plane(Some(plane)) if want_plane => {
                    view_plane = Some(plane);
                }
                _ => {}
            }
        } else {
            for _ in 0..arity {
                let tid_byte = type_ids[tpos];
                tpos += 1;
                let _ = consume_metro_value(tid_byte, frames, &mut fpos, false, pulse_mode)?;
            }
        }
    }

    if is_index {
        Ok(MetroMessage::Index(image_views))
    } else if let (Some(name), Some(plane)) = (view_name, view_plane) {
        Ok(MetroMessage::View {
            view_name: name.to_owned(),
            train_id,
            plane,
        })
    } else {
        Ok(MetroMessage::Ignored)
    }
}

fn parse_metro_topic_filters(topic: &str) -> Vec<String> {
    topic
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.strip_prefix("view#").unwrap_or(s).to_owned())
        .collect()
}

fn metro_view_matches_filters(view_name: &str, filters: &[String]) -> bool {
    filters.is_empty() || filters.iter().any(|f| view_name.starts_with(f))
}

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
struct LiveStreamShared {
    active: bool,
    connected: bool,
    status: String,
    paused: bool,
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
    pending_late_planes: BTreeMap<String, BufferedPlane>,
    pending_late_train_id: Option<u64>,
    pending_late_seq: u64,
    error: Option<String>,
}

#[derive(Clone)]
pub struct LiveStreamViewRollback {
    paused: bool,
    pinned_seq: Option<u64>,
    viewed_seq: Option<u64>,
    selected_source: Option<String>,
    pub(crate) primary_config: Option<usize>,
}

impl LiveStreamShared {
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
        if !self.paused {
            if let Some(e) = err {
                self.endpoint_errors.insert(endpoint.to_owned(), e);
            } else {
                self.endpoint_errors.remove(endpoint);
            }
            if self.endpoint_errors.is_empty() {
                self.error = None;
            } else if self.endpoint_errors.len() == 1 {
                self.error = self.endpoint_errors.values().next().cloned();
            } else {
                self.error = Some(
                    self.endpoint_errors
                        .iter()
                        .map(|(ep, msg)| format!("{ep}: {msg}"))
                        .collect::<Vec<_>>()
                        .join(" · "),
                );
            }
        }
        if self.endpoint_statuses.values().any(|s| s == "live") {
            self.status = "live".into();
        } else if self.endpoint_statuses.values().any(|s| s == "connecting") {
            self.status = "connecting".into();
        } else if !self.endpoint_statuses.is_empty() {
            self.status = "reconnecting".into();
        }
    }

    fn record_known_sources(&mut self, sources: impl IntoIterator<Item = String>) {
        for key in sources {
            if !self.known_sources.contains(&key) {
                self.known_sources.push(key);
            }
        }
        if self
            .selected_source
            .as_ref()
            .is_none_or(|s| s.is_empty() || !self.known_sources.contains(s))
            && let Some(first) = self.known_sources.first()
        {
            self.selected_source = Some(first.clone());
        }
    }

    fn push_train(&mut self, decoded: DecodedTrain) {
        self.reset_defaults_if_needed();
        if decoded.planes.is_empty() {
            return;
        }
        self.record_known_sources(decoded.planes.keys().cloned());

        // Coalesce matching train_id arrivals from concurrent endpoints or asynchronous Metro views
        // into the same BufferedTrain so multi-detector frames stay aligned by train ID.
        if let Some(tid) = decoded.train_id {
            let search_start = self.frames.len().saturating_sub(8);
            if let Some(rel) = self
                .frames
                .range(search_start..)
                .rposition(|t| t.train_id == Some(tid))
            {
                let pos = search_start + rel;
                let newest = pos + 1 == self.frames.len();
                let mut late_keys: Vec<String> = Vec::new();
                if !newest {
                    for key in decoded.planes.keys() {
                        if !self
                            .frames
                            .range(pos + 1..)
                            .any(|f| f.planes.contains_key(key))
                        {
                            late_keys.push(key.clone());
                        }
                    }
                }
                let target = &mut self.frames[pos];
                for (key, plane) in decoded.planes {
                    if newest {
                        self.pending_late_planes.remove(&key);
                    }
                    let added = plane.byte_len();
                    if let Some(prev) = target.planes.insert(key, plane) {
                        self.total_bytes = self.total_bytes.saturating_sub(prev.byte_len());
                    }
                    self.total_bytes += added;
                }
                if newest {
                    self.next_seq += 1;
                    target.seq = self.next_seq;
                    if self.pending_late_planes.is_empty() {
                        self.pending_late_train_id = None;
                    }
                } else if !late_keys.is_empty() {
                    for key in late_keys {
                        if let Some(p) = target.planes.get(&key) {
                            self.pending_late_planes.insert(key, p.clone());
                        }
                    }
                    self.next_seq += 1;
                    self.pending_late_seq = self.next_seq;
                    self.pending_late_train_id = target.train_id;
                }
                self.enforce_budget();
                return;
            }
        }

        for key in decoded.planes.keys() {
            self.pending_late_planes.remove(key);
        }
        if self.pending_late_planes.is_empty() {
            self.pending_late_train_id = None;
        }

        self.next_seq += 1;
        let seq = self.next_seq;
        let received_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let train = BufferedTrain {
            seq,
            train_id: decoded.train_id,
            received_ms,
            planes: decoded.planes,
        };
        self.total_bytes += train.byte_len();
        self.frames.push_back(train);
        self.received_count += 1;

        let now = Instant::now();
        self.arrival_times.push_back(now);
        while self
            .arrival_times
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > RATE_WINDOW)
        {
            self.arrival_times.pop_front();
        }
        self.enforce_budget();
    }

    fn enforce_budget(&mut self) {
        let max_bytes = self.max_memory_mb * 1024 * 1024;
        while self.frames.len() > self.max_frames
            || (self.total_bytes > max_bytes && self.frames.len() > 1)
        {
            // Keep the frame the user is actively inspecting while paused, if there is another
            // older unpinned frame we can drop first.
            let evict_idx = if let Some(pin) = self.pinned_seq {
                self.frames.iter().position(|t| t.seq != pin)
            } else {
                Some(0)
            };
            let Some(idx) = evict_idx else {
                break;
            };
            if self.frames.len() == 1 {
                break;
            }
            if let Some(removed) = self.frames.remove(idx) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_len());
                if removed.seq > self.last_applied_seq {
                    self.dropped_count += 1;
                }
            }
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

    fn snapshot_json(&mut self) -> Value {
        self.reset_defaults_if_needed();
        let rate_hz = if self.connected && !self.paused {
            self.rate_hz()
        } else {
            0.0
        };
        let buffer_count = self.frames.len();
        let view_idx = self.current_view_index();
        let current = self.frames.get(view_idx);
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
            "sources": self.known_sources,
            "selectedSource": self.selected_source,
            "configSources": cfg_map,
            "configDarks": dark_map,
            "primaryConfig": self.primary_config,
            "error": self.error,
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
            let same_stream = prev_endpoints == endpoints
                && st.protocol == opts.protocol
                && st.socket_type == opts.socket_type
                && st.topic == opts.topic
                && st.pulse_mode == opts.pulse_mode;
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
                st.pending_late_planes.clear();
                st.pending_late_train_id = None;
                st.pending_late_seq = 0;
            }
            st.active = true;
            st.connected = true;
            st.paused = false;
            st.pinned_seq = None;
            st.viewed_seq = None;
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
            } else if !same_stream {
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
        st.connected = false;
        st.paused = false;
        st.arrival_times.clear();
        st.endpoint_statuses.clear();
        st.endpoint_errors.clear();
        if clear_buffer {
            st.active = false;
            st.frames.clear();
            st.total_bytes = 0;
            st.pinned_seq = None;
            st.viewed_seq = None;
            st.last_applied_seq = 0;
            st.primary_config = None;
            st.config_darks.clear();
            st.pending_late_planes.clear();
            st.pending_late_train_id = None;
            st.pending_late_seq = 0;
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
            st.arrival_times.clear();
            if st.pinned_seq.is_none() && st.last_applied_seq > 0 {
                st.pinned_seq = Some(st.last_applied_seq);
            }
        }
    }

    pub fn pause_with_error(&self, message: String) {
        let mut st = self.shared.lock().unwrap();
        if st.connected {
            st.paused = true;
            st.arrival_times.clear();
        }
        if st.pinned_seq.is_none() && st.last_applied_seq > 0 {
            st.pinned_seq = Some(st.last_applied_seq);
        }
        st.error = Some(message);
    }

    pub fn resume(&self) {
        let mut st = self.shared.lock().unwrap();
        if st.connected {
            st.paused = false;
            st.arrival_times.clear();
            st.pinned_seq = None;
            st.viewed_seq = None;
            st.endpoint_errors.clear();
            st.error = None;
        }
    }

    pub fn capture_dark_for_config(
        &self,
        cfg_idx: usize,
        max_frames: usize,
    ) -> Result<LiveDarkPlane, String> {
        let st = self.shared.lock().unwrap();
        if st.frames.is_empty() {
            return Err(
                "Live stream buffer is empty; wait for frames before capturing a dark.".into(),
            );
        }
        let view_idx = st.current_view_index();
        let src_key = if !st.config_sources.is_empty() {
            st.config_sources.get(&cfg_idx).cloned()
        } else if st.primary_config == Some(cfg_idx) {
            st.selected_source
                .clone()
                .or_else(|| st.frames[view_idx].planes.keys().next().cloned())
        } else {
            None
        }
        .ok_or("This configuration is not receiving a live stream source.")?;

        let limit = max_frames.clamp(1, 50);
        let mut shape: Option<[usize; 2]> = None;
        let mut acc: Vec<f64> = Vec::new();
        let mut counts: Vec<u32> = Vec::new();
        let mut used = 0usize;
        let per_pulse_div = st.pulse_mode == PulseReduction::Sum;

        for train in st.frames.range(..=view_idx).rev() {
            let Some(plane) = train.planes.get(&src_key) else {
                continue;
            };
            let target_shape = match shape {
                Some(s) if s == plane.shape => s,
                Some(_) => continue,
                None => {
                    shape = Some(plane.shape);
                    acc.resize(plane.data.len(), 0.0);
                    counts.resize(plane.data.len(), 0);
                    plane.shape
                }
            };
            if plane.data.len() != target_shape[0].saturating_mul(target_shape[1]) {
                continue;
            }
            let scale = if per_pulse_div && plane.pulses > 1 {
                1.0 / (plane.pulses as f64)
            } else {
                1.0
            };
            for (i, &val) in plane.data.iter().enumerate() {
                if val.is_finite() {
                    acc[i] += f64::from(val) * scale;
                    counts[i] += 1;
                }
            }
            used += 1;
            if used >= limit {
                break;
            }
        }

        let Some(shape) = shape else {
            return Err(format!(
                "No buffered live frames found for source '{src_key}'."
            ));
        };
        let mean: Vec<f32> = acc
            .into_iter()
            .zip(counts)
            .map(|(sum, n)| {
                if n > 0 {
                    (sum / f64::from(n)) as f32
                } else {
                    0.0
                }
            })
            .collect();

        Ok(LiveDarkPlane {
            enabled: true,
            shape,
            data: Arc::new(mean),
            label: format!("live ({used}f)"),
            run: None,
            proposal: None,
            used_frames: used,
            basis: "live-buffer".into(),
            source: Some(src_key),
        })
    }

    pub fn clear_buffer(&self) {
        let mut st = self.shared.lock().unwrap();
        st.frames.clear();
        st.total_bytes = 0;
        st.pinned_seq = None;
        st.viewed_seq = None;
        st.last_applied_seq = 0;
        st.dropped_count = 0;
        st.pending_late_planes.clear();
        st.pending_late_train_id = None;
        st.pending_late_seq = 0;
        if !st.connected {
            st.active = false;
            st.status = "disconnected".into();
        }
    }

    pub fn on_configuration_removed(&self, removed: usize) {
        let mut st = self.shared.lock().unwrap();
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
        if !st.config_sources.is_empty() {
            st.config_sources
                .iter()
                .filter(|&(_, src_key)| train.planes.contains_key(src_key))
                .map(|(&cfg_idx, src_key)| (cfg_idx, src_key.clone()))
                .collect()
        } else if let Some(target_cfg) = st.primary_config {
            let key = st
                .selected_source
                .as_deref()
                .filter(|k| train.planes.contains_key(*k))
                .map(str::to_owned)
                .or_else(|| train.planes.keys().next().cloned());
            key.into_iter().map(|k| (target_cfg, k)).collect()
        } else {
            Vec::new()
        }
    }

    pub fn save_view_state(&self) -> LiveStreamViewRollback {
        let st = self.shared.lock().unwrap();
        LiveStreamViewRollback {
            paused: st.paused,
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
        st.frames.get(idx).cloned().map(|t| (t, idx, count))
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
        st.frames.get(idx).cloned().map(|t| (t, idx, count))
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
        let train = st.frames[idx].clone();
        if st.connected {
            st.paused = true;
            st.arrival_times.clear();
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
        let train = st.frames[next_idx].clone();
        if st.connected {
            st.paused = true;
            st.arrival_times.clear();
        }
        st.pinned_seq = Some(train.seq);
        st.viewed_seq = Some(train.seq);
        Ok((train, next_idx, count))
    }

    /// Peek the latest unread train when live-following (or on explicit `force` after resume).
    /// Call `mark_applied(train.seq)` once the train has actually been committed to `Session`.
    pub fn take_latest_for_poll(&self, force: bool) -> Option<(BufferedTrain, usize, usize)> {
        let st = self.shared.lock().unwrap();
        if (!force && (!st.connected || st.paused)) || st.frames.is_empty() {
            return None;
        }
        let count = st.frames.len();
        let idx = count - 1;
        let mut latest = st.frames[idx].clone();
        if force || latest.seq > st.last_applied_seq {
            if !st.pending_late_planes.is_empty() && st.pending_late_seq > st.last_applied_seq {
                for (k, p) in &st.pending_late_planes {
                    latest.planes.entry(k.clone()).or_insert_with(|| p.clone());
                }
                latest.seq = latest.seq.max(st.pending_late_seq);
            }
            return Some((latest, idx, count));
        }
        if !st.pending_late_planes.is_empty() && st.pending_late_seq > st.last_applied_seq {
            return Some((
                BufferedTrain {
                    seq: st.pending_late_seq,
                    train_id: st.pending_late_train_id.or(latest.train_id),
                    received_ms: latest.received_ms,
                    planes: st.pending_late_planes.clone(),
                },
                idx,
                count,
            ));
        }
        None
    }

    pub fn mark_applied(&self, seq: u64) {
        let mut st = self.shared.lock().unwrap();
        if seq > st.last_applied_seq {
            st.last_applied_seq = seq;
        }
        if seq >= st.pending_late_seq {
            st.pending_late_planes.clear();
            st.pending_late_train_id = None;
        }
        st.viewed_seq = if st.frames.iter().any(|t| t.seq == seq) {
            Some(seq)
        } else {
            st.frames.back().map(|t| t.seq)
        };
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
        st.push_train(DecodedTrain { train_id, planes });
    }
}

fn receiver_loop(
    shared: Arc<Mutex<LiveStreamShared>>,
    stop: Arc<AtomicBool>,
    active_stream: Arc<Mutex<Option<TcpStream>>>,
    opts: LiveStreamConnectOptions,
) {
    let mut backoff = Duration::from_millis(400);
    let metro_filters = if opts.protocol == StreamProtocol::Metro {
        parse_metro_topic_filters(&opts.topic)
    } else {
        Vec::new()
    };
    while !stop.load(Ordering::Acquire) {
        {
            let mut st = shared.lock().unwrap();
            let cur_ep_status = st.endpoint_statuses.get(&opts.endpoint).map(String::as_str);
            if cur_ep_status != Some("connecting") {
                st.update_endpoint_state(&opts.endpoint, "reconnecting", None);
            }
        }
        let connect_topic = if opts.protocol == StreamProtocol::Metro {
            "index"
        } else {
            opts.topic.as_str()
        };
        let mut client = match ZmtpClient::connect(
            &opts.endpoint,
            opts.socket_type,
            connect_topic,
            CONNECT_TIMEOUT,
            stop.clone(),
            Some(&active_stream),
        ) {
            Ok(mut c) => {
                backoff = Duration::from_millis(400);
                let mut err_sub: Option<String> = None;
                let mut metro_subscribed = HashSet::new();
                if opts.protocol == StreamProtocol::Metro {
                    for seed in opts
                        .selected_source
                        .iter()
                        .chain(opts.config_sources.values())
                    {
                        let view = seed.trim();
                        if !view.is_empty() && metro_subscribed.insert(view.to_owned()) {
                            let sub = format!("view#{view}");
                            if let Err(e) = c.send_subscribe(sub.as_bytes()) {
                                err_sub = Some(e);
                                break;
                            }
                        }
                    }
                }
                if let Some(e) = err_sub {
                    let mut st = shared.lock().unwrap();
                    st.update_endpoint_state(&opts.endpoint, "reconnecting", Some(e));
                    *active_stream.lock().unwrap() = None;
                    sleep_interruptible(&stop, backoff);
                    backoff = (backoff * 2).min(Duration::from_secs(3));
                    continue;
                }
                {
                    let mut st = shared.lock().unwrap();
                    st.update_endpoint_state(&opts.endpoint, "live", None);
                }
                (c, metro_subscribed)
            }
            Err(err) => {
                *active_stream.lock().unwrap() = None;
                if stop.load(Ordering::Acquire) {
                    break;
                }
                {
                    let mut st = shared.lock().unwrap();
                    st.update_endpoint_state(&opts.endpoint, "reconnecting", Some(err));
                }
                sleep_interruptible(&stop, backoff);
                backoff = (backoff * 2).min(Duration::from_secs(3));
                continue;
            }
        };

        let (ref mut zmq_client, ref mut metro_subscribed) = client;
        let mut awaiting_reply = false;
        let mut req_sent_at = Instant::now();
        while !stop.load(Ordering::Acquire) {
            let is_paused = shared.lock().unwrap().paused;
            if opts.socket_type == SocketKind::Req {
                if is_paused && !awaiting_reply {
                    sleep_interruptible(&stop, Duration::from_millis(50));
                    continue;
                }
                if !is_paused && !awaiting_reply {
                    if let Err(err) = zmq_client.send_req_next() {
                        if !stop.load(Ordering::Acquire) {
                            let mut st = shared.lock().unwrap();
                            st.update_endpoint_state(&opts.endpoint, "reconnecting", Some(err));
                        }
                        break;
                    }
                    awaiting_reply = true;
                    req_sent_at = Instant::now();
                }
            }
            match zmq_client.read_multipart() {
                Ok(None) => {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if opts.socket_type == SocketKind::Req
                        && awaiting_reply
                        && req_sent_at.elapsed() >= REQ_IDLE_TIMEOUT
                    {
                        let mut st = shared.lock().unwrap();
                        st.update_endpoint_state(
                            &opts.endpoint,
                            "reconnecting",
                            Some(format!(
                                "No data received from {} within {}s; reconnecting.",
                                opts.endpoint,
                                REQ_IDLE_TIMEOUT.as_secs()
                            )),
                        );
                        break;
                    }
                }
                Ok(Some(mut frames)) => {
                    if opts.protocol == StreamProtocol::Metro {
                        match decode_metro_message(&frames, opts.pulse_mode) {
                            Ok(MetroMessage::Index(views)) => {
                                let matching: Vec<String> = views
                                    .into_iter()
                                    .filter(|v| metro_view_matches_filters(v, &metro_filters))
                                    .collect();
                                let mut sub_err: Option<String> = None;
                                for view in &matching {
                                    if metro_subscribed.insert(view.clone()) {
                                        let sub = format!("view#{view}");
                                        if let Err(err) = zmq_client.send_subscribe(sub.as_bytes())
                                        {
                                            sub_err = Some(err);
                                            break;
                                        }
                                    }
                                }
                                if let Some(err) = sub_err {
                                    let mut st = shared.lock().unwrap();
                                    st.update_endpoint_state(
                                        &opts.endpoint,
                                        "reconnecting",
                                        Some(err),
                                    );
                                    break;
                                }
                                let mut st = shared.lock().unwrap();
                                st.update_endpoint_state(&opts.endpoint, "live", None);
                                st.record_known_sources(matching);
                            }
                            Ok(MetroMessage::View {
                                view_name,
                                train_id,
                                plane,
                            }) => {
                                if shared.lock().unwrap().paused {
                                    continue;
                                }
                                let mut planes = BTreeMap::new();
                                planes.insert(view_name, plane);
                                let mut st = shared.lock().unwrap();
                                st.update_endpoint_state(&opts.endpoint, "live", None);
                                if !st.paused {
                                    st.push_train(DecodedTrain { train_id, planes });
                                }
                            }
                            Ok(MetroMessage::Ignored) => {}
                            Err(err) => {
                                let mut st = shared.lock().unwrap();
                                if !st.paused {
                                    st.update_endpoint_state(&opts.endpoint, "live", Some(err));
                                }
                            }
                        }
                        continue;
                    }

                    if opts.socket_type == SocketKind::Req {
                        awaiting_reply = false;
                        if frames.first().is_some_and(|f| f.is_empty()) {
                            frames.remove(0);
                        }
                    } else if opts.socket_type == SocketKind::Sub
                        && !opts.topic.is_empty()
                        && frames.len() >= 2
                        && frames[0].starts_with(opts.topic.as_bytes())
                        && (frames.len() == 2 || frames.len() % 2 == 1)
                    {
                        frames.remove(0);
                    }
                    if shared.lock().unwrap().paused {
                        continue;
                    }
                    match decode_karabo_bridge_multipart(&frames, opts.pulse_mode) {
                        Ok(decoded) => {
                            let mut st = shared.lock().unwrap();
                            st.update_endpoint_state(&opts.endpoint, "live", None);
                            if !st.paused {
                                st.push_train(decoded);
                            }
                        }
                        Err(err) => {
                            let mut st = shared.lock().unwrap();
                            if !st.paused {
                                st.update_endpoint_state(&opts.endpoint, "live", Some(err));
                            }
                        }
                    }
                }
                Err(err) => {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let mut st = shared.lock().unwrap();
                    st.update_endpoint_state(&opts.endpoint, "reconnecting", Some(err));
                    break;
                }
            }
        }
        *active_stream.lock().unwrap() = None;
        if !stop.load(Ordering::Acquire) {
            sleep_interruptible(&stop, Duration::from_millis(250));
        }
    }
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn pack_map(entries: &[(&str, MsgVal)]) -> Vec<u8> {
        let v = MsgVal::Map(
            entries
                .iter()
                .map(|(k, val)| (MsgVal::Str((*k).to_owned()), val.clone()))
                .collect(),
        );
        rmp_serde::to_vec(&v).unwrap()
    }

    #[test]
    fn decode_karabo_bridge_v2_2d_and_3d_pulse_reductions() {
        let mut meta_bytes = pack_map(&[
            (
                "source",
                MsgVal::Str("HED_EXP_VAREX/CAM/1:daqOutput".into()),
            ),
            ("content", MsgVal::Str("msgpack".into())),
            (
                "metadata",
                MsgVal::Map(vec![(
                    MsgVal::Str("timestamp.tid".into()),
                    MsgVal::Uint(123456789),
                )]),
            ),
        ]);
        let empty_dict = pack_map(&[]);

        // 2D uint16 (2x3)
        let arr2d_hdr = pack_map(&[
            (
                "source",
                MsgVal::Str("HED_EXP_VAREX/CAM/1:daqOutput".into()),
            ),
            ("content", MsgVal::Str("array".into())),
            ("path", MsgVal::Str("data.image.pixels".into())),
            ("dtype", MsgVal::Str("uint16".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(3)]),
            ),
        ]);
        let mut arr2d_payload = Vec::new();
        for v in [10u16, 20, 30, 40, 50, 60] {
            arr2d_payload.extend_from_slice(&v.to_le_bytes());
        }

        // 3D float32 (2 pulses x 2 x 2)
        let arr3d_hdr = pack_map(&[
            (
                "source",
                MsgVal::Str("HED_IA1_JF500K2/DET/JNGFR03:daqOutput".into()),
            ),
            ("content", MsgVal::Str("array".into())),
            ("path", MsgVal::Str("data.adc".into())),
            ("dtype", MsgVal::Str("float32".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
        ]);
        let mut arr3d_payload = Vec::new();
        // Pulse 0: [1, 2, 3, 4], Pulse 1: [5, 6, 7, NaN]
        for v in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, f32::NAN] {
            arr3d_payload.extend_from_slice(&v.to_le_bytes());
        }

        let frames = vec![
            std::mem::take(&mut meta_bytes),
            empty_dict,
            arr2d_hdr,
            arr2d_payload,
            arr3d_hdr,
            arr3d_payload,
        ];

        let decoded_mean = decode_karabo_bridge_multipart(&frames, PulseReduction::Mean).unwrap();
        assert_eq!(decoded_mean.train_id, Some(123456789));
        let p_varex = &decoded_mean.planes["HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels"];
        assert_eq!(p_varex.shape, [2, 3]);
        assert_eq!(p_varex.dtype, "U16");
        assert_eq!(
            p_varex.data.as_slice(),
            &[10.0, 20.0, 30.0, 40.0, 50.0, 60.0]
        );

        let p_jf_mean = &decoded_mean.planes["HED_IA1_JF500K2/DET/JNGFR03:daqOutput::data.adc"];
        assert_eq!(p_jf_mean.shape, [2, 2]);
        assert_eq!(p_jf_mean.pulses, 2);
        // Pixel [0..2]: mean of [1,5]=3, [2,6]=4, [3,7]=5, pixel 3: 4 (1 finite pulse)
        assert_eq!(p_jf_mean.data.as_slice(), &[3.0, 4.0, 5.0, 4.0]);

        let decoded_sum = decode_karabo_bridge_multipart(&frames, PulseReduction::Sum).unwrap();
        assert_eq!(
            decoded_sum.planes["HED_IA1_JF500K2/DET/JNGFR03:daqOutput::data.adc"]
                .data
                .as_slice(),
            &[6.0, 8.0, 10.0, 4.0]
        );

        let decoded_first = decode_karabo_bridge_multipart(&frames, PulseReduction::First).unwrap();
        assert_eq!(
            decoded_first.planes["HED_IA1_JF500K2/DET/JNGFR03:daqOutput::data.adc"]
                .data
                .as_slice(),
            &[1.0, 2.0, 3.0, 4.0]
        );
    }

    #[test]
    fn ring_buffer_evicts_oldest_unpinned_and_supports_step_pause_resume() {
        let mgr = LiveStreamManager::default();
        {
            let mut st = mgr.shared.lock().unwrap();
            st.active = true;
            st.connected = true;
            st.status = "live".into();
            st.max_frames = 3;
            st.max_memory_mb = 64;
        }
        let make_plane = |val: f32| {
            let mut m = BTreeMap::new();
            m.insert(
                "det::img".to_owned(),
                BufferedPlane {
                    shape: [4, 4],
                    dtype: "F32".into(),
                    data: Arc::new(vec![val; 16]),
                    pulses: 1,
                },
            );
            m
        };
        mgr.push_test_train(Some(1001), make_plane(1.0));
        mgr.push_test_train(Some(1002), make_plane(2.0));
        let (latest, idx, count) = mgr.take_latest_for_poll(false).unwrap();
        mgr.mark_applied(latest.seq);
        assert_eq!(latest.train_id, Some(1002));
        assert_eq!((idx, count), (1, 2));

        // Step back pins seq 1 (train 1001) and pauses follow without corrupting dropped_count.
        let (stepped, s_idx, s_cnt) = mgr.step_buffer_frame(-1, 1).unwrap();
        assert_eq!(stepped.train_id, Some(1001));
        assert_eq!((s_idx, s_cnt), (0, 2));
        assert!(!mgr.is_following());
        assert!(mgr.take_latest_for_poll(false).is_none());

        // Pushing 3 more trains exceeds max_frames=3, but pinned train 1001 survives
        // and only train 1003 (> last_applied_seq 1002) counts as dropped.
        mgr.push_test_train(Some(1003), make_plane(3.0));
        mgr.push_test_train(Some(1004), make_plane(4.0));
        mgr.push_test_train(Some(1005), make_plane(5.0));
        {
            let st = mgr.shared.lock().unwrap();
            let tids: Vec<_> = st.frames.iter().filter_map(|f| f.train_id).collect();
            assert_eq!(tids, vec![1001, 1004, 1005]);
            assert_eq!(st.dropped_count, 1);
        }

        // pause_with_error retains error across new buffered trains.
        mgr.pause_with_error("Shape mismatch".into());
        mgr.push_test_train(Some(1006), make_plane(6.0));
        assert_eq!(mgr.snapshot_json()["error"], "Shape mismatch");

        // Resuming unpins, clears error, and delivers latest train (1006).
        mgr.resume();
        let (resumed, r_idx, r_cnt) = mgr.take_latest_for_poll(true).unwrap();
        assert_eq!(resumed.train_id, Some(1006));
        assert_eq!((r_idx, r_cnt), (2, 3));
    }

    #[test]
    fn wire_decoding_handles_v1_numpy_bytes_u64_image_data_squeeze_and_aux_skips() {
        // Legacy v1.0 msgpack_numpy with raw bytes `b"type"` and `[H, W, 1]` channel squeeze.
        let mut px = Vec::new();
        for v in [1u64, 2, 3, 4] {
            px.extend_from_slice(&v.to_le_bytes());
        }
        let v1_msg = MsgVal::Map(vec![(
            MsgVal::Str("DET/V1:daq".into()),
            MsgVal::Map(vec![
                (
                    MsgVal::Str("metadata".into()),
                    MsgVal::Map(vec![(
                        MsgVal::Str("timestamp.tid".into()),
                        MsgVal::Uint(42),
                    )]),
                ),
                (
                    MsgVal::Str("image.data".into()),
                    MsgVal::Map(vec![
                        (MsgVal::Bytes(b"nd".to_vec()), MsgVal::Bool(true)),
                        (
                            MsgVal::Bytes(b"type".to_vec()),
                            MsgVal::Bytes(b"<u8".to_vec()),
                        ),
                        (
                            MsgVal::Bytes(b"shape".to_vec()),
                            MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2), MsgVal::Uint(1)]),
                        ),
                        (MsgVal::Bytes(b"data".to_vec()), MsgVal::Bytes(px)),
                    ]),
                ),
            ]),
        )]);
        let encoded_v1 = rmp_serde::to_vec(&v1_msg).unwrap();
        let dec = decode_karabo_bridge_multipart(&[encoded_v1], PulseReduction::First).unwrap();
        assert_eq!(dec.train_id, Some(42));
        let p = &dec.planes["DET/V1:daq::image.data"];
        assert_eq!(p.shape, [2, 2]);
        assert_eq!(p.dtype, "U64");
        assert_eq!(p.data.as_slice(), &[1.0, 2.0, 3.0, 4.0]);

        // v2.2 with an unsupported auxiliary array (complex128) beside a valid bool mask + u1 plane
        let bad_aux_hdr = pack_map(&[
            ("source", MsgVal::Str("DET/AUX".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str("complex128".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
        ]);
        let good_hdr = pack_map(&[
            ("source", MsgVal::Str("DET/CAM".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str("u1".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
        ]);
        let dec2 = decode_karabo_bridge_multipart(
            &[bad_aux_hdr, vec![0; 64], good_hdr, vec![7, 8, 9, 10]],
            PulseReduction::First,
        )
        .unwrap();
        assert_eq!(dec2.planes["DET/CAM::data"].dtype, "U8");
        assert_eq!(
            dec2.planes["DET/CAM::data"].data.as_slice(),
            &[7.0, 8.0, 9.0, 10.0]
        );

        // OOM-sized shape header with empty payload fails safely without allocating.
        let oom_hdr = pack_map(&[
            ("source", MsgVal::Str("DET/OOM".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str("float32".into())),
            (
                "shape",
                MsgVal::Array(vec![
                    MsgVal::Uint(1_000_000),
                    MsgVal::Uint(1024),
                    MsgVal::Uint(1024),
                ]),
            ),
        ]);
        assert!(
            decode_karabo_bridge_multipart(&[oom_hdr, Vec::new()], PulseReduction::Mean).is_err()
        );
    }

    #[test]
    fn zmtp_req_roundtrip_over_loopback_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut peer_greet = [0u8; 64];
            sock.read_exact(&mut peer_greet).unwrap();
            let mut my_greet = [0u8; 64];
            my_greet[0] = 0xFF;
            my_greet[9] = 0x7F;
            my_greet[10] = 3;
            my_greet[12..16].copy_from_slice(b"NULL");
            sock.write_all(&my_greet).unwrap();

            // Read READY from client
            let mut hdr = [0u8; 2];
            sock.read_exact(&mut hdr).unwrap();
            let mut ready_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut ready_body).unwrap();
            // Send READY REP
            let rep_ready = encode_zmtp_ready("REP");
            sock.write_all(&[0x04, rep_ready.len() as u8]).unwrap();
            sock.write_all(&rep_ready).unwrap();

            // Read REQ delimiter + "next"
            sock.read_exact(&mut hdr).unwrap();
            assert_eq!(hdr, [0x01, 0x00]);
            sock.read_exact(&mut hdr).unwrap();
            let mut next_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut next_body).unwrap();
            assert_eq!(&next_body, b"next");

            // Reply with empty delimiter + Karabo Bridge v2 array pair
            let arr_hdr = pack_map(&[
                ("source", MsgVal::Str("CAM/1:daq".into())),
                ("content", MsgVal::Str("array".into())),
                ("path", MsgVal::Str("data.image".into())),
                ("dtype", MsgVal::Str("float32".into())),
                (
                    "shape",
                    MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
                ),
            ]);
            let mut arr_bytes = Vec::new();
            for v in [11.0f32, 22.0, 33.0, 44.0] {
                arr_bytes.extend_from_slice(&v.to_le_bytes());
            }
            sock.write_all(&[0x01, 0]).unwrap();
            sock.write_all(&[0x01, arr_hdr.len() as u8]).unwrap();
            sock.write_all(&arr_hdr).unwrap();
            sock.write_all(&[0x00, arr_bytes.len() as u8]).unwrap();
            sock.write_all(&arr_bytes).unwrap();
            sock.flush().unwrap();
        });

        let stop = Arc::new(AtomicBool::new(false));
        let mut client = ZmtpClient::connect(
            &format!("tcp://127.0.0.1:{port}"),
            SocketKind::Req,
            "",
            Duration::from_secs(2),
            stop,
            None,
        )
        .unwrap();
        client.send_req_next().unwrap();
        let mut frames = client.read_multipart().unwrap().unwrap();
        if frames.first().is_some_and(|f| f.is_empty()) {
            frames.remove(0);
        }
        let decoded = decode_karabo_bridge_multipart(&frames, PulseReduction::First).unwrap();
        assert_eq!(
            decoded.planes["CAM/1:daq::data.image"].data.as_slice(),
            &[11.0, 22.0, 33.0, 44.0]
        );
        server.join().unwrap();
    }

    #[test]
    fn stop_worker_unblocks_promptly_when_peer_stalls_mid_multipart() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx_stall, rx_stall) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut peer_greet = [0u8; 64];
            sock.read_exact(&mut peer_greet).unwrap();
            let mut my_greet = [0u8; 64];
            my_greet[0] = 0xFF;
            my_greet[9] = 0x7F;
            my_greet[10] = 3;
            my_greet[12..16].copy_from_slice(b"NULL");
            sock.write_all(&my_greet).unwrap();

            let mut hdr = [0u8; 2];
            sock.read_exact(&mut hdr).unwrap();
            let mut ready_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut ready_body).unwrap();
            let rep_ready = encode_zmtp_ready("REP");
            sock.write_all(&[0x04, rep_ready.len() as u8]).unwrap();
            sock.write_all(&rep_ready).unwrap();

            // Consume REQ delimiter + "next", then send only MORE=1 frame and stall forever until test tears down.
            sock.read_exact(&mut hdr).unwrap();
            sock.read_exact(&mut hdr).unwrap();
            let mut next_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut next_body).unwrap();
            sock.write_all(&[0x01, 0x00]).unwrap();
            sock.flush().unwrap();
            let _ = rx_stall.recv_timeout(Duration::from_secs(5));
        });

        let mut mgr = LiveStreamManager::default();
        mgr.connect(LiveStreamConnectOptions {
            endpoint: format!("tcp://127.0.0.1:{port}"),
            protocol: StreamProtocol::KaraboBridge,
            socket_type: SocketKind::Req,
            topic: String::new(),
            pulse_mode: PulseReduction::First,
            max_frames: 10,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::new(),
            primary_config: None,
        })
        .unwrap();

        let wait_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_deadline {
            if mgr.snapshot_json()["status"] == "live" {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(mgr.snapshot_json()["status"], "live");

        // Disconnecting must unblock promptly via Shutdown::Both + stop flag, not hang 15s+.
        let start = Instant::now();
        let disc = mgr.disconnect(true);
        let elapsed = start.elapsed();
        assert_eq!(disc["status"], "disconnected");
        assert!(
            elapsed < Duration::from_secs(2),
            "disconnect stalled for {elapsed:?}"
        );

        let _ = tx_stall.send(());
        let _ = server.join();
    }

    #[test]
    fn zmtp_pub_sub_topic_stripping_ping_pong_and_live_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx_done, rx_done) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut peer_greet = [0u8; 64];
            sock.read_exact(&mut peer_greet).unwrap();
            let mut my_greet = [0u8; 64];
            my_greet[0] = 0xFF;
            my_greet[9] = 0x7F;
            my_greet[10] = 3;
            my_greet[12..16].copy_from_slice(b"NULL");
            sock.write_all(&my_greet).unwrap();

            // Read READY from client and send READY PUB
            let mut hdr = [0u8; 2];
            sock.read_exact(&mut hdr).unwrap();
            let mut ready_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut ready_body).unwrap();
            let pub_ready = encode_zmtp_ready("PUB");
            sock.write_all(&[0x04, pub_ready.len() as u8]).unwrap();
            sock.write_all(&pub_ready).unwrap();
            sock.flush().unwrap();

            // Read ZMTP 3.0 SUBSCRIBE [0x01, ..."xfel.det"]
            sock.read_exact(&mut hdr).unwrap();
            assert_eq!(hdr[0], 0x00);
            let mut sub_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut sub_body).unwrap();
            assert_eq!(sub_body[0], 0x01);
            assert_eq!(&sub_body[1..], b"xfel.det");

            // Send PING with 20-byte context and assert PONG clamps to 16 bytes
            let mut ping_cmd = vec![4, b'P', b'I', b'N', b'G', 0, 10];
            ping_cmd.extend_from_slice(b"0123456789abcdefXXXX");
            sock.write_all(&[0x04, ping_cmd.len() as u8]).unwrap();
            sock.write_all(&ping_cmd).unwrap();
            sock.flush().unwrap();

            sock.read_exact(&mut hdr).unwrap();
            assert_eq!(hdr[0], 0x04);
            let mut pong_body = vec![0u8; hdr[1] as usize];
            sock.read_exact(&mut pong_body).unwrap();
            assert_eq!(&pong_body[..5], b"\x04PONG");
            assert_eq!(&pong_body[5..], b"0123456789abcdef");

            // Send topic-prefixed Karabo Bridge v2.2 multipart: [topic, arr_hdr, arr_bytes]
            let arr_hdr = pack_map(&[
                ("source", MsgVal::Str("PUB/DET".into())),
                ("content", MsgVal::Str("array".into())),
                ("path", MsgVal::Str("image".into())),
                ("dtype", MsgVal::Str("float32".into())),
                (
                    "metadata",
                    MsgVal::Map(vec![(MsgVal::Str("tid".into()), MsgVal::Uint(777))]),
                ),
                (
                    "shape",
                    MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
                ),
            ]);
            let mut arr_bytes = Vec::new();
            for v in [1.5f32, 2.5, 3.5, 4.5] {
                arr_bytes.extend_from_slice(&v.to_le_bytes());
            }
            sock.write_all(&[0x01, b"xfel.det".len() as u8]).unwrap();
            sock.write_all(b"xfel.det").unwrap();
            sock.write_all(&[0x01, arr_hdr.len() as u8]).unwrap();
            sock.write_all(&arr_hdr).unwrap();
            sock.write_all(&[0x00, arr_bytes.len() as u8]).unwrap();
            sock.write_all(&arr_bytes).unwrap();
            sock.flush().unwrap();

            let _ = rx_done.recv_timeout(Duration::from_secs(5));
        });

        let mut mgr = LiveStreamManager::default();
        mgr.connect(LiveStreamConnectOptions {
            endpoint: format!("tcp://127.0.0.1:{port}"),
            protocol: StreamProtocol::KaraboBridge,
            socket_type: SocketKind::Sub,
            topic: "xfel.det".into(),
            pulse_mode: PulseReduction::First,
            max_frames: 10,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::new(),
            primary_config: None,
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if mgr.buffer_count() >= 1 {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        let snap = mgr.snapshot_json();
        assert_eq!(snap["status"], "live");
        assert_eq!(snap["trainId"], 777);
        assert_eq!(snap["bufferCount"], 1);
        let (train, _, _) = mgr.take_latest_for_poll(false).unwrap();
        assert_eq!(
            train.planes["PUB/DET::image"].data.as_slice(),
            &[1.5, 2.5, 3.5, 4.5]
        );
        let _ = mgr.disconnect(true);
        let _ = tx_done.send(());
        let _ = server.join();
    }

    #[test]
    fn wire_decoder_dtypes_endianness_msgpack_train_id_and_4d_reduction() {
        // msgpack content part provides trainId when header.metadata is omitted
        let msgpack_hdr = pack_map(&[
            ("source", MsgVal::Str("META/SRC".into())),
            ("content", MsgVal::Str("msgpack".into())),
        ]);
        let msgpack_payload = pack_map(&[("trainId", MsgVal::Uint(987654))]);

        // Big-endian float32 (>f4)
        let be_f32_hdr = pack_map(&[
            ("source", MsgVal::Str("BE/F32".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str(">f4".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
        ]);
        let mut be_f32_bytes = Vec::new();
        for v in [1.0f32, -2.5, 3.25, 4.0] {
            be_f32_bytes.extend_from_slice(&v.to_be_bytes());
        }

        // Big-endian uint16 (>u2) and signed 64-bit (<i8) + signed 8-bit (i1) + bool (b1)
        let i8_hdr = pack_map(&[
            ("source", MsgVal::Str("INT/I64".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str("<i8".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
        ]);
        let mut i8_bytes = Vec::new();
        for v in [-5i64, 0, 10, 42] {
            i8_bytes.extend_from_slice(&v.to_le_bytes());
        }

        let bool_hdr = pack_map(&[
            ("source", MsgVal::Str("MASK/BOOL".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str("bool".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
        ]);

        // 4D multi-pulse uint16 [2, 2, 2, 2] -> 4 pulses of 2x2
        let d4_hdr = pack_map(&[
            ("source", MsgVal::Str("DET/4D".into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str(">u2".into())),
            (
                "shape",
                MsgVal::Array(vec![
                    MsgVal::Uint(2),
                    MsgVal::Uint(2),
                    MsgVal::Uint(2),
                    MsgVal::Uint(2),
                ]),
            ),
        ]);
        let mut d4_bytes = Vec::new();
        for p in [1u16, 3, 5, 7] {
            for px in 0..4u16 {
                d4_bytes.extend_from_slice(&(p + px).to_be_bytes());
            }
        }

        let decoded = decode_karabo_bridge_multipart(
            &[
                msgpack_hdr,
                msgpack_payload,
                be_f32_hdr,
                be_f32_bytes,
                i8_hdr,
                i8_bytes,
                bool_hdr,
                vec![0, 1, 0, 1],
                d4_hdr,
                d4_bytes,
            ],
            PulseReduction::Mean,
        )
        .unwrap();

        assert_eq!(decoded.train_id, Some(987654));
        assert_eq!(
            decoded.planes["BE/F32::data"].data.as_slice(),
            &[1.0, -2.5, 3.25, 4.0]
        );
        assert_eq!(decoded.planes["INT/I64::data"].dtype, "I64");
        assert_eq!(
            decoded.planes["INT/I64::data"].data.as_slice(),
            &[-5.0, 0.0, 10.0, 42.0]
        );
        assert_eq!(decoded.planes["MASK/BOOL::data"].dtype, "BOOL");
        assert_eq!(
            decoded.planes["MASK/BOOL::data"].data.as_slice(),
            &[0.0, 1.0, 0.0, 1.0]
        );
        // Mean of pulses [1,3,5,7] = 4, + pixel offset [0,1,2,3] = [4,5,6,7]
        assert_eq!(decoded.planes["DET/4D::data"].pulses, 4);
        assert_eq!(
            decoded.planes["DET/4D::data"].data.as_slice(),
            &[4.0, 5.0, 6.0, 7.0]
        );
    }

    #[test]
    fn config_removal_shifts_indices_and_reconnect_enforces_changed_settings() {
        let mut mgr = LiveStreamManager::default();
        mgr.set_config_source(0, Some("DET/0".into()));
        mgr.set_config_source(1, Some("DET/1".into()));
        mgr.set_config_source(2, Some("DET/2".into()));
        mgr.on_configuration_removed(1);
        let (_, _, map) = mgr.metadata_snapshot();
        assert_eq!(map.get(&0).map(String::as_str), Some("DET/0"));
        assert_eq!(map.get(&1).map(String::as_str), Some("DET/2"));
        assert!(!map.contains_key(&2));

        // Same endpoint + tightened max_frames immediately enforces the new cap.
        let make_plane = |v: f32| {
            let mut m = BTreeMap::new();
            m.insert(
                "DET/0".to_owned(),
                BufferedPlane {
                    shape: [4, 4],
                    dtype: "F32".into(),
                    data: Arc::new(vec![v; 16]),
                    pulses: 1,
                },
            );
            m
        };
        {
            let mut st = mgr.shared.lock().unwrap();
            st.endpoint = "tcp://127.0.0.1:9".into();
            st.protocol = StreamProtocol::KaraboBridge;
            st.socket_type = SocketKind::Pull;
            st.pulse_mode = PulseReduction::First;
            st.max_frames = 10;
            st.max_memory_mb = 64;
        }
        mgr.push_test_train(Some(1), make_plane(1.0));
        mgr.push_test_train(Some(2), make_plane(2.0));
        mgr.push_test_train(Some(3), make_plane(3.0));
        assert_eq!(mgr.buffer_count(), 3);

        // Enforce tighter budget via connect on same stream (use unused port; buffer trimmed immediately before thread connects).
        mgr.connect(LiveStreamConnectOptions {
            endpoint: "tcp://127.0.0.1:9".into(),
            protocol: StreamProtocol::KaraboBridge,
            socket_type: SocketKind::Pull,
            topic: String::new(),
            pulse_mode: PulseReduction::First,
            max_frames: 2,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::new(),
            primary_config: None,
        })
        .unwrap();
        assert_eq!(mgr.buffer_count(), 2);

        // Changing pulse_mode clears old buffered frames.
        mgr.connect(LiveStreamConnectOptions {
            endpoint: "tcp://127.0.0.1:9".into(),
            protocol: StreamProtocol::KaraboBridge,
            socket_type: SocketKind::Pull,
            topic: String::new(),
            pulse_mode: PulseReduction::Mean,
            max_frames: 2,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::new(),
            primary_config: None,
        })
        .unwrap();
        assert_eq!(mgr.buffer_count(), 0);
        let _ = mgr.disconnect(true);
    }

    #[test]
    fn pause_freezes_collection_and_ring_buffer_until_resumed_req_and_sub() {
        use std::sync::atomic::AtomicUsize;

        let build_train_frames = |tid: u64| {
            let hdr = pack_map(&[
                ("source", MsgVal::Str("PAUSE/DET".into())),
                ("content", MsgVal::Str("array".into())),
                ("path", MsgVal::Str("image".into())),
                ("dtype", MsgVal::Str("float32".into())),
                (
                    "metadata",
                    MsgVal::Map(vec![(MsgVal::Str("tid".into()), MsgVal::Uint(tid))]),
                ),
                (
                    "shape",
                    MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
                ),
            ]);
            let mut bytes = Vec::new();
            for v in [tid as f32, 1.0, 2.0, 3.0] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            (hdr, bytes)
        };

        // 1) REQ/REP: pausing stops sending "next" requests and freezes bufferCount / receivedCount
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let req_count = Arc::new(AtomicUsize::new(0));
            let req_count_srv = req_count.clone();
            let stop_srv = Arc::new(AtomicBool::new(false));
            let stop_srv_thread = stop_srv.clone();
            let server = thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                sock.set_read_timeout(Some(Duration::from_millis(50)))
                    .unwrap();
                let mut peer_greet = [0u8; 64];
                sock.read_exact(&mut peer_greet).unwrap();
                let mut my_greet = [0u8; 64];
                my_greet[0] = 0xFF;
                my_greet[9] = 0x7F;
                my_greet[10] = 3;
                my_greet[12..16].copy_from_slice(b"NULL");
                sock.write_all(&my_greet).unwrap();

                let mut hdr = [0u8; 2];
                sock.read_exact(&mut hdr).unwrap();
                let mut ready_body = vec![0u8; hdr[1] as usize];
                sock.read_exact(&mut ready_body).unwrap();
                let rep_ready = encode_zmtp_ready("REP");
                sock.write_all(&[0x04, rep_ready.len() as u8]).unwrap();
                sock.write_all(&rep_ready).unwrap();
                sock.flush().unwrap();

                let mut tid = 100u64;
                while !stop_srv_thread.load(Ordering::Acquire) {
                    match sock.read_exact(&mut hdr) {
                        Ok(()) => {
                            let mut delim = vec![0u8; hdr[1] as usize];
                            if sock.read_exact(&mut delim).is_err() {
                                break;
                            }
                            if sock.read_exact(&mut hdr).is_err() {
                                break;
                            }
                            let mut req = vec![0u8; hdr[1] as usize];
                            if sock.read_exact(&mut req).is_err() {
                                break;
                            }
                            req_count_srv.fetch_add(1, Ordering::AcqRel);
                            tid += 1;
                            let (arr_hdr, arr_bytes) = build_train_frames(tid);
                            if sock.write_all(&[0x01, 0x00]).is_err()
                                || sock.write_all(&[0x01, arr_hdr.len() as u8]).is_err()
                                || sock.write_all(&arr_hdr).is_err()
                                || sock.write_all(&[0x00, arr_bytes.len() as u8]).is_err()
                                || sock.write_all(&arr_bytes).is_err()
                                || sock.flush().is_err()
                            {
                                break;
                            }
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            });

            let mut mgr = LiveStreamManager::default();
            mgr.connect(LiveStreamConnectOptions {
                endpoint: format!("tcp://127.0.0.1:{port}"),
                protocol: StreamProtocol::KaraboBridge,
                socket_type: SocketKind::Req,
                topic: String::new(),
                pulse_mode: PulseReduction::First,
                max_frames: 50,
                max_memory_mb: 64,
                selected_source: None,
                config_sources: BTreeMap::new(),
                primary_config: None,
            })
            .unwrap();

            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && mgr.buffer_count() < 2 {
                thread::sleep(Duration::from_millis(15));
            }
            assert!(mgr.buffer_count() >= 2);

            mgr.pause();
            thread::sleep(Duration::from_millis(100));
            let paused_buf = mgr.buffer_count();
            let paused_reqs = req_count.load(Ordering::Acquire);
            let paused_snap = mgr.snapshot_json();
            let paused_recv = paused_snap["receivedCount"].as_u64().unwrap();
            assert_eq!(paused_snap["paused"], true);
            assert_eq!(paused_snap["rateHz"], 0.0);

            thread::sleep(Duration::from_millis(320));
            assert_eq!(mgr.buffer_count(), paused_buf);
            assert_eq!(req_count.load(Ordering::Acquire), paused_reqs);
            assert_eq!(
                mgr.snapshot_json()["receivedCount"].as_u64().unwrap(),
                paused_recv
            );

            mgr.resume();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && mgr.buffer_count() <= paused_buf {
                thread::sleep(Duration::from_millis(15));
            }
            assert!(mgr.buffer_count() > paused_buf);
            assert!(mgr.snapshot_json()["receivedCount"].as_u64().unwrap() > paused_recv);

            stop_srv.store(true, Ordering::Release);
            let _ = mgr.disconnect(true);
            let _ = server.join();
        }

        // 2) PUB/SUB: pausing ignores incoming published frames without filling ring buffer
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let stop_srv = Arc::new(AtomicBool::new(false));
            let stop_srv_thread = stop_srv.clone();
            let server = thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                let mut peer_greet = [0u8; 64];
                sock.read_exact(&mut peer_greet).unwrap();
                let mut my_greet = [0u8; 64];
                my_greet[0] = 0xFF;
                my_greet[9] = 0x7F;
                my_greet[10] = 3;
                my_greet[12..16].copy_from_slice(b"NULL");
                sock.write_all(&my_greet).unwrap();

                let mut hdr = [0u8; 2];
                sock.read_exact(&mut hdr).unwrap();
                let mut ready_body = vec![0u8; hdr[1] as usize];
                sock.read_exact(&mut ready_body).unwrap();
                let pub_ready = encode_zmtp_ready("PUB");
                sock.write_all(&[0x04, pub_ready.len() as u8]).unwrap();
                sock.write_all(&pub_ready).unwrap();
                sock.flush().unwrap();

                sock.read_exact(&mut hdr).unwrap();
                let mut sub_body = vec![0u8; hdr[1] as usize];
                sock.read_exact(&mut sub_body).unwrap();

                let mut tid = 500u64;
                while !stop_srv_thread.load(Ordering::Acquire) {
                    tid += 1;
                    let (arr_hdr, arr_bytes) = build_train_frames(tid);
                    if sock.write_all(&[0x01, arr_hdr.len() as u8]).is_err()
                        || sock.write_all(&arr_hdr).is_err()
                        || sock.write_all(&[0x00, arr_bytes.len() as u8]).is_err()
                        || sock.write_all(&arr_bytes).is_err()
                        || sock.flush().is_err()
                    {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            });

            let mut mgr = LiveStreamManager::default();
            mgr.connect(LiveStreamConnectOptions {
                endpoint: format!("tcp://127.0.0.1:{port}"),
                protocol: StreamProtocol::KaraboBridge,
                socket_type: SocketKind::Sub,
                topic: String::new(),
                pulse_mode: PulseReduction::First,
                max_frames: 50,
                max_memory_mb: 64,
                selected_source: None,
                config_sources: BTreeMap::new(),
                primary_config: None,
            })
            .unwrap();

            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && mgr.buffer_count() < 2 {
                thread::sleep(Duration::from_millis(15));
            }
            assert!(mgr.buffer_count() >= 2);

            mgr.pause();
            thread::sleep(Duration::from_millis(100));
            let paused_buf = mgr.buffer_count();
            let paused_snap = mgr.snapshot_json();
            let paused_recv = paused_snap["receivedCount"].as_u64().unwrap();
            assert_eq!(paused_snap["paused"], true);
            assert_eq!(paused_snap["rateHz"], 0.0);

            thread::sleep(Duration::from_millis(320));
            assert_eq!(mgr.buffer_count(), paused_buf);
            assert_eq!(
                mgr.snapshot_json()["receivedCount"].as_u64().unwrap(),
                paused_recv
            );

            mgr.resume();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && mgr.buffer_count() <= paused_buf {
                thread::sleep(Duration::from_millis(15));
            }
            assert!(mgr.buffer_count() > paused_buf);

            stop_srv.store(true, Ordering::Release);
            let _ = mgr.disconnect(true);
            let _ = server.join();
        }
    }

    #[test]
    fn rgb_frame_collapses_channels_and_same_stream_reconnect_clears_changed_darks() {
        let h = 16usize;
        let w = 16usize;
        let mut rgb = Vec::with_capacity(h * w * 3 * 4);
        for _ in 0..(h * w) {
            rgb.extend_from_slice(&100.0f32.to_le_bytes());
            rgb.extend_from_slice(&200.0f32.to_le_bytes());
            rgb.extend_from_slice(&50.0f32.to_le_bytes());
        }
        let plane = reduce_plane(&[h, w, 3], "float32", &rgb, PulseReduction::Mean)
            .unwrap()
            .expect("RGB plane decoded");
        assert_eq!(plane.shape, [h, w]);
        assert_eq!(plane.pulses, 1);
        let expected_lum = 0.299 * 100.0 + 0.587 * 200.0 + 0.114 * 50.0;
        assert!((plane.data[0] - expected_lum).abs() < 1e-4);

        assert!(live_dark_matches_source(
            "HED_EXP_VAREX/CAM/2:output::image.pixels",
            Some("HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels")
        ));
        assert!(!live_dark_matches_source(
            "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
            Some("HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels")
        ));

        let mut mgr = LiveStreamManager::default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let endpoint = format!("tcp://127.0.0.1:{port}");
        mgr.connect(LiveStreamConnectOptions {
            endpoint: endpoint.clone(),
            protocol: StreamProtocol::KaraboBridge,
            socket_type: SocketKind::Req,
            topic: String::new(),
            pulse_mode: PulseReduction::First,
            max_frames: 50,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::from([
                (0, "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".into()),
                (1, "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels".into()),
            ]),
            primary_config: Some(0),
        })
        .unwrap();
        let make_dark = |src: &str| LiveDarkPlane {
            data: Arc::new(vec![1.0; 16]),
            shape: [4, 4],
            enabled: true,
            label: "r0100".into(),
            run: Some(100),
            proposal: Some(11658),
            used_frames: 5,
            basis: "pre-shot".into(),
            source: Some(src.into()),
        };
        mgr.set_config_dark(
            0,
            Some(make_dark(
                "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
            )),
        );
        mgr.set_config_dark(
            1,
            Some(make_dark(
                "HED_EXP_VAREX/CAM/2:daqOutput::data.image.pixels",
            )),
        );

        // Same-stream reconnect swaps Config 1 to CAM/1 while keeping Config 0 on CAM/1
        mgr.connect(LiveStreamConnectOptions {
            endpoint,
            protocol: StreamProtocol::KaraboBridge,
            socket_type: SocketKind::Req,
            topic: String::new(),
            pulse_mode: PulseReduction::First,
            max_frames: 50,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::from([
                (0, "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".into()),
                (1, "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".into()),
            ]),
            primary_config: Some(0),
        })
        .unwrap();
        assert!(mgr.config_dark_for(0).is_some());
        assert!(mgr.config_dark_for(1).is_none());

        mgr.set_config_source(0, None);
        mgr.set_config_source(1, None);
        assert!(!mgr.owns_config(0));
        assert!(!mgr.owns_config(1));
        let _ = mgr.disconnect(true);
    }

    fn write_zmtp_multipart(
        sock: &mut std::net::TcpStream,
        parts: &[&[u8]],
    ) -> std::io::Result<()> {
        for (i, part) in parts.iter().enumerate() {
            let more = if i + 1 < parts.len() { 0x01u8 } else { 0x00u8 };
            if part.len() < 256 {
                sock.write_all(&[more, part.len() as u8])?;
            } else {
                sock.write_all(&[more | 0x02u8])?;
                sock.write_all(&(part.len() as u64).to_be_bytes())?;
            }
            sock.write_all(part)?;
        }
        sock.flush()
    }

    fn read_zmtp_frame(sock: &mut std::net::TcpStream) -> std::io::Result<Vec<u8>> {
        let mut hdr = [0u8; 2];
        sock.read_exact(&mut hdr)?;
        let len = if (hdr[0] & 0x02) != 0 {
            let mut ext = [0u8; 8];
            ext[0] = hdr[1];
            sock.read_exact(&mut ext[1..])?;
            u64::from_be_bytes(ext) as usize
        } else {
            hdr[1] as usize
        };
        let mut body = vec![0u8; len];
        sock.read_exact(&mut body)?;
        Ok(body)
    }

    #[test]
    fn metro_protocol_auto_discovers_index_subscribes_and_decodes_ndarray_and_xarray() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop_srv = Arc::new(AtomicBool::new(false));
        let stop_srv_thread = stop_srv.clone();
        let seen_subs = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_subs_srv = seen_subs.clone();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
            let mut peer_greet = [0u8; 64];
            sock.read_exact(&mut peer_greet).unwrap();
            let mut my_greet = [0u8; 64];
            my_greet[0] = 0xFF;
            my_greet[9] = 0x7F;
            my_greet[10] = 3;
            my_greet[12..16].copy_from_slice(b"NULL");
            sock.write_all(&my_greet).unwrap();

            let _ready = read_zmtp_frame(&mut sock).unwrap();
            let pub_ready = encode_zmtp_ready("XPUB");
            sock.write_all(&[0x04, pub_ready.len() as u8]).unwrap();
            sock.write_all(&pub_ready).unwrap();
            sock.flush().unwrap();

            // Read initial "index" subscription
            let sub0 = read_zmtp_frame(&mut sock).unwrap();
            assert_eq!(sub0[0], 0x01);
            assert_eq!(&sub0[1..], b"index");
            seen_subs_srv
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&sub0[1..]).into_owned());

            // Send Metro index containing 2 IMAGE views (output=3) and 1 VECTOR view (output=2)
            let mut img_entry = [0u8; 14];
            img_entry[0..8].copy_from_slice(&5i64.to_le_bytes());
            img_entry[8..12].copy_from_slice(&2.0f32.to_le_bytes());
            img_entry[12] = 3; // ViewOutput::IMAGE
            img_entry[13] = 2; // ViewStage::REDUCE
            let mut vec_entry = img_entry;
            vec_entry[12] = 2; // ViewOutput::VECTOR (should NOT be subscribed)
            write_zmtp_multipart(
                &mut sock,
                &[
                    b"index",
                    b"\x01b\x01b\x01b",
                    b"view#VAREX/shot/varex1",
                    &img_entry,
                    b"view#VAREX/shot/intensity",
                    &vec_entry,
                    b"view#VAREX/shot/varex2",
                    &img_entry,
                ],
            )
            .unwrap();

            // Wait for two dynamic view# subscriptions
            for _ in 0..2 {
                let s = read_zmtp_frame(&mut sock).unwrap();
                assert_eq!(s[0], 0x01);
                seen_subs_srv
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&s[1..]).into_owned());
            }

            // Publish VAREX/shot/varex1 as xarray.DataArray ('x') with 2 coords
            let da_meta = rmp_serde::to_vec(&MsgVal::Array(vec![
                MsgVal::Str("VAREX1".into()),
                MsgVal::Array(vec![
                    MsgVal::Str("Row".into()),
                    MsgVal::Str("Column".into()),
                ]),
                MsgVal::Array(vec![
                    MsgVal::Str("Row".into()),
                    MsgVal::Str("Column".into()),
                ]),
            ]))
            .unwrap();
            let da_attrs = b"\x80\x04}\x94."; // dummy pickled {}
            let nd_val_hdr = rmp_serde::to_vec(&MsgVal::Array(vec![
                MsgVal::Array(vec![MsgVal::Uint(4), MsgVal::Uint(4)]),
                MsgVal::Str("<f4".into()),
            ]))
            .unwrap();
            let mut nd_val_bytes = Vec::with_capacity(64);
            for i in 0..16 {
                nd_val_bytes.extend_from_slice(&(100.0f32 + i as f32).to_le_bytes());
            }
            let coord_hdr = rmp_serde::to_vec(&MsgVal::Array(vec![
                MsgVal::Array(vec![MsgVal::Uint(4)]),
                MsgVal::Str("<i8".into()),
            ]))
            .unwrap();
            let mut coord_bytes = Vec::with_capacity(32);
            for i in 0..4i64 {
                coord_bytes.extend_from_slice(&i.to_le_bytes());
            }
            let tid_bytes = 7777i64.to_le_bytes();
            write_zmtp_multipart(
                &mut sock,
                &[
                    b"view#VAREX/shot/varex1",
                    b"\x01q\x01x",
                    b"train_id",
                    &tid_bytes,
                    b"data",
                    &da_meta,
                    da_attrs,
                    &nd_val_hdr,
                    &nd_val_bytes,
                    &coord_hdr,
                    &coord_bytes,
                    &coord_hdr,
                    &coord_bytes,
                ],
            )
            .unwrap();

            // Publish VAREX/shot/varex2 as numpy ndarray ('n') for same train_id 7777
            let v2_hdr = rmp_serde::to_vec(&MsgVal::Array(vec![
                MsgVal::Array(vec![MsgVal::Uint(4), MsgVal::Uint(4)]),
                MsgVal::Str("<u2".into()),
            ]))
            .unwrap();
            let mut v2_bytes = Vec::with_capacity(32);
            for _ in 0..16 {
                v2_bytes.extend_from_slice(&250u16.to_le_bytes());
            }
            write_zmtp_multipart(
                &mut sock,
                &[
                    b"view#VAREX/shot/varex2",
                    b"\x01q\x01n",
                    b"train_id",
                    &tid_bytes,
                    b"data",
                    &v2_hdr,
                    &v2_bytes,
                ],
            )
            .unwrap();

            while !stop_srv_thread.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(20));
            }
        });

        let mut mgr = LiveStreamManager::default();
        mgr.connect(LiveStreamConnectOptions {
            endpoint: format!("tcp://127.0.0.1:{port}"),
            protocol: StreamProtocol::Metro,
            socket_type: SocketKind::Req, // normalized to SUB for Metro
            topic: String::new(),
            pulse_mode: PulseReduction::First,
            max_frames: 50,
            max_memory_mb: 64,
            selected_source: None,
            config_sources: BTreeMap::new(),
            primary_config: Some(0),
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(4);
        let ready = loop {
            if let Some((train, _, _)) = mgr.take_latest_for_poll(true)
                && train.planes.len() == 2
            {
                break Some(train);
            }
            if Instant::now() >= deadline {
                break None;
            }
            thread::sleep(Duration::from_millis(20));
        };
        let train = ready.expect("expected coalesced Metro train with both varex1 and varex2");
        assert_eq!(train.train_id, Some(7777));
        assert_eq!(mgr.buffer_count(), 1);
        assert_eq!(train.planes["VAREX/shot/varex1"].data[0], 100.0);
        assert_eq!(train.planes["VAREX/shot/varex1"].data[15], 115.0);
        assert_eq!(train.planes["VAREX/shot/varex2"].data[0], 250.0);

        let subs = seen_subs.lock().unwrap().clone();
        assert!(subs.contains(&"view#VAREX/shot/varex1".to_owned()));
        assert!(subs.contains(&"view#VAREX/shot/varex2".to_owned()));
        assert!(!subs.contains(&"view#VAREX/shot/intensity".to_owned()));

        stop_srv.store(true, Ordering::Release);
        let _ = mgr.disconnect(true);
        let _ = server.join();
    }

    #[test]
    fn multi_endpoint_coalesces_matching_train_ids_and_captures_live_dark() {
        let spawn_pub = |src: &'static str, base_val: f32| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_srv = stop.clone();
            let handle = thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
                let mut peer_greet = [0u8; 64];
                sock.read_exact(&mut peer_greet).unwrap();
                let mut my_greet = [0u8; 64];
                my_greet[0] = 0xFF;
                my_greet[9] = 0x7F;
                my_greet[10] = 3;
                my_greet[12..16].copy_from_slice(b"NULL");
                sock.write_all(&my_greet).unwrap();
                let _ready = read_zmtp_frame(&mut sock).unwrap();
                let rep_ready = encode_zmtp_ready("REP");
                sock.write_all(&[0x04, rep_ready.len() as u8]).unwrap();
                sock.write_all(&rep_ready).unwrap();
                sock.flush().unwrap();

                for idx in 0..2u64 {
                    if stop_srv.load(Ordering::Acquire) {
                        break;
                    }
                    let _delim = read_zmtp_frame(&mut sock).unwrap();
                    let _next = read_zmtp_frame(&mut sock).unwrap();
                    let tid = 900 + idx;
                    let val = base_val + (idx as f32) * 10.0;
                    let meta = pack_map(&[
                        ("source", MsgVal::Str(src.into())),
                        ("content", MsgVal::Str("msgpack".into())),
                        (
                            "metadata",
                            MsgVal::Map(vec![(
                                MsgVal::Str("timestamp.tid".into()),
                                MsgVal::Uint(tid),
                            )]),
                        ),
                    ]);
                    let hdr = pack_map(&[
                        ("source", MsgVal::Str(src.into())),
                        ("content", MsgVal::Str("array".into())),
                        ("path", MsgVal::Str("pixels".into())),
                        ("dtype", MsgVal::Str("float32".into())),
                        (
                            "shape",
                            MsgVal::Array(vec![MsgVal::Uint(4), MsgVal::Uint(4)]),
                        ),
                    ]);
                    let mut bytes = Vec::with_capacity(64);
                    for _ in 0..16 {
                        bytes.extend_from_slice(&val.to_le_bytes());
                    }
                    write_zmtp_multipart(&mut sock, &[b"", &meta, &hdr, &hdr, &bytes]).unwrap();
                }
                while !stop_srv.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(20));
                }
            });
            (port, stop, handle)
        };

        let (p1, s1, h1) = spawn_pub("CAM/1", 10.0);
        let (p2, s2, h2) = spawn_pub("CAM/2", 30.0);

        let mut mgr = LiveStreamManager::default();
        let snap = mgr
            .connect(LiveStreamConnectOptions {
                endpoint: format!("tcp://127.0.0.1:{p1}, tcp://127.0.0.1:{p2}"),
                protocol: StreamProtocol::KaraboBridge,
                socket_type: SocketKind::Req,
                topic: String::new(),
                pulse_mode: PulseReduction::First,
                max_frames: 50,
                max_memory_mb: 64,
                selected_source: None,
                config_sources: BTreeMap::from([
                    (0, "CAM/1::pixels".into()),
                    (1, "CAM/2::pixels".into()),
                ]),
                primary_config: Some(0),
            })
            .unwrap();
        assert_eq!(snap["endpoints"].as_array().unwrap().len(), 2);

        let deadline = Instant::now() + Duration::from_secs(4);
        let ready = loop {
            if mgr.buffer_count() >= 2
                && let Some((train, _, _)) = mgr.take_latest_for_poll(true)
                && train.planes.len() == 2
            {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(ready, "expected 2 coalesced trains from dual endpoints");
        let dark0 = mgr.capture_dark_for_config(0, 5).unwrap();
        assert_eq!(dark0.used_frames, 2);
        assert_eq!(dark0.basis, "live-buffer");
        assert_eq!(dark0.data[0], 15.0);

        let dark1 = mgr.capture_dark_for_config(1, 5).unwrap();
        assert_eq!(dark1.used_frames, 2);
        assert_eq!(dark1.data[0], 35.0);

        s1.store(true, Ordering::Release);
        s2.store(true, Ordering::Release);
        let _ = mgr.disconnect(true);
        let _ = h1.join();
        let _ = h2.join();
    }

    #[test]
    fn lagging_coalesced_train_still_delivers_second_detector_plane() {
        let mgr = LiveStreamManager::default();
        {
            let mut st = mgr.shared.lock().unwrap();
            st.active = true;
            st.connected = true;
            let mk_plane = |v: f32| BufferedPlane {
                shape: [2, 2],
                dtype: "float32".into(),
                data: Arc::new(vec![v; 4]),
                pulses: 1,
            };
            st.push_train(DecodedTrain {
                train_id: Some(100),
                planes: BTreeMap::from([("CAM/1::pixels".into(), mk_plane(1.0))]),
            });
            st.push_train(DecodedTrain {
                train_id: Some(101),
                planes: BTreeMap::from([("CAM/1::pixels".into(), mk_plane(2.0))]),
            });
        }
        let (first, _, _) = mgr.take_latest_for_poll(false).unwrap();
        assert_eq!(first.train_id, Some(101));
        mgr.mark_applied(first.seq);
        assert!(mgr.take_latest_for_poll(false).is_none());

        // Now lagging CAM/2 arrives for already-older train 100 while 101 is already at head
        {
            let mut st = mgr.shared.lock().unwrap();
            st.push_train(DecodedTrain {
                train_id: Some(100),
                planes: BTreeMap::from([(
                    "CAM/2::pixels".into(),
                    BufferedPlane {
                        shape: [2, 2],
                        dtype: "float32".into(),
                        data: Arc::new(vec![9.0; 4]),
                        pulses: 1,
                    },
                )]),
            });
        }
        let (late, _, _) = mgr
            .take_latest_for_poll(false)
            .expect("lagging CAM/2 plane must surface on next poll");
        assert_eq!(late.planes["CAM/2::pixels"].data[0], 9.0);
        assert!(!late.planes.contains_key("CAM/1::pixels"));
        mgr.mark_applied(late.seq);
        assert!(mgr.take_latest_for_poll(false).is_none());
    }
}
