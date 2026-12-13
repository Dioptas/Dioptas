//! Capture an independent per-pulse dark from buffered frames.
use super::*;
impl LiveStreamManager {
    pub fn capture_dark_for_config(
        &self,
        cfg_idx: usize,
        max_frames: usize,
    ) -> Result<LiveDarkPlane, String> {
        let st = self.shared.lock().unwrap();
        if st.frames.is_empty() {
            return Err(
                "Live stream buffer is empty; wait for frames before capturing a dark.".into(),
            );
        }
        let view_idx = st.current_view_index();
        let src_key = if !st.config_sources.is_empty() {
            st.config_sources.get(&cfg_idx).cloned()
        } else if st.primary_config == Some(cfg_idx) {
            st.selected_source
                .clone()
                .or_else(|| st.frames[view_idx].planes.keys().next().cloned())
        } else {
            None
        }
        .ok_or("This configuration is not receiving a live stream source.")?;

        let limit = max_frames.clamp(1, 50);
        let per_pulse_div = st.pulse_mode == PulseReduction::Sum;
        // Pin immutable pixel arrays only. The receiver can continue pushing
        // and evicting trains during the expensive per-pixel accumulation.
        let mut available = st
            .frames
            .range(..=view_idx)
            .rev()
            .filter_map(|train| train.planes.get(&src_key))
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
