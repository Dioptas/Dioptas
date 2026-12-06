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
        atomic::{AtomicBool, Ordering},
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
        let mut child = cmd
            .spawn()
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
        // Send SIGTERM before SIGKILL on Unix so blocked GPFS reads still invoke Python's SIGTERM cleanup.
        #[cfg(unix)]
        {
            let pid = self.child.id().to_string();
            let _ = Command::new("kill")
                .args(["-TERM", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            for _ in 0..12 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(25));
            }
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
}

struct BridgeState {
    generation: u64,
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
    worker_alive: AtomicBool,
    state: Mutex<BridgeState>,
    /// Serializes (worker frame write -> processor open_external_frame) and local file opens per WS session.
    pub step_lock: tokio::sync::Mutex<()>,
}

impl EuxfelSessionBridge {
    pub fn new(config: EuxfelConfig, root: Option<PathBuf>) -> Self {
        Self {
            config,
            root,
            worker: Mutex::new(None),
            worker_alive: AtomicBool::new(false),
            state: Mutex::new(BridgeState {
                generation: 1,
                selected_config: 0,
                config_count: 1,
                configs: HashMap::new(),
                worker_hydrated: true,
                latest_cache: None,
                cache_seq: 0,
            }),
            step_lock: tokio::sync::Mutex::new(()),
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
        const MAX_CONFIG_INDEX: usize = 1024;
        let Some(configs_obj) = snapshot.get("configs").and_then(Value::as_object) else {
            return false;
        };
        if configs_obj.len() > MAX_CONFIG_INDEX {
            return false;
        }
        let mut parsed = HashMap::new();
        for (idx_str, entry) in configs_obj {
            let Ok(idx) = idx_str.parse::<usize>() else {
                continue;
            };
            if idx >= MAX_CONFIG_INDEX {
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
                },
            );
        }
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
        guard.selected_config = selected_config;
        guard.config_count = config_count;
        guard.configs = parsed;
        guard.worker_hydrated = false;
        true
    }

    /// Best-effort fallback when recovering a legacy checkpoint saved before `recoveryUi.euxfel`
    /// was persisted: detects a EuXFEL run display path from the restored processor state.
    pub fn restore_from_processor_state(&self, state: &Value) -> bool {
        let Some(image_path) = state.get("imagePath").and_then(Value::as_str) else {
            return false;
        };
        let Some((proposal, run, inferred_data, is_avg)) = parse_euxfel_display_path(image_path)
        else {
            return false;
        };
        let cfg_idx = state
            .get("configurationIndex")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0);
        let cfg_count = state
            .get("configurationCount")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(1)
            .max(1);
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
        let mut guard = self.state.lock().unwrap();
        guard.generation = guard.generation.wrapping_add(1);
        guard.selected_config = cfg_idx;
        guard.config_count = cfg_count.max(cfg_idx.saturating_add(1));
        guard.configs.clear();
        guard.configs.insert(
            cfg_idx,
            ConfigEuxfel {
                active: ActiveEuxfel {
                    display_path: image_path.to_owned(),
                    selected_source,
                    frame,
                    frames,
                },
                meta,
            },
        );
        guard.worker_hydrated = false;
        true
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn selected_config(&self) -> usize {
        self.state.lock().unwrap().selected_config
    }

    pub fn config_count(&self) -> usize {
        self.state.lock().unwrap().config_count
    }

    pub fn sync_configuration_state(&self, selected_config: usize, config_count: usize) {
        let mut guard = self.state.lock().unwrap();
        guard.selected_config = selected_config;
        guard.config_count = config_count.max(1);
    }

    pub fn active(&self) -> Option<ActiveEuxfel> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&guard.selected_config)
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
            .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone()))
    }

    pub fn meta_for(&self, config_index: usize) -> Option<Value> {
        let guard = self.state.lock().unwrap();
        guard
            .configs
            .get(&config_index)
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
        guard
            .configs
            .insert(config_index, ConfigEuxfel { active, meta });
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
        if new_count > guard.config_count
            && let Some(cloned) = guard.configs.get(&from_index).cloned()
        {
            guard.configs.insert(new_index, cloned);
        }
        guard.selected_config = new_index;
        guard.config_count = new_count.max(1);
        guard
            .configs
            .get(&new_index)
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
                .map(|c| Self::meta_with_latest_cache(&guard, c.meta.clone())),
            actually_removed,
        )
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
            configs.insert(
                idx.to_string(),
                json!({
                    "proposal": meta.get("proposal").cloned().unwrap_or(Value::Null),
                    "run": meta.get("run").cloned().unwrap_or(Value::Null),
                    "data": meta.get("data").cloned().unwrap_or(json!("all")),
                    "openedByPath": meta.get("openedByPath").cloned().unwrap_or(json!(false)),
                    "displayPath": cfg.active.display_path,
                    "selectedSource": cfg.active.selected_source,
                    "frame": cfg.active.frame,
                    "detectorLock": meta.get("detectorLock").cloned().unwrap_or(json!(true)),
                    "lockedLabel": meta.get("lockedLabel").cloned().unwrap_or(json!(cfg.active.selected_source)),
                    "lockedCalibrated": locked_calibrated,
                    "pulseMode": meta.get("pulseMode").cloned().unwrap_or(json!("step")),
                    "pulsePicker": meta.get("pulsePicker").cloned().unwrap_or(Value::Null),
                    "autoDark": meta.get("autoDark").cloned().unwrap_or(Value::Null),
                    "averageRun": meta.get("averageRun").cloned().unwrap_or(json!(false)),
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
        if let Some(root) = &self.root
            && let Some(obj) = request.as_object_mut()
        {
            obj.insert("root".into(), json!(root.to_string_lossy()));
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
            && let Some((restore_gen, active_has_entry, restore_req)) =
                self.build_worker_restore_request(op != "open_run")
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

fn normalize_restored_meta(meta: &mut Value) {
    let Some(obj) = meta.as_object_mut() else {
        return;
    };
    obj.remove("companionWarnings");
    obj.remove("cache");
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
    let run = run_digits.parse::<u64>().ok()?;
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

/// Inject `result["euxfel"] = euxfel_meta` into a `dioptas-processor` binary packet
/// without touching the trailing raw pixel buffers.
pub fn inject_euxfel_metadata(packet: &[u8], euxfel_meta: Value) -> Result<Vec<u8>, String> {
    if packet.len() < 4 {
        return Err("Truncated processor packet".into());
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    if 4 + header_len > packet.len() {
        return Err("Truncated processor packet header".into());
    }
    let mut header: Value =
        serde_json::from_slice(&packet[4..4 + header_len]).map_err(|e| e.to_string())?;
    if let Some(result) = header.get_mut("result").and_then(Value::as_object_mut) {
        result.insert("euxfel".into(), euxfel_meta);
    }
    let new_header = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    let trailing = &packet[4 + header_len..];
    let mut out = Vec::with_capacity(4 + new_header.len() + trailing.len());
    out.extend_from_slice(&(new_header.len() as u32).to_le_bytes());
    out.extend_from_slice(&new_header);
    out.extend_from_slice(trailing);
    Ok(out)
}

/// Inspect a processor packet to check whether an `open_image` / `open_project` / `new_project`
/// call actually committed a replacement (not an error, cancellation, or deferred modal prompt).
pub fn packet_committed_replacement(packet: &[u8]) -> bool {
    if packet.len() < 4 {
        return false;
    }
    let header_len = u32::from_le_bytes(packet[..4].try_into().unwrap()) as usize;
    if 4 + header_len > packet.len() {
        return false;
    }
    let Ok(header) = serde_json::from_slice::<Value>(&packet[4..4 + header_len]) else {
        return false;
    };
    let Some(result) = header.get("result") else {
        return false;
    };
    if result["ok"].as_bool() != Some(true) {
        return false;
    }
    if result["cancelled"].as_bool() == Some(true)
        || result["unchanged"].as_bool() == Some(true)
        || result["needsSourceSelection"].as_bool() == Some(true)
        || result["confirmCalibrationReset"].as_bool() == Some(true)
        || result["needsDecision"].as_bool() == Some(true)
    {
        return false;
    }
    true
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

        let out = inject_euxfel_metadata(&packet, json!({ "run": 42 })).unwrap();
        let hlen = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let parsed: Value = serde_json::from_slice(&out[4..4 + hlen]).unwrap();
        assert_eq!(parsed["result"]["euxfel"]["run"], json!(42));
        assert_eq!(&out[4 + hlen..], &[1, 2, 3, 4]);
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
}
