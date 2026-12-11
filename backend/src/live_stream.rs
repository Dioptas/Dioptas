//! Pure-Rust live ZeroMQ stream receiver (Karabo Bridge v2.2 & v1.0) and
//! bounded ring buffer for real-time detector inspection without Python or disk I/O.

use half::f16;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_FRAME_BYTES: usize = 512 * 1024 * 1024;
const DEFAULT_MAX_FRAMES: usize = 50;
const MIN_MAX_FRAMES: usize = 1;
const MAX_MAX_FRAMES: usize = 500;
const DEFAULT_MAX_MEMORY_MB: usize = 512;
const MIN_MAX_MEMORY_MB: usize = 32;
const MAX_MAX_MEMORY_MB: usize = 4096;
const READ_POLL_TIMEOUT: Duration = Duration::from_millis(500);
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
}

impl LiveStreamConnectOptions {
    pub fn normalize(mut self) -> Result<Self, String> {
        parse_tcp_endpoint(&self.endpoint)?;
        self.endpoint = self.endpoint.trim().to_owned();
        self.max_frames = self.max_frames.clamp(MIN_MAX_FRAMES, MAX_MAX_FRAMES);
        self.max_memory_mb = self
            .max_memory_mb
            .clamp(MIN_MAX_MEMORY_MB, MAX_MAX_MEMORY_MB);
        Ok(self)
    }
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
}

impl ZmtpClient {
    pub fn connect(
        endpoint: &str,
        socket_type: SocketKind,
        topic: &str,
        connect_timeout: Duration,
    ) -> Result<Self, String> {
        let addr_str = parse_tcp_endpoint(endpoint)?;
        let addrs: Vec<_> = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Failed to resolve '{endpoint}': {e}"))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("No socket addresses resolved for '{endpoint}'."));
        }
        let mut last_err = None;
        let mut stream = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, connect_timeout) {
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
                    .unwrap_or_else(|| "connection refused".into())
            )
        })?;
        let _ = stream.set_nodelay(true);
        stream
            .set_read_timeout(Some(READ_POLL_TIMEOUT))
            .map_err(|e| format!("Failed to set ZMQ read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(WRITE_TIMEOUT))
            .map_err(|e| format!("Failed to set ZMQ write timeout: {e}"))?;

        let mut client = Self { stream };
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
            match self.read_raw_frame(true)? {
                None => {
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
        // PING command body after name is 2-byte TTL + optional context; PONG echoes the context.
        let ctx = ping_rest.get(2..).unwrap_or(&[]);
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

    fn read_raw_frame(
        &mut self,
        allow_idle_timeout: bool,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let mut flag_buf = [0u8; 1];
        loop {
            match self.stream.read(&mut flag_buf) {
                Ok(0) => return Err("ZMQ server closed connection.".into()),
                Ok(_) => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if allow_idle_timeout {
                        return Ok(None);
                    }
                }
                Err(e) => return Err(format!("ZMQ read error: {e}")),
            }
        }
        let flags = flag_buf[0];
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
        if body_len > MAX_FRAME_BYTES {
            return Err(format!(
                "Incoming ZMQ frame ({:.1} MiB) exceeds 512 MiB safety limit.",
                body_len as f64 / (1024.0 * 1024.0)
            ));
        }
        let mut body = vec![0u8; body_len];
        if body_len > 0 {
            self.read_exact_retry(&mut body, Duration::from_secs(30))?;
        }
        Ok(Some((flags, body)))
    }

    /// Read one complete multipart message, transparently replying to ZMTP commands
    /// (`PING` -> `PONG`). Returns `Ok(None)` when no frame arrived within the read poll timeout.
    pub fn read_multipart(&mut self) -> Result<Option<Vec<Vec<u8>>>, String> {
        let mut parts: Vec<Vec<u8>> = Vec::new();
        loop {
            let allow_idle = parts.is_empty();
            let Some((flags, body)) = self.read_raw_frame(allow_idle)? else {
                return Ok(None);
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
            let has_more = (flags & 0x01) != 0;
            parts.push(body);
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

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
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
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(el) = seq.next_element()? {
                    items.push(el);
                }
                Ok(MsgVal::Array(items))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<MsgVal, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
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

fn extract_train_id_from_msg(meta: &MsgVal) -> Option<u64> {
    let map = meta.as_map()?;
    for (k, v) in map {
        let Some(key) = k.as_str() else { continue };
        if key == "timestamp.tid" || key == "tid" || key == "trainId" || key == "train_id" {
            if let Some(id) = v.as_u64() {
                return Some(id);
            }
            if let Some(s) = v.as_str()
                && let Ok(id) = s.trim().parse::<u64>()
            {
                return Some(id);
            }
        }
    }
    None
}

fn decode_typed_samples(
    dtype: &str,
    payload: &[u8],
    expected_elems: usize,
) -> Result<(Vec<f32>, String), String> {
    let dt = dtype.trim();
    let big_endian = dt.starts_with('>');
    let norm = dt
        .trim_start_matches(['<', '>', '|', '='])
        .to_ascii_lowercase();
    let mut out = Vec::with_capacity(expected_elems);

    match norm.as_str() {
        "float32" | "f4" | "f32" => {
            if payload.len() != expected_elems * 4 {
                return Err(format!(
                    "float32 payload size mismatch: {} vs {}",
                    payload.len(),
                    expected_elems * 4
                ));
            }
            for &b in payload.as_chunks::<4>().0 {
                out.push(if big_endian {
                    f32::from_be_bytes(b)
                } else {
                    f32::from_le_bytes(b)
                });
            }
            Ok((out, "F32".into()))
        }
        "float64" | "f8" | "f64" => {
            if payload.len() != expected_elems * 8 {
                return Err(format!(
                    "float64 payload size mismatch: {} vs {}",
                    payload.len(),
                    expected_elems * 8
                ));
            }
            for &b in payload.as_chunks::<8>().0 {
                let v = if big_endian {
                    f64::from_be_bytes(b)
                } else {
                    f64::from_le_bytes(b)
                };
                out.push(v as f32);
            }
            Ok((out, "F64".into()))
        }
        "float16" | "f2" | "f16" => {
            if payload.len() != expected_elems * 2 {
                return Err("float16 payload size mismatch".into());
            }
            for &b in payload.as_chunks::<2>().0 {
                let bits = if big_endian {
                    u16::from_be_bytes(b)
                } else {
                    u16::from_le_bytes(b)
                };
                out.push(f16::from_bits(bits).to_f32());
            }
            Ok((out, "F16".into()))
        }
        "uint16" | "u2" | "u16" => {
            if payload.len() != expected_elems * 2 {
                return Err("uint16 payload size mismatch".into());
            }
            for &b in payload.as_chunks::<2>().0 {
                out.push(
                    (if big_endian {
                        u16::from_be_bytes(b)
                    } else {
                        u16::from_le_bytes(b)
                    }) as f32,
                );
            }
            Ok((out, "U16".into()))
        }
        "int16" | "i2" | "i16" => {
            if payload.len() != expected_elems * 2 {
                return Err("int16 payload size mismatch".into());
            }
            for &b in payload.as_chunks::<2>().0 {
                out.push(
                    (if big_endian {
                        i16::from_be_bytes(b)
                    } else {
                        i16::from_le_bytes(b)
                    }) as f32,
                );
            }
            Ok((out, "I16".into()))
        }
        "uint32" | "u4" | "u32" => {
            if payload.len() != expected_elems * 4 {
                return Err("uint32 payload size mismatch".into());
            }
            for &b in payload.as_chunks::<4>().0 {
                out.push(
                    (if big_endian {
                        u32::from_be_bytes(b)
                    } else {
                        u32::from_le_bytes(b)
                    }) as f32,
                );
            }
            Ok((out, "U32".into()))
        }
        "int32" | "i4" | "i32" => {
            if payload.len() != expected_elems * 4 {
                return Err("int32 payload size mismatch".into());
            }
            for &b in payload.as_chunks::<4>().0 {
                out.push(
                    (if big_endian {
                        i32::from_be_bytes(b)
                    } else {
                        i32::from_le_bytes(b)
                    }) as f32,
                );
            }
            Ok((out, "I32".into()))
        }
        "uint8" | "u1" | "u8" => {
            if payload.len() != expected_elems {
                return Err("uint8 payload size mismatch".into());
            }
            out.extend(payload.iter().map(|&b| b as f32));
            Ok((out, "U8".into()))
        }
        "int8" | "i1" | "i8" => {
            if payload.len() != expected_elems {
                return Err("int8 payload size mismatch".into());
            }
            out.extend(payload.iter().map(|&b| (b as i8) as f32));
            Ok((out, "I8".into()))
        }
        other => Err(format!("Unsupported Karabo Bridge array dtype '{other}'.")),
    }
}

fn reduce_plane(
    shape: &[usize],
    dtype: &str,
    payload: &[u8],
    pulse_mode: PulseReduction,
) -> Result<Option<BufferedPlane>, String> {
    if shape.len() < 2 {
        return Ok(None);
    }
    let h = shape[shape.len() - 2];
    let w = shape[shape.len() - 1];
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
    for &dim in &shape[..shape.len() - 2] {
        pulses = pulses
            .checked_mul(dim)
            .ok_or("Karabo Bridge pulse dimension overflowed.")?;
    }
    if pulses == 0 {
        return Ok(None);
    }
    let total_elems = pulses
        .checked_mul(plane_elems)
        .ok_or("Karabo Bridge tensor element count overflowed.")?;

    let (all_samples, dtype_label) = decode_typed_samples(dtype, payload, total_elems)?;
    let plane = if pulses == 1 || pulse_mode == PulseReduction::First {
        all_samples[..plane_elems].to_vec()
    } else if pulse_mode == PulseReduction::Sum {
        let mut acc = vec![0.0f32; plane_elems];
        let mut any_finite = vec![false; plane_elems];
        for p in 0..pulses {
            let slice = &all_samples[p * plane_elems..(p + 1) * plane_elems];
            for i in 0..plane_elems {
                let v = slice[i];
                if v.is_finite() {
                    acc[i] += v;
                    any_finite[i] = true;
                }
            }
        }
        for i in 0..plane_elems {
            if !any_finite[i] {
                acc[i] = f32::NAN;
            }
        }
        acc
    } else {
        // Mean over finite pulses
        let mut acc = vec![0.0f32; plane_elems];
        let mut counts = vec![0u32; plane_elems];
        for p in 0..pulses {
            let slice = &all_samples[p * plane_elems..(p + 1) * plane_elems];
            for i in 0..plane_elems {
                let v = slice[i];
                if v.is_finite() {
                    acc[i] += v;
                    counts[i] += 1;
                }
            }
        }
        for i in 0..plane_elems {
            acc[i] = if counts[i] > 0 {
                acc[i] / (counts[i] as f32)
            } else {
                f32::NAN
            };
        }
        acc
    };

    Ok(Some(BufferedPlane {
        shape: [h, w],
        dtype: dtype_label,
        data: Arc::new(plane),
        pulses,
    }))
}

fn msg_map_get<'a>(map: &'a [(MsgVal, MsgVal)], target: &str) -> Option<&'a MsgVal> {
    map.iter()
        .find(|(k, _)| k.as_str() == Some(target))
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
        .and_then(|(_, v)| v.as_str())
        .ok_or("Missing dtype in Karabo v1 array.")?;
    let shape_vals = map
        .iter()
        .find(|(k, _)| k.as_key_bytes() == Some(b"shape"))
        .and_then(|(_, v)| v.as_array())
        .ok_or("Missing shape in Karabo v1 array.")?;
    let mut shape = Vec::with_capacity(shape_vals.len());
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

    if frames.len() == 1 {
        // Legacy v1.0 single-frame msgpack payload
        let val: MsgVal = rmp_serde::from_slice(&frames[0])
            .map_err(|e| format!("Invalid Karabo Bridge v1 msgpack: {e}"))?;
        let Some(root_map) = val.as_map() else {
            return Err("Karabo Bridge v1 payload is not a map.".into());
        };
        for (src_k, src_v) in root_map {
            let Some(src_name) = src_k.as_str() else {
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
                let Some(prop_name) = prop_k.as_str() else {
                    continue;
                };
                if prop_name == "metadata" {
                    continue;
                }
                if let Some(plane) = decode_v1_msgpack_numpy_array(prop_v, pulse_mode)? {
                    planes.insert(format!("{src_name}::{prop_name}"), plane);
                }
            }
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
                // Non-array scalars/metadata live here; we already grabbed train_id from metadata.
            }
            "array" | "ImageData" => {
                let path = header.path.as_deref().unwrap_or("data");
                let dtype = header.dtype.as_deref().unwrap_or("float32");
                let shape = header.shape.as_deref().unwrap_or(&[]);
                if let Some(plane) = reduce_plane(shape, dtype, payload, pulse_mode)? {
                    planes.insert(format!("{}::{}", header.source, path), plane);
                }
            }
            _ => {}
        }
    }

    Ok(DecodedTrain { train_id, planes })
}

// ---------------------------------------------------------------------------
// Ring Buffer & Live Stream Manager
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LiveStreamShared {
    active: bool,
    connected: bool,
    status: String,
    paused: bool,
    endpoint: String,
    protocol: StreamProtocol,
    socket_type: SocketKind,
    topic: String,
    pulse_mode: PulseReduction,
    max_frames: usize,
    max_memory_mb: usize,
    selected_source: Option<String>,
    config_sources: BTreeMap<usize, String>,
    frames: VecDeque<BufferedTrain>,
    total_bytes: usize,
    next_seq: u64,
    last_applied_seq: u64,
    pinned_seq: Option<u64>,
    received_count: u64,
    dropped_count: u64,
    arrival_times: VecDeque<Instant>,
    known_sources: Vec<String>,
    error: Option<String>,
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
        if let Some(pos) = self
            .frames
            .iter()
            .position(|t| t.seq == self.last_applied_seq)
        {
            return pos;
        }
        self.frames.len() - 1
    }

    fn push_train(&mut self, decoded: DecodedTrain) {
        self.reset_defaults_if_needed();
        if decoded.planes.is_empty() {
            return;
        }
        self.next_seq += 1;
        let seq = self.next_seq;
        let received_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        for key in decoded.planes.keys() {
            if !self.known_sources.contains(key) {
                self.known_sources.push(key.clone());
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
        let rate_hz = if self.connected { self.rate_hz() } else { 0.0 };
        let buffer_count = self.frames.len();
        let view_idx = self.current_view_index();
        let current = self.frames.get(view_idx);
        let cfg_map: BTreeMap<String, String> = self
            .config_sources
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        json!({
            "active": self.active || buffer_count > 0,
            "connected": self.connected,
            "status": self.status,
            "paused": self.paused,
            "endpoint": self.endpoint,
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
            "error": self.error,
        })
    }
}

pub struct LiveStreamManager {
    shared: Arc<Mutex<LiveStreamShared>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Default for LiveStreamManager {
    fn default() -> Self {
        let mut init = LiveStreamShared::default();
        init.reset_defaults_if_needed();
        Self {
            shared: Arc::new(Mutex::new(init)),
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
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
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }

    pub fn connect(&mut self, opts: LiveStreamConnectOptions) -> Result<Value, String> {
        let opts = opts.normalize()?;
        if opts.protocol == StreamProtocol::Metro {
            return Err(
                "Metro (ZMQ) wire decoding is reserved for a follow-up update once metropc.client.decode_protocol is wired; please select Karabo Bridge (ZMQ) for now."
                    .into(),
            );
        }
        self.stop_worker();

        {
            let mut st = self.shared.lock().unwrap();
            let same_endpoint = st.endpoint == opts.endpoint && st.protocol == opts.protocol;
            if !same_endpoint {
                st.frames.clear();
                st.total_bytes = 0;
                st.known_sources.clear();
                st.last_applied_seq = 0;
                st.pinned_seq = None;
                st.received_count = 0;
                st.dropped_count = 0;
                st.arrival_times.clear();
            }
            st.active = true;
            st.connected = true;
            st.paused = false;
            st.pinned_seq = None;
            st.status = "connecting".into();
            st.endpoint = opts.endpoint.clone();
            st.protocol = opts.protocol;
            st.socket_type = opts.socket_type;
            st.topic = opts.topic.clone();
            st.pulse_mode = opts.pulse_mode;
            st.max_frames = opts.max_frames;
            st.max_memory_mb = opts.max_memory_mb;
            if opts
                .selected_source
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            {
                st.selected_source = opts.selected_source.clone();
            } else if !same_endpoint {
                st.selected_source = None;
            }
            st.config_sources = opts.config_sources.clone();
            st.error = None;
        }

        let stop = Arc::new(AtomicBool::new(false));
        self.stop = stop.clone();
        let shared = self.shared.clone();
        self.worker = Some(
            thread::Builder::new()
                .name("dioptas-zmq-stream".into())
                .spawn(move || receiver_loop(shared, stop, opts))
                .map_err(|e| format!("Failed to start live ZMQ receiver thread: {e}"))?,
        );
        Ok(self.snapshot_json())
    }

    pub fn disconnect(&mut self, clear_buffer: bool) -> Value {
        self.stop_worker();
        let mut st = self.shared.lock().unwrap();
        st.connected = false;
        st.paused = false;
        st.arrival_times.clear();
        if clear_buffer {
            st.active = false;
            st.frames.clear();
            st.total_bytes = 0;
            st.pinned_seq = None;
            st.last_applied_seq = 0;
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

    pub fn pause(&self) {
        let mut st = self.shared.lock().unwrap();
        if st.connected && !st.paused {
            st.paused = true;
            if st.pinned_seq.is_none() && st.last_applied_seq > 0 {
                st.pinned_seq = Some(st.last_applied_seq);
            }
        }
    }

    pub fn pause_with_error(&self, message: String) {
        let mut st = self.shared.lock().unwrap();
        if st.connected {
            st.paused = true;
        }
        st.error = Some(message);
    }

    pub fn resume(&self) {
        let mut st = self.shared.lock().unwrap();
        if st.connected {
            st.paused = false;
            st.pinned_seq = None;
            st.error = None;
        }
    }

    pub fn clear_buffer(&self) {
        let mut st = self.shared.lock().unwrap();
        st.frames.clear();
        st.total_bytes = 0;
        st.pinned_seq = None;
        st.last_applied_seq = 0;
        st.dropped_count = 0;
        if !st.connected {
            st.active = false;
            st.status = "disconnected".into();
        }
    }

    pub fn select_source(&self, source: String) -> Option<(BufferedTrain, usize, usize)> {
        let mut st = self.shared.lock().unwrap();
        if !source.is_empty() {
            st.selected_source = Some(source);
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
        }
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
        }
        st.pinned_seq = Some(train.seq);
        st.last_applied_seq = train.seq;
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
        }
        st.pinned_seq = Some(train.seq);
        st.last_applied_seq = train.seq;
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
        let latest = st.frames[idx].clone();
        if !force && latest.seq <= st.last_applied_seq {
            return None;
        }
        Some((latest, idx, count))
    }

    pub fn mark_applied(&self, seq: u64) {
        let mut st = self.shared.lock().unwrap();
        if seq > st.last_applied_seq {
            st.last_applied_seq = seq;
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
        st.status = "connected".into();
        st.push_train(DecodedTrain { train_id, planes });
    }
}

fn receiver_loop(
    shared: Arc<Mutex<LiveStreamShared>>,
    stop: Arc<AtomicBool>,
    opts: LiveStreamConnectOptions,
) {
    let mut backoff = Duration::from_millis(400);
    while !stop.load(Ordering::Acquire) {
        {
            let mut st = shared.lock().unwrap();
            if st.status != "connecting" {
                st.status = "reconnecting".into();
            }
        }
        let mut client = match ZmtpClient::connect(
            &opts.endpoint,
            opts.socket_type,
            &opts.topic,
            CONNECT_TIMEOUT,
        ) {
            Ok(c) => {
                backoff = Duration::from_millis(400);
                let mut st = shared.lock().unwrap();
                st.status = "connected".into();
                st.error = None;
                c
            }
            Err(err) => {
                {
                    let mut st = shared.lock().unwrap();
                    st.status = "reconnecting".into();
                    st.error = Some(err);
                }
                sleep_interruptible(&stop, backoff);
                backoff = (backoff * 2).min(Duration::from_secs(3));
                continue;
            }
        };

        let mut awaiting_reply = false;
        let mut req_sent_at = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if opts.socket_type == SocketKind::Req && !awaiting_reply {
                if let Err(err) = client.send_req_next() {
                    let mut st = shared.lock().unwrap();
                    st.status = "reconnecting".into();
                    st.error = Some(err);
                    break;
                }
                awaiting_reply = true;
                req_sent_at = Instant::now();
            }
            match client.read_multipart() {
                Ok(None) => {
                    if opts.socket_type == SocketKind::Req
                        && awaiting_reply
                        && req_sent_at.elapsed() >= REQ_IDLE_TIMEOUT
                    {
                        let mut st = shared.lock().unwrap();
                        st.status = "reconnecting".into();
                        st.error = Some(format!(
                            "No data received from {} within {}s; reconnecting.",
                            opts.endpoint,
                            REQ_IDLE_TIMEOUT.as_secs()
                        ));
                        break;
                    }
                }
                Ok(Some(mut frames)) => {
                    if opts.socket_type == SocketKind::Req {
                        awaiting_reply = false;
                        if frames.first().is_some_and(|f| f.is_empty()) {
                            frames.remove(0);
                        }
                    }
                    match decode_karabo_bridge_multipart(&frames, opts.pulse_mode) {
                        Ok(decoded) => {
                            let mut st = shared.lock().unwrap();
                            st.status = "connected".into();
                            st.error = None;
                            st.push_train(decoded);
                        }
                        Err(err) => {
                            let mut st = shared.lock().unwrap();
                            st.error = Some(err);
                        }
                    }
                }
                Err(err) => {
                    let mut st = shared.lock().unwrap();
                    st.status = "reconnecting".into();
                    st.error = Some(err);
                    break;
                }
            }
        }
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
            st.status = "connected".into();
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

        // Step back pins seq 1 (train 1001) and pauses follow.
        let (stepped, s_idx, s_cnt) = mgr.step_buffer_frame(-1, 1).unwrap();
        assert_eq!(stepped.train_id, Some(1001));
        assert_eq!((s_idx, s_cnt), (0, 2));
        assert!(!mgr.is_following());
        assert!(mgr.take_latest_for_poll(false).is_none());

        // Pushing 3 more trains exceeds max_frames=3, but pinned train 1001 survives!
        mgr.push_test_train(Some(1003), make_plane(3.0));
        mgr.push_test_train(Some(1004), make_plane(4.0));
        mgr.push_test_train(Some(1005), make_plane(5.0));
        {
            let st = mgr.shared.lock().unwrap();
            let tids: Vec<_> = st.frames.iter().filter_map(|f| f.train_id).collect();
            assert_eq!(tids, vec![1001, 1004, 1005]);
        }

        // Resuming unpins and delivers latest train (1005).
        mgr.resume();
        let (resumed, r_idx, r_cnt) = mgr.take_latest_for_poll(true).unwrap();
        assert_eq!(resumed.train_id, Some(1005));
        assert_eq!((r_idx, r_cnt), (2, 3));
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

        let mut client = ZmtpClient::connect(
            &format!("tcp://127.0.0.1:{port}"),
            SocketKind::Req,
            "",
            Duration::from_secs(2),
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
}
