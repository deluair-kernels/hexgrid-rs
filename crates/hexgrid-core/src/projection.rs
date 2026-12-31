use s2::cellid::{IJ_TO_POS, POS_TO_ORIENTATION};

// Five levels per lookup. Low two bits carry the Hilbert orientation.
static HILBERT: [u16; 4096] = {
    let mut table = [0; 4096];
    let mut key = 0;
    while key < table.len() {
        let mut state = key & 3;
        let mut pos = 0;
        let mut b = 5;
        while b > 0 {
            b -= 1;
            let ij = ((key >> (b + 6)) & 2) | ((key >> (b + 2)) & 1);
            let d = IJ_TO_POS[state][ij] as usize;
            state ^= POS_TO_ORIENTATION[d] as usize;
            pos = (pos << 2) | d;
        }
        table[key] = ((pos << 2) | state) as u16;
        key += 1;
    }
    table
};

/// Choose the number of Hilbert transitions once per block, keeping the
/// dependent lookup chain straight-line for every supported S2 level.
pub fn block(level: u8, lat: &[f64], lon: &[f64], out: &mut [u64]) -> bool {
    match level {
        0..=5 => super::project(lat, lon, out, |a, b| index::<1>(a, b, level)),
        6..=10 => super::project(lat, lon, out, |a, b| index::<2>(a, b, level)),
        11..=15 => super::project(lat, lon, out, |a, b| index::<3>(a, b, level)),
        16..=20 => super::project(lat, lon, out, |a, b| index::<4>(a, b, level)),
        21..=25 => super::project(lat, lon, out, |a, b| index::<5>(a, b, level)),
        _ => super::project(lat, lon, out, |a, b| index::<6>(a, b, level)),
    }
}

#[inline(always)]
fn index<const STEPS: usize>(lat: f64, lon: f64, level: u8) -> u64 {
    let (z, r) = lat.to_radians().sin_cos();
    let (s, c) = lon.to_radians().sin_cos();
    let (x, y) = (c * r, s * r);
    let (face, u, v, divisor) = if x.abs() > y.abs() && x.abs() > z.abs() {
        if x > 0. { (0, y, z, x) } else { (3, z, y, x) }
    } else if y.abs() > z.abs() {
        if y > 0. { (1, -x, z, y) } else { (4, z, -x, y) }
    } else if z > 0. {
        (2, -x, -y, z)
    } else {
        (5, -y, -x, z)
    };
    let [i, j] = quantize([u, v], divisor);
    let mut state = face & 1;
    let mut id = (face as u64) << 61;
    let bit = 1_u64 << (2 * (30 - level));
    for shift in [25, 20, 15, 10, 5, 0].into_iter().take(STEPS) {
        let key = (((i >> shift) & 31) << 7) | (((j >> shift) & 31) << 2) | state;
        let code = HILBERT[key as usize];
        state = i32::from(code & 3);
        id |= u64::from(code >> 2) << (2 * shift + 1);
    }
    (id & bit.wrapping_neg()) | bit
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn quantize(uv: [f64; 2], divisor: f64) -> [i32; 2] {
    use core::arch::aarch64::*;
    // SAFETY: AArch64 NEON, two initialized doubles and two writable i32 lanes.
    unsafe {
        let x = vdivq_f64(vld1q_f64(uv.as_ptr()), vdupq_n_f64(divisor));
        let root = vsqrtq_f64(vaddq_f64(vdupq_n_f64(1.), vmulq_n_f64(vabsq_f64(x), 3.)));
        let st = vbslq_f64(vcltzq_f64(x), vsubq_f64(vdupq_n_f64(2.), root), root);
        let ij = vcvtq_s64_f64(vmulq_n_f64(st, 536870912.));
        let mut out = [0; 2];
        vst1_s32(
            out.as_mut_ptr(),
            vmin_s32(vmovn_s64(ij), vdup_n_s32((1 << 30) - 1)),
        );
        out
    }
}
#[cfg(not(target_arch = "aarch64"))]
use quantize_scalar as quantize;

#[cfg(any(test, not(target_arch = "aarch64")))]
#[inline(always)]
fn quantize_scalar(uv: [f64; 2], divisor: f64) -> [i32; 2] {
    uv.map(|numerator| {
        let x = numerator / divisor;
        let r = (1. + 3. * x.abs()).sqrt();
        (((if x < 0. { 2. - r } else { r }) * 536870912.) as i32).min((1 << 30) - 1)
    })
}

#[cfg(all(test, target_arch = "aarch64"))]
#[test]
fn neon_matches_scalar_at_faces_and_quantization_boundaries() {
    for divisor in [-1., -0.625, 0.625, 1.] {
        for i in 0..=8192 {
            let s = i as f64 / 8192.;
            let x = ((4. * s * s - 1.) / 3.) * divisor;
            for u in [x.next_down(), x, x.next_up()] {
                let pair = [u, -u];
                assert_eq!(quantize(pair, divisor), quantize_scalar(pair, divisor));
            }
        }
    }
}
