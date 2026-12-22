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
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, pixel: impl Fn(u32, u32) -> u32) -> Picture {
        let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect();
        Picture { width, height, pixels }
    }

    fn draw(p: &Picture, width: usize, height: usize) -> Vec<u32> {
        let mut out = vec![0xDEAD_BEEF; width * height];
        Scaler::default().draw(p, &mut out, width, Area::whole(width, height));
        out
    }

    #[test]
    fn a_picture_the_size_of_the_window_is_copied() {
        let p = picture(4, 3, |x, y| x * 0x10 + y * 0x1000);
        assert_eq!(draw(&p, 4, 3), p.pixels);
    }

    #[test]
    fn a_wide_picture_is_centered_with_black_above_and_below() {
        let out = draw(&picture(4, 2, |_, _| 0x00FF_8040), 2, 3);
        assert_eq!(out, [0, 0, 0x00FF_8040, 0x00FF_8040, 0, 0]);
        let out = draw(&picture(1, 2, |_, _| 0x0012_3456), 3, 2);
        assert_eq!(out, [0, 0x0012_3456, 0, 0, 0x0012_3456, 0]);
    }

    #[test]
    fn one_color_stays_that_color_at_any_size() {
        let p = picture(1920, 1080, |_, _| 0x00C8_6432);
        let sizes = [
            (1280, 720, 0, 1280),
            (853, 480, 0, 853),
            (333, 187, 0, 332),
            (2560, 1440, 0, 2560),
            (3000, 1000, 611, 1778),
        ];
        for (w, h, left, inner) in sizes {
            let row = [vec![0; left], vec![0x00C8_6432; inner], vec![0; w - left - inner]].concat();
            assert!(draw(&p, w, h).chunks(w).all(|r| r == row), "{w}x{h}");
        }
    }

    #[test]
    fn drawing_into_an_area_leaves_the_rest_of_the_buffer_alone() {
        const X: u32 = 0xDEAD_BEEF;
        let mut out = vec![X; 5 * 4];
        let area = Area { x: 1, y: 1, width: 3, height: 2 };
        Scaler::default().draw(&picture(2, 2, |x, y| 1 + x + 2 * y), &mut out, 5, area);
        #[rustfmt::skip]
        assert_eq!(out, [
            X, X, X, X, X,
            X, 1, 2, 0, X,
            X, 3, 4, 0, X,
            X, X, X, X, X,
        ]);
        let mut out = vec![X; 4 * 3];
        Scaler::default().draw(&picture(4, 1, |_, _| 7), &mut out, 4, Area { x: 2, y: 0, width: 2, height: 3 });
        assert_eq!(out, [X, X, 0, 0, X, X, 7, 7, X, X, 0, 0], "black above and below, inside the area");
    }

    #[test]
    fn a_window_with_no_area_draws_nothing() {
        let p = picture(4, 3, |_, _| 0x00FF_FFFF);
        assert_eq!(draw(&p, 0, 3), [0; 0]);
        assert_eq!(draw(&p, 4, 0), [0; 0]);
    }

    #[test]
    fn enlarging_repeats_pixels() {
        let p = picture(2, 1, |x, _| x + 1);
        assert_eq!(draw(&p, 4, 2), [1, 1, 2, 2, 1, 1, 2, 2]);
        assert_eq!(draw(&p, 6, 2), [0, 1, 1, 2, 2, 0, 0, 1, 1, 2, 2, 0]);
    }

    #[test]
    fn a_one_pixel_line_shrunk_stays_visible() {
        // White one-pixel columns every 3 pixels, shrunk to a third: every
        // output column covers one, so all come out a third of white.
        let p = picture(300, 3, |x, _| if x % 3 == 1 { 0x00FF_FFFF } else { 0 });
        let out = draw(&p, 100, 1);
        let gray = |px: u32| px.to_le_bytes()[..3].iter().all(|c| (0x54..=0x56).contains(c));
        assert!(out.iter().all(|&px| px == out[0] && gray(px)), "{:x?}", &out[..4]);
    }
}
