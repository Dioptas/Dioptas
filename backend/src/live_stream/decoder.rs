use super::*;
// ---------------------------------------------------------------------------
// Karabo Bridge Wire Protocol Decoder (v2.2 multipart + v1.0 legacy msgpack)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) enum MsgVal {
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

#[derive(Default)]
pub struct DecodedTrain {
    pub source_ids: BTreeMap<String, u64>,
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

pub(super) fn reduce_plane(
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
    let mut source_ids = BTreeMap::new();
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
            if let Some(tid) = msg_map_get(props, "metadata").and_then(extract_train_id_from_msg) {
                train_id.get_or_insert(tid);
                source_ids.insert(src_name.to_owned(), tid);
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
        return Ok(DecodedTrain {
            train_id,
            planes,
            source_ids,
        });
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
        // A bridge message may include independent camera timestamps.
        // Metadata can accompany the array or its separate msgpack header.
        let mut source_id = header.metadata.as_ref().and_then(extract_train_id_from_msg);
        if header.content == "msgpack"
            && source_id.is_none()
            && let Ok(msg_val) = rmp_serde::from_slice::<MsgVal>(payload)
        {
            source_id = extract_train_id_from_msg(&msg_val).or_else(|| {
                msg_val
                    .as_map()
                    .and_then(|m| msg_map_get(m, "metadata"))
                    .and_then(extract_train_id_from_msg)
            });
        }
        if let Some(tid) = source_id {
            train_id.get_or_insert(tid);
            source_ids.insert(header.source.clone(), tid);
        }
        if matches!(header.content.as_str(), "array" | "ImageData") {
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
    }

    if planes.is_empty()
        && let Some(err) = first_plane_err
    {
        return Err(err);
    }
    Ok(DecodedTrain {
        train_id,
        planes,
        source_ids,
    })
}

// ---------------------------------------------------------------------------
// Metro (metropc 1.4/1.5) Wire Protocol Decoder
// ---------------------------------------------------------------------------

pub(super) enum MetroMessage {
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

pub(super) fn decode_metro_message(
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

pub(super) fn parse_metro_topic_filters(topic: &str) -> Vec<String> {
    topic
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.strip_prefix("view#").unwrap_or(s).to_owned())
        .collect()
}

pub(super) fn metro_view_matches_filters(view_name: &str, filters: &[String]) -> bool {
    filters.is_empty() || filters.iter().any(|f| view_name.starts_with(f))
}
