//! Exact train storage and Varex matching for live and paused views.
use super::*;
impl LiveStreamShared {
    pub(super) fn source_for_config(&self, cfg: usize) -> Option<&String> {
        if self.config_sources.is_empty() && self.primary_config == Some(cfg) {
            self.selected_source.as_ref()
        } else {
            self.config_sources.get(&cfg)
        }
    }

    // A companion may have allocated a slot before this detector arrived.
    // Order exact exposures by train ID, or receipt for streams without IDs.
    pub(super) fn source_positions(&self, key: &str) -> Vec<usize> {
        let mut positions: Vec<_> = self
            .frames
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.source_seqs.contains_key(key).then_some(i))
            .collect();
        if positions.iter().all(|&i| self.frames[i].train_id.is_some()) {
            positions.sort_unstable_by_key(|&i| self.frames[i].train_id);
        } else {
            positions.sort_unstable_by_key(|&i| self.frames[i].source_seqs[key]);
        }
        positions
    }

    pub(super) fn follows_source(&self, key: &str) -> bool {
        if self.config_sources.is_empty() {
            self.primary_config
                .is_some_and(|cfg| !self.held.contains(&cfg))
                && self.selected_source.as_deref() == Some(key)
        } else {
            self.config_sources
                .iter()
                .any(|(cfg, src)| src == key && !self.held.contains(cfg))
        }
    }

    // Browsing older frames must not make previously seen shots new.
    pub(super) fn source_views(&self) -> BTreeMap<&String, Value> {
        self.routed_sources()
            .map(|key| {
                let view = self.displayed_sources.get(key);
                let positions = self.source_positions(key);
                let count = positions.len();
                let mut index = 0;
                let mut unseen = 0;
                for (i, &pos) in positions.iter().enumerate() {
                    let train = &self.frames[pos];
                    let seq = train.source_seqs[key];
                    if view.is_some_and(|v| v.seq == seq) {
                        index = i + 1;
                    }
                    if view.is_none_or(|v| match (train.train_id, v.seen_train) {
                        (Some(id), Some(seen)) if id != seen => id > seen,
                        _ => seq > v.seen_through,
                    }) {
                        unseen += 1;
                    }
                }
                let latest = positions.last().map(|&pos| &self.frames[pos]);
                (
                    key,
                    json!({
                        "count":count, "index":index, "unseen":unseen,
                        "evicted":view.is_some() && index == 0,
                        "trainId":view.and_then(|v| v.train_id),
                        "receivedMs":view.map(|v| v.received_ms),
                        "latestTrainId":latest.and_then(|t| t.train_id),
                        "latestReceivedMs":latest.map(|t| t.source_arrivals[key]),
                    }),
                )
            })
            .collect()
    }

    pub(super) fn record_known_sources(&mut self, sources: impl IntoIterator<Item = String>) {
        for key in sources {
            if !self.known_sources.contains(&key) {
                self.known_sources.push(key);
            }
        }
        if !self.awaiting_sources()
            && self.selected_source.as_ref().is_none_or(|s| s.is_empty())
            && let Some(first) = self.known_sources.first()
        {
            self.selected_source = Some(first.clone());
        }
    }

    // Keep the ring exact for dark capture and later exact arrivals. Resolve
    // missing mapped detectors only when polling or browsing a particular train.
    pub(super) fn matched_train(&self, idx: usize) -> BufferedTrain {
        let mut train = self.frames[idx].clone();
        let Some(id) = train.train_id else {
            return train;
        };
        // An unrelated view must not trigger replay of a neighbouring image.
        let mut anchors = self
            .config_sources
            .values()
            .filter(|key| train.planes.contains_key(*key))
            .peekable();
        if anchors.peek().is_none() {
            return train;
        }
        let varex_only = anchors.all(|key| is_varex(key));
        for source in self.config_sources.values() {
            if train.planes.contains_key(source) || !(varex_only || is_varex(source)) {
                continue;
            }
            let nearest = self
                .frames
                .iter()
                .filter_map(|other| {
                    let tid = other.train_id?;
                    let dist = tid.abs_diff(id);
                    if dist > VAREX_TRAIN_OFFSET {
                        return None;
                    }
                    Some((
                        dist,
                        tid,
                        other.planes.get(source)?,
                        other.source_arrivals[source],
                        other.source_seqs[source],
                    ))
                })
                .min_by_key(|&(dist, tid, _, _, _)| (dist, tid));
            if let Some((_, tid, plane, arrived, seq)) = nearest {
                train.source_seqs.insert(source.clone(), seq);
                train.source_arrivals.insert(source.clone(), arrived);
                train.source_ids.insert(source.clone(), tid);
                train.planes.insert(source.clone(), plane.clone());
            }
        }
        train
    }

    pub(super) fn push_train(&mut self, decoded: DecodedTrain) {
        self.reset_defaults_if_needed();
        if decoded.planes.is_empty() {
            return;
        }
        let received_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.record_known_sources(decoded.planes.keys().cloned());

        if decoded
            .source_ids
            .values()
            .any(|id| Some(*id) != decoded.train_id)
        {
            // Split mixed Karabo packets before buffering. Keep the selected
            // camera (or the message reference) as the last, visible train.
            let mut groups = BTreeMap::<Option<u64>, DecodedTrain>::new();
            let mut reference = decoded.train_id;
            for (key, plane) in decoded.planes {
                let id = key
                    .split_once("::")
                    .and_then(|(src, _)| decoded.source_ids.get(src))
                    .copied()
                    .or(decoded.train_id);
                if self.config_sources.is_empty() && self.selected_source.as_ref() == Some(&key) {
                    reference = id;
                }
                let group = groups.entry(id).or_default();
                group.train_id = id;
                group.planes.insert(key, plane);
            }
            let primary = groups.remove(&reference);
            for group in groups.into_values().chain(primary) {
                self.push_exact(group, received_ms);
            }
            return;
        }
        self.push_exact(decoded, received_ms);
    }

    fn push_exact(&mut self, decoded: DecodedTrain, received_ms: u64) {
        self.next_seq += 1;
        let seq = self.next_seq;
        // Coalesce matching train_id arrivals from concurrent endpoints or asynchronous Metro views
        // into the same BufferedTrain so multi-detector frames stay aligned by train ID.
        if let Some(tid) = decoded.train_id
            && let Some(pos) = self.frames.iter().rposition(|t| t.train_id == Some(tid))
        {
            let newest = pos + 1 == self.frames.len();
            let target = &mut self.frames[pos];
            for (key, plane) in decoded.planes {
                target.source_seqs.insert(key.clone(), seq);
                target.source_arrivals.insert(key.clone(), received_ms);
                let added = plane.byte_len();
                if let Some(prev) = target.planes.insert(key, plane) {
                    self.total_bytes = self.total_bytes.saturating_sub(prev.byte_len());
                }
                self.total_bytes += added;
            }
            if newest && self.pinned_seq != Some(target.seq) {
                target.seq = seq;
            }
            self.enforce_budget();
            return;
        }

        let train = BufferedTrain {
            manual_config: None,
            source_seqs: decoded.planes.keys().map(|k| (k.clone(), seq)).collect(),
            source_ids: BTreeMap::new(),
            source_arrivals: decoded
                .planes
                .keys()
                .map(|k| (k.clone(), received_ms))
                .collect(),
            seq,
            train_id: decoded.train_id,
            received_ms,
            planes: decoded.planes,
        };
        self.total_bytes += train.byte_len();
        self.frames.push_back(train);
        self.received_count += 1;

        let now = Instant::now();
        self.arrival_times.push_back(now);
        while self
            .arrival_times
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > RATE_WINDOW)
        {
            self.arrival_times.pop_front();
        }
        self.enforce_budget();
    }

    pub(super) fn enforce_budget(&mut self) {
        let max_bytes = self.max_memory_mb * 1024 * 1024;
        while self.frames.len() > self.max_frames
            || (self.total_bytes > max_bytes && self.frames.len() > 1)
        {
            // Keep the frame the user is actively inspecting while paused, if there is another
            // older unpinned frame we can drop first.
            // With room for only one frame, prefer the new shot. The
            // displayed image is separately owned by the session.
            let idx = self
                .frames
                .iter()
                .take(self.frames.len() - 1)
                .position(|t| {
                    Some(t.seq) != self.pinned_seq
                        && !(self.paused
                            && self.config_sources.len() > 1
                            && !self.unlinked
                            && t.source_seqs.iter().any(|(key, &seq)| {
                                self.displayed_sources
                                    .get(key)
                                    .is_some_and(|v| v.seq == seq)
                            }))
                })
                .unwrap_or(0);
            if self.frames.len() == 1 {
                break;
            }
            if let Some(removed) = self.frames.remove(idx) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_len());
                if removed.seq > self.last_applied_seq {
                    self.dropped_count += 1;
                }
            }
        }
    }
}
