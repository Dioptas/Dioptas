//! Playback is indexed by complete shots. The acquisition ring stays in exact
//! train order so independent inspection and dark capture retain every frame.
use super::*;

pub(crate) enum Playback {
    Latest,
    Step(i64),
    Select(usize),
    Current,
}

struct Timeline<'a> {
    keys: Vec<&'a String>,
    // Each row contains the exact ring positions of one shot's detectors.
    shots: Vec<Vec<usize>>,
    waiting: Vec<&'a String>,
}

impl LiveStreamShared {
    // Maximize the number of ordered pairs, then minimize total ID offset.
    // Greedy nearest-neighbour matching loses a shot for e.g. JF [100,102]
    // and Varex [98,100]. The table is bounded by the 500-frame ring.
    fn align_varex(
        &self,
        mut shots: Vec<Vec<usize>>,
        positions: &[usize],
        key: &str,
    ) -> Vec<Vec<usize>> {
        let distance =
            |idx: usize, pos: usize| match (self.frames[idx].train_id, self.frames[pos].train_id) {
                (Some(a), Some(b)) => Some(a.abs_diff(b)).filter(|&d| d <= VAREX_TRAIN_OFFSET),
                _ if idx == pos => Some(0),
                _ => None,
            };
        let width = positions.len() + 1;
        // Preserve the actual paused pair when a closer candidate arrives or
        // a neighbouring shot is evicted. Play clears the pin before matching.
        let pinned = self.pinned_seq.and_then(|seq| {
            let shown = self.displayed_sources.get(key)?.seq;
            let col = positions
                .iter()
                .position(|&p| self.frames[p].source_seqs[key] == shown)?;
            let row = shots.iter().position(|r| self.frames[r[0]].seq == seq)?;
            Some((row, col))
        });
        let mut scores = vec![(false, 0u16, 0i16); (shots.len() + 1) * width];
        let paired = |score: (bool, u16, i16), i, j, dist: u64| {
            (
                score.0 || pinned == Some((i, j)),
                score.1 + 1,
                score.2 - dist as i16,
            )
        };
        for (i, row) in shots.iter().enumerate() {
            for (j, &pos) in positions.iter().enumerate() {
                let k = (i + 1) * width + j + 1;
                let mut best = scores[k - width].max(scores[k - 1]);
                if let Some(dist) = distance(row[0], pos) {
                    best = best.max(paired(scores[k - width - 1], i, j, dist));
                }
                scores[k] = best;
            }
        }
        let mut matched = Vec::new();
        let mut j = positions.len();
        while j > 0 && !shots.is_empty() {
            let k = shots.len() * width + j;
            let pos = positions[j - 1];
            if let Some(dist) = distance(shots[shots.len() - 1][0], pos)
                && paired(scores[k - width - 1], shots.len() - 1, j - 1, dist) == scores[k]
            {
                let mut row = shots.pop().unwrap();
                row.push(pos);
                matched.push(row);
                j -= 1;
            } else if scores[k - 1] == scores[k] {
                j -= 1;
            } else {
                shots.pop();
            }
        }
        matched.reverse();
        matched
    }

    fn timeline(&self) -> Option<Timeline<'_>> {
        if self.unlinked {
            return None;
        }
        let mut keys: Vec<_> = self
            .config_sources
            .iter()
            .filter(|(cfg, _)| !self.held.contains(cfg))
            .map(|(_, key)| key)
            .collect();
        keys.sort_unstable_by_key(|key| (is_varex(key), *key));
        keys.dedup();
        if keys.len() < 2 {
            return None;
        }
        // Anchor on a non-Varex source regardless of the selected configuration.
        // Consume each exposure at most once, even for overlapping ±2 windows.
        let positions: Vec<_> = keys.iter().map(|key| self.source_positions(key)).collect();
        let mut shots: Vec<_> = positions[0].iter().map(|&idx| vec![idx]).collect();
        for (i, key) in keys.iter().enumerate().skip(1) {
            if is_varex(key) {
                shots = self.align_varex(shots, &positions[i], key);
            } else {
                shots.retain_mut(|row| {
                    let idx = row[0];
                    if !self.frames[idx].planes.contains_key(*key) {
                        return false;
                    }
                    row.push(idx);
                    true
                });
            }
        }
        let mut waiting = Vec::new();
        if positions.iter().any(|p| !p.is_empty()) {
            for (i, p) in positions.iter().enumerate() {
                if p.is_empty() || shots.last().is_some_and(|row| p.last() == Some(&row[i])) {
                    waiting.push(keys[i]);
                }
            }
            if waiting.len() == keys.len() {
                waiting.clear();
            } else if waiting.is_empty() {
                // Both sources have data but their newest IDs are too far apart.
                let last: Vec<_> = positions
                    .iter()
                    .map(|p| p.last().and_then(|&idx| self.frames[idx].train_id))
                    .collect();
                let newest = last.iter().max();
                waiting.extend(
                    keys.iter()
                        .zip(&last)
                        .filter(|(_, id)| Some(*id) != newest)
                        .map(|(&key, _)| key),
                );
            }
        }
        Some(Timeline {
            keys,
            shots,
            waiting,
        })
    }
}

impl Timeline<'_> {
    fn current(&self, st: &LiveStreamShared, key: &str) -> Option<usize> {
        let i = self.keys.iter().position(|k| k.as_str() == key)?;
        let seq = st.displayed_sources.get(key)?.seq;
        self.shots
            .iter()
            .position(|row| st.frames[row[i]].source_seqs[key] == seq)
    }

    fn train(&self, st: &LiveStreamShared, index: usize) -> BufferedTrain {
        let row = &self.shots[index];
        let mut train = st.frames[row[0]].clone();
        for (&key, &pos) in self.keys.iter().zip(row).skip(1) {
            let other = &st.frames[pos];
            if pos == row[0] {
                continue;
            }
            train.planes.insert(key.clone(), other.planes[key].clone());
            train
                .source_seqs
                .insert(key.clone(), other.source_seqs[key]);
            train
                .source_arrivals
                .insert(key.clone(), other.source_arrivals[key]);
            if let Some(id) = other.train_id {
                train.source_ids.insert(key.clone(), id);
            }
        }
        train
    }
}

impl LiveStreamManager {
    pub fn multiple_sources(&self) -> bool {
        self.shared.lock().unwrap().config_sources.len() > 1
    }

    pub fn pause_display(&self, cfg: usize, displaying_live: bool) {
        // A detector can be added while the first one is already paused.
        // Cancelling a wait on a saved run should hold only that run.
        if displaying_live && !self.shared.lock().unwrap().unlinked {
            self.pause()
        } else {
            self.hold_config(cfg, true)
        }
    }

    pub fn set_linked(&self, enabled: bool, cfg: usize, live: &[usize]) -> bool {
        let mut st = self.shared.lock().unwrap();
        let paused = st.paused || st.held.contains(&cfg);
        if enabled {
            // Holds on saved runs survive relinking.
            st.held.retain(|idx| !live.contains(idx));
            st.pinned_seq = None;
            st.paused = paused;
        } else if st.paused {
            let configs: Vec<_> = st.config_sources.keys().copied().collect();
            st.held.extend(configs);
            st.paused = false;
        }
        st.unlinked = !enabled;
        paused
    }

    pub fn playback_frame(
        &self,
        cfg: usize,
        action: Playback,
    ) -> Option<(BufferedTrain, usize, usize)> {
        let mut st = self.shared.lock().unwrap();
        let key = st.source_for_config(cfg)?.clone();
        let select = |len: usize, current: Option<usize>| {
            if len == 0 {
                return None;
            }
            Some(match action {
                Playback::Latest => len - 1,
                Playback::Step(delta) => {
                    (current? as i64 + delta).clamp(0, len as i64 - 1) as usize
                }
                Playback::Select(frame) => frame.saturating_sub(1).min(len - 1),
                Playback::Current => current?,
            })
        };
        let (train, idx, count) = if let Some(t) = st.timeline() {
            let idx = select(t.shots.len(), t.current(&st, &key))?;
            (t.train(&st, idx), idx, t.shots.len())
        } else {
            let positions = st.source_positions(&key);
            let current = st.displayed_sources.get(&key).and_then(|v| {
                positions
                    .iter()
                    .position(|&i| st.frames[i].source_seqs[&key] == v.seq)
            });
            let idx = select(positions.len(), current)?;
            let mut train = st.frames[positions[idx]].clone();
            train.planes.retain(|k, _| *k == key);
            train.manual_config = Some(cfg);
            (train, idx, positions.len())
        };
        if !matches!(action, Playback::Latest) || !st.connected {
            if st.connected {
                if st.unlinked {
                    st.held.insert(cfg);
                } else {
                    st.paused = true;
                }
            }
            st.pinned_seq = Some(train.seq);
            st.viewed_seq = Some(train.seq);
        }
        Some((train, idx, count))
    }

    pub fn poll_playback(&self, force: bool) -> Option<(BufferedTrain, usize, usize)> {
        let st = self.shared.lock().unwrap();
        if !force && (!st.connected || st.paused) {
            return None;
        }
        if let Some(t) = st.timeline() {
            // A stream may start with only one camera transmitting. Show it
            // until the companion has been seen, but never split a displayed pair.
            if t.shots.is_empty()
                && t.keys
                    .iter()
                    .any(|key| !st.displayed_sources.contains_key(*key))
            {
                drop(st);
                return self.take_latest_for_poll(force);
            }
            let idx = t.shots.len().checked_sub(1)?;
            let train = t.train(&st, idx);
            if !force
                && t.keys.iter().all(|&key| {
                    st.displayed_sources
                        .get(key)
                        .is_some_and(|v| v.seq == train.source_seqs[key])
                })
            {
                return None;
            }
            return Some((train, idx, t.shots.len()));
        }
        drop(st);
        self.take_latest_for_poll(force)
    }
}

impl LiveStreamShared {
    pub(super) fn playback_view(&self, cfg: usize) -> Option<Value> {
        let key = self.config_sources.get(&cfg)?;
        let t = self.timeline()?;
        if !t.keys.contains(&key) {
            return None;
        }
        Some(json!({
            "count": t.shots.len(),
            "index": t.current(self,key).map_or(0,|i|i+1),
            "waitingFor": t.waiting,
        }))
    }
}
