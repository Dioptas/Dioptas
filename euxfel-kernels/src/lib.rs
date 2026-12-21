//! Single-pass L1-tiled trimmed-mean dark kernels exported with a C ABI.
//!
//! For each pixel across `n_frames`:
//! - When `valid >= 3`, computes the symmetric 1-min/1-max trimmed mean
//!   (exact median for `valid == 3`), avoiding catastrophic cancellation on
//!   floating-point inputs by summing only retained values.
//! - When `valid == 1 || valid == 2`, computes `sum / valid`.
//! - When `valid == 0`, writes `f32::NAN`.
//!
//! # ABI safety contract
//! Callers must ensure `src` points to a live, immutable allocation of at least
//! `n_frames * total_rows * width` elements of the input type and `out` points
//! to a live, writable allocation of at least `total_rows * width` `f32`
//! elements. Concurrent callers sharing `out` must pass disjoint `r0..r1` row
//! ranges. Exported functions reject null pointers, misaligned pointers,
//! overlapping `src`/`out` allocations, byte lengths exceeding `isize::MAX`,
//! invalid row ranges, and frame counts exceeding accumulator/counter limits
//! by returning `-1`.

use std::mem::size_of;

const TILE: usize = 256;
const ABI_VERSION: u32 = 1;

/// Return the ABI version exported by this kernel library.
#[unsafe(no_mangle)]
pub extern "C" fn dioptas_euxfel_kernels_abi_version() -> u32 {
    ABI_VERSION
}

#[allow(clippy::too_many_arguments)]
fn validate_range<T>(
    src: *const T,
    out: *mut f32,
    n_frames: usize,
    total_rows: usize,
    width: usize,
    r0: usize,
    r1: usize,
    max_frames: usize,
) -> Option<(usize, usize, usize)> {
    if src.is_null()
        || out.is_null()
        || !src.is_aligned()
        || !out.is_aligned()
        || n_frames == 0
        || n_frames > max_frames
        || width == 0
        || r0 > r1
        || r1 > total_rows
    {
        return None;
    }
    let plane = total_rows.checked_mul(width)?;
    let total_src = n_frames.checked_mul(plane)?;
    let src_bytes = total_src.checked_mul(size_of::<T>())?;
    let out_bytes = plane.checked_mul(size_of::<f32>())?;
    if src_bytes > isize::MAX as usize || out_bytes > isize::MAX as usize {
        return None;
    }
    let src_start = src as usize;
    let out_start = out as usize;
    let src_end = src_start.checked_add(src_bytes)?;
    let out_end = out_start.checked_add(out_bytes)?;
    if src_start < out_end && out_start < src_end {
        return None;
    }
    let base = r0.checked_mul(width)?;
    let n_pix = (r1 - r0).checked_mul(width)?;
    Some((plane, base, n_pix))
}

#[inline(always)]
fn median3(a: f64, b: f64, c: f64) -> f64 {
    if a <= b {
        if b <= c {
            b
        } else if a <= c {
            c
        } else {
            a
        }
    } else if a <= c {
        a
    } else if b <= c {
        c
    } else {
        b
    }
}

macro_rules! impl_int_kernel {
    ($fn_name:ident, $ty:ty, $acc:ty, $min_init:expr, $max_init:expr, $max_frames:expr) => {
        /// Compute single-pass trimmed-mean dark for rows `r0..r1` of a C-contiguous
        /// `(n_frames, total_rows, width)` stack. Returns `0` on success, `-1` on invalid args.
        ///
        /// # Safety
        /// `src` must point to at least `n_frames * total_rows * width` readable elements of `$ty`,
        /// and `out` must point to at least `total_rows * width` writable `f32` elements with
        /// disjoint row slice `r0 * width..r1 * width` from any concurrent caller.
        /// Pointers must be aligned, non-overlapping, and live for the duration of the call.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $fn_name(
            src: *const $ty,
            n_frames: usize,
            total_rows: usize,
            width: usize,
            r0: usize,
            r1: usize,
            out: *mut f32,
        ) -> i32 {
            let Some((plane, base, n_pix)) =
                validate_range::<$ty>(src, out, n_frames, total_rows, width, r0, r1, $max_frames)
            else {
                return -1;
            };
            if n_pix == 0 {
                return 0;
            }
            let src_slice = unsafe { std::slice::from_raw_parts(src, n_frames * plane) };
            let out_slice = unsafe { std::slice::from_raw_parts_mut(out.add(base), n_pix) };
            let denom = if n_frames >= 3 {
                (n_frames - 2) as f64
            } else {
                n_frames as f64
            };
            let mut sum_buf = [0 as $acc; TILE];
            let mut min_buf = [$min_init; TILE];
            let mut max_buf = [$max_init; TILE];

            let mut off = 0;
            while off < n_pix {
                let len = (n_pix - off).min(TILE);
                let s0 = &src_slice[base + off..base + off + len];
                for i in 0..len {
                    let v = s0[i] as $acc;
                    sum_buf[i] = v;
                    min_buf[i] = v;
                    max_buf[i] = v;
                }
                for f in 1..n_frames {
                    let sf = &src_slice[f * plane + base + off..f * plane + base + off + len];
                    for i in 0..len {
                        let v = sf[i] as $acc;
                        sum_buf[i] += v;
                        if v < min_buf[i] {
                            min_buf[i] = v;
                        }
                        if v > max_buf[i] {
                            max_buf[i] = v;
                        }
                    }
                }
                let dst = &mut out_slice[off..off + len];
                if n_frames >= 3 {
                    for i in 0..len {
                        dst[i] = ((sum_buf[i] - max_buf[i] - min_buf[i]) as f64 / denom) as f32;
                    }
                } else {
                    for i in 0..len {
                        dst[i] = (sum_buf[i] as f64 / denom) as f32;
                    }
                }
                off += len;
            }
            0
        }
    };
}

const MAX_I16_ACC_FRAMES: usize = (i64::MAX as usize) / (u16::MAX as usize);

impl_int_kernel!(
    dioptas_trimmed_dark_u16,
    u16,
    i64,
    0,
    0,
    MAX_I16_ACC_FRAMES.min(u32::MAX as usize)
);
impl_int_kernel!(
    dioptas_trimmed_dark_i16,
    i16,
    i64,
    0,
    0,
    MAX_I16_ACC_FRAMES.min(u32::MAX as usize)
);
impl_int_kernel!(
    dioptas_trimmed_dark_u32,
    u32,
    f64,
    0.0,
    0.0,
    u32::MAX as usize
);
impl_int_kernel!(
    dioptas_trimmed_dark_i32,
    i32,
    f64,
    0.0,
    0.0,
    u32::MAX as usize
);

macro_rules! impl_float_kernel {
    ($fn_name:ident, $ty:ty) => {
        /// Compute L1-tiled NaN/Inf-safe, cancellation-safe trimmed-mean dark for rows
        /// `r0..r1` of a C-contiguous `(n_frames, total_rows, width)` floating-point stack.
        /// Returns `0` on success, `-1` on invalid args.
        ///
        /// # Safety
        /// `src` must point to at least `n_frames * total_rows * width` readable elements of `$ty`,
        /// and `out` must point to at least `total_rows * width` writable `f32` elements with
        /// disjoint row slice `r0 * width..r1 * width` from any concurrent caller.
        /// Pointers must be aligned, non-overlapping, and live for the duration of the call.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $fn_name(
            src: *const $ty,
            n_frames: usize,
            total_rows: usize,
            width: usize,
            r0: usize,
            r1: usize,
            out: *mut f32,
        ) -> i32 {
            let Some((plane, base, n_pix)) = validate_range::<$ty>(
                src,
                out,
                n_frames,
                total_rows,
                width,
                r0,
                r1,
                u32::MAX as usize,
            ) else {
                return -1;
            };
            if n_pix == 0 {
                return 0;
            }
            let src_slice = unsafe { std::slice::from_raw_parts(src, n_frames * plane) };
            let out_slice = unsafe { std::slice::from_raw_parts_mut(out.add(base), n_pix) };
            let denom = if n_frames >= 3 {
                (n_frames - 2) as f64
            } else {
                n_frames as f64
            };
            let mut sum_buf = [0.0_f64; TILE];
            let mut min_buf = [0.0_f64; TILE];
            let mut max_buf = [0.0_f64; TILE];
            let mut min_idx_buf = [0_usize; TILE];
            let mut max_idx_buf = [0_usize; TILE];

            let mut off = 0;
            while off < n_pix {
                let len = (n_pix - off).min(TILE);
                let dst = &mut out_slice[off..off + len];

                let mut all_finite = true;
                for f in 0..n_frames {
                    let sf = &src_slice[f * plane + base + off..f * plane + base + off + len];
                    let mut row_ok = true;
                    for i in 0..len {
                        row_ok &= sf[i].is_finite();
                    }
                    all_finite &= row_ok;
                }

                if all_finite {
                    if n_frames == 1 {
                        let s0 = &src_slice[base + off..base + off + len];
                        for i in 0..len {
                            dst[i] = s0[i] as f32;
                        }
                    } else if n_frames == 2 {
                        let s0 = &src_slice[base + off..base + off + len];
                        let s1 = &src_slice[plane + base + off..plane + base + off + len];
                        for i in 0..len {
                            dst[i] = ((s0[i] as f64 + s1[i] as f64) / 2.0) as f32;
                        }
                    } else if n_frames == 3 {
                        let s0 = &src_slice[base + off..base + off + len];
                        let s1 = &src_slice[plane + base + off..plane + base + off + len];
                        let s2 = &src_slice[2 * plane + base + off..2 * plane + base + off + len];
                        for i in 0..len {
                            dst[i] = median3(s0[i] as f64, s1[i] as f64, s2[i] as f64) as f32;
                        }
                    } else {
                        // Two L1-resident passes: track distinct min/max indices first, then
                        // sum only retained values to prevent catastrophic cancellation.
                        let s0 = &src_slice[base + off..base + off + len];
                        let s1 = &src_slice[plane + base + off..plane + base + off + len];
                        for i in 0..len {
                            let v0 = s0[i] as f64;
                            let v1 = s1[i] as f64;
                            if v1 < v0 {
                                min_buf[i] = v1;
                                min_idx_buf[i] = 1;
                                max_buf[i] = v0;
                                max_idx_buf[i] = 0;
                            } else {
                                min_buf[i] = v0;
                                min_idx_buf[i] = 0;
                                max_buf[i] = v1;
                                max_idx_buf[i] = 1;
                            }
                            sum_buf[i] = 0.0;
                        }
                        for f in 2..n_frames {
                            let sf =
                                &src_slice[f * plane + base + off..f * plane + base + off + len];
                            for i in 0..len {
                                let v = sf[i] as f64;
                                if v < min_buf[i] {
                                    min_buf[i] = v;
                                    min_idx_buf[i] = f;
                                } else if v > max_buf[i] {
                                    max_buf[i] = v;
                                    max_idx_buf[i] = f;
                                }
                            }
                        }
                        for f in 0..n_frames {
                            let sf =
                                &src_slice[f * plane + base + off..f * plane + base + off + len];
                            for i in 0..len {
                                if f != min_idx_buf[i] && f != max_idx_buf[i] {
                                    sum_buf[i] += sf[i] as f64;
                                }
                            }
                        }
                        for i in 0..len {
                            dst[i] = (sum_buf[i] / denom) as f32;
                        }
                    }
                } else {
                    for i in 0..len {
                        let mut valid: u32 = 0;
                        let mut min_v = f64::INFINITY;
                        let mut max_v = f64::NEG_INFINITY;
                        let mut min_f = 0usize;
                        let mut max_f = 0usize;
                        let mut first_v = 0.0_f64;
                        let mut second_v = 0.0_f64;
                        for f in 0..n_frames {
                            let v = src_slice[f * plane + base + off + i] as f64;
                            if v.is_finite() {
                                if valid == 0 {
                                    first_v = v;
                                    min_v = v;
                                    max_v = v;
                                    min_f = f;
                                    max_f = f;
                                } else if valid == 1 {
                                    second_v = v;
                                    if v < min_v {
                                        min_v = v;
                                        min_f = f;
                                    } else {
                                        max_v = v;
                                        max_f = f;
                                    }
                                } else if v < min_v {
                                    min_v = v;
                                    min_f = f;
                                } else if v > max_v {
                                    max_v = v;
                                    max_f = f;
                                }
                                valid += 1;
                            }
                        }
                        dst[i] = if valid == 0 {
                            f32::NAN
                        } else if valid == 1 {
                            first_v as f32
                        } else if valid == 2 {
                            ((first_v + second_v) / 2.0) as f32
                        } else if valid == 3 {
                            let mut kept = 0.0_f64;
                            for f in 0..n_frames {
                                if f == min_f || f == max_f {
                                    continue;
                                }
                                let v = src_slice[f * plane + base + off + i] as f64;
                                if v.is_finite() {
                                    kept = v;
                                    break;
                                }
                            }
                            kept as f32
                        } else {
                            let mut acc = 0.0_f64;
                            for f in 0..n_frames {
                                if f == min_f || f == max_f {
                                    continue;
                                }
                                let v = src_slice[f * plane + base + off + i] as f64;
                                if v.is_finite() {
                                    acc += v;
                                }
                            }
                            (acc / (valid - 2) as f64) as f32
                        };
                    }
                }
                off += len;
            }
            0
        }
    };
}

impl_float_kernel!(dioptas_trimmed_dark_f32, f32);
impl_float_kernel!(dioptas_trimmed_dark_f64, f64);

#[cfg(test)]
mod tests {
    use super::*;

    fn ref_trimmed(vals: &[f64]) -> f32 {
        let mut finite: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
        finite.sort_by(|a, b| a.total_cmp(b));
        match finite.len() {
            0 => f32::NAN,
            1 | 2 => (finite.iter().sum::<f64>() / finite.len() as f64) as f32,
            n => (finite[1..n - 1].iter().sum::<f64>() / (n - 2) as f64) as f32,
        }
    }

    #[test]
    fn abi_version_is_one() {
        assert_eq!(dioptas_euxfel_kernels_abi_version(), 1);
    }

    #[test]
    fn integer_and_float_kernels_match_sorted_reference() {
        let (h, w) = (5, 73);
        for n_frames in [1usize, 2, 3, 4, 10] {
            let mut u16_stack = Vec::with_capacity(n_frames * h * w);
            let mut i16_stack = Vec::with_capacity(n_frames * h * w);
            let mut u32_stack = Vec::with_capacity(n_frames * h * w);
            let mut i32_stack = Vec::with_capacity(n_frames * h * w);
            let mut f32_stack = Vec::with_capacity(n_frames * h * w);
            let mut f64_stack = Vec::with_capacity(n_frames * h * w);
            for f in 0..n_frames {
                for r in 0..h {
                    for c in 0..w {
                        let base = ((f * 131 + r * 37 + c * 17) % 1000) as f64;
                        let spike = if f == 0 && c == 11 { 50_000.0 } else { 0.0 };
                        u16_stack.push((base + spike) as u16);
                        i16_stack.push(
                            (base - 500.0 + if f == 1 && c == 5 { 20_000.0 } else { 0.0 }) as i16,
                        );
                        u32_stack.push((base + spike) as u32);
                        i32_stack.push((base - 500.0) as i32);
                        let fv = if r == 2 && c == 3 {
                            f64::NAN
                        } else if r == 2 && c == 4 && f < 2 {
                            f64::INFINITY
                        } else {
                            base - 100.0 + spike
                        };
                        f32_stack.push(fv as f32);
                        f64_stack.push(fv);
                    }
                }
            }
            let mut out = vec![0.0_f32; h * w];
            unsafe {
                assert_eq!(
                    dioptas_trimmed_dark_u16(
                        u16_stack.as_ptr(),
                        n_frames,
                        h,
                        w,
                        0,
                        h,
                        out.as_mut_ptr()
                    ),
                    0
                );
                for p in 0..h * w {
                    let col: Vec<f64> = (0..n_frames)
                        .map(|f| u16_stack[f * h * w + p] as f64)
                        .collect();
                    assert_eq!(out[p].to_bits(), ref_trimmed(&col).to_bits());
                }
                assert_eq!(
                    dioptas_trimmed_dark_i16(
                        i16_stack.as_ptr(),
                        n_frames,
                        h,
                        w,
                        0,
                        h,
                        out.as_mut_ptr()
                    ),
                    0
                );
                for p in 0..h * w {
                    let col: Vec<f64> = (0..n_frames)
                        .map(|f| i16_stack[f * h * w + p] as f64)
                        .collect();
                    assert_eq!(out[p].to_bits(), ref_trimmed(&col).to_bits());
                }
                assert_eq!(
                    dioptas_trimmed_dark_u32(
                        u32_stack.as_ptr(),
                        n_frames,
                        h,
                        w,
                        0,
                        h,
                        out.as_mut_ptr()
                    ),
                    0
                );
                for p in 0..h * w {
                    let col: Vec<f64> = (0..n_frames)
                        .map(|f| u32_stack[f * h * w + p] as f64)
                        .collect();
                    assert_eq!(out[p].to_bits(), ref_trimmed(&col).to_bits());
                }
                assert_eq!(
                    dioptas_trimmed_dark_i32(
                        i32_stack.as_ptr(),
                        n_frames,
                        h,
                        w,
                        0,
                        h,
                        out.as_mut_ptr()
                    ),
                    0
                );
                for p in 0..h * w {
                    let col: Vec<f64> = (0..n_frames)
                        .map(|f| i32_stack[f * h * w + p] as f64)
                        .collect();
                    assert_eq!(out[p].to_bits(), ref_trimmed(&col).to_bits());
                }
                assert_eq!(
                    dioptas_trimmed_dark_f32(
                        f32_stack.as_ptr(),
                        n_frames,
                        h,
                        w,
                        0,
                        h,
                        out.as_mut_ptr()
                    ),
                    0
                );
                for p in 0..h * w {
                    let col: Vec<f64> = (0..n_frames)
                        .map(|f| f32_stack[f * h * w + p] as f64)
                        .collect();
                    let r = ref_trimmed(&col);
                    if r.is_nan() {
                        assert!(out[p].is_nan());
                    } else {
                        assert_eq!(out[p].to_bits(), r.to_bits());
                    }
                }
                assert_eq!(
                    dioptas_trimmed_dark_f64(
                        f64_stack.as_ptr(),
                        n_frames,
                        h,
                        w,
                        0,
                        h,
                        out.as_mut_ptr()
                    ),
                    0
                );
                for p in 0..h * w {
                    let col: Vec<f64> = (0..n_frames).map(|f| f64_stack[f * h * w + p]).collect();
                    let r = ref_trimmed(&col);
                    if r.is_nan() {
                        assert!(out[p].is_nan());
                    } else {
                        assert_eq!(out[p].to_bits(), r.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn float_kernels_avoid_catastrophic_cancellation() {
        let f32_three = [1.0_f32, 2.0_f32, 1e25_f32];
        let f64_three = [1.0_f64, 2.0_f64, 1e25_f64];
        let mut out = [0.0_f32; 1];
        unsafe {
            assert_eq!(
                dioptas_trimmed_dark_f32(f32_three.as_ptr(), 3, 1, 1, 0, 1, out.as_mut_ptr()),
                0
            );
            assert_eq!(out[0], 2.0);
            assert_eq!(
                dioptas_trimmed_dark_f64(f64_three.as_ptr(), 3, 1, 1, 0, 1, out.as_mut_ptr()),
                0
            );
            assert_eq!(out[0], 2.0);

            let f32_four = [1.0_f32, 2.0_f32, 3.0_f32, 1e25_f32];
            assert_eq!(
                dioptas_trimmed_dark_f32(f32_four.as_ptr(), 4, 1, 1, 0, 1, out.as_mut_ptr()),
                0
            );
            assert_eq!(out[0], 2.5);

            // Non-finite mixed with huge outlier (non-all-finite tile path).
            let f64_mixed = [1.0_f64, f64::NAN, 2.0_f64, 3.0_f64, 1e25_f64];
            assert_eq!(
                dioptas_trimmed_dark_f64(f64_mixed.as_ptr(), 5, 1, 1, 0, 1, out.as_mut_ptr()),
                0
            );
            assert_eq!(out[0], 2.5);
        }
    }

    #[test]
    fn u32_matches_numpy_exact_division_bitwise() {
        let n_frames = 77usize;
        let val = 29_020_097_u32;
        let src = vec![val; n_frames];
        let mut out = [0.0_f32; 1];
        unsafe {
            assert_eq!(
                dioptas_trimmed_dark_u32(src.as_ptr(), n_frames, 1, 1, 0, 1, out.as_mut_ptr()),
                0
            );
        }
        let expected = ((val as f64 * (n_frames as f64) - val as f64 - val as f64)
            / (n_frames - 2) as f64) as f32;
        assert_eq!(out[0].to_bits(), expected.to_bits());
    }

    #[test]
    fn ffi_validation_rejects_invalid_arguments() {
        let mut dummy = 0.0_f32;
        let raw_buf = [0u8; 32];
        let unaligned_u16 = unsafe { raw_buf.as_ptr().add(1) as *const u16 };
        let unaligned_out = unsafe { raw_buf.as_ptr().add(1) as *mut f32 };
        let mut overlap = [1.0_f32; 4];
        unsafe {
            // Null src/out
            assert_eq!(
                dioptas_trimmed_dark_u16(std::ptr::null(), 1, 1, 1, 0, 1, &mut dummy),
                -1
            );
            assert_eq!(
                dioptas_trimmed_dark_u16([1u16].as_ptr(), 1, 1, 1, 0, 1, std::ptr::null_mut()),
                -1
            );
            // Misaligned src/out
            assert_eq!(
                dioptas_trimmed_dark_u16(unaligned_u16, 1, 1, 1, 0, 1, &mut dummy),
                -1
            );
            assert_eq!(
                dioptas_trimmed_dark_f32([1.0_f32].as_ptr(), 1, 1, 1, 0, 1, unaligned_out),
                -1
            );
            // Reversed / out-of-bounds range
            assert_eq!(
                dioptas_trimmed_dark_u16([1u16].as_ptr(), 1, 1, 1, 2, 1, &mut dummy),
                -1
            );
            // Empty strip is valid no-op
            assert_eq!(
                dioptas_trimmed_dark_u16([1u16].as_ptr(), 1, 1, 1, 1, 1, &mut dummy),
                0
            );
            // Overflowing dimensions
            assert_eq!(
                dioptas_trimmed_dark_u16([1u16].as_ptr(), 2, usize::MAX, 2, 0, 1, &mut dummy),
                -1
            );
            // Overlapping src and out
            assert_eq!(
                dioptas_trimmed_dark_f32(overlap.as_ptr(), 1, 1, 4, 0, 1, overlap.as_mut_ptr()),
                -1
            );
            // Frame count exceeding i64 accumulator limit for u16
            assert_eq!(
                dioptas_trimmed_dark_u16([1u16].as_ptr(), usize::MAX, 1, 1, 0, 1, &mut dummy),
                -1
            );
        }
    }
}
