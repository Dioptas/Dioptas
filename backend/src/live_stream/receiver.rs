use super::*;
pub(super) fn receiver_loop(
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
                                    st.push_train(DecodedTrain {
                                        train_id,
                                        planes,
                                        ..Default::default()
                                    });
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
