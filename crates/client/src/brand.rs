//! The T7 mark: the in-app logo and the window icon.

include!("brand_mark.rs");

/// The mark as an element `size` points square.
pub fn logo(size: f32) -> rune::El {
    rune::canvas_with(|[w, _], _| drawn(w / GRID as f32)).size(size, size)
}

/// The mark as a PNG `size` pixels square, for the window icon.
pub fn png(size: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_raw(size, size, rasterize(size)).expect("one RGBA pixel per grid square");
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).expect("PNG encodes in memory");
    out.into_inner()
}

/// The mark drawn in points, `unit` points per grid step.
fn drawn(unit: f32) -> rune::Shape {
    MARK.iter().fold(rune::Shape::new(), |shape, k| {
        let color = rune::Color::srgb(k.rgb());
        let at = |v: u8| f32::from(v) * unit;
        match *k {
            Shape::Rect { x, y, w, h, radius, .. } => {
                shape.rounded_rect([at(x), at(y), at(w), at(h)], at(radius), color)
            }
            Shape::Line { a, b, width, .. } => {
                shape.line([at(a.0), at(a.1)], [at(b.0), at(b.1)], at(width), rune::LineCap::Round, color)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// assets/icon.svg (README, docs) and MARK (app, window, .exe) must be the same picture.
    #[test]
    fn svg_matches_mark() {
        let svg = include_str!("../../../assets/icon.svg");
        let attr = |tag: &str, name: &str| -> String {
            let start = tag.find(&format!(" {name}=\"")).unwrap() + name.len() + 3;
            tag[start..].split('"').next().unwrap().to_owned()
        };
        let from_svg: Vec<String> = svg
            .split('<')
            .filter_map(|t| {
                let a = |names: &[&str]| names.iter().map(|n| attr(t, n)).collect::<Vec<_>>().join(" ");
                if t.starts_with("rect ") {
                    Some(format!("rect {}", a(&["x", "y", "width", "height", "rx", "fill"])))
                } else if t.starts_with("line ") {
                    Some(format!("line {}", a(&["x1", "y1", "x2", "y2", "stroke-width", "stroke"])))
                } else {
                    None
                }
            })
            .collect();
        let from_mark: Vec<String> = MARK
            .iter()
            .map(|k| match *k {
                Shape::Rect { x, y, w, h, radius, rgb } => format!("rect {x} {y} {w} {h} {radius} #{rgb:06x}"),
                Shape::Line { a, b, width, rgb } => {
                    format!("line {} {} {} {} {width} #{rgb:06x}", a.0, a.1, b.0, b.1)
                }
            })
            .collect();
        assert_eq!(from_svg, from_mark);
    }

    #[test]
    fn mark_fits_the_grid() {
        let grid = GRID as f32;
        for k in MARK {
            match *k {
                Shape::Rect { x, y, w, h, radius, .. } => {
                    assert!(u32::from(x) + u32::from(w) <= GRID && u32::from(y) + u32::from(h) <= GRID);
                    assert!(2 * radius <= w.min(h));
                }
                Shape::Line { a, b, width, .. } => {
                    let half = f32::from(width) / 2.0;
                    for (x, y) in [a, b] {
                        let (x, y) = (f32::from(x), f32::from(y));
                        assert!(x - half >= 0.0 && x + half <= grid && y - half >= 0.0 && y + half <= grid);
                    }
                }
            }
        }
    }
}
