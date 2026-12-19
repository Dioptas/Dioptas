//! Native processor session supporting both in-process execution inside
//! `dioptas-web` and isolated `dioptas-processor` subprocess stdio transport.

use dioptas_backend::protocol::{
    EncodedPacket, MAX_PACKET_BUFFER_BYTES, MAX_PACKET_BUFFER_COUNT, MAX_PACKET_HEADER_BYTES,
};
use dioptas_contract::command_contract::{MAX_REQUEST_BYTES, REQUEST_SIZE_ERROR};
use dioptas_contract::wire_contract;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};
use tokio::sync::oneshot;

const MAX_HEADER: usize = MAX_PACKET_HEADER_BYTES;
const MAX_BUFFERS: usize = MAX_PACKET_BUFFER_BYTES;

#[derive(Clone, Debug)]
pub struct ProcessorConfig {
    pub binary: PathBuf,
    pub resource_dir: Option<PathBuf>,
    pub source_root: Option<PathBuf>,
    pub in_process: bool,
}

#[derive(serde::Deserialize)]
struct WireBuffer {
    length: u64,
}

#[derive(serde::Deserialize)]
struct WireHeader {
    id: u64,
    buffers: Vec<WireBuffer>,
    #[serde(rename = "result")]
    _result: serde::de::IgnoredAny,
}

pub fn metadata_packet(result: Value) -> EncodedPacket {
    let header = json!({ "result": result, "buffers": [] })
        .to_string()
        .into_bytes();
    let mut bytes = Vec::with_capacity(4 + header.len());
    bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&header);
    EncodedPacket::metadata_only(bytes)
}

fn read_packet(reader: &mut impl Read) -> Result<(u64, EncodedPacket), String> {
    let mut prefix = [0u8; 4];
    reader.read_exact(&mut prefix).map_err(|e| e.to_string())?;
    let length = u32::from_le_bytes(prefix) as usize;
    if length > MAX_HEADER {
        return Err("Oversized processing header".into());
    }
    let mut header = vec![0u8; 4 + length];
    header[..4].copy_from_slice(&prefix);
    reader
        .read_exact(&mut header[4..])
        .map_err(|e| e.to_string())?;
    let value: WireHeader = serde_json::from_slice(&header[4..]).map_err(|e| e.to_string())?;
    let id = value.id;
    if value.buffers.len() > MAX_PACKET_BUFFER_COUNT {
        return Err("Too many processing buffers".into());
    }
    let mut total = 0usize;
    let mut lengths = Vec::new();
    lengths
        .try_reserve_exact(value.buffers.len())
        .map_err(|_| "Out of memory reading processing descriptors")?;
    for buffer in value.buffers {
        let n = usize::try_from(buffer.length).map_err(|_| "Invalid binary buffer length")?;
        total = total
            .checked_add(n)
            .filter(|v| *v <= MAX_BUFFERS)
            .ok_or("Oversized processing buffers")?;
        lengths.push(n);
    }
    let mut buffers = Vec::new();
    buffers
        .try_reserve_exact(lengths.len())
        .map_err(|_| "Out of memory reading processing buffers")?;
    for n in lengths {
        let mut buf = Vec::new();
        buf.try_reserve_exact(n)
            .map_err(|_| "Out of memory reading processing buffer")?;
        buf.resize(n, 0);
        if n > 0 {
            reader.read_exact(&mut buf).map_err(|e| e.to_string())?;
        }
        buffers.push(Arc::new(buf));
    }
    Ok((id, EncodedPacket { header, buffers }))
}

#[derive(Default)]
struct Replies {
    failed: Option<String>,
    waiting: HashMap<u64, oneshot::Sender<Result<EncodedPacket, String>>>,
}

enum ProcessorTransport {
    InProcess(dioptas_backend::transport::InProcessProcessor),
    Subprocess {
        child: Mutex<Child>,
        input: Mutex<Option<ChildStdin>>,
        replies: Arc<Mutex<Replies>>,
    },
}

pub struct ProcessorSession {
    transport: ProcessorTransport,
    next_id: AtomicU64,
    closed: AtomicBool,
}

impl ProcessorSession {
    pub fn spawn(config: &ProcessorConfig) -> Result<Self, String> {
        if config.in_process {
            let root = config
                .resource_dir
                .clone()
                .or_else(|| config.source_root.clone())
                .unwrap_or_else(|| PathBuf::from("."));
            return Ok(Self {
                transport: ProcessorTransport::InProcess(
                    dioptas_backend::transport::InProcessProcessor::spawn(root)?,
                ),
                next_id: AtomicU64::new(1),
                closed: AtomicBool::new(false),
            });
        }
        if !config.binary.is_file() {
            return Err(format!(
                "The native processor is missing at {}. Build it with `npm run backend:prepare` or pass --processor <path>.",
                config.binary.display()
            ));
        }
        let mut command = Command::new(&config.binary);
        if let Some(resources) = &config.resource_dir {
            command.arg("--resource-dir").arg(resources);
        } else if let Some(root) = &config.source_root {
            command.arg("--source-root").arg(root);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }

        let mut child = dioptas_backend::child_process::spawn(command)
            .map_err(|e| format!("Cannot start dioptas-processor: {e}"))?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let replies = Arc::new(Mutex::new(Replies::default()));
        let reader_replies = replies.clone();

        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let failure = loop {
                match read_packet(&mut reader) {
                    Ok((id, bytes)) => {
                        if let Some(waiter) = reader_replies.lock().unwrap().waiting.remove(&id) {
                            let _ = waiter.send(Ok(bytes));
                        }
                    }
                    Err(error) => break error,
                }
            };
            let mut guard = reader_replies.lock().unwrap();
            guard.failed = Some(failure.clone());
            for (_, waiter) in guard.waiting.drain() {
                let _ = waiter.send(Err(failure.clone()));
            }
        });

        Ok(Self {
            transport: ProcessorTransport::Subprocess {
                child: Mutex::new(child),
                input: Mutex::new(Some(input)),
                replies,
            },
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        })
    }

    pub fn is_alive(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        match &self.transport {
            ProcessorTransport::InProcess(proc) => proc.is_alive(),
            ProcessorTransport::Subprocess { child, replies, .. } => {
                if replies
                    .lock()
                    .map(|guard| guard.failed.is_some())
                    .unwrap_or(true)
                {
                    return false;
                }
                if let Ok(mut child) = child.lock()
                    && matches!(child.try_wait(), Ok(Some(_)) | Err(_))
                {
                    return false;
                }
                true
            }
        }
    }

    pub async fn call(
        &self,
        action: &str,
        payload: Value,
        cached_buffers: Vec<String>,
        cached_products: Option<Value>,
    ) -> Result<EncodedPacket, String> {
        if let Err(error) = wire_contract::validate_payload(action, &payload) {
            return Ok(metadata_packet(wire_contract::failure_metadata(error)));
        }
        if let Some(products) = &cached_products
            && let Err(error) = wire_contract::validate_cached_products(products)
        {
            return Ok(metadata_packet(wire_contract::failure_metadata(error)));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut envelope = json!({
            "id": id,
            "action": action,
            "payload": payload,
            "cachedBuffers": cached_buffers,
        });
        if let Some(products) = cached_products {
            envelope["cachedProducts"] = products;
        }
        let mut frame = serde_json::to_vec(&envelope).map_err(|e| e.to_string())?;
        frame.push(b'\n');
        if frame.len() > MAX_REQUEST_BYTES {
            return Ok(metadata_packet(wire_contract::failure_metadata(
                REQUEST_SIZE_ERROR,
            )));
        }

        let (tx, rx) = oneshot::channel();
        match &self.transport {
            ProcessorTransport::InProcess(proc) => {
                proc.submit_packet(
                    &frame,
                    Box::new(move |res| {
                        let _ = tx.send(res);
                    }),
                );
            }
            ProcessorTransport::Subprocess { input, replies, .. } => {
                {
                    let mut replies = replies.lock().unwrap();
                    if let Some(failed) = &replies.failed {
                        return Err(failed.clone());
                    }
                    replies.waiting.insert(id, tx);
                }

                let write_result = {
                    let mut input = input.lock().unwrap();
                    match input.as_mut() {
                        Some(stdin) => stdin
                            .write_all(&frame)
                            .and_then(|()| stdin.flush())
                            .map_err(|e| e.to_string()),
                        None => Err("Processor connection is closed".into()),
                    }
                };
                if let Err(error) = write_result {
                    replies.lock().unwrap().waiting.remove(&id);
                    return Err(error);
                }
            }
        }

        rx.await
            .map_err(|_| "Processor closed before replying".to_string())?
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        match &self.transport {
            ProcessorTransport::InProcess(proc) => proc.close(),
            ProcessorTransport::Subprocess { child, input, .. } => {
                // Dropping stdin signals EOF to dioptas-processor.
                let _ = input.lock().unwrap().take();
                if let Ok(mut child) = child.lock() {
                    for _ in 0..20 {
                        if matches!(child.try_wait(), Ok(Some(_))) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(25));
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

impl Drop for ProcessorSession {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn resolve_default_processor(source_root: &Path) -> PathBuf {
    let filename = if cfg!(windows) {
        "dioptas-processor.exe"
    } else {
        "dioptas-processor"
    };
    if let Some(explicit) = std::env::var_os("DIOPTAS_NATIVE_PROCESSOR") {
        return PathBuf::from(explicit);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join(filename);
        if sibling.is_file() {
            return sibling;
        }
    }
    let release = source_root.join("target").join("release").join(filename);
    if release.is_file() {
        return release;
    }
    source_root.join("target").join("debug").join(filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_process_session_handles_state_and_close() {
        let cfg = ProcessorConfig {
            binary: PathBuf::new(),
            resource_dir: None,
            source_root: Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")),
            in_process: true,
        };
        let session = ProcessorSession::spawn(&cfg).unwrap();
        assert!(session.is_alive());
        let pkt = session
            .call("state", json!({}), Vec::new(), None)
            .await
            .unwrap();
        let hdr: Value = serde_json::from_slice(pkt.header_json().unwrap()).unwrap();
        assert_eq!(hdr["result"]["ok"], true);
        let host_pkt = session
            .call("__host__", json!({}), Vec::new(), None)
            .await
            .unwrap();
        let host_hdr: Value = serde_json::from_slice(host_pkt.header_json().unwrap()).unwrap();
        assert_eq!(host_hdr["result"]["transport"], "in-process");
        session.close();
        assert!(!session.is_alive());
    }
}
