//! Exact train storage and Varex matching for live and paused views.
use super::*;
impl LiveStreamShared {
    pub(super) fn record_known_sources(&mut self, sources: impl IntoIterator<Item = String>) {
        for key in sources {
            if !self.known_sources.contains(&key) {
                self.known_sources.push(key);
            }
        }
        if self.selected_source.as_ref().is_none_or(|s| s.is_empty())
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
                    ))
                })
                .min_by_key(|&(dist, tid, _, _)| (dist, tid));
            if let Some((_, tid, plane, arrived)) = nearest {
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
        // Coalesce matching train_id arrivals from concurrent endpoints or asynchronous Metro views
        // into the same BufferedTrain so multi-detector frames stay aligned by train ID.
        if let Some(tid) = decoded.train_id
            && let Some(pos) = self.frames.iter().rposition(|t| t.train_id == Some(tid))
        {
            let newest = pos + 1 == self.frames.len();
            let mut late_keys: Vec<String> = Vec::new();
            if !newest {
                for key in decoded.planes.keys() {
                    if !self
                        .frames
                        .range(pos + 1..)
                        .any(|f| f.planes.contains_key(key))
                    {
                        late_keys.push(key.clone());
                    }
                }
            }
            let target = &mut self.frames[pos];
            for (key, plane) in decoded.planes {
                if newest {
                    self.pending_late.remove(&key);
                }
                target.source_arrivals.insert(key.clone(), received_ms);
                let added = plane.byte_len();
                if let Some(prev) = target.planes.insert(key, plane) {
                    self.total_bytes = self.total_bytes.saturating_sub(prev.byte_len());
                }
                self.total_bytes += added;
            }
            if newest {
                self.next_seq += 1;
                target.seq = self.next_seq;
            } else if !late_keys.is_empty() {
                self.next_seq += 1;
                for key in late_keys {
                    self.pending_late.insert(key, (self.next_seq, tid));
                }
            }
            self.enforce_budget();
            return;
        }

        for key in decoded.planes.keys() {
            self.pending_late.remove(key);
        }

        self.next_seq += 1;
        let seq = self.next_seq;
        let train = BufferedTrain {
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
            let evict_idx = if let Some(pin) = self.pinned_seq {
                self.frames.iter().position(|t| t.seq != pin)
            } else {
                Some(0)
            };
            let Some(idx) = evict_idx else {
                break;
            };
            if self.frames.len() == 1 {
                break;
            }
            if let Some(removed) = self.frames.remove(idx) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_len());
                if let Some(id) = removed.train_id {
                    self.pending_late.retain(|_, (_, tid)| *tid != id);
                }
                if removed.seq > self.last_applied_seq {
                    self.dropped_count += 1;
                }
            }
        }
    }
}
