//! Project presets hold connection preferences only. Loading never starts a receiver.
use super::*;

#[derive(Serialize, Deserialize)]
struct Preset {
    endpoint: String,
    protocol: String,
    socket_type: String,
    topic: String,
    pulse_mode: String,
    max_frames: usize,
    max_memory_mb: usize,
    linked: bool,
    sources: BTreeMap<usize, String>,
}

impl LiveStreamManager {
    pub(crate) fn project_preset(&self) -> Option<Value> {
        let st = self.shared.lock().unwrap();
        if st.endpoint.is_empty() || (!st.active && st.preset_sources.is_none()) {
            return None;
        }
        let mut sources = st
            .preset_sources
            .clone()
            .unwrap_or_else(|| st.config_sources.clone());
        if sources.is_empty()
            && let (Some(i), Some(key)) = (st.primary_config, &st.selected_source)
        {
            sources.insert(i, key.clone());
        }
        Some(json!(Preset {
            endpoint: st.endpoint.clone(),
            protocol: st.protocol.as_str().into(),
            socket_type: st.socket_type.as_str().into(),
            topic: st.topic.clone(),
            pulse_mode: st.pulse_mode.as_str().into(),
            max_frames: st.max_frames,
            max_memory_mb: st.max_memory_mb,
            linked: !st.unlinked,
            sources,
        }))
    }

    pub(crate) fn from_project(value: &Value, count: usize) -> Self {
        let manager = Self::default();
        // An invalid optional preset must never prevent access to scientific data.
        let Ok(p) = serde_json::from_value::<Preset>(value.clone()) else {
            return manager;
        };
        let (Ok(endpoints), Ok(protocol), Ok(socket_type), Ok(pulse_mode)) = (
            parse_endpoints(&p.endpoint),
            StreamProtocol::parse(&p.protocol),
            SocketKind::parse(&p.socket_type),
            PulseReduction::parse(&p.pulse_mode),
        ) else {
            return manager;
        };
        if p.sources
            .iter()
            .any(|(&i, key)| i >= count || key.trim().is_empty())
            || !(MIN_MAX_FRAMES..=MAX_MAX_FRAMES).contains(&p.max_frames)
            || !(MIN_MAX_MEMORY_MB..=MAX_MAX_MEMORY_MB).contains(&p.max_memory_mb)
            || (protocol == StreamProtocol::Metro && socket_type != SocketKind::Sub)
        {
            return manager;
        }
        {
            let mut st = manager.shared.lock().unwrap();
            st.endpoint = endpoints.join(", ");
            st.endpoints = endpoints;
            st.protocol = protocol;
            st.socket_type = socket_type;
            st.topic = p.topic;
            st.pulse_mode = pulse_mode;
            st.max_frames = p.max_frames;
            st.max_memory_mb = p.max_memory_mb;
            st.unlinked = !p.linked;
            st.preset_sources = Some(p.sources);
        }
        manager
    }

    pub(crate) fn reconnect_preset(&mut self, buffer_only: bool) -> Result<(), String> {
        let (opts, sources) = {
            let st = self.shared.lock().unwrap();
            let sources = st
                .preset_sources
                .clone()
                .filter(|_| !st.active)
                .ok_or("No disconnected stream preset.")?;
            (
                LiveStreamConnectOptions {
                    endpoint: st.endpoint.clone(),
                    protocol: st.protocol,
                    socket_type: st.socket_type,
                    topic: st.topic.clone(),
                    pulse_mode: st.pulse_mode,
                    max_frames: st.max_frames,
                    max_memory_mb: st.max_memory_mb,
                    selected_source: None,
                    config_sources: Default::default(),
                    primary_config: None,
                },
                sources,
            )
        };
        self.connect(opts)?;
        if !sources.is_empty() {
            let mut st = self.shared.lock().unwrap();
            st.preset_sources = Some(sources);
            st.preset_buffer_only = Some(buffer_only);
        }
        Ok(())
    }

    pub(crate) fn review_sources(&self) {
        let mut st = self.shared.lock().unwrap();
        if st.awaiting_sources() {
            st.preset_buffer_only = None;
        }
    }

    // Only resume a complete, verified mapping. A renamed or late detector
    // must not redirect an image into another configuration.
    pub(crate) fn try_preset(
        &self,
        primary: usize,
        count: usize,
        check: impl Fn(usize, [usize; 2]) -> Result<(), String>,
    ) {
        let mut st = self.shared.lock().unwrap();
        if !st.awaiting_sources() {
            return;
        }
        let Some(buffer_only) = st.preset_buffer_only else {
            return;
        };
        let Some(mapping) = st.preset_sources.as_ref() else {
            return;
        };
        if mapping.is_empty() || mapping.keys().any(|&i| i >= count) {
            st.preset_buffer_only = None;
            return;
        }
        let shapes = st.source_shapes();
        for (&idx, key) in mapping {
            let Some(&shape) = shapes.get(key.as_str()) else {
                return;
            };
            if let Err(error) = check(idx, shape) {
                st.error = Some(error);
                st.preset_buffer_only = None;
                return;
            }
        }
        let sources = st.preset_sources.take().unwrap();
        st.route_sources(primary, sources, count == 1, buffer_only);
    }
}
