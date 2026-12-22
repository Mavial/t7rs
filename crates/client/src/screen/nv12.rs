pub struct Nv12<'a> {
    pub y: &'a [u8],
    pub uv: &'a [u8],
    pub stride: usize,
    pub width: usize,
    pub height: usize,
}

const SHIFT: i32 = 13;
const fn fixed(x: f64) -> i32 {
    (x * (1 << SHIFT) as f64 + 0.5) as i32
}
// Y spans 16..=235 and U, V span 16..=240; BT.709 has Kr = 0.2126, Kb = 0.0722.
const Y: i32 = fixed(255.0 / 219.0);
const RV: i32 = fixed(1.5748 * 255.0 / 224.0);
const GU: i32 = fixed(0.187324 * 255.0 / 224.0);
const GV: i32 = fixed(0.468124 * 255.0 / 224.0);
const BU: i32 = fixed(1.8556 * 255.0 / 224.0);
const ROUND: i32 = 1 << (SHIFT - 1);

pub fn to_rgb(src: &Nv12, out: &mut [u32]) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        unsafe { to_rgb_avx2(src, out) };
        return;
    }
    rows(src, out);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn to_rgb_avx2(src: &Nv12, out: &mut [u32]) {
    rows(src, out);
}

#[allow(clippy::inline_always, reason = "AVX2 code is only generated for a body inlined into to_rgb_avx2")]
#[inline(always)]
fn rows(src: &Nv12, out: &mut [u32]) {
    let width = src.width;
    for (row, out) in out.chunks_exact_mut(width).take(src.height).enumerate() {
        let luma = &src.y[row * src.stride..][..width];
        let chroma = &src.uv[row / 2 * src.stride..][..width.next_multiple_of(2)];
        let (chroma, _) = chroma.as_chunks::<2>();
        let (out_pairs, out_last) = out.as_chunks_mut::<2>();
        let (luma_pairs, luma_last) = luma.as_chunks::<2>();
        for ((out, luma), chroma) in out_pairs.iter_mut().zip(luma_pairs).zip(chroma) {
            let tint = tint(*chroma);
            *out = [pixel(luma[0], tint), pixel(luma[1], tint)];
        }
        if let ([out], [luma], Some(&chroma)) = (out_last, luma_last, chroma.last()) {
            *out = pixel(*luma, tint(chroma));
        }
    }
}

fn tint([cb, cr]: [u8; 2]) -> [i32; 3] {
    let (cb, cr) = (i32::from(cb) - 128, i32::from(cr) - 128);
    [RV * cr, -GU * cb - GV * cr, BU * cb]
}

fn pixel(luma: u8, [red, green, blue]: [i32; 3]) -> u32 {
    let base = (i32::from(luma) - 16) * Y + ROUND;
    let channel = |c: i32| ((base + c) >> SHIFT).clamp(0, 255) as u32;
    channel(red) << 16 | channel(green) << 8 | channel(blue)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BT.709 as the standard writes it: studio range in, full range out.
    fn bt709(y: u8, cb: u8, cr: u8) -> [f64; 3] {
        let (y, cb, cr) = (f64::from(y), f64::from(cb), f64::from(cr));
        let (luma, blue, red) = ((y - 16.0) / 219.0, (cb - 128.0) / 224.0, (cr - 128.0) / 224.0);
        let r = luma + 2.0 * (1.0 - 0.2126) * red;
        let b = luma + 2.0 * (1.0 - 0.0722) * blue;
        let g = (luma - 0.2126 * r - 0.0722 * b) / 0.7152;
        [r, g, b].map(|c| (c * 255.0).clamp(0.0, 255.0))
    }

    /// Decoded pictures of any size, odd ones too, with rows padded as
    /// decoders pad them: every pixel is its own brightness with the colour
    /// its two-by-two block shares.
    #[test]
    fn pictures_get_the_colours_the_standard_gives_them() {
        let mut rng = fastrand::Rng::with_seed(1);
        for _ in 0..200 {
            let (width, height) = (rng.usize(1..40), rng.usize(1..20));
            let stride = width.next_multiple_of(2) + rng.usize(..9);
            let mut plane = |rows: usize| -> Vec<u8> {
                let edges = [0, 16, 128, 235, 240, 255];
                (0..rows * stride).map(|_| *rng.choice(&edges).filter(|_| rng.bool()).unwrap_or(&rng.u8(..))).collect()
            };
            let (y, uv) = (plane(height), plane(height.div_ceil(2)));
            let mut out = vec![0; width * height];
            to_rgb(&Nv12 { y: &y, uv: &uv, stride, width, height }, &mut out);
            for (i, &got) in out.iter().enumerate() {
                let (column, row) = (i % width, i / width);
                let chroma = row / 2 * stride + column / 2 * 2;
                let want = bt709(y[row * stride + column], uv[chroma], uv[chroma + 1]);
                let [b, g, r, zero] = got.to_le_bytes();
                let near = [r, g, b].into_iter().zip(want).all(|(got, want)| (f64::from(got) - want).abs() <= 1.0);
                assert!(near && zero == 0, "{got:06x} at {column}, {row} of {width}x{height}, not {want:?}");
            }
        }
    }
}
