use super::decoder::{MsgVal, reduce_plane};
use super::zmtp::encode_zmtp_ready;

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
    mgr.mark_applied(&latest);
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
    assert!(decode_karabo_bridge_multipart(&[oom_hdr, Vec::new()], PulseReduction::Mean).is_err());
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
        primary_config: Some(0),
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
fn pause_freezes_display_but_receives_req_and_sub() {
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

    // 1) REQ/REP: keep requesting during review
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

        // Discovery leaves routing empty until the camera is confirmed.
        let camera = mgr.snapshot_json()["sources"][0]
            .as_str()
            .unwrap()
            .to_owned();
        mgr.assign_sources(0, [(0, camera)].into(), true, false, |_, _| Ok(()))
            .unwrap();
        let (shown, _, _) = mgr.take_latest_for_poll(false).unwrap();
        mgr.mark_applied(&shown);
        mgr.pause();
        let before = mgr.snapshot_json()["receivedCount"].as_u64().unwrap();
        let requests = req_count.load(Ordering::Acquire);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline
            && mgr.snapshot_json()["receivedCount"].as_u64().unwrap() < before + 2
        {
            thread::sleep(Duration::from_millis(10));
        }
        let paused = mgr.snapshot_json();
        assert_eq!(paused["paused"], true);
        assert!(paused["receivedCount"].as_u64().unwrap() >= before + 2);
        assert!(req_count.load(Ordering::Acquire) > requests);
        assert_eq!(paused["trainId"], json!(shown.train_id));
        assert!(mgr.take_latest_for_poll(false).is_none());
        mgr.resume();
        assert!(mgr.take_latest_for_poll(true).unwrap().0.train_id > shown.train_id);

        stop_srv.store(true, Ordering::Release);
        let _ = mgr.disconnect(true);
        let _ = server.join();
    }

    // 2) PUB/SUB: keep recording publications during review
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

        // Discovery leaves routing empty until the camera is confirmed.
        let camera = mgr.snapshot_json()["sources"][0]
            .as_str()
            .unwrap()
            .to_owned();
        mgr.assign_sources(0, [(0, camera)].into(), true, false, |_, _| Ok(()))
            .unwrap();
        let (shown, _, _) = mgr.take_latest_for_poll(false).unwrap();
        mgr.mark_applied(&shown);
        mgr.pause();
        let before = mgr.snapshot_json()["receivedCount"].as_u64().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline
            && mgr.snapshot_json()["receivedCount"].as_u64().unwrap() < before + 2
        {
            thread::sleep(Duration::from_millis(10));
        }
        let paused = mgr.snapshot_json();
        assert_eq!(paused["paused"], true);
        assert!(paused["receivedCount"].as_u64().unwrap() >= before + 2);
        assert_eq!(paused["trainId"], json!(shown.train_id));
        assert!(mgr.take_latest_for_poll(false).is_none());
        mgr.resume();
        assert!(mgr.take_latest_for_poll(true).unwrap().0.train_id > shown.train_id);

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

fn write_zmtp_multipart(sock: &mut std::net::TcpStream, parts: &[&[u8]]) -> std::io::Result<()> {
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
    mgr.set_config_source(0, Some("CAM/1::pixels".into()));
    mgr.set_config_source(1, Some("CAM/2::pixels".into()));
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
            source_ids: BTreeMap::new(),
            train_id: Some(100),
            planes: BTreeMap::from([("CAM/1::pixels".into(), mk_plane(1.0))]),
        });
        st.push_train(DecodedTrain {
            source_ids: BTreeMap::new(),
            train_id: Some(101),
            planes: BTreeMap::from([("CAM/1::pixels".into(), mk_plane(2.0))]),
        });
    }
    let (first, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(first.train_id, Some(101));
    mgr.mark_applied(&first);
    assert!(mgr.take_latest_for_poll(false).is_none());

    // Now lagging CAM/2 arrives for already-older train 100 while 101 is already at head
    {
        let mut st = mgr.shared.lock().unwrap();
        st.push_train(DecodedTrain {
            source_ids: BTreeMap::new(),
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
    mgr.mark_applied(&late);
    assert!(mgr.take_latest_for_poll(false).is_none());
}

fn one_plane(name: &str, value: f32) -> BTreeMap<String, BufferedPlane> {
    BTreeMap::from([(
        name.to_owned(),
        BufferedPlane {
            shape: [1, 1],
            dtype: "F32".into(),
            data: Arc::new(vec![value]),
            pulses: 1,
        },
    )])
}

#[test]
fn explicit_source_waits_for_selected_camera_even_during_discovery() {
    let mgr = LiveStreamManager::default();
    mgr.select_source(Some("A".into()));
    mgr.push_test_train(Some(10), one_plane("B", 1.));
    assert!(mgr.take_latest_for_poll(false).is_none());
    assert_eq!(mgr.snapshot_json()["selectedSource"], "A");
    mgr.push_test_train(Some(11), one_plane("A", 2.));
    let (a, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(mgr.target_configs(&a), vec![(0, "A".to_owned())]);
    mgr.mark_applied(&a);
    mgr.push_test_train(Some(12), one_plane("B", 3.));
    assert!(mgr.take_latest_for_poll(false).is_none());
}

#[test]
fn varex_match_preserves_ids_and_uses_nearest_then_exact() {
    let cam = "HED_EXP_VAREX/CAM/1:daqOutput::pixels";
    for tid in 97u64..=103 {
        let mgr = LiveStreamManager::default();
        mgr.set_config_source(0, Some("JF".into()));
        mgr.set_config_source(1, Some(cam.into()));
        mgr.push_test_train(Some(tid), one_plane(cam, 1.));
        mgr.push_test_train(Some(100), one_plane("JF", 2.));
        let (train, _, _) = mgr.take_latest_for_poll(false).unwrap();
        assert_eq!(train.planes.contains_key(cam), tid.abs_diff(100) <= 2);
        if train.planes.contains_key(cam) {
            assert_eq!(train.source_train_id(cam), Some(tid));
            assert_eq!(train.source_train_id("JF"), Some(100));
        }
    }
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("Varex/shot/a".into()));
    mgr.set_config_source(1, Some(cam.into()));
    mgr.push_test_train(Some(98), one_plane(cam, 1.));
    mgr.push_test_train(Some(101), one_plane(cam, 2.));
    mgr.push_test_train(Some(100), one_plane("Varex/shot/a", 3.));
    let (near, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(near.source_train_id(cam), Some(101));
    assert_eq!(mgr.capture_dark_for_config(1, 50).unwrap().used_frames, 2);
    mgr.push_test_train(Some(100), one_plane(cam, 4.));
    let (exact, _, _) = mgr.select_buffer_frame(3).unwrap();
    assert_eq!(exact.source_train_id(cam), Some(100));
    assert_eq!(exact.planes[cam].data[0], 4.);
}

#[test]
fn late_plane_before_poll_keeps_its_original_id_and_index() {
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("A".into()));
    mgr.set_config_source(1, Some("B".into()));
    mgr.push_test_train(Some(10), one_plane("A", 10.));
    mgr.push_test_train(Some(11), one_plane("A", 11.));
    mgr.push_test_train(Some(10), one_plane("B", 10.));
    let (new, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(new.train_id, Some(11));
    assert!(!new.planes.contains_key("B"));
    mgr.mark_applied(&new);
    // A replacement for the older train must not roll A back from 11.
    mgr.push_test_train(Some(10), one_plane("A", 99.));
    let (late, idx, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!((late.train_id, idx), (Some(10), 0));
    assert_eq!(late.planes["B"].data[0], 10.);
    assert!(!late.planes.contains_key("A"));
    mgr.mark_applied(&late);
    assert!(mgr.take_latest_for_poll(false).is_none());
}

#[test]
fn unmapped_view_does_not_repeat_a_neighbouring_varex_frame() {
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("VAREX/1".into()));
    mgr.push_test_train(Some(100), one_plane("VAREX/1", 1.));
    mgr.push_test_train(Some(101), one_plane("unmapped", 2.));
    let (t, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(t.train_id, Some(100));
    mgr.mark_applied(&t);
    mgr.push_test_train(Some(102), one_plane("unmapped", 3.));
    assert!(mgr.take_latest_for_poll(false).is_none());
}

#[test]
fn karabo_multipart_keeps_each_camera_timestamp() {
    let header = |source: &str, tid: u64| {
        pack_map(&[
            ("source", MsgVal::Str(source.into())),
            ("content", MsgVal::Str("array".into())),
            ("dtype", MsgVal::Str("uint16".into())),
            (
                "shape",
                MsgVal::Array(vec![MsgVal::Uint(2), MsgVal::Uint(2)]),
            ),
            (
                "metadata",
                MsgVal::Map(vec![(
                    MsgVal::Str("timestamp.tid".into()),
                    MsgVal::Uint(tid),
                )]),
            ),
        ])
    };
    for offset in [0, 2, 3] {
        let decoded = decode_karabo_bridge_multipart(
            &[
                header("JF", 100),
                vec![0; 8],
                header("VAREX", 100 + offset),
                vec![1; 8],
            ],
            PulseReduction::First,
        )
        .unwrap();
        let mgr = LiveStreamManager::default();
        mgr.set_config_source(0, Some("JF::data".into()));
        mgr.set_config_source(1, Some("VAREX::data".into()));
        mgr.shared.lock().unwrap().push_train(decoded);
        assert_eq!(mgr.snapshot_json()["selectedSource"], "JF::data");
        let (train, _, _) = mgr.take_latest_for_poll(true).unwrap();
        assert_eq!(train.source_train_id("JF::data"), Some(100));
        assert_eq!(train.planes.contains_key("VAREX::data"), offset <= 2);
        if offset <= 2 {
            assert_eq!(train.source_train_id("VAREX::data"), Some(100 + offset));
        }
    }
}

#[test]
fn selected_detector_survives_unrelated_arrivals_before_and_during_poll() {
    let mgr = LiveStreamManager::default();
    mgr.select_source(Some("A".into()));
    mgr.push_test_train(Some(100), one_plane("A", 1.));
    mgr.push_test_train(Some(101), one_plane("B", 2.));
    let (a, idx, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!((a.train_id, idx), (Some(100), 0));
    mgr.push_test_train(Some(102), one_plane("A", 3.));
    mgr.push_test_train(Some(103), one_plane("B", 4.));
    mgr.mark_applied(&a);
    let (next, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(next.train_id, Some(102));
    mgr.mark_applied(&next);
    assert!(mgr.take_latest_for_poll(false).is_none());
    assert_eq!(
        mgr.take_latest_for_poll(true).unwrap().0.train_id,
        Some(102)
    );
}

#[test]
fn busy_mapped_detector_does_not_starve_an_unmatched_companion() {
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("A".into()));
    mgr.set_config_source(1, Some("B".into()));
    mgr.push_test_train(Some(100), one_plane("A", 1.));
    mgr.push_test_train(Some(101), one_plane("B", 2.));
    let (first, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(first.train_id, Some(101));
    mgr.mark_applied(&first);
    mgr.push_test_train(Some(102), one_plane("B", 3.));
    let (a, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(a.train_id, Some(100));
    mgr.mark_applied(&a);
    let (b, _, _) = mgr.take_latest_for_poll(false).unwrap();
    assert_eq!(b.train_id, Some(102));
    mgr.mark_applied(&b);
    assert!(mgr.take_latest_for_poll(false).is_none());
}

#[test]
fn dark_starts_at_displayed_varex_even_when_it_follows_the_selected_train() {
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("JF".into()));
    mgr.set_config_source(1, Some("VAREX".into()));
    mgr.push_test_train(Some(90), one_plane("VAREX", 90.));
    mgr.push_test_train(Some(100), one_plane("JF", 100.));
    mgr.push_test_train(Some(102), one_plane("VAREX", 102.));
    let (t, _, _) = mgr.select_buffer_frame(2).unwrap();
    assert_eq!(t.planes["VAREX"].data[0], 102.);
    assert_eq!(mgr.capture_dark_for_config(1, 1).unwrap().data[0], 102.);
    mgr.mark_applied(&t);
    assert_eq!(mgr.capture_dark_for_config(1, 2).unwrap().data[0], 96.);
    mgr.push_test_train(Some(100), one_plane("VAREX", 100.));
    assert_eq!(mgr.capture_dark_for_config(1, 1).unwrap().data[0], 102.);
    let (reapplied, _, _) = mgr.train_for_dark_update(1).unwrap();
    assert_eq!(reapplied.planes["VAREX"].data[0], 102.);
    mgr.push_test_train(Some(102), one_plane("VAREX", 999.));
    assert!(mgr.capture_dark_for_config(1, 1).is_err());
}

#[test]
fn paused_source_navigation_tracks_exact_arrivals_and_preserves_newest_under_pressure() {
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("JF".into()));
    mgr.set_config_source(1, Some("VAREX".into()));
    mgr.push_test_train(Some(102), one_plane("VAREX", 1.));
    mgr.push_test_train(Some(100), one_plane("JF", 2.));
    let (shown, _, _) = mgr.source_frame(0, None).unwrap();
    mgr.mark_applied(&shown);
    mgr.pause();
    mgr.push_test_train(Some(108), one_plane("JF", 3.));
    mgr.push_test_train(Some(110), one_plane("VAREX", 4.));
    mgr.push_test_train(Some(120), one_plane("other", 5.));
    let snap = mgr.snapshot_json();
    let v = &snap["sourceViews"]["VAREX"];
    assert_eq!(v["unseen"], 1);
    assert_eq!(v["trainId"], 102);
    assert_eq!(v["latestTrainId"], 110);
    assert_eq!(v["index"], 1);
    let next = mgr.source_frame(1, Some(1)).unwrap().0;
    assert_eq!(next.train_id, Some(110));
    mgr.mark_applied(&next);
    let prev = mgr.source_frame(1, Some(-1)).unwrap().0;
    mgr.mark_applied(&prev);
    assert_eq!(mgr.snapshot_json()["sourceViews"]["VAREX"]["unseen"], 0);
    mgr.shared.lock().unwrap().max_frames = 1;
    mgr.push_test_train(Some(130), one_plane("VAREX", 6.));
    let snap = mgr.snapshot_json();
    assert_eq!(snap["sourceViews"]["VAREX"]["evicted"], true);
    assert_eq!(snap["sourceViews"]["VAREX"]["trainId"], 102);
    assert_eq!(mgr.source_frame(1, None).unwrap().0.train_id, Some(130));
}

#[test]
fn overlapping_varex_ids_keep_detector_order_for_poll_resume_steps_and_dark() {
    for offset in [-2i64, -1, 1, 2] {
        let mgr = LiveStreamManager::default();
        mgr.set_config_source(0, Some("JF".into()));
        mgr.set_config_source(1, Some("VAREX".into()));
        let first = 9001u64;
        let second = first + offset.unsigned_abs();
        let varex = |id: u64| id.checked_add_signed(offset).unwrap();
        // Mixed packets put the Varex plane into the ring before the primary.
        for id in [first, second] {
            mgr.push_test_train(Some(varex(id)), one_plane("VAREX", id as f32));
            mgr.push_test_train(Some(id), one_plane("JF", id as f32));
        }
        let latest = mgr.take_latest_for_poll(false).unwrap().0;
        assert_eq!(latest.source_train_id("JF"), Some(second));
        mgr.mark_applied(&latest);
        for (cfg, key, expected) in [(0, "JF", second), (1, "VAREX", varex(second))] {
            let frame = mgr.source_frame(cfg, None).unwrap().0;
            assert_eq!(frame.source_train_id(key), Some(expected));
            mgr.mark_applied(&frame);
            let snap = mgr.snapshot_json();
            let view = &snap["sourceViews"][key];
            assert_eq!(view["latestTrainId"], expected);
            assert_eq!(view["index"], 2);
            assert_eq!(view["unseen"], 0);
            assert_eq!(mgr.capture_dark_for_config(cfg, 2).unwrap().used_frames, 2);
            let prev = mgr.source_frame(cfg, Some(-1)).unwrap().0;
            assert_eq!(prev.planes[key].data[0], first as f32);
            mgr.mark_applied(&prev);
            assert_eq!(mgr.capture_dark_for_config(cfg, 2).unwrap().used_frames, 1);
            let next = mgr.source_frame(cfg, Some(1)).unwrap().0;
            assert_eq!(next.planes[key].data[0], second as f32);
            mgr.mark_applied(&next);
        }
    }
}

#[test]
fn held_run_and_paused_camera_are_independent_of_companion_updates() {
    let mgr = LiveStreamManager::default();
    mgr.set_config_source(0, Some("JF".into()));
    mgr.set_config_source(1, Some("VAREX".into()));
    mgr.push_test_train(Some(100), one_plane("JF", 1.));
    mgr.push_test_train(Some(102), one_plane("VAREX", 2.));
    mgr.hold_config(0, false);
    mgr.resume_config(Some(1));
    let live = mgr.source_frame(1, None).unwrap().0;
    assert_eq!(mgr.target_configs(&live), vec![(1, "VAREX".to_owned())]);
    mgr.mark_applied(&live);
    assert_eq!(mgr.snapshot_for_config(0)["paused"], true);
    assert_eq!(mgr.snapshot_for_config(1)["paused"], false);
    assert_eq!(mgr.snapshot_json()["sourceViews"]["JF"]["unseen"], 1);
    assert!(mgr.take_latest_for_poll(false).is_none());
    mgr.hold_config(1, true);
    mgr.resume_config(Some(0));
    let jf = mgr.source_frame(0, None).unwrap().0;
    assert_eq!(mgr.target_configs(&jf), vec![(0, "JF".to_owned())]);
    mgr.mark_applied(&jf);
    mgr.push_test_train(Some(110), one_plane("JF", 3.));
    mgr.push_test_train(Some(112), one_plane("VAREX", 4.));
    let poll = mgr.take_latest_for_poll(false).unwrap().0;
    assert_eq!(mgr.target_configs(&poll), vec![(0, "JF".to_owned())]);
    mgr.mark_applied(&poll);
    assert_eq!(mgr.snapshot_json()["sourceViews"]["VAREX"]["trainId"], 102);
    mgr.on_configuration_removed(0);
    assert_eq!(mgr.snapshot_for_config(0)["paused"], true);
    assert!(mgr.take_latest_for_poll(false).is_none());
}

#[test]
fn clearing_live_ring_keeps_displayed_exposure_identifiable() {
    let mgr = LiveStreamManager::default();
    mgr.push_test_train(Some(9001), one_plane("A", 1.));
    mgr.mark_applied(&mgr.source_frame(0, None).unwrap().0);
    let received = mgr.snapshot_json()["sourceViews"]["A"]["receivedMs"].clone();
    mgr.hold_config(0, true);
    mgr.clear_buffer();
    let snap = mgr.snapshot_json();
    let view = &snap["sourceViews"]["A"];
    assert_eq!(view["trainId"], 9001);
    assert_eq!(view["receivedMs"], received);
    assert_eq!(view["count"], 0);
    assert_eq!(view["evicted"], true);
    mgr.push_test_train(Some(9002), one_plane("A", 2.));
    assert!(mgr.capture_dark_for_config(0, 1).is_err());
    assert_eq!(mgr.snapshot_json()["sourceViews"]["A"]["unseen"], 1);
}

#[test]
fn linked_shots_keep_overlapping_varex_ids_and_both_paused_planes() {
    for offset in [-2i64, -1, 0, 1, 2] {
        let mgr = LiveStreamManager::default();
        mgr.set_config_source(0, Some("VAREX".into()));
        mgr.set_config_source(1, Some("JF".into()));
        for id in [100u64, 102] {
            mgr.push_test_train(
                Some(id.checked_add_signed(offset).unwrap()),
                one_plane("VAREX", id as f32),
            );
            mgr.push_test_train(Some(id), one_plane("JF", id as f32));
        }
        let (latest, idx, count) = mgr.poll_playback(false).unwrap();
        assert_eq!((idx, count), (1, 2));
        assert_eq!(latest.planes["JF"].data[0], 102.);
        assert_eq!(latest.planes["VAREX"].data[0], 102.);
        mgr.mark_applied(&latest);
        let (first, _, _) = mgr.playback_frame(0, Playback::Step(-1)).unwrap();
        assert_eq!(first.planes["JF"].data[0], 100.);
        assert_eq!(first.planes["VAREX"].data[0], 100.);
        mgr.mark_applied(&first);
        mgr.shared.lock().unwrap().max_frames = 4;
        for id in [120u64, 130] {
            mgr.push_test_train(Some(id), one_plane("JF", id as f32));
            mgr.push_test_train(
                Some(id.checked_add_signed(offset).unwrap()),
                one_plane("VAREX", id as f32),
            );
        }
        for cfg in 0..2 {
            assert_eq!(mgr.snapshot_for_config(cfg)["playbackView"]["index"], 1);
        }
        mgr.resume_config(Some(1));
        let last = mgr.playback_frame(1, Playback::Latest).unwrap().0;
        assert_eq!(last.planes["JF"].data[0], 130.);
        assert_eq!(last.planes["VAREX"].data[0], 130.);
    }
}

#[test]
fn reconnect_waits_for_exact_names_and_checks_all_shapes_before_routing() {
    let preset = json!({"endpoint":"tcp://localhost:4549","protocol":"karabo_bridge","socket_type":"SUB","topic":"","pulse_mode":"first","max_frames":50,"max_memory_mb":512,"linked":false,"sources":{"0":"A","1":"B"}});
    assert!(
        LiveStreamManager::from_project(&preset, 1)
            .project_preset()
            .is_none()
    );
    let mgr = LiveStreamManager::from_project(&preset, 2);
    let push = |key| {
        let mut st = mgr.shared.lock().unwrap();
        st.connected = true;
        st.active = true;
        st.preset_buffer_only = Some(false);
        st.push_train(DecodedTrain {
            train_id: Some(42),
            planes: one_plane(key, 2.),
            ..Default::default()
        });
    };
    push("A");
    push("Renamed");
    mgr.try_preset(0, 2, |_, _| Ok(()));
    assert!(mgr.snapshot_json()["awaitingSources"] == true);
    assert!(mgr.snapshot_json()["configSources"] == json!({}));
    push("B");
    mgr.try_preset(0, 2, |idx, _| {
        if idx == 1 {
            Err("wrong geometry".into())
        } else {
            Ok(())
        }
    });
    let state = mgr.snapshot_json();
    assert_eq!(state["error"], "wrong geometry");
    assert_eq!(state["configSources"], json!({}));
    assert_eq!(state["awaitingSources"], true);
    assert_eq!(state["playbackLinked"], false);
    assert_eq!(state["presetSources"], preset["sources"]);
    assert_eq!(state["checkingPreset"], false);
    assert_eq!(mgr.project_preset().unwrap()["sources"], preset["sources"]);
    mgr.assign_sources(
        0,
        [(0, "A".into()), (1, "Renamed".into())].into(),
        false,
        true,
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(mgr.is_held(0) && mgr.is_held(1));
    assert!(mgr.poll_playback(false).is_none());
    assert_eq!(
        mgr.snapshot_json()["configSources"],
        json!({"0":"A","1":"Renamed"})
    );
}

#[test]
fn discovery_never_routes_an_evicted_or_unconfirmed_source() {
    let mut mgr = LiveStreamManager::default();
    {
        let mut st = mgr.shared.lock().unwrap();
        st.connected = true;
        st.active = true;
        st.max_frames = 1;
        for (id, key) in [(1, "A"), (2, "B")] {
            st.push_train(DecodedTrain {
                train_id: Some(id),
                planes: one_plane(key, 1.),
                ..Default::default()
            });
        }
    }
    let mapping = [(0, "A".into()), (1, "B".into())].into();
    let err = mgr
        .assign_sources(0, mapping, false, false, |_, _| Ok(()))
        .unwrap_err();
    assert!(err.contains("buffered image from A"));
    let state = mgr.snapshot_json();
    assert_eq!(state["configSources"], json!({}));
    assert!(state["selectedSource"].is_null());
    assert_eq!(state["awaitingSources"], true);
    let stopped = mgr.disconnect(true);
    assert!(stopped["selectedSource"].is_null());
    assert_eq!(stopped["sources"], json!([]));
}

#[test]
fn reviewing_sources_does_not_replace_a_saved_mapping_or_start_playback() {
    let preset = json!({"endpoint":"tcp://localhost:4549","protocol":"karabo_bridge","socket_type":"SUB","topic":"","pulse_mode":"first","max_frames":50,"max_memory_mb":512,"linked":true,"sources":{"0":"A","1":"B"}});
    let mut mgr = LiveStreamManager::from_project(&preset, 2);
    {
        let mut st = mgr.shared.lock().unwrap();
        st.connected = true;
        st.active = true;
        st.preset_buffer_only = Some(false);
    }
    mgr.review_sources();
    mgr.try_preset(0, 2, |_, _| panic!("manual review must not auto-assign"));
    assert_eq!(mgr.snapshot_json()["checkingPreset"], false);
    assert_eq!(mgr.project_preset().unwrap(), preset);
    mgr.disconnect(true);
    assert_eq!(mgr.project_preset().unwrap(), preset);
}
