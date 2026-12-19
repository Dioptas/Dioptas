use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

pub use command_contract::MAX_REQUEST_BYTES;
pub use dioptas_contract::{command_contract, wire_contract};

pub const MAX_PACKET_HEADER_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_PACKET_BUFFER_BYTES: usize = 1024 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub action: String,
    #[serde(default = "empty_object")]
    pub payload: Value,
    #[serde(default, rename = "cachedBuffers")]
    pub cached_buffers: Vec<String>,
}

/// Decode optional wire capabilities without changing the public scientific
/// Request type or accepting unknown command-envelope fields.
pub(crate) fn decode_request(
    bytes: &[u8],
) -> Result<(Request, Option<crate::metadata_products::CachedProducts>), String> {
    let mut value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let products = value
        .as_object_mut()
        .and_then(|v| v.remove("cachedProducts"));
    let products = products
        .map(|v| {
            wire_contract::validate_cached_products(&v)?;
            serde_json::from_value(v).map_err(|e| e.to_string())
        })
        .transpose()?;
    let request: Request = serde_json::from_value(value).map_err(|e| e.to_string())?;
    request.validate()?;
    Ok((request, products))
}

#[cfg(test)]
mod packet_write_tests {
    use super::*;
    use std::io::{self, IoSlice, Write};
    struct ShortWriter {
        bytes: Vec<u8>,
        calls: usize,
    }
    impl Write for ShortWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.write_vectored(&[IoSlice::new(bytes)])
        }
        fn write_vectored(&mut self, parts: &[IoSlice<'_>]) -> io::Result<usize> {
            self.calls += 1;
            if self.calls.is_multiple_of(5) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let mut remaining = 7;
            let mut written = 0;
            for part in parts {
                let take = remaining.min(part.len());
                self.bytes.extend_from_slice(&part[..take]);
                remaining -= take;
                written += take;
                if remaining == 0 {
                    break;
                }
            }
            Ok(written)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn streamed_packets_preserve_framing_bytes_duplicates_and_cache_omission() {
        let first = Buffer::new(vec![0, 10, 13, 255, 0, 1, 2]);
        let second = Buffer::new((0..255).collect());
        let empty = Buffer::new(vec![]);
        let reply = Reply {
            result: json!({"ok":true,"name":"α detector"}),
            buffers: vec![first.clone(), second.clone(), first.clone(), empty],
        };
        for known in [
            vec![],
            vec![first.id.clone()],
            vec![first.id.clone(), second.id.clone()],
        ] {
            let mut out = ShortWriter {
                bytes: vec![],
                calls: 0,
            };
            reply
                .packet_parts(42, &known)
                .unwrap()
                .write_to(&mut out)
                .unwrap();
            let size = u32::from_le_bytes(out.bytes[..4].try_into().unwrap()) as usize;
            let header: Value = serde_json::from_slice(&out.bytes[4..4 + size]).unwrap();
            let reference_header = serde_json::to_vec(&json!({
                "id":42,"result":reply.result,"buffers":header["buffers"]
            }))
            .unwrap();
            assert_eq!(&out.bytes[4..4 + reference_header.len()], reference_header);
            assert!(
                out.bytes[4 + reference_header.len()..4 + size]
                    .iter()
                    .all(|&v| v == b' ')
            );
            assert!(size - reference_header.len() < 4);
            assert_eq!((4 + size) % 4, 0);
            assert_eq!(header["id"], 42);
            assert_eq!(header["result"], reply.result);
            let mut expected = vec![];
            for entry in header["buffers"].as_array().unwrap() {
                let b = reply
                    .buffers
                    .iter()
                    .find(|b| b.id == entry["id"].as_str().unwrap())
                    .unwrap();
                assert!(!known.contains(&b.id));
                expected.extend_from_slice(&b.bytes);
            }
            assert_eq!(&out.bytes[4 + size..], expected);
            assert_eq!(out.bytes, reply.encode(42, &known).unwrap());
        }
    }

    #[test]
    fn request_dtos_preserve_wire_numbers_names_and_legacy_dispatch() {
        let original = json!({"id":17,"action":"integration_navigation",
            "payload":{"frame":-1.25,"step":2.0,"requested_products":{"cake":false}},
            "cachedBuffers":["immutable-buffer"]});
        let request: Request = serde_json::from_value(original.clone()).unwrap();
        // Structural validation does not coerce or enforce scientific ranges;
        // the existing handler will reject this invalid fractional frame.
        request.validate().unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), original);
        let bad: Request = serde_json::from_value(json!({"id":18,"action":"pixel",
            "payload":{"x":"12","y":3},"cachedBuffers":[]}))
        .unwrap();
        assert!(
            bad.validate()
                .unwrap_err()
                .contains("Invalid pixel arguments")
        );
        let legacy: Request =
            serde_json::from_value(json!({"id":19,"action":"unported_legacy_command",
            "payload":{"uninterpreted":[1,2,3]},"cachedBuffers":[]}))
            .unwrap();
        legacy.validate().unwrap();
        assert!(
            serde_json::from_value::<Request>(json!({"id":20,"action":"state","extra":true}))
                .is_err()
        );
    }

    #[test]
    fn typed_metadata_envelopes_keep_binary_response_framing_compatible() {
        let decision = json!({"path":"source.h5","shape":[2,3]});
        let reply = Reply::deferred(wire_contract::DecisionKind::ImageChange, decision.clone());
        assert_eq!(
            reply.result,
            json!({"ok":true,"cancelled":true,"imageChange":decision})
        );
        let binary = reply.encode(31, &[]).unwrap();
        let length = u32::from_le_bytes(binary[..4].try_into().unwrap()) as usize;
        let header: Value = serde_json::from_slice(&binary[4..4 + length]).unwrap();
        assert_eq!(header["id"], 31);
        assert_eq!(header["result"], reply.result);
        assert_eq!(header["buffers"], json!([]));
        assert_eq!(binary.len(), 4 + length);
        assert_eq!(
            wire_contract::response_metadata(&header["result"])
                .unwrap()
                .disposition,
            wire_contract::ResponseDisposition::Deferred
        );
    }
}
fn empty_object() -> Value {
    json!({})
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        if !self.payload.is_object() {
            return Err("Command arguments must be an object.".into());
        }
        if self.cached_buffers.len() > 64 || self.cached_buffers.iter().any(|s| s.len() > 128) {
            return Err("Invalid cached buffer list.".into());
        }
        wire_contract::validate_payload(&self.action, &self.payload)?;
        Ok(())
    }
}

#[derive(Clone)]
pub struct Buffer {
    pub id: String,
    pub bytes: Arc<Vec<u8>>,
}
impl Buffer {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self::shared(Arc::new(bytes))
    }
    pub fn shared(bytes: Arc<Vec<u8>>) -> Self {
        // These opaque IDs identify live display bytes, independently of the
        // SHA256 identities stored in .dio project files.
        let mut hash = blake3::Hasher::new();
        if bytes.len() >= 1_000_000 {
            crate::worker_pool::install(|| {
                hash.update_rayon(bytes.as_slice());
            });
        } else {
            hash.update(bytes.as_slice());
        }
        Self {
            id: format!("b3:{}", hash.finalize().to_hex()),
            bytes,
        }
    }
}

pub struct Reply {
    pub result: Value,
    pub buffers: Vec<Buffer>,
}
/// Maximum number of binary buffer descriptors permitted in a single packet.
pub const MAX_PACKET_BUFFER_COUNT: usize = 4096;

/// Owned, limit-validated wire packet holding `[u32 LE len][JSON header]`
/// plus shared `Arc<Vec<u8>>` binary buffers 1-to-1 with `header["buffers"]`.
#[derive(Clone, Debug)]
pub struct EncodedPacket {
    pub header: Vec<u8>,
    pub buffers: Vec<Arc<Vec<u8>>>,
}

impl EncodedPacket {
    pub fn metadata_only(header_with_prefix: Vec<u8>) -> Self {
        Self {
            header: header_with_prefix,
            buffers: Vec::new(),
        }
    }

    pub fn header_json(&self) -> Option<&[u8]> {
        let len_bytes: [u8; 4] = self.header.get(..4)?.try_into().ok()?;
        let length = u32::from_le_bytes(len_bytes) as usize;
        let end = 4usize.checked_add(length)?;
        if end != self.header.len() {
            return None;
        }
        Some(&self.header[4..end])
    }

    pub fn total_len(&self) -> usize {
        self.buffers
            .iter()
            .fold(self.header.len(), |acc, b| acc.saturating_add(b.len()))
    }

    pub fn validate_limits(&self) -> Result<usize, String> {
        let header_payload = self.header_json().ok_or("Invalid response header prefix")?;
        if header_payload.len() > MAX_PACKET_HEADER_BYTES {
            return Err("Oversized processing header".into());
        }
        if self.buffers.len() > MAX_PACKET_BUFFER_COUNT {
            return Err("Too many processing buffers".into());
        }
        let buffers_len = self.buffers.iter().try_fold(0usize, |acc, b| {
            acc.checked_add(b.len())
                .filter(|v| *v <= MAX_PACKET_BUFFER_BYTES)
                .ok_or_else(|| "Oversized processing buffers".to_string())
        })?;
        self.header
            .len()
            .checked_add(buffers_len)
            .ok_or_else(|| "Oversized processing packet".to_string())
    }

    pub fn try_to_vec(&self) -> Result<Vec<u8>, String> {
        let total = self.validate_limits()?;
        let mut out = Vec::new();
        out.try_reserve_exact(total)
            .map_err(|_| "Out of memory while assembling processing packet.".to_string())?;
        out.extend_from_slice(&self.header);
        for b in &self.buffers {
            if !b.is_empty() {
                out.extend_from_slice(b.as_slice());
            }
        }
        Ok(out)
    }

    /// Construct an `EncodedPacket` from a flat wire byte slice (used by tests and callers).
    pub fn from_flat_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 4 {
            return Err("Truncated packet prefix".into());
        }
        let length = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        if length > MAX_PACKET_HEADER_BYTES {
            return Err("Oversized processing header".into());
        }
        let header_end = 4usize
            .checked_add(length)
            .filter(|&end| end <= bytes.len())
            .ok_or("Truncated packet header")?;
        let header_val: Value =
            serde_json::from_slice(&bytes[4..header_end]).map_err(|e| e.to_string())?;
        let entries = header_val
            .get("buffers")
            .and_then(Value::as_array)
            .ok_or("Missing buffers array in packet header")?;
        if entries.len() > MAX_PACKET_BUFFER_COUNT {
            return Err("Too many processing buffers".into());
        }
        let mut lengths = Vec::new();
        lengths
            .try_reserve_exact(entries.len())
            .map_err(|_| "Out of memory reading packet descriptors".to_string())?;
        let mut total_bufs = 0usize;
        for entry in entries {
            let n = usize::try_from(
                entry
                    .get("length")
                    .and_then(Value::as_u64)
                    .ok_or("Invalid binary buffer length")?,
            )
            .map_err(|_| "Invalid binary buffer length")?;
            total_bufs = total_bufs
                .checked_add(n)
                .filter(|&v| v <= MAX_PACKET_BUFFER_BYTES)
                .ok_or("Oversized processing buffers")?;
            lengths.push(n);
        }
        let expected_end = header_end
            .checked_add(total_bufs)
            .ok_or("Oversized processing packet")?;
        if expected_end > bytes.len() {
            return Err("Truncated binary buffer".into());
        }
        if expected_end != bytes.len() {
            return Err("Trailing bytes in packet".into());
        }
        let mut offset = header_end;
        let mut buffers = Vec::new();
        buffers
            .try_reserve_exact(lengths.len())
            .map_err(|_| "Out of memory reading binary buffers".to_string())?;
        for n in lengths {
            let end = offset + n;
            buffers.push(Arc::new(bytes[offset..end].to_vec()));
            offset = end;
        }
        Ok(Self {
            header: bytes[..header_end].to_vec(),
            buffers,
        })
    }
}

pub(crate) struct PacketParts<'a> {
    pub header: Vec<u8>,
    pub buffers: Vec<&'a Buffer>,
}
impl PacketParts<'_> {
    pub fn write_to(&self, output: &mut impl std::io::Write) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind, IoSlice};
        let mut slices: Vec<_> = std::iter::once(IoSlice::new(&self.header))
            .chain(
                self.buffers
                    .iter()
                    .filter(|b| !b.bytes.is_empty())
                    .map(|b| IoSlice::new(&b.bytes)),
            )
            .collect();
        let mut remaining = slices.as_mut_slice();
        while !remaining.is_empty() {
            match output.write_vectored(remaining) {
                Ok(0) => {
                    return Err(Error::new(
                        ErrorKind::WriteZero,
                        "Could not write processing packet",
                    ));
                }
                Ok(n) => IoSlice::advance_slices(&mut remaining, n),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    pub fn validate_limits(&self) -> Result<usize, String> {
        let header_payload = self
            .header
            .len()
            .checked_sub(4)
            .ok_or("Invalid response header prefix")?;
        if header_payload > MAX_PACKET_HEADER_BYTES {
            return Err("Oversized processing header".into());
        }
        let buffers_len = self.buffers.iter().try_fold(0usize, |acc, b| {
            acc.checked_add(b.bytes.len())
                .filter(|v| *v <= MAX_PACKET_BUFFER_BYTES)
                .ok_or_else(|| "Oversized processing buffers".to_string())
        })?;
        self.header
            .len()
            .checked_add(buffers_len)
            .ok_or_else(|| "Oversized processing packet".to_string())
    }
    pub fn try_into_encoded(self) -> Result<EncodedPacket, String> {
        let _total = self.validate_limits()?;
        let buffers = self.buffers.iter().map(|b| Arc::clone(&b.bytes)).collect();
        Ok(EncodedPacket {
            header: self.header,
            buffers,
        })
    }
}

#[cfg(test)]
mod packet_limit_tests {
    use super::*;

    #[test]
    fn encoded_packet_rejects_excessive_buffer_count_and_bad_prefix() {
        let too_many_entries: Vec<_> = (0..=MAX_PACKET_BUFFER_COUNT)
            .map(|i| serde_json::json!({ "id": format!("b{i}"), "length": 0 }))
            .collect();
        let hdr = serde_json::to_vec(&serde_json::json!({
            "id": 1,
            "result": {},
            "buffers": too_many_entries
        }))
        .unwrap();
        let mut flat = Vec::with_capacity(4 + hdr.len());
        flat.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        flat.extend_from_slice(&hdr);
        assert!(EncodedPacket::from_flat_bytes(&flat).is_err());

        let bad_prefix = EncodedPacket {
            header: vec![9, 0, 0, 0, b'{', b'}'],
            buffers: Vec::new(),
        };
        assert!(bad_prefix.validate_limits().is_err());
    }

    fn validate_raw_lengths(
        header_payload_len: usize,
        buffer_lens: &[usize],
    ) -> Result<usize, String> {
        if header_payload_len > MAX_PACKET_HEADER_BYTES {
            return Err("Oversized processing header".into());
        }
        let buffers_len = buffer_lens.iter().try_fold(0usize, |acc, &n| {
            acc.checked_add(n)
                .filter(|v| *v <= MAX_PACKET_BUFFER_BYTES)
                .ok_or_else(|| "Oversized processing buffers".to_string())
        })?;
        4usize
            .checked_add(header_payload_len)
            .and_then(|v| v.checked_add(buffers_len))
            .ok_or_else(|| "Oversized processing packet".to_string())
    }

    #[test]
    fn packet_limits_check_header_and_buffers_with_checked_arithmetic() {
        assert_eq!(
            validate_raw_lengths(MAX_PACKET_HEADER_BYTES - 1, &[MAX_PACKET_BUFFER_BYTES - 1])
                .unwrap(),
            4 + MAX_PACKET_HEADER_BYTES - 1 + MAX_PACKET_BUFFER_BYTES - 1
        );
        assert!(validate_raw_lengths(MAX_PACKET_HEADER_BYTES, &[MAX_PACKET_BUFFER_BYTES]).is_ok());
        assert!(validate_raw_lengths(MAX_PACKET_HEADER_BYTES + 1, &[]).is_err());
        assert!(validate_raw_lengths(16, &[MAX_PACKET_BUFFER_BYTES + 1]).is_err());
        assert!(validate_raw_lengths(16, &[MAX_PACKET_BUFFER_BYTES, 1]).is_err());
        assert!(validate_raw_lengths(16, &[usize::MAX, 1]).is_err());
    }
}
impl Reply {
    pub fn metadata(result: Value) -> Self {
        Self {
            result,
            buffers: vec![],
        }
    }
    pub fn error(error: impl ToString) -> Self {
        Self::metadata(wire_contract::failure_metadata(error))
    }
    pub fn success() -> Self {
        Self::metadata(wire_contract::success_metadata())
    }
    pub fn deferred(kind: wire_contract::DecisionKind, decision: Value) -> Self {
        Self::metadata(wire_contract::deferred_metadata(kind, decision))
    }
    /// The Python processor and Tauri IPC use this same wire format. Buffer IDs
    /// hash immutable display bytes; scientific sample storage is separate.
    pub(crate) fn packet_parts(
        &self,
        id: u64,
        known: &[String],
    ) -> Result<PacketParts<'_>, String> {
        self.packet_parts_with_products(id, known, None)
    }
    pub(crate) fn packet_parts_with_products(
        &self,
        id: u64,
        known: &[String],
        cached: Option<&crate::metadata_products::CachedProducts>,
    ) -> Result<PacketParts<'_>, String> {
        #[derive(Serialize)]
        struct Entry<'a> {
            id: &'a str,
            length: usize,
        }
        #[derive(Serialize)]
        struct Header<'a, R: Serialize> {
            id: u64,
            result: R,
            buffers: &'a [Entry<'a>],
            #[serde(skip_serializing_if = "Option::is_none")]
            products: Option<
                &'a std::collections::BTreeMap<&'static str, crate::metadata_products::Product>,
            >,
        }
        let mut seen: HashSet<&str> = known.iter().map(String::as_str).collect();
        let buffers: Vec<_> = self.buffers.iter().filter(|b| seen.insert(&b.id)).collect();
        let table: Vec<_> = buffers
            .iter()
            .map(|b| Entry {
                id: &b.id,
                length: b.bytes.len(),
            })
            .collect();
        // Borrow the result: json! would recursively clone/serialize the complete
        // calibration contour and workflow tree before encoding it a second time.
        let mut header = if let Some(cached) = cached {
            let products = crate::metadata_products::Products::new(&self.result, cached)?;
            serde_json::to_vec(&Header {
                id,
                result: &products,
                buffers: &table,
                products: Some(&products.table),
            })
        } else {
            serde_json::to_vec(&Header {
                id,
                result: &self.result,
                buffers: &table,
                products: None,
            })
        }
        .map_err(|e| e.to_string())?;
        // Valid JSON whitespace aligns the first float32 payload without a
        // wire-format change. Existing clients still read exactly these bytes.
        header.resize(header.len().next_multiple_of(4), b' ');
        let length = u32::try_from(header.len()).map_err(|_| "Oversized response header")?;
        let mut result = length.to_le_bytes().to_vec();
        result.extend_from_slice(&header);
        Ok(PacketParts {
            header: result,
            buffers,
        })
    }
    pub fn encode(&self, id: u64, known: &[String]) -> Result<Vec<u8>, String> {
        let parts = self.packet_parts(id, known)?;
        let mut result = Vec::with_capacity(
            parts.header.len() + parts.buffers.iter().map(|b| b.bytes.len()).sum::<usize>(),
        );
        parts.write_to(&mut result).map_err(|e| e.to_string())?;
        Ok(result)
    }
}
