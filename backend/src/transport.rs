//! Bounded local stdio and in-process transports for the native processor.
//! One command worker owns the mutable session. Bulk jobs lend immutable reader/
//! plan snapshots to scoped frame workers. Progress bypasses the command queue.
use crate::{
    Session,
    control::Control,
    metadata_products::CachedProducts,
    protocol::{
        EncodedPacket, MAX_REQUEST_BYTES, Reply, Request,
        command_contract::{CommandExecution, REQUEST_SIZE_ERROR, execution},
        decode_request,
    },
};
use serde_json::json;
use std::{
    backtrace::Backtrace,
    cell::RefCell,
    collections::VecDeque,
    io::{BufRead, Read, Write},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, Once,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const IN_PROCESS_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

thread_local! {
    static PANIC_DETAILS: RefCell<Option<String>> = const { RefCell::new(None) };
}
fn install_panic_report() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = PANIC_DETAILS.try_with(|details| {
                *details.borrow_mut() = Some(format!("{info}\n{}", Backtrace::force_capture()));
            });
            previous(info);
        }));
    });
}
// An internal panic is reported, but the possibly inconsistent session is
// never reused. Ordinary Result errors retain the session's existing rollback.
fn guarded(invoke: impl FnOnce() -> Reply) -> Result<Reply, Reply> {
    PANIC_DETAILS.with(|details| details.borrow_mut().take());
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(invoke)).map_err(|panic| {
        let message = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "Unknown native panic".into());
        let trace = PANIC_DETAILS.with(|details| details.borrow_mut().take());
        Reply::metadata(json!({"ok":false,"fatal":true,"errorKind":"internal",
            "error":format!("The native processor stopped after an internal error. Reopen the application.\n{message}"),
            "errorContext":{"panic":message,"nativeBacktrace":trace}}))
    })
}

/// Recover routing metadata without parsing/allocating an oversized payload.
/// Host requests put their id before payload. Other clients that omit an early
/// top-level id receive an uncorrelated id-0 rejection; the session still lives.
fn oversized_request_id(prefix: &[u8]) -> u64 {
    use serde::Deserializer;
    use serde::de::{IgnoredAny, MapAccess, Visitor};
    struct IdVisitor<'a>(&'a mut Option<u64>);
    impl<'de> Visitor<'de> for IdVisitor<'_> {
        type Value = ();
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a request object with an early id")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
            while let Some(key) = map.next_key::<String>()? {
                if key == "id" {
                    *self.0 = Some(map.next_value::<u64>()?);
                    return Ok(());
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }
    let mut id = None;
    let bounded = &prefix[..prefix.len().min(64 * 1024)];
    // Parsing may stop in a truncated payload. Only a structurally parsed
    // top-level id is retained; strings containing `"id":` cannot spoof it.
    let _ = serde_json::Deserializer::from_slice(bounded).deserialize_map(IdVisitor(&mut id));
    id.unwrap_or(0)
}

fn drain_request_line(input: &mut impl BufRead) -> std::io::Result<()> {
    loop {
        let bytes = input.fill_buf()?;
        let end = bytes.iter().position(|&b| b == b'\n');
        let consumed = end.map_or(bytes.len(), |index| index + 1);
        input.consume(consumed);
        if consumed == 0 || end.is_some() {
            return Ok(());
        }
    }
}

fn parse_and_validate_request(
    line: &[u8],
) -> Result<(Request, Option<CachedProducts>), (u64, Reply)> {
    if line.len() > MAX_REQUEST_BYTES {
        return Err((oversized_request_id(line), Reply::error(REQUEST_SIZE_ERROR)));
    }
    let (request, products) = decode_request(line).map_err(|error| {
        let id = serde_json::from_slice::<serde_json::Value>(line)
            .ok()
            .and_then(|v| v["id"].as_u64())
            .unwrap_or(0);
        (id, Reply::error(error))
    })?;
    if let Err(error) = request.validate() {
        return Err((request.id, Reply::error(error)));
    }
    Ok((request, products))
}

fn idle_progress_reply(running_cancellable: bool) -> Reply {
    Reply::metadata(json!({
        "ok": true,
        "progress": {
            "running": running_cancellable,
            "current": 0,
            "total": 1
        }
    }))
}

fn progress_reply_for(
    running: Option<&Arc<Control>>,
    pending: Option<&Arc<Control>>,
    running_cancellable: bool,
) -> Reply {
    running
        .or(pending)
        .map(|c| c.progress_reply())
        .unwrap_or_else(|| idle_progress_reply(running_cancellable))
}

fn cancel_reply_for(
    running: Option<&Arc<Control>>,
    pending: &VecDeque<Arc<Control>>,
    running_cancellable: bool,
) -> Reply {
    let mut cancelled_any = false;
    if let Some(control) = running {
        control.cancel();
        cancelled_any = true;
    }
    for control in pending {
        control.cancel();
        cancelled_any = true;
    }
    if cancelled_any || !running_cancellable {
        Reply::success()
    } else {
        Reply::error("The current native integration call cannot be interrupted.")
    }
}

pub fn serve(
    input: &mut impl BufRead,
    output: &mut (impl Write + Send),
    root: PathBuf,
) -> Result<(), String> {
    install_panic_report();
    let output = Mutex::new(output);
    let running = AtomicBool::new(false);
    let closing = AtomicBool::new(false);
    let active: Mutex<Option<Arc<Control>>> = Mutex::new(None);
    let pending_controls: Mutex<VecDeque<Arc<Control>>> = Mutex::new(VecDeque::new());
    let write = |id,
                 reply: Reply,
                 known: &[String],
                 products: Option<&CachedProducts>|
     -> Result<(), String> {
        let mut trace = crate::frame_trace::FrameTrace::new("packet", id);
        let packet = reply.packet_parts_with_products(id, known, products)?;
        trace.mark("encode response");
        let mut stream = output
            .lock()
            .map_err(|_| "Processing output lock failed.")?;
        let result = packet
            .write_to(&mut *stream)
            .and_then(|_| stream.flush())
            .map_err(|e| e.to_string());
        trace.mark("write and flush");
        result
    };
    thread::scope(|scope| {
        let (sender, receiver) =
            mpsc::sync_channel::<(Request, Option<CachedProducts>, Arc<Control>)>(16);
        let (ready_sender, ready_receiver) = mpsc::sync_channel::<()>(1);
        let worker_write = &write;
        let worker_running = &running;
        let worker_active = &active;
        let worker_pending = &pending_controls;
        let worker_closing = &closing;
        let worker = scope.spawn(move || -> Result<(), String> {
            let mut session = Session::new_with_transport(root, "stdio");
            let _ = ready_sender.send(());
            for (request, products, control) in receiver {
                // Readout/state requests must not appear to restart a completed
                // calibration while the user moves the mouse over the result.
                let cancellable = execution(&request.action) == CommandExecution::Cancellable;
                if cancellable {
                    worker_pending
                        .lock()
                        .unwrap()
                        .retain(|c| !Arc::ptr_eq(c, &control));
                    *worker_active.lock().unwrap() = Some(control.clone());
                    worker_running.store(true, Ordering::Release);
                    if worker_closing.load(Ordering::Acquire) {
                        control.cancel();
                    }
                } else {
                    worker_running.store(false, Ordering::Release);
                }
                let (reply, fatal) =
                    match guarded(|| session.invoke_controlled(&request, control.clone())) {
                        Ok(reply) => (reply, false),
                        Err(reply) => (reply, true),
                    };
                control.finish();
                {
                    let mut act = worker_active.lock().unwrap();
                    if act.as_ref().is_some_and(|c| Arc::ptr_eq(c, &control)) {
                        *act = None;
                    }
                }
                worker_running.store(false, Ordering::Release);
                worker_write(
                    request.id,
                    reply,
                    &request.cached_buffers,
                    products.as_ref(),
                )?;
                if fatal {
                    return Err("Native processing stopped after an internal error.".into());
                }
            }
            Ok(())
        });
        let result = (|| {
            ready_receiver.recv().map_err(|e| e.to_string())?;
            loop {
                let mut line = Vec::new();
                let n = input
                    .take((MAX_REQUEST_BYTES + 1) as u64)
                    .read_until(b'\n', &mut line)
                    .map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                if n > MAX_REQUEST_BYTES {
                    // Discard only this newline-delimited frame, never the
                    // scientific session. Keep memory bounded while draining.
                    let id = oversized_request_id(&line);
                    if line.last() != Some(&b'\n') {
                        drain_request_line(input).map_err(|e| e.to_string())?;
                    }
                    write(id, Reply::error(REQUEST_SIZE_ERROR), &[], None)?;
                    continue;
                }
                let (request, products) = match parse_and_validate_request(&line) {
                    Ok(decoded) => decoded,
                    Err((id, reply)) => {
                        write(id, reply, &[], None)?;
                        continue;
                    }
                };
                match request.action.as_str() {
                    "progress" => {
                        let act = active.lock().unwrap().clone();
                        let pend = pending_controls.lock().unwrap().front().cloned();
                        let reply = progress_reply_for(
                            act.as_ref(),
                            pend.as_ref(),
                            running.load(Ordering::Acquire),
                        );
                        write(request.id, reply, &[], None)?;
                    }
                    "cancel_refinement" => {
                        let act = active.lock().unwrap().clone();
                        let pend = pending_controls.lock().unwrap();
                        let reply =
                            cancel_reply_for(act.as_ref(), &pend, running.load(Ordering::Acquire));
                        drop(pend);
                        write(request.id, reply, &[], None)?;
                    }
                    _ => {
                        let control = Arc::new(Control::default());
                        let cancellable =
                            execution(&request.action) == CommandExecution::Cancellable;
                        if cancellable {
                            control.publish(json!({"running":true,"current":0,"total":1,"label":"Waiting for processing"}));
                            pending_controls.lock().unwrap().push_back(control.clone());
                        }
                        match sender.try_send((request, products, control)) {
                            Ok(()) => {}
                            Err(mpsc::TrySendError::Full((request, _, control))) => {
                                if cancellable {
                                    pending_controls
                                        .lock()
                                        .unwrap()
                                        .retain(|c| !Arc::ptr_eq(c, &control));
                                }
                                write(
                                    request.id,
                                    Reply::error("Native processing queue is full."),
                                    &[],
                                    None,
                                )?;
                            }
                            Err(mpsc::TrySendError::Disconnected(_)) => {
                                return Err("Native processing worker disconnected.".into());
                            }
                        }
                    }
                }
            }
            Ok(())
        })();
        closing.store(true, Ordering::Release);
        {
            if let Some(control) = active.lock().unwrap().as_ref() {
                control.cancel();
            }
            for control in pending_controls.lock().unwrap().iter() {
                control.cancel();
            }
        }
        drop(sender);
        let finished = worker
            .join()
            .map_err(|_| "Native processing worker panicked.".to_string())?;
        result.and(finished)
    })
}

type ReplyCallback = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;
pub type PacketReplyCallback = Box<dyn FnOnce(Result<EncodedPacket, String>) + Send>;

enum InProcMsg {
    Request {
        request: Request,
        products: Option<CachedProducts>,
        control: Arc<Control>,
        on_reply: PacketReplyCallback,
    },
}

struct InProcState {
    sender: Option<mpsc::SyncSender<InProcMsg>>,
    closing: bool,
    finished: bool,
    running_cancellable: bool,
    running: Option<Arc<Control>>,
    pending: VecDeque<Arc<Control>>,
}

struct InProcShared {
    state: Mutex<InProcState>,
    done_cv: Condvar,
    alive: AtomicBool,
}

struct AliveGuard {
    shared: Arc<InProcShared>,
}

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.shared.alive.store(false, Ordering::Release);
        if let Ok(mut st) = self.shared.state.lock() {
            st.sender = None;
            st.running = None;
            st.running_cancellable = false;
            st.pending.clear();
            st.finished = true;
            self.shared.done_cv.notify_all();
        }
    }
}

/// Dedicated single-session native processing worker hosted directly inside
/// `dioptas-web`, bypassing the Unix pipe transfer for 33–42 MiB rasters while
/// preserving exact wire packet framing, limits, cancellation, and panic isolation.
pub struct InProcessProcessor {
    shared: Arc<InProcShared>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl InProcessProcessor {
    pub fn spawn(root: PathBuf) -> Result<Self, String> {
        install_panic_report();
        let (sender, receiver) = mpsc::sync_channel::<InProcMsg>(16);
        let shared = Arc::new(InProcShared {
            state: Mutex::new(InProcState {
                sender: Some(sender),
                closing: false,
                finished: false,
                running_cancellable: false,
                running: None,
                pending: VecDeque::new(),
            }),
            done_cv: Condvar::new(),
            alive: AtomicBool::new(true),
        });

        let w_shared = shared.clone();
        let handle = thread::Builder::new()
            .name("dioptas-inproc".into())
            .spawn(move || {
                // Ensure `alive = false` and `finished = true` even if a panic
                // escapes outside `guarded()` (e.g. session construction,
                // encoding, or reply callback).
                let _guard = AliveGuard {
                    shared: w_shared.clone(),
                };
                let mut session = Session::new_with_transport(root, "in-process");
                for InProcMsg::Request {
                    request,
                    products,
                    control,
                    on_reply,
                } in receiver
                {
                    let cancellable = execution(&request.action) == CommandExecution::Cancellable;
                    let should_abort = {
                        let mut st = w_shared.state.lock().unwrap_or_else(|e| e.into_inner());
                        if cancellable {
                            st.pending.retain(|c| !Arc::ptr_eq(c, &control));
                        }
                        if st.closing {
                            true
                        } else {
                            st.running_cancellable = cancellable;
                            st.running = if cancellable {
                                Some(control.clone())
                            } else {
                                None
                            };
                            false
                        }
                    };
                    if should_abort {
                        control.cancel();
                        control.finish();
                        on_reply(Err("Processor is shutting down.".into()));
                        continue;
                    }
                    let (reply, fatal) =
                        match guarded(|| session.invoke_controlled(&request, control.clone())) {
                            Ok(reply) => (reply, false),
                            Err(reply) => (reply, true),
                        };
                    control.finish();
                    {
                        let mut st = w_shared.state.lock().unwrap_or_else(|e| e.into_inner());
                        if st
                            .running
                            .as_ref()
                            .is_some_and(|c| Arc::ptr_eq(c, &control))
                        {
                            st.running = None;
                        }
                        st.running_cancellable = false;
                    }
                    let encoded = reply
                        .packet_parts_with_products(
                            request.id,
                            &request.cached_buffers,
                            products.as_ref(),
                        )
                        .and_then(|parts| parts.try_into_encoded());
                    if fatal {
                        w_shared.alive.store(false, Ordering::Release);
                    }
                    on_reply(encoded);
                    if fatal {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Cannot spawn in-process processor thread: {e}"))?;

        Ok(Self {
            shared,
            worker: Mutex::new(Some(handle)),
        })
    }

    pub fn is_alive(&self) -> bool {
        if !self.shared.alive.load(Ordering::Acquire) {
            return false;
        }
        let closing = self
            .shared
            .state
            .lock()
            .map(|st| st.closing)
            .unwrap_or(true);
        if closing {
            return false;
        }
        if let Ok(guard) = self.worker.lock()
            && guard.as_ref().is_some_and(|h| h.is_finished())
        {
            return false;
        }
        true
    }

    pub fn submit(&self, request_line: &[u8], on_reply: ReplyCallback) {
        self.submit_packet(
            request_line,
            Box::new(move |res| {
                on_reply(res.and_then(|pkt| pkt.try_to_vec()));
            }),
        );
    }

    pub fn submit_packet(&self, request_line: &[u8], on_reply: PacketReplyCallback) {
        let send_encoded = |id: u64, reply: Reply, cb: PacketReplyCallback| {
            let encoded = reply
                .packet_parts_with_products(id, &[], None)
                .and_then(|parts| parts.try_into_encoded());
            cb(encoded);
        };
        let (request, products) = match parse_and_validate_request(request_line) {
            Ok(decoded) => decoded,
            Err((id, reply)) => {
                send_encoded(id, reply, on_reply);
                return;
            }
        };
        match request.action.as_str() {
            "progress" => {
                let st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let reply = progress_reply_for(
                    st.running.as_ref(),
                    st.pending.front(),
                    st.running_cancellable,
                );
                drop(st);
                send_encoded(request.id, reply, on_reply);
            }
            "cancel_refinement" => {
                let st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                let reply =
                    cancel_reply_for(st.running.as_ref(), &st.pending, st.running_cancellable);
                drop(st);
                send_encoded(request.id, reply, on_reply);
            }
            _ => {
                let control = Arc::new(Control::default());
                let cancellable = execution(&request.action) == CommandExecution::Cancellable;
                if cancellable {
                    control.publish(json!({
                        "running": true,
                        "current": 0,
                        "total": 1,
                        "label": "Waiting for processing"
                    }));
                }
                // Serialize admission, pending-control publication, and shutdown
                // through the same state mutex so close()/cancel() can never race
                // past a cloned sender or miss a queued cancellable command.
                enum SendErr {
                    Closed(PacketReplyCallback),
                    Channel(mpsc::TrySendError<InProcMsg>),
                }
                let send_res = {
                    let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    if st.closing || st.sender.is_none() {
                        Err(SendErr::Closed(on_reply))
                    } else {
                        if cancellable {
                            st.pending.push_back(control.clone());
                        }
                        let tx = st.sender.as_ref().unwrap();
                        match tx.try_send(InProcMsg::Request {
                            request,
                            products,
                            control,
                            on_reply,
                        }) {
                            Ok(()) => Ok(()),
                            Err(err) => {
                                if cancellable {
                                    let ctrl_ref = match &err {
                                        mpsc::TrySendError::Full(InProcMsg::Request {
                                            control,
                                            ..
                                        })
                                        | mpsc::TrySendError::Disconnected(InProcMsg::Request {
                                            control,
                                            ..
                                        }) => control,
                                    };
                                    st.pending.retain(|c| !Arc::ptr_eq(c, ctrl_ref));
                                }
                                Err(SendErr::Channel(err))
                            }
                        }
                    }
                };
                match send_res {
                    Ok(()) => {}
                    Err(SendErr::Closed(cb)) => {
                        cb(Err("Processor connection is closed".into()));
                    }
                    Err(SendErr::Channel(mpsc::TrySendError::Full(InProcMsg::Request {
                        request,
                        on_reply,
                        ..
                    }))) => {
                        send_encoded(
                            request.id,
                            Reply::error("Native processing queue is full."),
                            on_reply,
                        );
                    }
                    Err(SendErr::Channel(mpsc::TrySendError::Disconnected(
                        InProcMsg::Request { on_reply, .. },
                    ))) => {
                        on_reply(Err("Native processing worker disconnected.".into()));
                    }
                }
            }
        }
    }

    pub fn close(&self) {
        let finished = {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.closing {
                st.closing = true;
                st.sender = None;
                if let Some(control) = st.running.as_ref() {
                    control.cancel();
                }
                for control in &st.pending {
                    control.cancel();
                }
            }
            let deadline = Instant::now() + IN_PROCESS_CLOSE_TIMEOUT;
            while !st.finished {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next_st, wait_res) = self
                    .shared
                    .done_cv
                    .wait_timeout(st, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                st = next_st;
                if wait_res.timed_out() && !st.finished {
                    break;
                }
            }
            st.finished
        };
        self.shared.alive.store(false, Ordering::Release);
        if finished
            && let Ok(mut guard) = self.worker.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for InProcessProcessor {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod in_process_tests {
    use super::*;

    #[test]
    fn in_process_processor_roundtrip_progress_and_oversized_rejection() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let proc = InProcessProcessor::spawn(root).expect("spawn in-process processor");
        assert!(proc.is_alive());

        let call = |line: &[u8]| -> serde_json::Value {
            let (tx, rx) = mpsc::channel();
            proc.submit(
                line,
                Box::new(move |r| {
                    let _ = tx.send(r);
                }),
            );
            let bytes = rx.recv().unwrap().unwrap();
            let hlen = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
            serde_json::from_slice(&bytes[4..4 + hlen]).unwrap()
        };

        let host = call(br#"{"id":0,"action":"__host__"}"#);
        assert_eq!(host["result"]["ok"], true);
        assert_eq!(host["result"]["transport"], "in-process");

        let st = call(br#"{"id":1,"action":"state"}"#);
        assert_eq!(st["id"], 1);
        assert_eq!(st["result"]["ok"], true);

        let prog = call(br#"{"id":2,"action":"progress"}"#);
        assert_eq!(prog["id"], 2);
        assert_eq!(prog["result"]["ok"], true);

        let cancel = call(br#"{"id":3,"action":"cancel_refinement"}"#);
        assert_eq!(cancel["id"], 3);
        assert_eq!(cancel["result"]["ok"], true);

        let mut big =
            br#"{"id":4,"action":"integration_save_pattern","payload":{"svg_data":""#.to_vec();
        big.resize(big.len() + MAX_REQUEST_BYTES, b'x');
        big.extend_from_slice(br#""}}"#);
        let rej = call(&big);
        assert_eq!(rej["id"], 4);
        assert_eq!(rej["result"]["ok"], false);
        assert_eq!(rej["result"]["error"], REQUEST_SIZE_ERROR);

        proc.close();
        assert!(!proc.is_alive());
        let (tx, rx) = mpsc::channel();
        proc.submit(
            br#"{"id":5,"action":"state"}"#,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        assert!(rx.recv().unwrap().is_err());
    }

    #[test]
    fn in_process_processor_marks_dead_on_callback_panic() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let proc = InProcessProcessor::spawn(root).expect("spawn in-process processor");
        assert!(proc.is_alive());

        let (done_tx, done_rx) = mpsc::channel();
        proc.submit(
            br#"{"id":1,"action":"state"}"#,
            Box::new(move |_| {
                let _ = done_tx.send(());
                panic!("simulated reply callback panic");
            }),
        );
        done_rx.recv().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while proc.is_alive() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!proc.is_alive());
        proc.close();
    }

    #[test]
    fn in_process_processor_cancels_queued_commands_and_closes_bounded() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let proc = InProcessProcessor::spawn(root).expect("spawn in-process processor");
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (reply2_tx, reply2_rx) = mpsc::channel();

        // Block the worker inside request 1's reply callback.
        proc.submit(
            br#"{"id":1,"action":"state"}"#,
            Box::new(move |_| {
                let _ = started_tx.send(());
                let _ = release_rx.recv();
            }),
        );
        started_rx.recv().unwrap();

        // Queue request 2 while worker is occupied.
        proc.submit(
            br#"{"id":2,"action":"state"}"#,
            Box::new(move |r| {
                let _ = reply2_tx.send(r);
            }),
        );

        // close() must return bounded even while request 1's callback is stuck.
        let t0 = Instant::now();
        proc.close();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert!(!proc.is_alive());

        // Release request 1's callback and confirm queued request 2 was aborted without executing.
        let _ = release_tx.send(());
        let r2 = reply2_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(r2.is_err());
    }

    #[test]
    fn cancel_reply_cancels_both_running_and_pending_controls() {
        let running = Arc::new(Control::default());
        let p1 = Arc::new(Control::default());
        let p2 = Arc::new(Control::default());
        let mut pending = VecDeque::new();
        pending.push_back(p1.clone());
        pending.push_back(p2.clone());
        let reply = cancel_reply_for(Some(&running), &pending, true);
        assert_eq!(reply.result["ok"], true);
        assert!(running.check().is_err());
        assert!(p1.check().is_err());
        assert!(p2.check().is_err());
    }
}

#[cfg(test)]
mod panic_tests {
    use super::*;
    #[test]
    fn native_panic_returns_fatal_diagnostics_instead_of_losing_the_pending_reply() {
        install_panic_report();
        let reply = guarded(|| panic!("test native failure")).err().unwrap();
        assert_eq!(reply.result["fatal"], true);
        assert_eq!(reply.result["errorKind"], "internal");
        assert!(
            reply.result["errorContext"]["nativeBacktrace"]
                .as_str()
                .unwrap()
                .contains("test native failure")
        );
        assert!(reply.encode(42, &[]).unwrap().len() > 4);
        assert_eq!(guarded(Reply::success).ok().unwrap().result["ok"], true);
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use serde_json::Value;
    use std::{collections::HashMap, io::Cursor};

    #[test]
    fn oversized_frame_rejection_preserves_the_unsaved_session_and_next_request() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut input = serde_json::to_vec(&json!({"id":1,"action":"configuration",
            "payload":{"operation":"rename","name":"Unsaved configuration"}}))
        .unwrap();
        input.extend_from_slice(
            b"\n{\"id\":2,\"action\":\"integration_save_pattern\",\"payload\":{\"svg_data\":\"",
        );
        input.resize(input.len() + MAX_REQUEST_BYTES, b'x');
        input.extend_from_slice(b"\"}}\n{\"id\":3,\"action\":\"state\"}\n");
        let mut output = Vec::new();
        serve(&mut Cursor::new(input), &mut output, root).unwrap();
        let mut packets = HashMap::<u64, Value>::new();
        let mut offset = 0;
        while offset < output.len() {
            let length =
                u32::from_le_bytes(output[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;
            let header: Value = serde_json::from_slice(&output[offset..offset + length]).unwrap();
            offset += length;
            offset += header["buffers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|buffer| buffer["length"].as_u64().unwrap() as usize)
                .sum::<usize>();
            packets.insert(header["id"].as_u64().unwrap(), header["result"].clone());
        }
        assert_eq!(packets.len(), 3);
        assert_eq!(packets[&1]["ok"], true);
        assert_eq!(packets[&2]["ok"], false);
        assert_eq!(packets[&2]["error"], REQUEST_SIZE_ERROR);
        assert_eq!(packets[&3]["ok"], true);
        assert_eq!(packets[&3]["state"], packets[&1]["state"]);
        assert_eq!(
            packets[&3]["state"]["configurationLabels"][0],
            "Unsaved configuration"
        );
    }

    #[test]
    fn oversized_id_recovery_is_structural_and_bounded() {
        assert_eq!(
            oversized_request_id(br#"{"id":17,"payload":{"text":"unfinished"#),
            17
        );
        assert_eq!(
            oversized_request_id(br#"{"payload":{"id":42},"id":18,"extra":"unfinished"#),
            18
        );
        assert_eq!(
            oversized_request_id(br#"{"payload":{"text":"\"id\":42"},"id":19,"extra":"unfinished"#),
            19
        );
        assert_eq!(oversized_request_id(br#"{"payload":{"id":42}"#), 0);
        assert_eq!(oversized_request_id(br#"{"id":-1,"payload":{}"#), 0);
        let mut late = br#"{"padding":""#.to_vec();
        late.resize(late.len() + 64 * 1024, b'x');
        late.extend_from_slice(br#"","id":20}"#);
        assert_eq!(oversized_request_id(&late), 0);
    }

    #[test]
    fn draining_a_frame_does_not_consume_the_next_one() {
        let mut input = std::io::BufReader::with_capacity(3, Cursor::new(b"tail\nnext\n"));
        drain_request_line(&mut input).unwrap();
        let mut next = String::new();
        input.read_line(&mut next).unwrap();
        assert_eq!(next, "next\n");
        drain_request_line(&mut Cursor::new(b"unterminated")).unwrap();
    }
}
