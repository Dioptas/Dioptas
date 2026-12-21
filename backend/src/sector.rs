//! Finite angular windows for native LUTs, including sectors across ±pi.
//! Geometry/corner evaluation and CSR execution remain Dioptrin's APIs.
use dioptrin::{
    geometry::Geometry,
    integration::RadialUnit,
    lut::{Lut1d, Lut2d},
};
use std::f64::consts::{PI, TAU};

type Point = [f64; 2];
pub struct Grid {
    pub lut: Lut2d,
    pub radial: [f64; 2],
    pub azimuth: [f64; 2],
    radial_step: f64,
}
pub fn angular(range: Option<[f64; 2]>) -> [f64; 2] {
    let [a, mut b] = range.unwrap_or([-180.0, 180.0]);
    if b <= a {
        b += 360.0;
    }
    [a.to_radians(), b.to_radians()]
}

const BUCKETS: usize = 4096;

fn wrap_pm_pi(angle: f64) -> f64 {
    (angle + PI).rem_euclid(TAU) - PI
}

fn bucket_of(angle: f64) -> usize {
    (((angle + PI) * (BUCKETS as f64 / TAU)).floor() as usize).min(BUCKETS - 1)
}

/// Circular interval accumulator over [-π, π) that finds the minimal covering
/// azimuthal arc, returning [-π, π] when the detector surrounds the beam.
pub struct AzimuthCoverage {
    occupied: [bool; BUCKETS],
    bmin: [f64; BUCKETS],
    bmax: [f64; BUCKETS],
    full: bool,
}

impl Default for AzimuthCoverage {
    fn default() -> Self {
        Self::new()
    }
}

impl AzimuthCoverage {
    pub fn new() -> Self {
        Self {
            occupied: [false; BUCKETS],
            bmin: [f64::INFINITY; BUCKETS],
            bmax: [f64::NEG_INFINITY; BUCKETS],
            full: false,
        }
    }

    fn include_interval(&mut self, u0: f64, u1: f64) {
        if self.full {
            return;
        }
        let (lo, hi) = (u0.min(u1), u0.max(u1));
        let span = hi - lo;
        if !span.is_finite() || span >= TAU - 1e-12 {
            self.full = true;
            return;
        }
        let start = wrap_pm_pi(lo);
        let start = if start >= PI { -PI } else { start };
        let b0 = bucket_of(start);
        self.occupied[b0] = true;
        self.bmin[b0] = self.bmin[b0].min(start);
        self.bmax[b0] = self.bmax[b0].max(start);
        if start + span < PI {
            let end = start + span;
            let b1 = bucket_of(end);
            for b in b0..=b1 {
                self.occupied[b] = true;
            }
            self.bmin[b1] = self.bmin[b1].min(end);
            self.bmax[b1] = self.bmax[b1].max(end);
        } else {
            let end = ((start + span) - TAU).max(-PI);
            let b1 = bucket_of(end);
            for b in b0..BUCKETS {
                self.occupied[b] = true;
            }
            for b in 0..=b1 {
                self.occupied[b] = true;
            }
            self.bmin[b1] = self.bmin[b1].min(end);
            self.bmax[b1] = self.bmax[b1].max(end);
        }
    }

    pub fn include_geometry(&mut self, g: &Geometry) {
        let (h, w) = (g.dim1(), g.dim2());
        if self.full || h == 0 || w == 0 {
            return;
        }
        let uniform = g.detector().is_none_or(|d| {
            matches!(d.map, dioptrin::detector::PixelMap::Uniform) && !d.has_spline()
        });
        if uniform {
            let perim_len = 2 * (h + w);
            let mut d1 = Vec::with_capacity(perim_len);
            let mut d2 = Vec::with_capacity(perim_len);
            for c in 0..w {
                d1.push(0.0);
                d2.push(c as f64);
            }
            for r in 0..h {
                d1.push(r as f64);
                d2.push(w as f64);
            }
            for c in (1..=w).rev() {
                d1.push(h as f64);
                d2.push(c as f64);
            }
            for r in (1..=h).rev() {
                d1.push(r as f64);
                d2.push(0.0);
            }
            let perim = g.calc_azimuth(&d1, &d2);
            let eps = 1e-7_f64.min(0.25 * (h.min(w) as f64));
            let mut winding = 0.0;
            for k in 0..perim.len() {
                let next_k = (k + 1) % perim.len();
                let a = perim[k];
                let b = perim[next_k];
                if !a.is_finite() || !b.is_finite() {
                    self.full = true;
                    return;
                }
                let delta = wrap_pm_pi(b - a);
                if delta.abs() <= 1.0 {
                    winding += delta;
                    self.include_interval(a, a + delta);
                } else {
                    const SUB: usize = 16;
                    let (r0, c0) = (d1[k], d2[k]);
                    let (r1, c1) = (d1[next_k], d2[next_k]);
                    let mut er = Vec::with_capacity(SUB + 1);
                    let mut ec = Vec::with_capacity(SUB + 1);
                    let mut ir = Vec::with_capacity(SUB + 1);
                    let mut ic = Vec::with_capacity(SUB + 1);
                    for s in 0..=SUB {
                        let t = s as f64 / SUB as f64;
                        let r = r0 + t * (r1 - r0);
                        let c = c0 + t * (c1 - c0);
                        er.push(r);
                        ec.push(c);
                        ir.push(r.clamp(eps, h as f64 - eps));
                        ic.push(c.clamp(eps, w as f64 - eps));
                    }
                    let edge_az = g.calc_azimuth(&er, &ec);
                    let inset_az = g.calc_azimuth(&ir, &ic);
                    for s in 0..SUB {
                        let (ia, ib) = (inset_az[s], inset_az[s + 1]);
                        if !ia.is_finite() || !ib.is_finite() {
                            self.full = true;
                            return;
                        }
                        let sub_delta = wrap_pm_pi(ib - ia);
                        if sub_delta.abs() > 2.5 {
                            self.full = true;
                            return;
                        }
                        winding += sub_delta;
                        let (ea, eb) = (edge_az[s], edge_az[s + 1]);
                        if ea.is_finite() && eb.is_finite() {
                            let edelta = wrap_pm_pi(eb - ea);
                            if edelta.abs() <= 2.5 {
                                self.include_interval(ea, ea + edelta);
                            } else {
                                self.full = true;
                                return;
                            }
                        } else {
                            self.full = true;
                            return;
                        }
                    }
                }
            }
            if winding.abs() > 1.0 {
                self.full = true;
            }
        } else {
            let (_, corners) = g.angular_corners();
            for idx in 0..g.size() {
                let [i0, i1, i2, i3] = g.corner_indices(idx);
                let [a0, a1, a2, a3] = [corners[i0], corners[i1], corners[i2], corners[i3]];
                if !a0.is_finite() || !a1.is_finite() || !a2.is_finite() || !a3.is_finite() {
                    self.full = true;
                    return;
                }
                let d01 = wrap_pm_pi(a1 - a0);
                let d12 = wrap_pm_pi(a2 - a1);
                let d23 = wrap_pm_pi(a3 - a2);
                let d30 = wrap_pm_pi(a0 - a3);
                let w_sum = d01 + d12 + d23 + d30;
                let u0 = a0;
                let u1 = u0 + d01;
                let u2 = u1 + d12;
                let u3 = u2 + d23;
                let pmin = u0.min(u1).min(u2).min(u3);
                let pmax = u0.max(u1).max(u2).max(u3);
                if w_sum.abs() > 1.0 || pmax - pmin >= PI {
                    self.full = true;
                    return;
                }
                self.include_interval(pmin, pmax);
            }
        }
    }

    pub fn finish(&self) -> [f64; 2] {
        if self.full || self.occupied.iter().all(|&o| o) {
            return [-PI, PI];
        }
        let Some(first_occ) = self.occupied.iter().position(|&o| o) else {
            return [-PI, PI];
        };
        let contains_seam = |start: usize, len: usize| start == 0 || start + len > BUCKETS;
        let mut best_start = 0;
        let mut best_len = 0;
        let mut run_start = 0;
        let mut run_len = 0;
        for offset in 1..=BUCKETS {
            let idx = (first_occ + offset) % BUCKETS;
            if !self.occupied[idx] {
                if run_len == 0 {
                    run_start = idx;
                }
                run_len += 1;
            } else if run_len > 0 {
                if run_len > best_len
                    || (run_len == best_len
                        && contains_seam(run_start, run_len)
                        && !contains_seam(best_start, best_len))
                {
                    best_start = run_start;
                    best_len = run_len;
                }
                run_len = 0;
            }
        }
        if best_len == 0 {
            return [-PI, PI];
        }
        let lo_bucket = (best_start + best_len) % BUCKETS;
        let hi_bucket = (best_start + BUCKETS - 1) % BUCKETS;
        let lo = self.bmin[lo_bucket];
        let hi_raw = self.bmax[hi_bucket];
        if !lo.is_finite() || !hi_raw.is_finite() {
            return [-PI, PI];
        }
        let hi = if lo_bucket > hi_bucket {
            hi_raw + TAU
        } else {
            hi_raw
        };
        let hi = hi + 10.0 * f64::EPSILON * hi.abs().max(1.0);
        if hi - lo <= 1e-12 || hi - lo >= TAU - 1e-9 {
            [-PI, PI]
        } else {
            [lo, hi]
        }
    }
}

pub fn auto_azimuth_edges(g: &Geometry) -> [f64; 2] {
    let mut cov = AzimuthCoverage::new();
    cov.include_geometry(g);
    cov.finish()
}

pub fn resolve_azimuth(g: &Geometry, range: Option<[f64; 2]>) -> [f64; 2] {
    match range {
        Some(r) => angular(Some(r)),
        None => auto_azimuth_edges(g),
    }
}
fn unwrap(a: f64, center: f64) -> f64 {
    center + (a - center + PI).rem_euclid(TAU) - PI
}
fn area(p: &[Point]) -> f64 {
    if p.len() < 3 {
        return 0.0;
    }
    p.iter()
        .zip(p.iter().cycle().skip(1))
        .take(p.len())
        .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
        .sum::<f64>()
        .abs()
        * 0.5
}
fn clip(p: &[Point], axis: usize, bound: f64, above: bool) -> Vec<Point> {
    let mut out = Vec::with_capacity(p.len() + 2);
    if p.is_empty() {
        return out;
    }
    let mut last = *p.last().unwrap();
    let mut inside = if above {
        last[axis] >= bound
    } else {
        last[axis] <= bound
    };
    for &point in p {
        let next = if above {
            point[axis] >= bound
        } else {
            point[axis] <= bound
        };
        if next != inside {
            let t = (bound - last[axis]) / (point[axis] - last[axis]);
            out.push([
                last[0] + t * (point[0] - last[0]),
                last[1] + t * (point[1] - last[1]),
            ]);
        }
        if next {
            out.push(point);
        }
        last = point;
        inside = next;
    }
    out
}
fn rectangle(p: &[Point], r: [f64; 2], a: [f64; 2]) -> Vec<Point> {
    clip(
        &clip(
            &clip(&clip(p, 0, r[0], true), 0, r[1], false),
            1,
            a[0],
            true,
        ),
        1,
        a[1],
        false,
    )
}
pub fn build(
    g: &Geometry,
    radial_unit: RadialUnit,
    bins: usize,
    azimuth_bins: usize,
    range: Option<[f64; 2]>,
    nss: usize,
) -> Result<Grid, String> {
    build_on_range(g, radial_unit, bins, azimuth_bins, range, nss, None)
}

#[allow(clippy::too_many_arguments)]
pub fn build_on_range(
    g: &Geometry,
    radial_unit: RadialUnit,
    bins: usize,
    azimuth_bins: usize,
    range: Option<[f64; 2]>,
    nss: usize,
    radial_range: Option<[f64; 2]>,
) -> Result<Grid, String> {
    let (tth, azi) = g.angular_corners();
    let radial = radial_unit.convert_from_tth(&tth, g.poni.wavelength);
    let (rmin, rmax, dr) = if let Some([lo, hi]) = radial_range {
        (lo, hi, (hi - lo) / bins as f64)
    } else if nss > 1 {
        let center_radial = radial_unit.convert_from_tth(&g.calc_tth_all(), g.poni.wavelength);
        dioptrin::math::histogram::ss_tth_min_max_step(g, &center_radial, bins, nss, radial_unit)
    } else {
        let min = radial.iter().copied().fold(f64::INFINITY, f64::min);
        let max = radial.iter().copied().fold(f64::NEG_INFINITY, f64::max) + 10.0 * f64::EPSILON;
        (min, max, (max - min) / bins as f64)
    };
    let angles = resolve_azimuth(g, range);
    let da = (angles[1] - angles[0]) / azimuth_bins as f64;
    let mut buckets = vec![Vec::<(usize, f64)>::new(); bins * azimuth_bins];
    let centers = g.calc_azimuth_all();
    let [h, w] = [g.dim1(), g.dim2()];
    let mut entries = 0usize;
    let mut sample_radial = Vec::new();
    let mut sample_azimuth = Vec::new();
    let chunk_pixels = (1_000_000 / (nss * nss)).max(1);
    let mut chunk_start = 0;
    for (i, &center_azimuth) in centers.iter().enumerate().take(h * w) {
        if nss > 1 {
            if i.is_multiple_of(chunk_pixels) {
                chunk_start = i;
                let stop = (i + chunk_pixels).min(h * w);
                let mut rr = Vec::with_capacity((stop - i) * nss * nss);
                let mut cc = Vec::with_capacity(rr.capacity());
                for pixel in i..stop {
                    for a in 0..nss {
                        for b in 0..nss {
                            rr.push((pixel / w) as f64 + (a as f64 + 0.5) / nss as f64);
                            cc.push((pixel % w) as f64 + (b as f64 + 0.5) / nss as f64);
                        }
                    }
                }
                let (t, a) = g.calc_tth_and_azimuth(&rr, &cc);
                sample_radial = radial_unit.convert_from_tth(&t, g.poni.wavelength);
                sample_azimuth = a;
            }
            let offset = (i - chunk_start) * nss * nss;
            for (&rv, &av) in sample_radial[offset..offset + nss * nss]
                .iter()
                .zip(&sample_azimuth[offset..offset + nss * nss])
            {
                let av = angles[0] + (av - angles[0]).rem_euclid(TAU);
                if av >= angles[1] {
                    continue;
                }
                if radial_range.is_some() && (rv < rmin || rv >= rmax) {
                    continue;
                }
                let rb = (((rv - rmin) / dr).floor() as usize).min(bins - 1);
                let ab = (((av - angles[0]) / da).floor() as usize).min(azimuth_bins - 1);
                buckets[ab * bins + rb].push((i, 1.0 / (nss * nss) as f64));
                entries += 1;
            }
        } else {
            let ids = g.corner_indices(i);
            let center = unwrap(center_azimuth, (angles[0] + angles[1]) * 0.5);
            let p: Vec<_> = ids
                .iter()
                .map(|&j| {
                    [
                        radial[j],
                        unwrap(azi[j], center_azimuth) + center - center_azimuth,
                    ]
                })
                .collect();
            let total = area(&p);
            if total <= 1e-30 {
                continue;
            }
            let low = p.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
            let high = p.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
            let first = ((low - rmin) / dr).floor().max(0.0) as usize;
            let last = (((high - rmin) / dr).floor() as usize).min(bins - 1);
            for shift in [-TAU, 0.0, TAU] {
                let poly: Vec<_> = p.iter().map(|p| [p[0], p[1] + shift]).collect();
                let amin = poly
                    .iter()
                    .map(|p| p[1])
                    .fold(f64::INFINITY, f64::min)
                    .max(angles[0]);
                let amax = poly
                    .iter()
                    .map(|p| p[1])
                    .fold(f64::NEG_INFINITY, f64::max)
                    .min(angles[1]);
                if amin >= amax {
                    continue;
                }
                let a_first = ((amin - angles[0]) / da).floor().max(0.0) as usize;
                let a_last = (((amax - angles[0]) / da).floor() as usize).min(azimuth_bins - 1);
                for ab in a_first..=a_last {
                    for rb in first..=last {
                        let fraction = area(&rectangle(
                            &poly,
                            [rmin + rb as f64 * dr, rmin + (rb + 1) as f64 * dr],
                            [angles[0] + ab as f64 * da, angles[0] + (ab + 1) as f64 * da],
                        )) / total;
                        if fraction > 0.0 {
                            buckets[ab * bins + rb].push((i, fraction));
                            entries += 1;
                        }
                    }
                }
            }
        }
        if entries > 64 * 1024 * 1024 {
            return Err("Sector lookup exceeds the 64-million-entry memory bound; reduce binning or supersampling.".into());
        }
    }
    let mut row_ptr = vec![0];
    let mut col_idx = Vec::with_capacity(entries);
    let mut values = Vec::with_capacity(entries);
    for bucket in buckets {
        // Sum subpixel contributions before squaring weights for Poisson errors.
        let mut bucket = bucket;
        bucket.sort_unstable_by_key(|v| v.0);
        let mut at = 0;
        while at < bucket.len() {
            let id = bucket[at].0;
            let mut weight = 0.0;
            while at < bucket.len() && bucket[at].0 == id {
                weight += bucket[at].1;
                at += 1;
            }
            col_idx.push(id);
            values.push(weight);
        }
        row_ptr.push(col_idx.len());
    }
    Ok(Grid {
        lut: Lut2d {
            row_ptr,
            col_idx,
            values: Some(values),
            n_tth: bins,
            n_azimuthal: azimuth_bins,
        },
        radial: [rmin + dr * 0.5, rmax - dr * 0.5],
        radial_step: dr,
        azimuth: [
            (angles[0] + da * 0.5).to_degrees(),
            (angles[1] - da * 0.5).to_degrees(),
        ],
    })
}
pub fn collapse(grid: Grid) -> Lut1d {
    let step = grid.radial_step;
    Lut1d {
        row_ptr: grid.lut.row_ptr,
        col_idx: grid.lut.col_idx,
        values: grid.lut.values,
        hist_min: grid.radial[0] - step * 0.5,
        hist_step: step,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dioptrin::poni::Poni;

    fn make_geom(
        [h, w]: [usize; 2],
        dist: f64,
        [poni1, poni2]: [f64; 2],
        [rot1, rot2, rot3]: [f64; 3],
        [pixel1, pixel2]: [f64; 2],
    ) -> Geometry {
        let mut poni = Poni::new();
        poni.distance = dist;
        poni.poni1 = poni1;
        poni.poni2 = poni2;
        poni.rot1 = rot1;
        poni.rot2 = rot2;
        poni.rot3 = rot3;
        poni.pixel1 = pixel1;
        poni.pixel2 = pixel2;
        poni.wavelength = 5e-11;
        Geometry::new(h, w, poni)
    }

    #[test]
    fn full_circle_when_beam_inside_detector() {
        let g = make_geom(
            [16, 20],
            0.1,
            [0.008, 0.010],
            [0.0, 0.0, 0.0],
            [0.001, 0.001],
        );
        let edges = auto_azimuth_edges(&g);
        assert_eq!(edges, [-PI, PI]);
    }

    #[test]
    fn single_arc_q1_matches_pyfai_corner_bounds() {
        let g = make_geom(
            [24, 32],
            0.08,
            [-0.0013, -0.0021],
            [0.007, -0.011, 0.02],
            [1e-4, 1.2e-4],
        );
        let [lo, hi] = auto_azimuth_edges(&g);
        let expected_lo = 17.390585_f64.to_radians();
        let expected_hi = 58.704889_f64.to_radians();
        assert!(
            (lo - expected_lo).abs() < 1e-5,
            "lo={} expected={}",
            lo.to_degrees(),
            expected_lo.to_degrees()
        );
        assert!(
            (hi - expected_hi).abs() < 1e-5,
            "hi={} expected={}",
            hi.to_degrees(),
            expected_hi.to_degrees()
        );
    }

    #[test]
    fn single_arc_straddling_seam_stays_unwrapped() {
        let g = make_geom(
            [24, 32],
            0.08,
            [0.0012, 0.010],
            [0.0, 0.0, 0.0],
            [1e-4, 1.2e-4],
        );
        let [lo, hi] = auto_azimuth_edges(&g);
        assert!(
            lo > 2.9,
            "expected lo > 2.9 rad, got {lo} ({} deg)",
            lo.to_degrees()
        );
        assert!(
            hi > PI && hi < 3.4,
            "expected PI < hi < 3.4 rad, got {hi} ({} deg)",
            hi.to_degrees()
        );
    }
}
