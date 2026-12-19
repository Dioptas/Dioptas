//! Optional EXtra-data worker bridge for `dioptas-web` (JupyterLab / EuXFEL only).

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct EuxfelConfig {
    pub python: Option<PathBuf>,
    pub worker_script: Option<PathBuf>,
    pub enabled: bool,
}

impl EuxfelConfig {
    pub fn detect(
        explicit_python: Option<PathBuf>,
        explicit_worker: Option<PathBuf>,
        force_enable: bool,
        source_root: &Path,
    ) -> Self {
        let python = explicit_python
            .or_else(|| std::env::var_os("DIOPTAS_EUXFEL_PYTHON").map(PathBuf::from));
        let worker_script = explicit_worker
            .or_else(|| std::env::var_os("DIOPTAS_EUXFEL_WORKER").map(PathBuf::from))
            .or_else(|| {
                let candidate = source_root
                    .join("jupyter")
                    .join("dioptas_jupyter")
                    .join("euxfel_worker.py");
                candidate.is_file().then_some(candidate)
            });

        let enabled = if force_enable {
            python.is_some() && worker_script.as_ref().is_some_and(|p| p.is_file())
        } else if let (Some(py), Some(script)) = (&python, &worker_script)
            && script.is_file()
        {
            probe_extra_data(py, script)
        } else {
            false
        };

        Self {
            python,
            worker_script,
            enabled,
        }
    }
}

fn probe_extra_data(python: &Path, script: &Path) -> bool {
    let Ok(mut child) = Command::new(python)
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, r#"{{"op":"probe"}}"#);
    }
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let (tx, rx) = mpsc::channel::<bool>();
    thread::spawn(move || {
        let mut line = String::new();
        let available = BufReader::new(stdout)
            .read_line(&mut line)
            .ok()
            .and_then(|_| serde_json::from_str::<Value>(&line).ok())
            .and_then(|val| val["available"].as_bool())
            .unwrap_or(false);
        let _ = tx.send(available);
    });
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(available) => {
            let _ = child.wait();
            available
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            false
        }
    }
}

pub struct EuxfelWorker {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl EuxfelWorker {
    pub fn spawn(config: &EuxfelConfig) -> Result<Self, String> {
        let python = config
            .python
            .as_ref()
            .ok_or("EuXFEL Python interpreter is not configured.")?;
        let script = config
            .worker_script
            .as_ref()
            .ok_or("EuXFEL worker script is not configured.")?;
        let mut cmd = Command::new(python);
        cmd.arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if config.enabled {
            cmd.env("DIOPTAS_EUXFEL_ENABLE", "1");
        }
        let mut child = dioptas_backend::child_process::spawn_in_process_group(cmd)
            .map_err(|e| format!("Cannot start EXtra-data worker: {e}"))?;
        let stdin = child.stdin.take().ok_or("Missing worker stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("Missing worker stdout")?);
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
        })
    }

    pub fn call(&mut self, request: &Value) -> Result<Value, String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or("EXtra-data worker stdin is closed.")?;
        let line = serde_json::to_string(request).map_err(|e| e.to_string())?;
        writeln!(stdin, "{line}").map_err(|e| format!("EXtra-data write failed: {e}"))?;
        stdin
            .flush()
            .map_err(|e| format!("EXtra-data flush failed: {e}"))?;
        let mut reply = String::new();
        let n = self
            .stdout
            .read_line(&mut reply)
            .map_err(|e| format!("EXtra-data read failed: {e}"))?;
        if n == 0 {
            return Err("EXtra-data worker exited unexpectedly.".into());
        }
        serde_json::from_str(&reply).map_err(|e| format!("Invalid EXtra-data reply: {e}"))
    }
}

impl Drop for EuxfelWorker {
    fn drop(&mut self) {
        // Close stdin first so Python's `finally: session.cleanup()` removes `/dev/shm` temp files.
        let _ = self.stdin.take();
        for _ in 0..16 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        // Send SIGTERM to the worker's entire process group before SIGKILL on Unix
        // so blocked GPFS reads and companion children invoke cleanup and exit cleanly.
        #[cfg(unix)]
        {
            let pid = self.child.id();
            dioptas_backend::child_process::signal_process_group(pid, true);
            for _ in 0..12 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
            dioptas_backend::child_process::signal_process_group(pid, false);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone, Debug)]
pub struct ActiveEuxfel {
    pub display_path: String,
    pub selected_source: String,
    pub frame: usize,
    pub frames: usize,
}

#[derive(Clone, Debug)]
struct ConfigEuxfel {
    active: ActiveEuxfel,
    meta: Value,
    suspended: bool,
}

struct BridgeState {
    generation: u64,
    topology_generation: u64,
    selected_config: usize,
    config_count: usize,
    configs: HashMap<usize, ConfigEuxfel>,
    worker_hydrated: bool,
    latest_cache: Option<Value>,
    cache_seq: u64,
}

pub struct EuxfelSessionBridge {
    config: EuxfelConfig,
    root: Option<PathBuf>,
    worker: Mutex<Option<EuxfelWorker>>,
    prefetch_worker: Mutex<Option<EuxfelWorker>>,
    worker_alive: AtomicBool,
    prefetch_gen: AtomicU64,
    state: Mutex<BridgeState>,
    /// Serializes (worker frame write -> processor open_external_frame) and local file opens per WS session.
    pub step_lock: tokio::sync::Mutex<()>,
    /// Held for writing only while `run_euxfel_step` temporarily selects a companion
    /// configuration in `dioptas-processor`. Read-only config-dependent commands
    /// (such as `pixel` hover) take a read guard so they never observe a companion
    /// detector while staying unblocked during slow GPFS worker reads.
    pub config_swap_lock: tokio::sync::RwLock<()>,
}

impl EuxfelSessionBridge {
    pub fn new(config: EuxfelConfig, root: Option<PathBuf>) -> Self {
        Self {
            config,
            root,
            worker: Mutex::new(None),
            prefetch_worker: Mutex::new(None),
            worker_alive: AtomicBool::new(false),
            prefetch_gen: AtomicU64::new(1),
            state: Mutex::new(BridgeState {
                generation: 1,
                topology_generation: 1,
                selected_config: 0,
                config_count: 1,
                configs: HashMap::new(),
                worker_hydrated: true,
                latest_cache: None,
                cache_seq: 0,
            }),
            step_lock: tokio::sync::Mutex::new(()),
            config_swap_lock: tokio::sync::RwLock::new(()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn has_worker(&self) -> bool {
        self.worker_alive.load(Ordering::Acquire)
    }

    pub fn has_any_config(&self) -> bool {
        !self.state.lock().unwrap().configs.is_empty()
    }

    pub fn bump_prefetch_gen(&self) -> u64 {
        self.prefetch_gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn prefetch_gen(&self) -> u64 {
        self.prefetch_gen.load(Ordering::Acquire)
    }

    /// Build a compact settings snapshot of the active configuration and any
    /// companion configurations so a dedicated background prefetch worker can
    /// warm the shared disk cache for upcoming runs without locking `self.worker`.
    pub fn prefetch_run_context(&self, active_cfg: usize) -> Option<Value> {
        let guard = self.state.lock().unwrap();
        let active = guard.configs.get(&active_cfg).filter(|c| !c.suspended)?;
        let extract = |cfg: &ConfigEuxfel| -> Value {
            json!({
                "source": cfg.active.selected_source,
                "data": cfg.meta.get("data").and_then(Value::as_str).unwrap_or("all"),
                "detectorLock": cfg.meta.get("detectorLock").and_then(Value::as_bool).unwrap_or(true),
                "pulsePicker": cfg.meta.get("pulsePicker").cloned().unwrap_or(Value::Null),
                "autoDark": cfg.meta.get("autoDark").cloned().unwrap_or(Value::Null),
                "pulseMode": cfg.meta.get("pulseMode").and_then(Value::as_str).unwrap_or("step"),
                "averageRun": cfg.meta.get("averageRun").and_then(Value::as_bool).unwrap_or(false),
                "lockedLabel": cfg.meta.get("lockedLabel").and_then(Value::as_str).unwrap_or(""),
                "lockedCalibrated": cfg.meta.get("lockedCalibrated").and_then(Value::as_bool).unwrap_or(false),
            })
        };
        let mut companions = Vec::new();
        let mut indices: Vec<usize> = guard
            .configs
            .keys()
            .copied()
            .filter(|&i| i != active_cfg)
            .collect();
        indices.sort_unstable();
        for idx in indices {
            if let Some(cfg) = guard.configs.get(&idx).filter(|c| !c.suspended) {
                let mut entry = extract(cfg);
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("configIndex".into(), json!(idx));
                }
                companions.push(entry);
            }
        }
        let mut ctx = extract(active);
        if let Some(obj) = ctx.as_object_mut() {
            obj.insert("companions".into(), Value::Array(companions));
        }
        Some(ctx)
    }

    /// Execute a low-priority in-run frame prefetch on the main worker only when
    /// it is idle (`try_lock`), so user clicks are never delayed.
    pub fn call_prefetch(&self, expected_prefetch_gen: u64, mut request: Value) -> Option<Value> {
        if self.prefetch_gen.load(Ordering::Acquire) != expected_prefetch_gen || !self.has_worker()
        {
            return None;
        }
        if let Some(root) = &self.root
            && let Some(obj) = request.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
        let Ok(mut guard) = self.worker.try_lock() else {
            return None;
        };
        if self.prefetch_gen.load(Ordering::Acquire) != expected_prefetch_gen {
            return None;
        }
        let worker = guard.as_mut()?;
        let reply = match worker.call(&request) {
            Ok(v) => v,
            Err(_) => {
                *guard = None;
                self.worker_alive.store(false, Ordering::Release);
                let mut st = self.state.lock().unwrap();
                if !st.configs.is_empty() {
                    st.worker_hydrated = false;
                }
                return None;
            }
        };
        drop(guard);
        if let Some(cache) = reply.get("cache").filter(|v| v.is_object()).cloned() {
            let _ = self.update_cache_stats(cache);
        }
        Some(reply)
    }

    /// Execute a run prefetch on a dedicated background worker process so slow
    /// GPFS `extra_data.open_run()` calls never hold `self.worker` or `step_lock`
    /// and never block user clicks (e.g. stepping back to a cached run).
    pub fn call_prefetch_run(
        &self,
        expected_prefetch_gen: u64,
        mut request: Value,
    ) -> Option<Value> {
        if !self.config.enabled
            || self.prefetch_gen.load(Ordering::Acquire) != expected_prefetch_gen
        {
            return None;
        }
        if let Some(root) = &self.root
            && let Some(obj) = request.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
        let mut guard = self.prefetch_worker.lock().unwrap();
        if self.prefetch_gen.load(Ordering::Acquire) != expected_prefetch_gen {
            return None;
        }
        if guard.is_none() {
            match EuxfelWorker::spawn(&self.config) {
                Ok(w) => *guard = Some(w),
                Err(_) => return None,
            }
        }
        let worker = guard.as_mut()?;
        match worker.call(&request) {
            Ok(v) => Some(v),
            Err(_) => {
                *guard = None;
                None
            }
        }
    }

    pub fn recovery_snapshot(&self) -> Option<Value> {
        let guard = self.state.lock().unwrap();
        if guard.configs.is_empty() {
            return None;
        }
        let build = |strip_sibling_runs: bool, strip_extra_lists: bool| -> Value {
            let mut configs = serde_json::Map::new();
            for (&idx, cfg) in &guard.configs {
                let locked_calibrated = cfg
                    .meta
                    .get("sources")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find(|s| {
                            s.get("dataset").and_then(Value::as_str)
                                == Some(cfg.active.selected_source.as_str())
                        })
                    })
                    .and_then(|s| s.get("calibrated"))
                    .and_then(Value::as_bool)
                    .or_else(|| cfg.meta.get("lockedCalibrated").and_then(Value::as_bool));
                let mut meta = cfg.meta.clone();
                if let Some(obj) = meta.as_object_mut() {
                    obj.remove("companionWarnings");
                    obj.remove("cache");
                    if let Some(cal) = locked_calibrated {
                        obj.insert("lockedCalibrated".into(), json!(cal));
                    }
                    if strip_sibling_runs {
                        obj.insert("siblingRuns".into(), json!([]));
                    }
                    if strip_extra_lists {
                        obj.insert("pulsePickerChannels".into(), json!([]));
                        obj.insert("sources".into(), json!([]));
                    }
                }
                configs.insert(
                    idx.to_string(),
                    json!({
                        "active": {
                            "displayPath": cfg.active.display_path,
                            "selectedSource": cfg.active.selected_source,
                            "frame": cfg.active.frame,
                            "frames": cfg.active.frames,
                        },
                        "meta": meta,
                    }),
                );
            }
            json!({
                "version": 1,
                "selectedConfig": guard.selected_config,
                "configCount": guard.config_count,
                "configs": Value::Object(configs),
            })
        };
        let snap = build(false, false);
        if snap.to_string().len() <= 160 * 1024 {
            return Some(snap);
        }
        let compact = build(true, false);
        if compact.to_string().len() <= 180 * 1024 {
            return Some(compact);
        }
        let minimal = build(true, true);
        if minimal.to_string().len() <= 200 * 1024 {
            Some(minimal)
        } else {
            None
        }
    }

    pub fn restore_recovery_snapshot(&self, snapshot: &Value) -> bool {
        let parsed = parse_snapshot_configs(snapshot, MAX_CONFIG_INDEX);
        if parsed.is_empty() {
            return false;
        }
        let max_idx = parsed.keys().copied().max().unwrap_or(0);
        let min_count = max_idx.saturating_add(1);
        let config_count = snapshot
            .get("configCount")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .map(|v| v.min(MAX_CONFIG_INDEX))
            .unwrap_or(min_count)
            .max(min_count)
            .max(1);
        let selected_config = snapshot
            .get("selectedConfig")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0)
            .min(config_count - 1);
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.topology_generation = guard.topology_generation.wrapping_add(1);
        guard.selected_config = selected_config;
        guard.config_count = config_count;
        guard.configs = parsed;
        guard.worker_hydrated = false;
        true
    }

    /// Parse, verify filesystem/root accessibility off-lock, and atomically commit
    /// EuXFEL metadata restored from a user-saved `.dio` project (or legacy processor
    /// state fallback). Returns the active configuration's metadata if accessible.
    pub fn restore_project_checked(
        &self,
        expected_gen: u64,
        project_euxfel: Option<&Value>,
        processor_state: Option<&Value>,
        active_after: usize,
        count_after: usize,
    ) -> Option<Value> {
        let clamped_count = count_after.clamp(1, MAX_CONFIG_INDEX);
        let clamped_active = active_after.min(clamped_count - 1);

        let mut candidates = project_euxfel
            .map(|snap| parse_snapshot_configs(snap, clamped_count))
            .unwrap_or_default();

        if !candidates.is_empty() {
            // Re-enable `hasNextRun` / `hasPrevRun` hints so colleagues opening the project
            // later (after new runs were recorded) can step immediately without stale bounds.
            for cfg in candidates.values_mut() {
                if let Some(obj) = cfg.meta.as_object_mut()
                    && let Some(run) = obj.get("run").and_then(Value::as_u64)
                    && run > 0
                {
                    obj.insert("hasNextRun".into(), json!(true));
                    obj.insert("hasPrevRun".into(), json!(run > 1));
                }
            }
        } else if let Some(st) = processor_state
            && let Some((idx, _, cfg)) = parse_processor_state_config(st, clamped_count)
        {
            candidates.insert(idx, cfg);
        }

        if candidates.is_empty() {
            return None;
        }

        let root = self.root.as_deref();
        let mut proposal_cache = HashMap::new();
        let verified: HashMap<usize, ConfigEuxfel> = candidates
            .into_iter()
            .filter(|(_, cfg)| {
                can_access_euxfel_config(&cfg.active, &cfg.meta, root, &mut proposal_cache)
            })
            .collect();

        if verified.is_empty() {
            return None;
        }

        let mut guard = self.state.lock().unwrap();
        if guard.generation != expected_gen {
            return None;
        }
        guard.generation = guard.generation.wrapping_add(1);
        guard.topology_generation = guard.topology_generation.wrapping_add(1);
        guard.selected_config = clamped_active;
        guard.config_count = clamped_count;
        guard.configs = verified;
        guard.worker_hydrated = false;
        guard.configs.get(&clamped_active).map(|c| c.meta.clone())
    }

    /// Verify that the current user/process can actually read the restored EuXFEL
    /// experiment(s) (and stays within `--root` when configured), pruning any
    /// inaccessible configs so a restored session never shows a broken EuXFEL bar.
    pub fn prune_inaccessible_restored_configs(&self) -> bool {
        let (expected_gen, candidates): (u64, Vec<(usize, ActiveEuxfel, Value)>) = {
            let guard = self.state.lock().unwrap();
            (
                guard.generation,
                guard
                    .configs
                    .iter()
                    .map(|(&idx, cfg)| (idx, cfg.active.clone(), cfg.meta.clone()))
                    .collect(),
            )
        };
        let root = self.root.as_deref();
        let mut proposal_cache = HashMap::new();
        let mut drop_indices = Vec::new();
        for (idx, active, meta) in candidates {
            if !can_access_euxfel_config(&active, &meta, root, &mut proposal_cache) {
                drop_indices.push(idx);
            }
        }
        let mut guard = self.state.lock().unwrap();
        if guard.generation != expected_gen {
            return !guard.configs.is_empty();
        }
        if !drop_indices.is_empty() {
            guard.generation = guard.generation.wrapping_add(1);
            for idx in drop_indices {
                guard.configs.remove(&idx);
            }
        }
        if guard.configs.is_empty() {
            guard.worker_hydrated = true;
            false
        } else {
            true
        }
    }

    /// Best-effort fallback when recovering a legacy checkpoint saved before `recoveryUi.euxfel`
    /// was persisted: detects a EuXFEL run display path from the restored processor state.
    pub fn restore_from_processor_state(&self, state: &Value) -> bool {
        let Some((cfg_idx, cfg_count, cfg)) = parse_processor_state_config(state, MAX_CONFIG_INDEX)
        else {
            return false;
        };
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.topology_generation = guard.topology_generation.wrapping_add(1);
        guard.selected_config = cfg_idx;
        guard.config_count = cfg_count.max(cfg_idx.saturating_add(1));
        guard.configs.clear();
        guard.configs.insert(cfg_idx, cfg);
        guard.worker_hydrated = false;
        true
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn topology_generation(&self) -> u64 {
        self.state.lock().unwrap().topology_generation
    }

    /// Advance the session generation so any in-flight or queued EuXFEL navigation
    /// steps are cancelled before mutating the processor or transferring images.
    pub fn bump_generation(&self) -> u64 {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.generation
    }

    pub fn selected_config(&self) -> usize {
        self.state.lock().unwrap().selected_config
    }

    pub fn config_count(&self) -> usize {
        self.state.lock().unwrap().config_count
    }

    pub fn sync_configuration_state(&self, selected_config: usize, config_count: usize) {
        let clamped_count = config_count.clamp(1, MAX_CONFIG_INDEX);
        let mut guard = self.state.lock().unwrap();
        if guard.config_count != clamped_count {
            guard.topology_generation = guard.topology_generation.wrapping_add(1);
        }
        guard.config_count = clamped_count;
        guard.selected_config = selected_config.min(clamped_count - 1);
        guard.configs.retain(|&idx, _| idx < clamped_count);
        if guard.configs.is_empty() {
            guard.worker_hydrated = true;
        }
    }

    pub fn active(&self) -> Option<ActiveEuxfel> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&guard.selected_config)
            .filter(|c| !c.suspended)
            .map(|c| c.active.clone())
    }

    fn meta_with_latest_cache(guard: &BridgeState, mut meta: Value) -> Value {
        if let Some(cache) = &guard.latest_cache
            && let Some(obj) = meta.as_object_mut()
        {
            obj.insert("cache".into(), cache.clone());
        }
        meta
    }

    pub fn last_meta(&self) -> Option<Value> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&guard.selected_config)
            .filter(|c| !c.suspended)
            .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone()))
    }

    pub fn meta_for(&self, config_index: usize) -> Option<Value> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&config_index)
            .filter(|c| !c.suspended)
            .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone()))
    }

    pub fn latest_cache(&self) -> Option<Value> {
        self.state.lock().unwrap().latest_cache.clone()
    }

    pub fn update_cache_stats(&self, mut cache: Value) -> Option<Value> {
        let mut guard = self.state.lock().unwrap();
        if let Some(cache_obj) = cache.as_object_mut() {
            guard.cache_seq = guard.cache_seq.wrapping_add(1).max(1);
            cache_obj.insert("seq".into(), json!(guard.cache_seq));
            guard.latest_cache = Some(cache.clone());
            for cfg in guard.configs.values_mut() {
                if let Some(obj) = cfg.meta.as_object_mut() {
                    obj.insert("cache".into(), cache.clone());
                }
            }
        }
        guard
            .configs
            .get(&guard.selected_config)
            .filter(|c| !c.suspended)
            .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone()))
    }

    pub fn set_config_if_generation(
        &self,
        expected_gen: u64,
        config_index: usize,
        active: ActiveEuxfel,
        mut meta: Value,
    ) -> bool {
        let mut guard = self.state.lock().unwrap();
        if guard.generation != expected_gen {
            return false;
        }
        if let Some(mut cache) = meta.get("cache").filter(|v| v.is_object()).cloned() {
            guard.cache_seq = guard.cache_seq.wrapping_add(1).max(1);
            if let Some(cache_obj) = cache.as_object_mut() {
                cache_obj.insert("seq".into(), json!(guard.cache_seq));
            }
            guard.latest_cache = Some(cache.clone());
            if let Some(obj) = meta.as_object_mut() {
                obj.insert("cache".into(), cache.clone());
            }
            for cfg in guard.configs.values_mut() {
                if let Some(obj) = cfg.meta.as_object_mut() {
                    obj.insert("cache".into(), cache.clone());
                }
            }
        } else if let Some(cache) = &guard.latest_cache
            && let Some(obj) = meta.as_object_mut()
        {
            obj.insert("cache".into(), cache.clone());
        }
        guard.configs.insert(
            config_index,
            ConfigEuxfel {
                active,
                meta,
                suspended: false,
            },
        );
        true
    }

    pub fn on_config_selected(&self, new_index: usize, new_count: usize) -> Option<Value> {
        let mut guard = self.state.lock().unwrap();
        if guard.selected_config != new_index || guard.config_count != new_count.max(1) {
            guard.generation = guard.generation.wrapping_add(1);
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        guard
            .configs
            .get(&new_index)
            .filter(|c| !c.suspended)
            .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone()))
    }

    pub fn on_config_added(
        &self,
        from_index: usize,
        new_index: usize,
        new_count: usize,
    ) -> Option<Value> {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.topology_generation = guard.topology_generation.wrapping_add(1);
        if new_count > guard.config_count
            && let Some(cloned) = guard
                .configs
                .get(&from_index)
                .filter(|c| !c.suspended)
                .cloned()
        {
            guard.configs.insert(new_index, cloned);
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        guard
            .configs
            .get(&new_index)
            .filter(|c| !c.suspended)
            .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone()))
    }

    pub fn on_config_removed(
        &self,
        removed_index: usize,
        new_index: usize,
        new_count: usize,
    ) -> (Option<Value>, bool) {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        let actually_removed = new_count < guard.config_count;
        if actually_removed {
            guard.topology_generation = guard.topology_generation.wrapping_add(1);
            guard.configs.remove(&removed_index);
            let old = std::mem::take(&mut guard.configs);
            for (k, v) in old {
                let shifted = if k > removed_index { k - 1 } else { k };
                guard.configs.insert(shifted, v);
            }
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        if guard.configs.is_empty() {
            guard.worker_hydrated = true;
        }
        (
            guard
                .configs
                .get(&new_index)
                .filter(|c| !c.suspended)
                .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone())),
            actually_removed,
        )
    }

    pub fn suspend_config(&self, idx: usize) -> bool {
        let mut guard = self.state.lock().unwrap();
        if let Some(cfg) = guard.configs.get_mut(&idx)
            && !cfg.suspended
        {
            cfg.suspended = true;
            guard.generation = guard.generation.wrapping_add(1);
            true
        } else {
            false
        }
    }

    pub fn remembered_summary(&self) -> Value {
        let guard = self.state.lock().unwrap();
        let mut map = serde_json::Map::new();
        for (&idx, cfg) in &guard.configs {
            let meta = &cfg.meta;
            let run = meta.get("run").and_then(Value::as_u64);
            let label = meta
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    run.map_or_else(|| cfg.active.display_path.clone(), |r| format!("r{r:04}"))
                });
            map.insert(
                idx.to_string(),
                json!({
                    "proposal": meta.get("proposal").and_then(Value::as_u64),
                    "run": run,
                    "data": meta.get("data").and_then(Value::as_str).unwrap_or("all"),
                    "label": label,
                    "selectedSource": if cfg.active.selected_source.is_empty() {
                        Value::Null
                    } else {
                        json!(cfg.active.selected_source)
                    },
                    "frame": cfg.active.frame,
                    "pulseMode": meta.get("pulseMode"),
                    "pulsePicker": meta.get("pulsePicker"),
                    "averageRun": meta.get("averageRun"),
                    "detectorLock": meta.get("detectorLock"),
                    "autoDark": meta.get("autoDark").cloned().unwrap_or(Value::Null),
                }),
            );
        }
        Value::Object(map)
    }

    pub fn has_config(&self, idx: usize) -> bool {
        self.state.lock().unwrap().configs.contains_key(&idx)
    }

    pub fn is_config_suspended(&self, idx: usize) -> bool {
        self.state
            .lock()
            .unwrap()
            .configs
            .get(&idx)
            .is_some_and(|c| c.suspended)
    }

    pub fn suspended_configs(&self) -> Vec<usize> {
        let guard = self.state.lock().unwrap();
        let mut out: Vec<usize> = guard
            .configs
            .iter()
            .filter_map(|(&idx, cfg)| cfg.suspended.then_some(idx))
            .collect();
        out.sort_unstable();
        out
    }

    pub fn clear_active_config(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        let idx = guard.selected_config;
        guard.configs.remove(&idx);
        if guard.configs.is_empty() {
            guard.worker_hydrated = true;
        }
    }

    pub fn clear_active(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.topology_generation = guard.topology_generation.wrapping_add(1);
        guard.selected_config = 0;
        guard.config_count = 1;
        guard.configs.clear();
        guard.worker_hydrated = true;
    }

    pub fn close_worker(&self) {
        self.clear_active();
        let _ = self.worker.lock().unwrap().take();
        self.worker_alive.store(false, Ordering::Release);
        self.state.lock().unwrap().latest_cache = None;
    }

    /// Clear in-memory and rolling disk caches. If a persistent worker is already
    /// alive, forwards `clear_cache` directly; otherwise runs a short-lived one-shot
    /// worker so clearing a restored or idle session never leaves an unhydrated
    /// worker resident.
    pub fn clear_cache(&self) -> Result<Value, String> {
        let mut req = json!({"op": "clear_cache"});
        if let Some(root) = &self.root
            && let Some(obj) = req.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
        let mut guard = self.worker.lock().unwrap();
        if let Some(worker) = guard.as_mut() {
            match worker.call(&req) {
                Ok(val) => Ok(val),
                Err(err) => {
                    *guard = None;
                    self.worker_alive.store(false, Ordering::Release);
                    Err(err)
                }
            }
        } else {
            let mut one_shot = EuxfelWorker::spawn(&self.config)?;
            one_shot.call(&req)
        }
    }

    fn build_worker_restore_request(&self, open_active_run: bool) -> Option<(u64, bool, Value)> {
        let guard = self.state.lock().unwrap();
        if guard.worker_hydrated || guard.configs.is_empty() {
            return None;
        }
        let active_has_entry = guard.configs.contains_key(&guard.selected_config);
        let mut configs = serde_json::Map::new();
        for (&idx, cfg) in &guard.configs {
            let meta = &cfg.meta;
            let locked_calibrated = meta
                .get("sources")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|s| {
                        s.get("dataset").and_then(Value::as_str)
                            == Some(cfg.active.selected_source.as_str())
                    })
                })
                .and_then(|s| s.get("calibrated"))
                .and_then(Value::as_bool)
                .or_else(|| meta.get("lockedCalibrated").and_then(Value::as_bool));
            let proposal = meta
                .get("proposal")
                .and_then(Value::as_u64)
                .filter(|&v| v > 0);
            let run = meta.get("run").and_then(Value::as_u64).filter(|&v| v > 0);
            let data = normalize_data_type(meta.get("data").and_then(Value::as_str));
            let opened_by_path = meta
                .get("openedByPath")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            configs.insert(
                idx.to_string(),
                json!({
                    "proposal": proposal,
                    "run": run,
                    "data": data,
                    "openedByPath": opened_by_path,
                    "displayPath": cfg.active.display_path,
                    "selectedSource": cfg.active.selected_source,
                    "frame": cfg.active.frame,
                    "detectorLock": meta.get("detectorLock").and_then(Value::as_bool).unwrap_or(true),
                    "lockedLabel": meta.get("lockedLabel").cloned().unwrap_or(json!(cfg.active.selected_source)),
                    "lockedCalibrated": locked_calibrated,
                    "pulseMode": meta.get("pulseMode").cloned().unwrap_or(json!("step")),
                    "pulsePicker": meta.get("pulsePicker").cloned().unwrap_or(Value::Null),
                    "autoDark": meta.get("autoDark").cloned().unwrap_or(Value::Null),
                    "averageRun": meta.get("averageRun").and_then(Value::as_bool).unwrap_or(false),
                }),
            );
        }
        let mut req = json!({
            "op": "restore_session",
            "activeConfig": guard.selected_config,
            "openActiveRun": open_active_run,
            "configs": Value::Object(configs),
        });
        if let Some(root) = &self.root
            && let Some(obj) = req.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
        Some((guard.generation, active_has_entry, req))
    }

    pub fn call(&self, mut request: Value) -> Result<Value, String> {
        let suspended = self.suspended_configs();
        if let Some(obj) = request.as_object_mut() {
            if let Some(root) = &self.root {
                obj.insert("root".into(), json!(root.to_string_lossy()));
            }
            if !obj.contains_key("suspendedConfigs") {
                obj.insert("suspendedConfigs".into(), json!(suspended));
            }
        }
        let op = request
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let skip_hydrate = matches!(
            op.as_str(),
            "probe" | "list_proposals" | "list_runs" | "clear_cache"
        ) || (op == "sync_config"
            && request.get("action").and_then(Value::as_str) == Some("clear_all"));
        let mut guard = self.worker.lock().unwrap();
        if guard.is_none() {
            *guard = Some(EuxfelWorker::spawn(&self.config)?);
            self.worker_alive.store(true, Ordering::Release);
        }
        let mut pending_open_run_gen: Option<u64> = None;
        if !skip_hydrate
            && let Some((restore_gen, active_has_entry, restore_req)) = self
                .build_worker_restore_request(!matches!(
                    op.as_str(),
                    "open_run" | "get_latest_dark"
                ))
        {
            match guard.as_mut().unwrap().call(&restore_req) {
                Ok(restore_reply) => {
                    let ok = restore_reply["ok"].as_bool() == Some(true);
                    let active_restored =
                        restore_reply["activeRunRestored"].as_bool() == Some(true);
                    if !ok {
                        let msg = restore_reply["error"]
                            .as_str()
                            .unwrap_or("Failed to restore EuXFEL worker session.")
                            .to_owned();
                        return Ok(json!({ "ok": false, "error": msg }));
                    }
                    if op == "open_run" {
                        pending_open_run_gen = Some(restore_gen);
                    } else if active_restored || !active_has_entry {
                        let mut st = self.state.lock().unwrap();
                        if st.generation == restore_gen {
                            st.worker_hydrated = true;
                        }
                    }
                    if op == "sync_config" {
                        return Ok(json!({ "ok": true }));
                    }
                }
                Err(err) => {
                    *guard = None;
                    self.worker_alive.store(false, Ordering::Release);
                    return Err(err);
                }
            }
        }
        let result = guard.as_mut().unwrap().call(&request);
        match &result {
            Ok(reply) => {
                if let Some(restore_gen) = pending_open_run_gen
                    && reply["ok"].as_bool() == Some(true)
                {
                    let mut st = self.state.lock().unwrap();
                    if st.generation == restore_gen {
                        st.worker_hydrated = true;
                    }
                }
            }
            Err(_) => {
                *guard = None;
                self.worker_alive.store(false, Ordering::Release);
                let mut st = self.state.lock().unwrap();
                if !st.configs.is_empty() {
                    st.worker_hydrated = false;
                }
            }
        }
        result
    }
}

const MAX_CONFIG_INDEX: usize = 1024;

fn parse_snapshot_configs(snapshot: &Value, max_configs: usize) -> HashMap<usize, ConfigEuxfel> {
    let limit = max_configs.min(MAX_CONFIG_INDEX);
    let Some(configs_obj) = snapshot.get("configs").and_then(Value::as_object) else {
        return HashMap::new();
    };
    if configs_obj.len() > MAX_CONFIG_INDEX {
        return HashMap::new();
    }
    let mut parsed = HashMap::new();
    for (idx_str, entry) in configs_obj {
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx >= limit || idx.to_string() != *idx_str {
            continue;
        }
        let Some(active_obj) = entry.get("active").and_then(Value::as_object) else {
            continue;
        };
        let Some(mut meta) = entry.get("meta").filter(|v| v.is_object()).cloned() else {
            continue;
        };
        normalize_restored_meta(&mut meta);
        let display_path = active_obj
            .get("displayPath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let selected_source = active_obj
            .get("selectedSource")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let frame = active_obj.get("frame").and_then(Value::as_u64).unwrap_or(0) as usize;
        let frames = active_obj
            .get("frames")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        parsed.insert(
            idx,
            ConfigEuxfel {
                active: ActiveEuxfel {
                    display_path,
                    selected_source,
                    frame,
                    frames,
                },
                meta,
                suspended: false,
            },
        );
    }
    parsed
}

fn parse_processor_state_config(
    state: &Value,
    max_configs: usize,
) -> Option<(usize, usize, ConfigEuxfel)> {
    let limit = max_configs.min(MAX_CONFIG_INDEX);
    let image_path = state.get("imagePath").and_then(Value::as_str)?;
    let (proposal, run, inferred_data, is_avg) = parse_euxfel_display_path(image_path)?;
    let cfg_idx = state
        .get("configurationIndex")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0);
    if cfg_idx >= limit {
        return None;
    }
    let cfg_count = state
        .get("configurationCount")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(1)
        .clamp(1, MAX_CONFIG_INDEX);
    let selected_source = state
        .get("selectedImageSource")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    // A run opened in `all` mode can store a `proc/rNNNN` display path even when viewing
    // a raw-only detector (e.g. Varex). Use `all` for legacy fallback unless the source
    // clearly indicates processed/calibrated data on a proc path, so hydration never fails.
    let src_upper = selected_source.to_uppercase();
    let data = if inferred_data == "proc"
        && !(src_upper.contains("CORR") || src_upper.contains("JNGFR"))
    {
        "all".to_owned()
    } else {
        inferred_data
    };
    let frame_1based = state
        .pointer("/integration/frame")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let frame = frame_1based.saturating_sub(1) as usize;
    let frames = state
        .pointer("/integration/frames")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let locked_label = state
        .get("configurationLabels")
        .and_then(Value::as_array)
        .and_then(|arr| arr.get(cfg_idx))
        .and_then(Value::as_str)
        .unwrap_or(&selected_source)
        .to_owned();
    let meta = json!({
        "proposal": proposal,
        "run": run,
        "data": data,
        "openedByPath": false,
        "label": format!("p{proposal:06} r{run:04}"),
        "trainId": null,
        "pulseIndex": null,
        "pulsesInTrain": 1,
        "shotIndex": null,
        "totalShots": 0,
        "prevShotFrame": null,
        "nextShotFrame": null,
        "frame": frame,
        "frames": frames,
        "averageRun": is_avg,
        "averageFrames": null,
        "averageTrains": null,
        "averageShots": null,
        "pulseMode": "step",
        "pulsePicker": {
            "enabled": false,
            "channel": "",
            "offset": 0,
            "window": 0,
            "check": true,
        },
        "pulsePickerChannels": [],
        "pulsePickerNoShots": false,
        "shotCheck": null,
        "autoDark": {
            "enabled": false,
            "frames": 10,
            "usedFrames": 0,
            "basis": "none",
        },
        "selectedSource": selected_source,
        "detectorLock": true,
        "lockedLabel": locked_label,
        "sources": [],
        "siblingRuns": [],
        "hasPrevRun": run > 1,
        "hasNextRun": true,
    });
    Some((
        cfg_idx,
        cfg_count,
        ConfigEuxfel {
            active: ActiveEuxfel {
                display_path: image_path.to_owned(),
                selected_source,
                frame,
                frames,
            },
            meta,
            suspended: false,
        },
    ))
}

fn normalize_data_type(raw: Option<&str>) -> &'static str {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("raw") => "raw",
        Some("proc") => "proc",
        _ => "all",
    }
}

fn normalize_restored_meta(meta: &mut Value) {
    let Some(obj) = meta.as_object_mut() else {
        return;
    };
    obj.remove("companionWarnings");
    obj.remove("cache");
    // Canonicalize dispatch-critical fields to strict JSON types so Python's
    // `bool(...)` / `int(...)` coercion in `_handle_restore_session` cannot
    // diverge from Rust's `can_access_euxfel_config` checks.
    let opened_by_path = obj
        .get("openedByPath")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    obj.insert("openedByPath".into(), json!(opened_by_path));
    let proposal = obj
        .get("proposal")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);
    obj.insert(
        "proposal".into(),
        proposal.map(Value::from).unwrap_or(Value::Null),
    );
    let run = obj.get("run").and_then(Value::as_u64).filter(|&v| v > 0);
    obj.insert("run".into(), run.map(Value::from).unwrap_or(Value::Null));
    let data = normalize_data_type(obj.get("data").and_then(Value::as_str));
    obj.insert("data".into(), json!(data));
    if !obj.get("pulsePickerChannels").is_some_and(Value::is_array) {
        obj.insert("pulsePickerChannels".into(), json!([]));
    }
    if !obj.get("siblingRuns").is_some_and(Value::is_array) {
        obj.insert("siblingRuns".into(), json!([]));
    }
    if !obj.get("sources").is_some_and(Value::is_array) {
        obj.insert("sources".into(), json!([]));
    }
    if !obj.get("pulsePicker").is_some_and(Value::is_object) {
        obj.insert(
            "pulsePicker".into(),
            json!({
                "enabled": false,
                "channel": "",
                "offset": 0,
                "window": 0,
                "check": true,
            }),
        );
    }
    // Older projects allowed both modes. Keep the saved average and the
    // requested frame count, matching the worker's restore policy.
    if obj.get("averageRun") == Some(&Value::Bool(true))
        && let Some(dark) = obj.get_mut("autoDark").and_then(Value::as_object_mut)
    {
        dark.insert("enabled".into(), json!(false));
        dark.insert("usedFrames".into(), json!(0));
        dark.insert("basis".into(), json!("none"));
    }
    if !obj.get("autoDark").is_some_and(Value::is_object) {
        obj.insert(
            "autoDark".into(),
            json!({
                "enabled": false,
                "frames": 10,
                "usedFrames": 0,
                "basis": "none",
            }),
        );
    }
}

pub(crate) fn parse_euxfel_display_path(path: &str) -> Option<(u64, u64, String, bool)> {
    let is_facility_path = path.starts_with("/gpfs/exfel/exp/")
        || path.starts_with("/gpfs/exfel/d/raw/")
        || path.starts_with("/gpfs/exfel/d/proc/");
    if !is_facility_path {
        return None;
    }
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let last = *parts.last()?;
    let (run_part, is_avg) = match last.strip_suffix("_avg") {
        Some(stripped) => (stripped, true),
        None => (last, false),
    };
    let run_digits = run_part.strip_prefix('r')?;
    if run_digits.is_empty() || !run_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let run = run_digits.parse::<u64>().ok().filter(|&v| v > 0)?;
    let proposal = parts.iter().find_map(|seg| {
        let digits = seg.strip_prefix('p')?;
        if (4..=6).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
            digits.parse::<u64>().ok().filter(|&v| v > 0)
        } else {
            None
        }
    })?;
    let parent = parts.get(parts.len().checked_sub(2)?).copied();
    let d_bucket = if parts.get(2).copied() == Some("d") {
        parts.get(3).copied()
    } else {
        None
    };
    let data = match (parent, d_bucket) {
        (Some("proc"), _) | (_, Some("proc")) => "proc".to_owned(),
        (Some("raw"), _) | (_, Some("raw")) => "raw".to_owned(),
        _ => "all".to_owned(),
    };
    Some((proposal, run, data, is_avg))
}

fn json_references_buffer_id(value: &Value, target_id: &str) -> bool {
    match value {
        Value::Object(map) => {
            if map.get("bufferId").and_then(Value::as_str) == Some(target_id) {
                return true;
            }
            map.values()
                .any(|v| json_references_buffer_id(v, target_id))
        }
        Value::Array(items) => items
            .iter()
            .any(|v| json_references_buffer_id(v, target_id)),
        _ => false,
    }
}

/// Rewrite a `dioptas-processor` binary packet header in a single pass:
/// optionally inject `result["euxfel"]` / `result["euxfelRemembered"]` and/or
/// strip an unreferenced `rawImage` buffer distinct from `image`.
pub fn rewrite_packet(
    packet: Vec<u8>,
    euxfel: Option<Value>,
    remembered: Option<Value>,
    strip_raw_image: bool,
) -> Vec<u8> {
    if euxfel.is_none() && remembered.is_none() && !strip_raw_image {
        return packet;
    }
    if packet.len() < 4 {
        return packet;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    let Some(header_end) = 4usize.checked_add(header_len) else {
        return packet;
    };
    if header_end > packet.len() {
        return packet;
    }
    let Ok(mut header) = serde_json::from_slice::<Value>(&packet[4..header_end]) else {
        return packet;
    };

    let strip_raw_id = if strip_raw_image {
        let raw_id = header["result"]["rawImage"]["bufferId"]
            .as_str()
            .map(str::to_owned);
        let img_id = header["result"]["image"]["bufferId"].as_str();
        match (raw_id, img_id) {
            (Some(raw), Some(img)) if raw != img => Some(raw),
            _ => None,
        }
    } else {
        None
    };

    if euxfel.is_none() && remembered.is_none() && strip_raw_id.is_none() {
        return packet;
    }

    let mut removed_raw = None;
    if let Some(result) = header.get_mut("result").and_then(Value::as_object_mut) {
        if let Some(val) = euxfel {
            result.insert("euxfel".into(), val);
        }
        if let Some(val) = remembered {
            result.insert("euxfelRemembered".into(), val);
        }
        if let Some(raw_id) = strip_raw_id
            && let Some(raw_val) = result.remove("rawImage")
        {
            removed_raw = Some((raw_id, raw_val));
        }
    }

    let mut kept_slices: Vec<(usize, usize)> = Vec::new();
    let mut stripped_bytes = 0usize;
    let mut filtered_buffers = false;
    let mut restore_raw_val = None;
    if let Some((raw_id, raw_val)) = removed_raw {
        let still_referenced = json_references_buffer_id(&header["result"], &raw_id);
        if !still_referenced {
            if let Some(buf_entries) = header["buffers"].as_array().cloned() {
                let mut kept_entries = Vec::with_capacity(buf_entries.len());
                let mut offset = header_end;
                let mut valid = true;
                for entry in buf_entries {
                    let Some(len) = entry["length"].as_u64().map(|v| v as usize) else {
                        valid = false;
                        break;
                    };
                    let Some(end) = offset.checked_add(len) else {
                        valid = false;
                        break;
                    };
                    if end > packet.len() {
                        valid = false;
                        break;
                    }
                    if entry["id"].as_str() == Some(raw_id.as_str()) {
                        stripped_bytes += len;
                    } else {
                        kept_entries.push(entry);
                        kept_slices.push((offset, end));
                    }
                    offset = end;
                }
                if valid && offset == packet.len() {
                    header["buffers"] = Value::Array(kept_entries);
                    filtered_buffers = true;
                } else {
                    kept_slices.clear();
                    stripped_bytes = 0;
                    restore_raw_val = Some(raw_val);
                }
            } else {
                restore_raw_val = Some(raw_val);
            }
        }
    }
    if let Some(raw_val) = restore_raw_val
        && let Some(result) = header.get_mut("result").and_then(Value::as_object_mut)
    {
        result.insert("rawImage".into(), raw_val);
    }

    let Ok(mut new_header) = serde_json::to_vec(&header) else {
        return packet;
    };
    new_header.resize(new_header.len().next_multiple_of(4), b' ');
    let Ok(new_header_len) = u32::try_from(new_header.len()) else {
        return packet;
    };

    let trailing_total = if filtered_buffers {
        packet
            .len()
            .saturating_sub(header_end)
            .saturating_sub(stripped_bytes)
    } else {
        packet.len().saturating_sub(header_end)
    };
    let mut out = Vec::with_capacity(4 + new_header.len() + trailing_total);
    out.extend_from_slice(&new_header_len.to_le_bytes());
    out.extend_from_slice(&new_header);
    if filtered_buffers {
        for (start, end) in kept_slices {
            out.extend_from_slice(&packet[start..end]);
        }
    } else {
        out.extend_from_slice(&packet[header_end..]);
    }
    out
}

fn is_safe_absolute_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    if path.to_str().is_some_and(|s| s.contains('\0')) {
        return false;
    }
    !path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn is_run_dir_name(name: &str) -> bool {
    name.strip_prefix('r')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn is_readable_dir_within_root(path: &Path, root: Option<&Path>) -> bool {
    if !is_safe_absolute_path(path) || !path.is_dir() {
        return false;
    }
    let Ok(resolved) = std::fs::canonicalize(path) else {
        return false;
    };
    if let Some(r) = root {
        let Ok(canonical_root) = std::fs::canonicalize(r) else {
            return false;
        };
        if !resolved.starts_with(&canonical_root) {
            return false;
        }
    }
    std::fs::read_dir(&resolved).is_ok()
}

fn proposal_dir_has_readable_data(
    prop_dir: &Path,
    data: &str,
    run: Option<u64>,
    root: Option<&Path>,
) -> bool {
    if !is_readable_dir_within_root(prop_dir, root) {
        return false;
    }
    let subdirs: &[&str] = match data {
        "raw" => &["raw"],
        "proc" => &["proc"],
        _ => &["raw", "proc"],
    };
    for sub in subdirs {
        let data_dir = prop_dir.join(sub);
        if !is_readable_dir_within_root(&data_dir, root) {
            continue;
        }
        if let Some(r) = run.filter(|&v| v > 0) {
            let run_dir = data_dir.join(format!("r{r:04}"));
            if std::fs::symlink_metadata(&run_dir).is_ok()
                && !is_readable_dir_within_root(&run_dir, root)
            {
                continue;
            }
        }
        return true;
    }
    false
}

fn find_readable_proposal_dir(
    proposal: u64,
    data: &str,
    run: Option<u64>,
    root: Option<&Path>,
) -> bool {
    let exp_root = Path::new("/gpfs/exfel/exp");
    let Ok(instruments) = std::fs::read_dir(exp_root) else {
        return false;
    };
    let prop_name = format!("p{proposal:06}");
    for inst in instruments.flatten() {
        let Ok(cycles) = std::fs::read_dir(inst.path()) else {
            continue;
        };
        for cycle in cycles.flatten() {
            let cand = cycle.path().join(&prop_name);
            if proposal_dir_has_readable_data(&cand, data, run, root) {
                return true;
            }
        }
    }
    false
}

fn can_access_euxfel_config(
    active: &ActiveEuxfel,
    meta: &Value,
    root: Option<&Path>,
    proposal_cache: &mut HashMap<(u64, String, Option<u64>), bool>,
) -> bool {
    let opened_by_path = meta
        .get("openedByPath")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let proposal = meta
        .get("proposal")
        .and_then(Value::as_u64)
        .filter(|&p| p > 0);
    let run = meta.get("run").and_then(Value::as_u64).filter(|&r| r > 0);
    let data = meta
        .get("data")
        .and_then(Value::as_str)
        .unwrap_or("all")
        .trim()
        .to_ascii_lowercase();
    let raw_display = active.display_path.trim();
    let stripped = raw_display.strip_suffix("_avg").unwrap_or(raw_display);

    // Match `euxfel_worker.py`'s `restore_session` dispatch:
    // 1. If `openedByPath` is true (or `proposal`/`run` is absent), the worker opens `displayPath`.
    // 2. Otherwise it opens by `(proposal, run, data)` and ignores arbitrary `displayPath`.
    if opened_by_path || proposal.is_none() || run.is_none() {
        if stripped.is_empty() {
            return false;
        }
        let p = Path::new(stripped);
        if !is_readable_dir_within_root(p, root) {
            return false;
        }
        if root.is_none() {
            let looks_like_run = parse_euxfel_display_path(raw_display).is_some()
                || p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(is_run_dir_name);
            if !looks_like_run {
                return false;
            }
        }
        return true;
    }

    let prop = proposal.unwrap();
    let prop_name = format!("p{prop:06}");

    // Fast path: if `displayPath` is a valid facility path for the *same* proposal,
    // verify its proposal/data directory directly without scanning `/gpfs/exfel/exp`.
    let target_run = run.unwrap();
    if let Some((parsed_prop, _, parsed_data, _)) = parse_euxfel_display_path(raw_display)
        && parsed_prop == prop
    {
        let p = Path::new(stripped);
        if is_safe_absolute_path(p) {
            if stripped.starts_with("/gpfs/exfel/exp/") {
                if let Some(parent) = p.parent()
                    && matches!(
                        parent.file_name().and_then(|s| s.to_str()),
                        Some("raw" | "proc")
                    )
                    && let Some(prop_dir) = parent.parent()
                    && prop_dir.file_name().and_then(|s| s.to_str()) == Some(prop_name.as_str())
                    && prop_dir
                        .parent()
                        .and_then(Path::parent)
                        .and_then(Path::parent)
                        == Some(Path::new("/gpfs/exfel/exp"))
                    && proposal_dir_has_readable_data(prop_dir, &data, run, root)
                {
                    return true;
                }
            } else if (stripped.starts_with("/gpfs/exfel/d/raw/")
                || stripped.starts_with("/gpfs/exfel/d/proc/"))
                && (data == "all" || data == parsed_data)
                && let Some(parent) = p.parent()
                && parent.file_name().and_then(|s| s.to_str()) == Some(prop_name.as_str())
                && matches!(
                    parent.parent().and_then(Path::parent).and_then(Path::parent),
                    Some(anc) if anc == Path::new("/gpfs/exfel/d/raw") || anc == Path::new("/gpfs/exfel/d/proc")
                )
                && is_readable_dir_within_root(parent, root)
            {
                let target_run_dir = parent.join(format!("r{target_run:04}"));
                if std::fs::symlink_metadata(&target_run_dir).is_err()
                    || is_readable_dir_within_root(&target_run_dir, root)
                {
                    return true;
                }
            }
        }
    }

    let cache_key = (prop, data.clone(), run);
    if let Some(&cached) = proposal_cache.get(&cache_key) {
        return cached;
    }
    let allowed = find_readable_proposal_dir(prop, &data, run, root);
    proposal_cache.insert(cache_key, allowed);
    allowed
}

/// Extract and strip internal `result["projectEuxfel"]` from a `dioptas-processor`
/// `open_project` reply packet without touching trailing raw pixel buffers.
pub fn take_project_euxfel(packet: &[u8]) -> (Option<Value>, Vec<u8>) {
    if packet.len() < 4 {
        return (None, packet.to_vec());
    }
    let Ok(len_bytes) = packet[..4].try_into() else {
        return (None, packet.to_vec());
    };
    let header_len = u32::from_le_bytes(len_bytes) as usize;
    let Some(header_end) = header_len.checked_add(4) else {
        return (None, packet.to_vec());
    };
    if header_end > packet.len() {
        return (None, packet.to_vec());
    }
    let Ok(mut header) = serde_json::from_slice::<Value>(&packet[4..header_end]) else {
        return (None, packet.to_vec());
    };
    let removed = header
        .get_mut("result")
        .and_then(Value::as_object_mut)
        .and_then(|res| res.remove("projectEuxfel"));
    let Some(removed_val) = removed else {
        return (None, packet.to_vec());
    };
    let extracted = Some(removed_val).filter(|v| v.is_object());
    let Ok(new_header) = serde_json::to_vec(&header) else {
        return (extracted, packet.to_vec());
    };
    let trailing = &packet[header_end..];
    let mut out = Vec::with_capacity(4 + new_header.len() + trailing.len());
    out.extend_from_slice(&(new_header.len() as u32).to_le_bytes());
    out.extend_from_slice(&new_header);
    out.extend_from_slice(trailing);
    (extracted, out)
}

/// Extract `result["state"]` from a successful `dioptas-processor` reply packet.
pub fn packet_state(packet: &[u8]) -> Option<Value> {
    if packet.len() < 4 {
        return None;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().ok()?) as usize;
    let header_end = header_len.checked_add(4)?;
    if header_end > packet.len() {
        return None;
    }
    let header: Value = serde_json::from_slice(&packet[4..header_end]).ok()?;
    let result = header.get("result")?;
    if result["ok"].as_bool() != Some(true) {
        return None;
    }
    result.get("state").filter(|v| v.is_object()).cloned()
}

/// Inspect a processor packet to check whether an `open_image` / `open_project` / `new_project`
/// call actually committed a replacement (not an error, cancellation, or deferred modal prompt).
pub fn packet_committed_replacement(packet: &[u8]) -> bool {
    committed_result(packet).is_some()
}

pub fn packet_replaced_detector(packet: &[u8]) -> bool {
    committed_result(packet).is_some_and(|result| result["image"].is_object())
}

fn committed_result(packet: &[u8]) -> Option<Value> {
    if packet.len() < 4 {
        return None;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    if 4 + header_len > packet.len() {
        return None;
    }
    let mut header = serde_json::from_slice::<Value>(&packet[4..4 + header_len]).ok()?;
    let result = header.get_mut("result")?.take();
    if result["ok"].as_bool() != Some(true) {
        return None;
    }
    if result["cancelled"].as_bool() == Some(true)
        || result["unchanged"].as_bool() == Some(true)
        || result["needsSourceSelection"].as_bool() == Some(true)
        || result["confirmCalibrationReset"].as_bool() == Some(true)
        || result["needsDecision"].as_bool() == Some(true)
    {
        return None;
    }
    Some(result)
}

pub fn packet_live_stream_updated_configs(packet: &[u8]) -> Option<Vec<usize>> {
    if packet.len() < 4 {
        return None;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    if 4 + header_len > packet.len() {
        return None;
    }
    let header = serde_json::from_slice::<Value>(&packet[4..4 + header_len]).ok()?;
    let arr = header
        .get("result")?
        .get("liveStreamUpdatedConfigs")?
        .as_array()?;
    let list: Vec<usize> = arr
        .iter()
        .filter_map(|v| v.as_u64().and_then(|n| usize::try_from(n).ok()))
        .collect();
    (!list.is_empty()).then_some(list)
}

/// Extract `(configurationIndex, configurationCount)` from a successful `dioptas-processor` reply packet.
pub fn packet_configuration_state(packet: &[u8]) -> Option<(usize, usize)> {
    if packet.len() < 4 {
        return None;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().ok()?) as usize;
    if 4 + header_len > packet.len() {
        return None;
    }
    let header: Value = serde_json::from_slice(&packet[4..4 + header_len]).ok()?;
    let result = header.get("result")?;
    if result["ok"].as_bool() != Some(true) {
        return None;
    }
    let state = result.get("state")?;
    let idx = state["configurationIndex"].as_u64()? as usize;
    let count = state["configurationCount"].as_u64()? as usize;
    Some((idx, count))
}

pub struct EuxfelMetaWorker {
    config: EuxfelConfig,
    start_dir: PathBuf,
    root: Option<PathBuf>,
    worker: Mutex<Option<EuxfelWorker>>,
}

impl EuxfelMetaWorker {
    pub fn new(config: EuxfelConfig, start_dir: PathBuf, root: Option<PathBuf>) -> Self {
        Self {
            config,
            start_dir,
            root,
            worker: Mutex::new(None),
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn start_dir(&self) -> &Path {
        &self.start_dir
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn call(&self, mut request: Value) -> Result<Value, String> {
        if let Some(root) = &self.root
            && let Some(obj) = request.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
        }
        let mut guard = self.worker.lock().unwrap();
        if guard.is_none() {
            *guard = Some(EuxfelWorker::spawn(&self.config)?);
        }
        let result = guard.as_mut().unwrap().call(&request);
        if result.is_err() {
            *guard = None;
        }
        result
    }

    pub fn close(&self) {
        let _ = self.worker.lock().unwrap().take();
    }
}

fn validate_data_type(raw: Option<String>) -> Result<String, (StatusCode, String)> {
    let data = raw
        .unwrap_or_else(|| "all".into())
        .trim()
        .to_ascii_lowercase();
    if data != "all" && data != "proc" && data != "raw" {
        return Err((
            StatusCode::BAD_REQUEST,
            "data must be 'all', 'proc', or 'raw'.".into(),
        ));
    }
    Ok(data)
}

async fn call_meta_worker(
    meta: std::sync::Arc<EuxfelMetaWorker>,
    request: Value,
    fallback_err: &'static str,
) -> Result<Json<Value>, (StatusCode, String)> {
    if !meta.enabled() {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "EXtra-data integration is not enabled on this server.".into(),
        ));
    }
    let reply = tokio::task::spawn_blocking(move || meta.call(request))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;

    if reply["ok"].as_bool() != Some(true) {
        let msg = reply["error"].as_str().unwrap_or(fallback_err).to_owned();
        let status = if reply["forbidden"].as_bool() == Some(true) {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::BAD_REQUEST
        };
        return Err((status, msg));
    }
    Ok(Json(reply))
}

pub async fn list_proposals(
    State(meta): State<std::sync::Arc<EuxfelMetaWorker>>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let start_dir = meta.start_dir().to_string_lossy().into_owned();
    call_meta_worker(
        meta,
        json!({
            "op": "list_proposals",
            "startDir": start_dir,
        }),
        "Failed to list EuXFEL proposals.",
    )
    .await
}

#[derive(Deserialize)]
pub struct ListRunsQuery {
    pub proposal: u64,
    pub data: Option<String>,
}

pub async fn list_runs(
    State(meta): State<std::sync::Arc<EuxfelMetaWorker>>,
    Query(query): Query<ListRunsQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let data = validate_data_type(query.data)?;
    call_meta_worker(
        meta,
        json!({
            "op": "list_runs",
            "proposal": query.proposal,
            "data": data,
        }),
        "Failed to list EuXFEL runs.",
    )
    .await
}

#[derive(Deserialize)]
pub struct InspectRunQuery {
    pub proposal: Option<u64>,
    pub run: Option<u64>,
    pub data: Option<String>,
    pub path: Option<String>,
}

pub async fn inspect_run(
    State(meta): State<std::sync::Arc<EuxfelMetaWorker>>,
    Query(query): Query<InspectRunQuery>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let data = validate_data_type(query.data)?;
    let mut req = json!({
        "op": "inspect_run",
        "data": data,
    });
    if let Some(proposal) = query.proposal {
        req["proposal"] = json!(proposal);
    }
    if let Some(run) = query.run {
        req["run"] = json!(run);
    }
    if let Some(path) = query.path {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if trimmed.contains('\0') {
                return Err((StatusCode::BAD_REQUEST, "Path contains NUL byte.".into()));
            }
            if let Some(root) = meta.root() {
                let validated = crate::fs_api::validate_path_within_root(trimmed, root)?;
                req["path"] = json!(validated.to_string_lossy());
            } else {
                req["path"] = json!(trimmed);
            }
        }
    }
    call_meta_worker(meta, req, "Failed to inspect EuXFEL run.").await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disabled_config() -> EuxfelConfig {
        EuxfelConfig {
            python: None,
            worker_script: None,
            enabled: false,
        }
    }

    #[test]
    fn set_active_if_generation_is_atomic_against_clear_active() {
        let bridge = EuxfelSessionBridge::new(disabled_config(), None);
        let gen0 = bridge.generation();
        assert!(bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "VAREX::image".into(),
                frame: 0,
                frames: 10,
            },
            json!({ "run": 500 }),
        ));
        assert!(bridge.active().is_some());
        bridge.clear_active();
        assert!(bridge.active().is_none());
        assert!(bridge.last_meta().is_none());
        // Stale generation must not resurrect cleared state.
        assert!(!bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "VAREX::image".into(),
                frame: 1,
                frames: 10,
            },
            json!({ "run": 500 }),
        ));
        assert!(bridge.active().is_none());
    }

    #[test]
    fn inject_euxfel_metadata_preserves_trailing_binary_buffers() {
        let header = serde_json::to_vec(&json!({
            "result": { "ok": true },
            "buffers": [{ "id": "b1", "length": 4 }]
        }))
        .unwrap();
        let mut packet = Vec::new();
        packet.extend_from_slice(&(header.len() as u32).to_le_bytes());
        packet.extend_from_slice(&header);
        packet.extend_from_slice(&[1, 2, 3, 4]);

        let out = rewrite_packet(packet, Some(json!({ "run": 42 })), None, false);
        let hlen = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let parsed: Value = serde_json::from_slice(&out[4..4 + hlen]).unwrap();
        assert_eq!(parsed["result"]["euxfel"]["run"], json!(42));
        assert_eq!(&out[4 + hlen..], &[1, 2, 3, 4]);
    }

    #[test]
    fn suspend_config_preserves_recovery_and_remembered_summary_while_hiding_active_bar() {
        let bridge = EuxfelSessionBridge::new(
            EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: false,
            },
            None,
        );
        bridge.sync_configuration_state(0, 2);
        let gen0 = bridge.generation();
        assert!(bridge.set_config_if_generation(
            gen0,
            1,
            ActiveEuxfel {
                display_path: "/gpfs/exfel/exp/HED/202601/p011658/proc/r1352".into(),
                selected_source: "HED_IA1_JF500K2/DET/JNGFR02:daqOutput::data.adc".into(),
                frame: 7,
                frames: 10,
            },
            json!({ "proposal": 11658, "run": 1352, "data": "all", "label": "r1352", "pulseMode":"sum","pulsePicker":{"enabled":true,"offset":2}, "averageRun":true,"autoDark":{"enabled":true,"frames":6} }),
        ));
        assert!(bridge.meta_for(1).is_some());

        // Suspending config 1 while streaming hides its active bar without losing recovery/remembered info
        assert!(bridge.suspend_config(1));
        assert!(!bridge.suspend_config(1));
        assert!(bridge.meta_for(1).is_none());
        let remembered = bridge.remembered_summary();
        assert_eq!(remembered["1"]["frame"], json!(7));
        assert_eq!(remembered["1"]["pulseMode"], "sum");
        assert_eq!(remembered["1"]["pulsePicker"]["offset"], 2);
        assert_eq!(remembered["1"]["averageRun"], true);
        assert_eq!(remembered["1"]["autoDark"]["frames"], 6);
        assert_eq!(remembered["1"]["run"], json!(1352));
        assert_eq!(
            remembered["1"]["selectedSource"],
            json!("HED_IA1_JF500K2/DET/JNGFR02:daqOutput::data.adc")
        );

        let snap = bridge
            .recovery_snapshot()
            .expect("suspended config must persist");
        let restored = EuxfelSessionBridge::new(
            EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: false,
            },
            None,
        );
        assert!(restored.restore_recovery_snapshot(&snap));
        let meta = restored.meta_for(1).unwrap();
        assert_eq!(meta["averageRun"], true);
        assert_eq!(meta["autoDark"]["enabled"], false);
        assert_eq!(meta["autoDark"]["frames"], 6);
    }

    #[test]
    fn packet_committed_replacement_distinguishes_deferred_prompts() {
        let make = |res: Value| {
            let hdr = serde_json::to_vec(&json!({ "result": res, "buffers": [] })).unwrap();
            let mut pkt = Vec::new();
            pkt.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
            pkt.extend_from_slice(&hdr);
            pkt
        };
        assert!(packet_committed_replacement(&make(json!({ "ok": true }))));
        assert!(!packet_committed_replacement(&make(json!({ "ok": false }))));
        assert!(!packet_committed_replacement(&make(
            json!({ "ok": true, "needsSourceSelection": true })
        )));
        assert!(!packet_committed_replacement(&make(
            json!({ "ok": true, "confirmCalibrationReset": true })
        )));
        assert!(!packet_committed_replacement(&make(
            json!({ "ok": true, "cancelled": true })
        )));
    }

    #[tokio::test]
    async fn inspect_run_rejects_paths_outside_root_jail() {
        let tmp = std::env::temp_dir().join(format!("dioptas-euxfel-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let meta = std::sync::Arc::new(EuxfelMetaWorker::new(
            disabled_config(),
            tmp.clone(),
            Some(tmp.clone()),
        ));
        let err = inspect_run(
            State(meta),
            Query(InspectRunQuery {
                proposal: None,
                run: None,
                data: Some("all".into()),
                path: Some("/etc/passwd".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn multi_configuration_bridge_tracks_per_config_detectors_and_lifecycle() {
        let bridge = EuxfelSessionBridge::new(disabled_config(), None);
        let gen0 = bridge.generation();

        // Config 0 -> Varex
        assert!(bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "VAREX::image".into(),
                frame: 0,
                frames: 10,
            },
            json!({ "run": 500, "selectedSource": "VAREX::image" }),
        ));

        // Add Config 1 -> clones Config 0 initially, bumps generation, then selects Jungfrau on Config 1.
        let cloned = bridge.on_config_added(0, 1, 2);
        assert_eq!(bridge.selected_config(), 1);
        assert_eq!(cloned.unwrap()["selectedSource"], json!("VAREX::image"));
        let gen1 = bridge.generation();
        assert_ne!(gen1, gen0);
        assert!(bridge.set_config_if_generation(
            gen1,
            1,
            ActiveEuxfel {
                display_path: "/gpfs/r0500".into(),
                selected_source: "JNGFR::adc".into(),
                frame: 0,
                frames: 10,
            },
            json!({ "run": 500, "selectedSource": "JNGFR::adc" }),
        ));

        // Switch back to Config 0 -> sees Varex; Config 1 still remembers Jungfrau,
        // and generation advances so queued actions for Config 1 are cancelled.
        let gen_before_select = bridge.generation();
        let m0 = bridge.on_config_selected(0, 2).unwrap();
        assert_ne!(bridge.generation(), gen_before_select);
        assert_eq!(m0["selectedSource"], json!("VAREX::image"));
        assert_eq!(bridge.active().unwrap().selected_source, "VAREX::image");
        assert_eq!(
            bridge.meta_for(1).unwrap()["selectedSource"],
            json!("JNGFR::adc")
        );

        // Local file open on Config 0 clears ONLY Config 0; Config 1 stays intact.
        bridge.clear_active_config();
        assert!(bridge.active().is_none());
        let m1 = bridge.on_config_selected(1, 2).unwrap();
        assert_eq!(m1["selectedSource"], json!("JNGFR::adc"));

        // Remove Config 0 (actually removed: count 2 -> 1) shifts Config 1 down to index 0.
        let (after_remove, removed) = bridge.on_config_removed(0, 0, 1);
        assert!(removed);
        assert_eq!(after_remove.unwrap()["selectedSource"], json!("JNGFR::adc"));

        // No-op remove when count is already 1 must NOT wipe Config 0.
        let (after_noop, removed_noop) = bridge.on_config_removed(0, 0, 1);
        assert!(!removed_noop);
        assert_eq!(after_noop.unwrap()["selectedSource"], json!("JNGFR::adc"));
    }

    #[test]
    fn packet_configuration_state_reads_index_and_count() {
        let hdr = serde_json::to_vec(&json!({
            "result": {
                "ok": true,
                "state": { "configurationIndex": 1, "configurationCount": 3 }
            },
            "buffers": []
        }))
        .unwrap();
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        pkt.extend_from_slice(&hdr);
        assert_eq!(packet_configuration_state(&pkt), Some((1, 3)));
    }

    #[test]
    fn recovery_snapshot_roundtrip_and_worker_restore_payload() {
        let cfg = EuxfelConfig {
            python: None,
            worker_script: None,
            enabled: true,
        };
        let bridge = EuxfelSessionBridge::new(cfg.clone(), None);
        assert!(bridge.recovery_snapshot().is_none());

        let gen0 = bridge.generation();
        assert!(bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/exfel/exp/HED/202601/p011658/raw/r0095".into(),
                selected_source: "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels".into(),
                frame: 5,
                frames: 100,
            },
            json!({
                "proposal": 11658,
                "run": 95,
                "data": "raw",
                "selectedSource": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
                "lockedLabel": "Varex",
                "companionWarnings": ["transient warning"],
            }),
        ));
        bridge.sync_configuration_state(0, 2);
        assert!(bridge.set_config_if_generation(
            gen0,
            1,
            ActiveEuxfel {
                display_path: "/gpfs/exfel/exp/HED/202601/p011658/proc/r0095".into(),
                selected_source: "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc".into(),
                frame: 5,
                frames: 100,
            },
            json!({
                "proposal": 11658,
                "run": 95,
                "data": "proc",
                "selectedSource": "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc",
                "lockedLabel": "Jungfrau",
                "sources": [{ "dataset": "HED_IA1_JF500K3/CORR/JNGFR03:daqOutput::data.adc", "calibrated": true }],
            }),
        ));

        let snap = bridge.recovery_snapshot().expect("snapshot");
        assert!(
            snap["configs"]["0"]["meta"]
                .get("companionWarnings")
                .is_none(),
            "transient companionWarnings should be stripped from recovery snapshot"
        );

        let restored = EuxfelSessionBridge::new(cfg, None);
        assert!(restored.restore_recovery_snapshot(&snap));
        assert!(restored.has_any_config());
        assert_eq!(restored.selected_config(), 0);
        assert_eq!(restored.config_count(), 2);
        assert_eq!(restored.active().unwrap().frame, 5);
        assert_eq!(restored.meta_for(1).unwrap()["data"], json!("proc"));

        let (_, active_has_entry, req) = restored
            .build_worker_restore_request(true)
            .expect("worker should require lazy hydration after recovery");
        assert!(active_has_entry);
        assert_eq!(req["op"], json!("restore_session"));
        assert_eq!(req["activeConfig"], json!(0));
        assert_eq!(req["openActiveRun"], json!(true));
        assert_eq!(req["configs"]["0"]["proposal"], json!(11658));
        assert_eq!(req["configs"]["0"]["run"], json!(95));
        assert_eq!(req["configs"]["1"]["data"], json!("proc"));
        assert_eq!(req["configs"]["1"]["lockedCalibrated"], json!(true));

        // Clearing all configs resets worker_hydrated so a fresh open_run isn't later overwritten.
        restored.clear_active_config();
        assert!(restored.build_worker_restore_request(true).is_some());
        let _ = restored.on_config_removed(1, 0, 1);
        assert!(restored.build_worker_restore_request(true).is_none());
    }

    #[test]
    fn compact_and_minimal_recovery_snapshots_keep_required_arrays_and_guard_indices() {
        let cfg = EuxfelConfig {
            python: None,
            worker_script: None,
            enabled: true,
        };
        let bridge = EuxfelSessionBridge::new(cfg.clone(), None);
        let gen0 = bridge.generation();
        let big_siblings: Vec<Value> = (1..=3200)
            .map(|r| {
                json!({
                    "run": r,
                    "name": format!("r{r:04}_long_run_label_padding_for_size_test"),
                    "hasVarex": true,
                    "hasJungfrau": true,
                })
            })
            .collect();
        assert!(bridge.set_config_if_generation(
            gen0,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/exfel/exp/HED/202601/p011658/proc/r0095".into(),
                selected_source: "CUSTOM_DET::data".into(),
                frame: 0,
                frames: 10,
            },
            json!({
                "proposal": 11658,
                "run": 95,
                "data": "proc",
                "selectedSource": "CUSTOM_DET::data",
                "pulsePickerChannels": ["HED/PPU::state"],
                "siblingRuns": big_siblings,
                "sources": [{ "dataset": "CUSTOM_DET::data", "calibrated": true }],
            }),
        ));
        let snap = bridge.recovery_snapshot().expect("compacted snapshot");
        assert!(snap.to_string().len() <= 180 * 1024);
        let meta = &snap["configs"]["0"]["meta"];
        assert_eq!(meta["siblingRuns"], json!([]));
        assert_eq!(meta["pulsePickerChannels"], json!(["HED/PPU::state"]));
        assert_eq!(meta["lockedCalibrated"], json!(true));

        // Corrupt/overflow config keys must not panic, and missing UI list keys are normalized.
        let restored = EuxfelSessionBridge::new(cfg, None);
        assert!(restored.restore_recovery_snapshot(&json!({
            "version": 1,
            "selectedConfig": 9999,
            "configCount": 50000,
            "configs": {
                "18446744073709551615": {
                    "active": { "displayPath": "/x", "selectedSource": "A", "frame": 0, "frames": 1 },
                    "meta": { "run": 1 }
                },
                "0": {
                    "active": { "displayPath": "/gpfs/exfel/exp/HED/202601/p011658/raw/r0095", "selectedSource": "V", "frame": 0, "frames": 1 },
                    "meta": { "proposal": 11658, "run": 95 }
                }
            }
        })));
        assert_eq!(restored.config_count(), 1024);
        assert!(restored.selected_config() < restored.config_count());
        let normalized = restored.meta_for(0).unwrap();
        assert_eq!(normalized["pulsePickerChannels"], json!([]));
        assert_eq!(normalized["siblingRuns"], json!([]));
        assert_eq!(normalized["sources"], json!([]));
        assert!(normalized["pulsePicker"].is_object());
    }

    #[test]
    fn parse_and_restore_from_legacy_processor_state() {
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/exp/HED/202601/p011658/raw/r0095"),
            Some((11658, 95, "raw".into(), false))
        );
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/exp/HED/202601/p011658/raw/r0095_avg"),
            Some((11658, 95, "raw".into(), true))
        );
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/d/proc/HED/202601/p011658/r0095"),
            Some((11658, 95, "proc".into(), false))
        );
        // Reject user scratch dirs, invalid proposal numbers, and regular files.
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/u/usr/HED/202601/p011658/raw/r0095"),
            None
        );
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/exp/HED/202601/p0000/raw/r0095"),
            None
        );
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/exp/HED/202601/p20260101/raw/r0095"),
            None
        );
        assert_eq!(
            parse_euxfel_display_path(
                "/gpfs/exfel/d/proc/HED/202601/p011658/r0078/CORR-R0078-GH200-S00000.h5"
            ),
            None
        );
        assert_eq!(parse_euxfel_display_path("/tmp/local_image.tif"), None);

        // Legacy `proc/r0095` display path with raw-only Varex source falls back to `data: "all"`
        // and leaves `trainId` as null instead of fabricating Train 0.
        let bridge = EuxfelSessionBridge::new(
            EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: true,
            },
            None,
        );
        let ok = bridge.restore_from_processor_state(&json!({
            "imagePath": "/gpfs/exfel/exp/HED/202601/p011658/proc/r0095_avg",
            "selectedImageSource": "HED_EXP_VAREX/CAM/1:daqOutput::data.image.pixels",
            "configurationIndex": 0,
            "configurationCount": 2,
            "configurationLabels": ["Varex", "Jungfrau"],
            "integration": { "frame": 3, "frames": 100 }
        }));
        assert!(ok);
        assert_eq!(bridge.active().unwrap().frame, 2);
        let meta = bridge.meta_for(0).unwrap();
        assert_eq!(meta["proposal"], json!(11658));
        assert_eq!(meta["run"], json!(95));
        assert_eq!(meta["data"], json!("all"));
        assert_eq!(meta["trainId"], Value::Null);
        assert_eq!(meta["averageRun"], json!(true));
        assert!(bridge.build_worker_restore_request(true).is_some());

        // `unchanged: true` must not count as a committed replacement.
        let hdr = serde_json::to_vec(&json!({
            "result": { "ok": true, "unchanged": true },
            "buffers": []
        }))
        .unwrap();
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        pkt.extend_from_slice(&hdr);
        assert!(!packet_committed_replacement(&pkt));
    }

    #[test]
    fn project_euxfel_snapshot_extraction_restore_and_access_pruning() {
        // 1. take_project_euxfel strips internal projectEuxfel (even non-objects) while keeping trailing binary bytes.
        let payload_snap = json!({
            "version": 1,
            "selectedConfig": 0,
            "configCount": 2,
            "configs": {
                "0": {
                    "active": {
                        "displayPath": "/tmp/placeholder",
                        "selectedSource": "VAREX::pixels",
                        "frame": 0,
                        "frames": 1
                    },
                    "meta": {
                        "proposal": 11658,
                        "run": 309,
                        "data": "raw",
                        "hasNextRun": false,
                        "hasPrevRun": false
                    }
                }
            }
        });
        let hdr = serde_json::to_vec(&json!({
            "result": {
                "ok": true,
                "projectEuxfel": payload_snap,
                "state": { "configurationIndex": 0, "configurationCount": 2 }
            },
            "buffers": []
        }))
        .unwrap();
        let trailing = b"\x01\x02\x03\x04";
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&(hdr.len() as u32).to_le_bytes());
        pkt.extend_from_slice(&hdr);
        pkt.extend_from_slice(trailing);

        let (extracted, cleaned) = take_project_euxfel(&pkt);
        assert_eq!(extracted, Some(payload_snap));
        let cleaned_len = u32::from_le_bytes(cleaned[..4].try_into().unwrap()) as usize;
        let cleaned_hdr: Value = serde_json::from_slice(&cleaned[4..4 + cleaned_len]).unwrap();
        assert!(cleaned_hdr["result"].get("projectEuxfel").is_none());
        assert_eq!(&cleaned[4 + cleaned_len..], trailing);
        assert_eq!(
            packet_state(&cleaned).unwrap()["configurationCount"],
            json!(2)
        );

        // Non-object projectEuxfel must still be stripped from the outgoing packet.
        let null_hdr = serde_json::to_vec(&json!({
            "result": { "ok": true, "projectEuxfel": null },
            "buffers": []
        }))
        .unwrap();
        let mut null_pkt = Vec::new();
        null_pkt.extend_from_slice(&(null_hdr.len() as u32).to_le_bytes());
        null_pkt.extend_from_slice(&null_hdr);
        let (null_extracted, null_cleaned) = take_project_euxfel(&null_pkt);
        assert!(null_extracted.is_none());
        let null_cleaned_len = u32::from_le_bytes(null_cleaned[..4].try_into().unwrap()) as usize;
        let null_cleaned_hdr: Value =
            serde_json::from_slice(&null_cleaned[4..4 + null_cleaned_len]).unwrap();
        assert!(null_cleaned_hdr["result"].get("projectEuxfel").is_none());

        // 2. restore_project_checked atomically verifies access off-lock, clamps out-of-range
        // config indices, refreshes hasNextRun/hasPrevRun, enforces openedByPath dispatch, and
        // rejects traversal / non-run paths like `/tmp`.
        let tmp_dir = std::env::temp_dir().join(format!(
            "dioptas-euxfel-proj-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let allowed = tmp_dir.join("allowed");
        let run_dir = allowed.join("p011658").join("raw").join("r0309");
        let outside_dir = tmp_dir.join("outside").join("r0309");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        let bridge = EuxfelSessionBridge::new(
            EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: true,
            },
            Some(allowed.clone()),
        );
        let gen0 = bridge.generation();
        let active_meta = bridge.restore_project_checked(
            gen0,
            Some(&json!({
                "version": 1,
                "selectedConfig": 0,
                "configCount": 5,
                "configs": {
                    "0": {
                        "active": {
                            "displayPath": run_dir.to_string_lossy(),
                            "selectedSource": "VAREX::pixels",
                            "frame": 0,
                            "frames": 1
                        },
                        "meta": {
                            "proposal": 999999,
                            "run": 309,
                            "data": "raw",
                            "openedByPath": true,
                            "hasNextRun": false,
                            "hasPrevRun": false
                        }
                    },
                    "1": {
                        "active": {
                            "displayPath": outside_dir.to_string_lossy(),
                            "selectedSource": "JF::adc",
                            "frame": 0,
                            "frames": 1
                        },
                        "meta": {
                            "proposal": 999998,
                            "run": 309,
                            "data": "proc",
                            "openedByPath": true,
                            "hasNextRun": false,
                            "hasPrevRun": false
                        }
                    },
                    "2": {
                        "active": {
                            "displayPath": run_dir.to_string_lossy(),
                            "selectedSource": "OUT_OF_RANGE::pixels",
                            "frame": 0,
                            "frames": 1
                        },
                        "meta": {
                            "proposal": 999999,
                            "run": 309,
                            "data": "raw",
                            "openedByPath": true
                        }
                    }
                }
            })),
            None,
            0,
            2,
        );
        assert!(active_meta.is_some());
        assert_eq!(bridge.meta_for(0).unwrap()["hasNextRun"], json!(true));
        assert_eq!(bridge.meta_for(0).unwrap()["hasPrevRun"], json!(true));
        assert!(
            bridge.meta_for(1).is_none(),
            "dir outside --root must be pruned"
        );
        assert!(
            bridge.meta_for(2).is_none(),
            "config index >= count_after must be pruned"
        );
        assert_eq!(bridge.config_count(), 2);

        // 3. Hardened access checks: reject `/tmp` (not a run dir) when root is None,
        // reject `..` traversal, and enforce proposal dispatch when openedByPath is false.
        let mut cache = HashMap::new();
        assert!(!can_access_euxfel_config(
            &ActiveEuxfel {
                display_path: std::env::temp_dir().to_string_lossy().into_owned(),
                selected_source: "A".into(),
                frame: 0,
                frames: 1,
            },
            &json!({ "openedByPath": true }),
            None,
            &mut cache,
        ));
        let traversal = format!("{}/../outside/r0309", allowed.to_string_lossy());
        assert!(!can_access_euxfel_config(
            &ActiveEuxfel {
                display_path: traversal,
                selected_source: "A".into(),
                frame: 0,
                frames: 1,
            },
            &json!({ "openedByPath": true }),
            None,
            &mut cache,
        ));
        // When openedByPath is false, a spoofed readable displayPath cannot bypass proposal lookup.
        assert!(!can_access_euxfel_config(
            &ActiveEuxfel {
                display_path: run_dir.to_string_lossy().into_owned(),
                selected_source: "A".into(),
                frame: 0,
                frames: 1,
            },
            &json!({ "proposal": 999999, "run": 309, "data": "raw", "openedByPath": false }),
            Some(&allowed),
            &mut cache,
        ));
        // sync_configuration_state prunes out-of-range configs too.
        bridge.sync_configuration_state(0, 1);
        assert_eq!(bridge.config_count(), 1);
        assert!(bridge.meta_for(0).is_some());

        // 4. Strict type normalization prevents Rust-vs-Python coercion mismatches
        // (`openedByPath: 1`, `proposal: "999999"`, `r0000`, non-canonical `"+0"` keys).
        assert_eq!(
            parse_euxfel_display_path("/gpfs/exfel/exp/HED/202601/p011658/raw/r0000"),
            None
        );
        let parsed = parse_snapshot_configs(
            &json!({
                "configs": {
                    "+0": {
                        "active": { "displayPath": run_dir.to_string_lossy(), "selectedSource": "X", "frame": 0, "frames": 1 },
                        "meta": { "openedByPath": true }
                    },
                    "0": {
                        "active": { "displayPath": run_dir.to_string_lossy(), "selectedSource": "V", "frame": 0, "frames": 1 },
                        "meta": { "proposal": "999999", "run": "1", "openedByPath": 1, "data": "bogus" }
                    }
                }
            }),
            4,
        );
        assert_eq!(parsed.len(), 1);
        let norm_meta = &parsed.get(&0).unwrap().meta;
        assert_eq!(norm_meta["proposal"], Value::Null);
        assert_eq!(norm_meta["run"], Value::Null);
        assert_eq!(norm_meta["openedByPath"], json!(false));
        assert_eq!(norm_meta["data"], json!("all"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn update_cache_stats_updates_all_configs_and_recovery_strips_cache() {
        let cfg = EuxfelConfig {
            python: None,
            worker_script: None,
            enabled: false,
        };
        let bridge = EuxfelSessionBridge::new(cfg, None);
        let generation = bridge.generation();
        bridge.sync_configuration_state(0, 2);
        assert!(bridge.set_config_if_generation(
            generation,
            0,
            ActiveEuxfel {
                display_path: "/gpfs/exfel/exp/HED/202601/p011658/proc/r0476".into(),
                selected_source: "JF".into(),
                frame: 0,
                frames: 10,
            },
            json!({
                "proposal": 11658,
                "run": 476,
                "cache": { "cachedRuns": 4, "maxRuns": 16, "memoryMb": 120.5, "maxMemoryMb": 1024 }
            }),
        ));
        assert!(bridge.set_config_if_generation(
            generation,
            1,
            ActiveEuxfel {
                display_path: "/gpfs/exfel/exp/HED/202601/p011658/raw/r0476".into(),
                selected_source: "Varex".into(),
                frame: 0,
                frames: 10,
            },
            json!({
                "proposal": 11658,
                "run": 476,
                "cache": { "cachedRuns": 4, "maxRuns": 16, "memoryMb": 120.5, "maxMemoryMb": 1024 }
            }),
        ));

        let snap = bridge.recovery_snapshot().expect("snapshot");
        assert!(snap["configs"]["0"]["meta"].get("cache").is_none());
        assert!(snap["configs"]["1"]["meta"].get("cache").is_none());

        // normalize_restored_meta strips foreign/stale `cache` from restored `.dio`/checkpoints.
        let mut restored_meta = json!({
            "proposal": 11658,
            "run": 476,
            "data": "all",
            "openedByPath": false,
            "cache": { "cachedRuns": 9, "diskDir": "/home/other/.cache" }
        });
        normalize_restored_meta(&mut restored_meta);
        assert!(restored_meta.get("cache").is_none());

        // Switching to Config 1 propagates the latest cache stats (with monotonic seq).
        let cfg1_meta = bridge.on_config_selected(1, 2).expect("config 1 meta");
        let seq_before = cfg1_meta["cache"]["seq"].as_u64().expect("seq");
        assert_eq!(cfg1_meta["cache"]["cachedRuns"], json!(4));

        let cleared = json!({
            "cachedRuns": 1,
            "maxRuns": 16,
            "memoryMb": 0.0,
            "maxMemoryMb": 1024,
            "diskMb": 0.0,
            "maxDiskMb": 4096,
            "diskKind": "disk",
            "hit": false
        });
        let updated = bridge.update_cache_stats(cleared).expect("selected meta");
        let seq_after = updated["cache"]["seq"].as_u64().expect("seq after");
        assert!(seq_after > seq_before);
        assert_eq!(updated["cache"]["cachedRuns"], json!(1));
        assert_eq!(
            bridge.meta_for(0).unwrap()["cache"]["seq"],
            json!(seq_after)
        );
        assert_eq!(
            bridge.meta_for(1).unwrap()["cache"]["seq"],
            json!(seq_after)
        );
    }

    #[test]
    fn bump_generation_supersedes_older_euxfel_steps() {
        let bridge = EuxfelSessionBridge::new(
            EuxfelConfig {
                python: None,
                worker_script: None,
                enabled: false,
            },
            None,
        );
        let gen0 = bridge.generation();
        let gen1 = bridge.bump_generation();
        let gen2 = bridge.bump_generation();
        assert_ne!(gen0, gen1);
        assert_ne!(gen1, gen2);
        assert_eq!(bridge.generation(), gen2);
        assert!(
            !bridge.set_config_if_generation(
                gen1,
                0,
                ActiveEuxfel {
                    selected_source: "varex".into(),
                    frame: 0,
                    frames: 1,
                    display_path: "euxfel://p011658/r0894".into(),
                },
                json!({}),
            ),
            "superseded generation must be rejected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn euxfel_worker_spawn_does_not_inherit_non_cloexec_fd() {
        use std::os::fd::AsRawFd;
        let script = std::env::temp_dir().join(format!(
            "dioptas_fd_probe_{}_{}.py",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(
            &script,
            r#"import json, os, sys
req = json.loads(sys.stdin.readline())
fd = int(req['fd'])
try:
    os.fstat(fd)
    inherited = True
except OSError:
    inherited = False
print(json.dumps({'ok': True, 'inherited': inherited, 'pgid': os.getpgrp(), 'pid': os.getpid()}), flush=True)
"#,
        )
        .unwrap();
        let file = std::fs::File::open("/dev/null").unwrap();
        let raw_fd = file.as_raw_fd();
        let cfg = EuxfelConfig {
            python: Some(PathBuf::from("python3")),
            worker_script: Some(script.clone()),
            enabled: false,
        };
        let mut worker = EuxfelWorker::spawn(&cfg).expect("spawn probe worker");
        let reply = worker.call(&json!({"fd": raw_fd})).expect("probe reply");
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["inherited"], false);
        assert_eq!(reply["pgid"], reply["pid"]);
        drop(worker);
        let _ = std::fs::remove_file(&script);
    }
}
