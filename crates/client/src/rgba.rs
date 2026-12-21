//! Pictures on their way to the UI: decoded previews, screen stills and app icons.

/// An sRGB picture with straight (unmultiplied) alpha, row by row from the top left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// Width and height in pixels.
    pub size: [usize; 2],
    pub pixels: Vec<[u8; 4]>,
}

impl Image {
    /// The picture as Rune shows it.
    pub fn to_pixels(&self) -> rune::Pixels {
        rune::Pixels::from_rgba(self.size[0] as u32, self.size[1] as u32, self.pixels.as_flattened().to_vec())
    }
}

/// Straight alpha from premultiplied, rounded to the nearest value.
#[cfg_attr(not(any(windows, test)), allow(dead_code, reason = "only Windows draws premultiplied icons"))]
pub fn unmultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    if a == 0 || a == 255 {
        return [r, g, b, a];
    }
    let factor = 255.0 / f32::from(a);
    let straight = |c: u8| (factor * f32::from(c) + 0.5) as u8;
    [straight(r), straight(g), straight(b), a]
}
