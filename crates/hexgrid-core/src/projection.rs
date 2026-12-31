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

#[inline(always)]
pub fn index(lat: f64, lon: f64, level: u8) -> u64 {
    let (z, r) = lat.to_radians().sin_cos();
    let (s, c) = lon.to_radians().sin_cos();
    let (x, y) = (c * r, s * r);
    let (face, u, v) = if x.abs() > y.abs() && x.abs() > z.abs() {
        if x > 0. {
            (0, y / x, z / x)
        } else {
            (3, z / x, y / x)
        }
    } else if y.abs() > z.abs() {
        if y > 0. {
            (1, -x / y, z / y)
        } else {
            (4, z / y, -x / y)
        }
    } else if z > 0. {
        (2, -x / z, -y / z)
    } else {
        (5, -y / z, -x / z)
    };
    let [i, j] = quantize([u, v]);
    let mut state = face & 1;
    let mut id = (face as u64) << 61;
    let bit = 1_u64 << (2 * (30 - level));
    for shift in [25, 20, 15, 10, 5, 0] {
        if shift + 5 <= 30 - level {
            break;
        }
        let key = (((i >> shift) & 31) << 7) | (((j >> shift) & 31) << 2) | state;
        let code = HILBERT[key as usize];
        state = i32::from(code & 3);
        id |= u64::from(code >> 2) << (2 * shift + 1);
    }
    (id & bit.wrapping_neg()) | bit
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn quantize(uv: [f64; 2]) -> [i32; 2] {
    use core::arch::aarch64::*;
    // SAFETY: AArch64 NEON, two initialized doubles and two writable i32 lanes.
    unsafe {
        let x = vld1q_f64(uv.as_ptr());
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
#[inline(always)]
fn quantize(uv: [f64; 2]) -> [i32; 2] {
    uv.map(|x| {
        let r = (1. + 3. * x.abs()).sqrt();
        (((if x < 0. { 2. - r } else { r }) * 536870912.) as i32).min((1 << 30) - 1)
    })
}
