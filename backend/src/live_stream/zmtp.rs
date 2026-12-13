use super::*;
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

    pub(super) fn send_subscribe(&mut self, prefix: &[u8]) -> Result<(), String> {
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

pub(super) fn encode_zmtp_ready(socket_type: &str) -> Vec<u8> {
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
