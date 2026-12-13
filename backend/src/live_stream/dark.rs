//! Capture an independent per-pulse dark from buffered frames.
use super::*;
impl LiveStreamShared {
    fn dark_anchor(&self, cfg_idx: usize) -> Result<(String, usize), String> {
        if self.frames.is_empty() {
            return Err(
                "Live stream buffer is empty; wait for frames before capturing a dark.".into(),
            );
        }
        let view_idx = self.current_view_index();
        let src_key = if !self.config_sources.is_empty() {
            self.config_sources.get(&cfg_idx).cloned()
        } else if self.primary_config == Some(cfg_idx) {
            self.selected_source
                .clone()
                .or_else(|| self.frames[view_idx].planes.keys().next().cloned())
        } else {
            None
        }
        .ok_or("This configuration is not receiving a live stream source.")?;

        // A matched exposure can sit *after* the selected train. Use the
        // committed plane even if a closer match has arrived since display.
        let anchor = self
            .displayed_sources
            .get(&src_key)
            .map(|v| v.seq)
            .or_else(|| {
                self.matched_train(view_idx)
                    .source_seqs
                    .get(&src_key)
                    .copied()
            });
        let end = match anchor {
            Some(seq) => self.frames.iter().rposition(|t| t.source_seqs.get(&src_key) == Some(&seq))
                .ok_or("The displayed exposure is no longer buffered. Select a buffered frame before capturing a dark.")?,
            None => view_idx,
        };
        Ok((src_key, end))
    }
}

impl LiveStreamManager {
    pub fn train_for_dark_update(&self, cfg_idx: usize) -> Option<(BufferedTrain, usize, usize)> {
        let st = self.shared.lock().unwrap();
        let (key, idx) = st.dark_anchor(cfg_idx).ok()?;
        let view_idx = st.current_view_index();
        let view = st.matched_train(view_idx);
        if view.source_seqs.get(&key) == st.frames[idx].source_seqs.get(&key) {
            Some((view, view_idx, st.frames.len()))
        } else {
            Some((st.matched_train(idx), idx, st.frames.len()))
        }
    }

    pub fn capture_dark_for_config(
        &self,
        cfg_idx: usize,
        max_frames: usize,
    ) -> Result<LiveDarkPlane, String> {
        let st = self.shared.lock().unwrap();
        let (src_key, end) = st.dark_anchor(cfg_idx)?;
        let limit = max_frames.clamp(1, 50);
        let per_pulse_div = st.pulse_mode == PulseReduction::Sum;
        // Pin immutable pixel arrays only. The receiver can continue pushing
        // and evicting trains during the expensive per-pixel accumulation.
        let positions = st.source_positions(&src_key);
        let mut available = positions
            .iter()
            .rev()
            .skip_while(|&&idx| idx != end)
            .map(|&idx| &st.frames[idx].planes[&src_key])
            .filter(|p| p.data.len() == p.shape[0].saturating_mul(p.shape[1]));
        let first = available
            .next()
            .ok_or_else(|| format!("No buffered live frames found for source '{src_key}'."))?;
        let shape = first.shape;
        let planes: Vec<_> = std::iter::once(first)
            .chain(available)
            .filter(|p| p.shape == shape)
            .take(limit)
            .cloned()
            .collect();
        drop(st);
        let used = planes.len();
        let mut acc = vec![0.0_f64; planes[0].data.len()];
        let mut counts = vec![0_u32; acc.len()];
        for plane in planes {
            let scale = if per_pulse_div && plane.pulses > 1 {
                1.0 / (plane.pulses as f64)
            } else {
                1.0
            };
            for (i, &val) in plane.data.iter().enumerate() {
                if val.is_finite() {
                    acc[i] += f64::from(val) * scale;
                    counts[i] += 1;
                }
            }
        }
        let mean: Vec<f32> = acc
            .into_iter()
            .zip(counts)
            .map(|(sum, n)| {
                if n > 0 {
                    (sum / f64::from(n)) as f32
                } else {
                    0.0
                }
            })
            .collect();

        Ok(LiveDarkPlane {
            enabled: true,
            shape,
            data: Arc::new(mean),
            label: format!("live ({used}f)"),
            run: None,
            proposal: None,
            used_frames: used,
            basis: "live-buffer".into(),
            source: Some(src_key),
        })
    }
}
