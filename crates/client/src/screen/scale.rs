use std::num::NonZeroUsize;

use super::Picture;

const WEIGHT_BITS: u32 = 8;
const WEIGHT_ONE: u32 = 1 << WEIGHT_BITS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Area {
    pub fn whole(width: usize, height: usize) -> Area {
        Area { x: 0, y: 0, width, height }
    }

    pub fn clear(self, out: &mut [u32], stride: usize) {
        for y in self.y..self.y + self.height {
            out[y * stride + self.x..][..self.width].fill(0);
        }
    }
}

#[derive(Default)]
pub struct Scaler {
    sizes: (usize, usize, usize, usize),
    x: Axis,
    y: Axis,
    row: Vec<u64>,
}

impl Scaler {
    /// Draws `picture` into `area` of `out`, whose rows are `stride` pixels
    /// apart, as large as fits and centered, with black around it.
    pub fn draw(&mut self, picture: &Picture, out: &mut [u32], stride: usize, area: Area) {
        let (pw, ph) = (picture.width as usize, picture.height as usize);
        let (Some(area_w), Some(area_h)) = (NonZeroUsize::new(area.width), NonZeroUsize::new(area.height)) else {
            return;
        };
        let row_at = |i: usize| (area.y + i) * stride + area.x;
        if pw == 0 || ph == 0 || picture.pixels.len() < pw * ph {
            return area.clear(out, stride);
        }
        let (x0, y0, w, h) = fit((pw, ph), (area_w, area_h));
        if self.sizes != (pw, ph, w, h) {
            self.sizes = (pw, ph, w, h);
            self.x = Axis::new(pw, w);
            self.y = Axis::new(ph, h);
            self.row = vec![0; pw];
        }
        for i in (0..y0).chain(y0 + h..area.height) {
            out[row_at(i)..][..area.width].fill(0);
        }
        for i in 0..h {
            let at = row_at(y0 + i);
            let (src_y, _) = self.y.at(i);
            if self.y.taps == 1 && i > 0 && self.y.at(i - 1).0 == src_y {
                out.copy_within(at - stride..at - stride + area.width, at);
                continue;
            }
            let row = &mut out[at..at + area.width];
            row[..x0].fill(0);
            row[x0 + w..].fill(0);
            let row = &mut row[x0..x0 + w];
            let src = &picture.pixels[src_y * pw..][..pw];
            if w == pw && self.y.taps == 1 {
                row.copy_from_slice(src);
            } else if self.x.taps == 1 && self.y.taps == 1 {
                for (o, &x) in row.iter_mut().zip(&self.x.start) {
                    *o = src[x];
                }
            } else {
                self.down_the_column(picture, i);
                self.along_the_row(row);
            }
        }
    }

    fn down_the_column(&mut self, picture: &Picture, i: usize) {
        let pw = picture.width as usize;
        let (start, weights) = self.y.at(i);
        let lanes: &mut [u16] = bytemuck::cast_slice_mut(&mut self.row);
        lanes.fill(0);
        for (k, &weight) in weights.iter().enumerate().filter(|(_, w)| **w > 0) {
            let src: &[u8] = bytemuck::cast_slice(&picture.pixels[(start + k) * pw..][..pw]);
            let weight = weight as u16;
            for (lane, &channel) in lanes.iter_mut().zip(src) {
                *lane += u16::from(channel) * weight;
            }
        }
        for lane in lanes {
            *lane = (*lane + (WEIGHT_ONE / 2) as u16) >> WEIGHT_BITS;
        }
    }

    fn along_the_row(&self, out: &mut [u32]) {
        match self.x.taps {
            2 => self.along::<2>(out),
            3 => self.along::<3>(out),
            4 => self.along::<4>(out),
            _ => self.along::<0>(out),
        }
    }

    fn along<const TAPS: usize>(&self, out: &mut [u32]) {
        let taps = if TAPS == 0 { self.x.taps } else { TAPS };
        let weights = self.x.weights.chunks_exact(taps);
        for ((o, &start), weights) in out.iter_mut().zip(&self.x.start).zip(weights) {
            let mut sum = 0;
            for (&p, &weight) in self.row[start..start + taps].iter().zip(weights) {
                sum += p * u64::from(weight);
            }
            *o = pack(sum);
        }
    }
}

fn pack(lanes: u64) -> u32 {
    let lanes = ((lanes + 0x0001_0001_0001_0001 * u64::from(WEIGHT_ONE / 2)) >> WEIGHT_BITS) & 0x00FF_00FF_00FF_00FF;
    let bytes = lanes | lanes >> 8;
    ((bytes & 0xFFFF) | ((bytes >> 16) & 0xFFFF_0000)) as u32
}

fn fit(picture: (usize, usize), window: (NonZeroUsize, NonZeroUsize)) -> (usize, usize, usize, usize) {
    let window = (window.0.get(), window.1.get());
    let scale = (window.0 as f64 / picture.0 as f64).min(window.1 as f64 / picture.1 as f64);
    let w = ((picture.0 as f64 * scale).round() as usize).clamp(1, window.0);
    let h = ((picture.1 as f64 * scale).round() as usize).clamp(1, window.1);
    ((window.0 - w) / 2, (window.1 - h) / 2, w, h)
}

#[derive(Default)]
struct Axis {
    taps: usize,
    start: Vec<usize>,
    weights: Vec<u32>,
}

impl Axis {
    fn new(src: usize, dst: usize) -> Axis {
        let scale = src as f64 / dst as f64;
        let span = |i: usize| -> Vec<(usize, f64)> {
            if scale <= 1.0 {
                return vec![((((i as f64 + 0.5) * scale) as usize).min(src - 1), 1.0)];
            }
            let (lo, hi) = (i as f64 * scale, (i + 1) as f64 * scale);
            (lo as usize..(hi.ceil() as usize).min(src))
                .map(|j| (j, hi.min(j as f64 + 1.0) - lo.max(j as f64)))
                .collect()
        };
        let spans: Vec<_> = (0..dst).map(span).collect();
        let taps = spans.iter().map(Vec::len).max().unwrap_or(1);
        let mut axis = Axis { taps, start: Vec::with_capacity(dst), weights: vec![0; dst * taps] };
        for (span, weights) in spans.iter().zip(axis.weights.chunks_exact_mut(taps)) {
            let total: f64 = span.iter().map(|c| c.1).sum();
            let start = span[0].0.min(src - taps);
            // Rounding the running total keeps the sum at one, however many there are.
            let (mut covered, mut given) = (0.0, 0);
            for &(j, w) in span {
                covered += w;
                let up_to_here = (covered / total * f64::from(WEIGHT_ONE)).round() as u32;
                weights[j - start] = up_to_here - given;
                given = up_to_here;
            }
            axis.start.push(start);
        }
        axis
    }

    fn at(&self, i: usize) -> (usize, &[u32]) {
        (self.start[i], &self.weights[i * self.taps..][..self.taps])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// How much of source pixel `j` lands in drawn pixel `i`, for every `j`
    /// that does, when `src` pixels are drawn over `dst`: the share it covers
    /// when shrinking, and all of the one under its middle when enlarging.
    fn covers(src: usize, dst: usize, i: usize) -> Vec<(usize, f64)> {
        if src <= dst {
            return vec![((2 * i + 1) * src / (2 * dst), 1.0)];
        }
        let shared = |j: usize| ((i + 1) * src).min((j + 1) * dst).saturating_sub((i * src).max(j * dst));
        (0..src).map(|j| (j, shared(j) as f64 / src as f64)).filter(|c| c.1 > 0.0).collect()
    }

    /// `picture` as large as fits in a window, centred with black around it,
    /// worked out one pixel and one channel at a time: red, green and blue,
    /// and how far off the fast way may be.
    pub(crate) fn drawn_slowly(picture: &Picture, width: usize, height: usize) -> Vec<([f64; 3], f64)> {
        let (pw, ph) = (picture.width as usize, picture.height as usize);
        let rounded = |a: usize, b: usize| ((2 * a + b) / (2 * b)).max(1);
        let fills_width = width * ph <= height * pw;
        let (wide, high) =
            if fills_width { (width, rounded(width * ph, pw)) } else { (rounded(height * pw, ph), height) };
        let (left, top) = ((width - wide) / 2, (height - high) / 2);
        let pixel = |x: usize, y: usize| {
            if !(left..left + wide).contains(&x) || !(top..top + high).contains(&y) {
                return ([0.0; 3], 0.0);
            }
            let (across, down) = (covers(pw, wide, x - left), covers(ph, high, y - top));
            let mut rgb = [0.0; 3];
            for &(row, share) in &down {
                for &(column, part) in &across {
                    let bgr = picture.pixels[row * pw + column].to_le_bytes();
                    for (sum, channel) in rgb.iter_mut().zip([bgr[2], bgr[1], bgr[0]]) {
                        *sum += share * part * f64::from(channel);
                    }
                }
            }
            // Shares are kept in 256ths, so each pixel mixed in may add its rounding.
            let mixed = [across.len(), down.len()].into_iter().filter(|&n| n > 1).sum::<usize>();
            // A middle right between two pixels may take either.
            let between = |src: usize, dst: usize, i: usize| src <= dst && ((2 * i + 1) * src).is_multiple_of(2 * dst);
            let either = between(pw, wide, x - left) || between(ph, high, y - top);
            (
                rgb,
                if either {
                    255.0
                } else if mixed == 0 {
                    0.0
                } else {
                    1.0 + mixed as f64
                },
            )
        };
        (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect()
    }

    pub(crate) fn some_picture(rng: &mut fastrand::Rng) -> Picture {
        let (width, height) = (rng.u32(1..40), rng.u32(1..40));
        let (kind, color) = (rng.u8(..4), rng.u32(..=0x00FF_FFFF));
        let pixel = |i: u32| match kind {
            0 => color,
            // One-pixel lines: they must not vanish.
            1 => {
                if (i % width).is_multiple_of(3) {
                    0x00FF_FFFF
                } else {
                    0
                }
            }
            _ => rng.u32(..=0x00FF_FFFF),
        };
        Picture { width, height, pixels: (0..width * height).map(pixel).collect() }
    }

    /// Pictures of any size drawn into any part of a buffer, one after the
    /// other with one scaler: what the slow way draws, and nothing outside.
    #[test]
    fn pictures_are_drawn_as_the_slow_way_does() {
        const UNTOUCHED: u32 = 0xDEAD_BEEF;
        let mut rng = fastrand::Rng::with_seed(1);
        let mut scaler = Scaler::default();
        let mut picture = some_picture(&mut rng);
        let mut size = (10, 10);
        for case in 0..1500 {
            if rng.u8(..3) > 0 {
                picture = some_picture(&mut rng);
            }
            if rng.u8(..3) > 0 {
                size = (rng.usize(0..40), rng.usize(0..40));
            }
            let (width, height) = size;
            let area = Area { x: rng.usize(..5), y: rng.usize(..5), width, height };
            let stride = area.x + width + rng.usize(..5);
            let mut out = vec![UNTOUCHED; stride * (area.y + height + 2)];
            // A picture without its pixels, or without any, is a black one.
            let broken = case % 50 == 0;
            let shown = if broken { Picture { pixels: vec![1], ..picture } } else { picture.clone() };
            scaler.draw(&shown, &mut out, stride, area);
            let black = broken && shown.width * shown.height > 1;
            let expected = if width * height == 0 { vec![] } else { drawn_slowly(&picture, width, height) };
            for (i, &got) in out.iter().enumerate() {
                let (x, y) = ((i % stride).wrapping_sub(area.x), (i / stride).wrapping_sub(area.y));
                if x >= width || y >= height {
                    assert_eq!(got, UNTOUCHED, "case {case}: drew outside {area:?}");
                    continue;
                }
                if broken {
                    assert!(!black || got == 0, "case {case}: {got:06x} for a picture without pixels");
                    continue;
                }
                let (rgb, off) = expected[y * width + x];
                let [blue, green, red, zero] = got.to_le_bytes();
                let far = [red, green, blue]
                    .into_iter()
                    .zip(rgb)
                    .any(|(got, want)| (f64::from(got) - want).abs() > off + 1e-6);
                assert!(!far && zero == 0, "case {case}, {area:?}: {got:06x} at {x}, {y}, not {rgb:?}");
            }
        }
    }

    /// One colour stays that colour, to the last bit, at the sizes screens have.
    #[test]
    fn one_colour_stays_that_colour() {
        let picture = Picture { width: 1920, height: 1080, pixels: vec![0x00C8_6432; 1920 * 1080] };
        for (width, height) in [(1280, 720), (853, 480), (333, 187), (2560, 1440)] {
            let mut out = vec![0; width * height];
            Scaler::default().draw(&picture, &mut out, width, Area::whole(width, height));
            let bars = out.iter().filter(|&&p| p != 0x00C8_6432).count();
            assert!(bars <= height && out.iter().all(|p| [0, 0x00C8_6432].contains(p)), "{width}x{height}: {bars}");
        }
    }
}
