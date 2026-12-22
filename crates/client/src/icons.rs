//! Tiny vector icons (outline style) drawn as Rune shapes: no font or image
//! assets, sharp at any scale. Coordinates use a 24×24 grid that the shape's
//! view box stretches to the element's size.

use std::f32::consts::PI;

use rune::{Color, El, LineCap, Shape, canvas};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Speaker,
    Mic,
    MicOff,
    MicLocked,
    Headphones,
    HeadphonesOff,
    Moon,
    ChevronRight,
    Sliders,
    Lock,
    Shield,
    Star,
    Dots,
    ChevronDown,
    Eye,
    Check,
    Cross,
    Dash,
    Crown,
    SpeakerPlus,
    Screen,
    Window,
    Globe,
    ScreenStop,
    Update,
    Plus,
    Key,
    Power,
    Copy,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Pencil,
    Trash,
    Chat,
    File,
    Bell,
    Kick,
    Ban,
    Warning,
    /// Four corners pointing out: fill the screen.
    FullScreen,
    /// Four corners pointing in: back from full screen.
    ExitFullScreen,
    /// Four squares: every screen side by side.
    Grid,
    /// A solid triangle pointing right: play a video.
    Play,
}

/// The icon as an element `size` points square, drawn in `color`.
pub fn icon(icon: Icon, size: f32, color: Color) -> El {
    canvas(shape(icon, color, (size / 24.0 * 2.0).clamp(1.2, 2.2))).size(size, size)
}

/// The icon's strokes on the 24×24 grid, `width` points wide whatever the size.
pub fn shape(icon: Icon, color: Color, width: f32) -> Shape {
    let mut pen = Pen { shape: Shape::new().view_box(24.0, 24.0), width, color };
    draw(&mut pen, icon);
    pen.shape
}

struct Pen {
    shape: Shape,
    width: f32,
    color: Color,
}

impl Pen {
    fn poly(&mut self, pts: &[(f32, f32)], closed: bool) {
        let points: Vec<[f32; 2]> = pts.iter().map(|&(x, y)| [x, y]).collect();
        let shape = std::mem::take(&mut self.shape);
        self.shape = shape.stroke_with(points, closed, self.width, LineCap::Round, self.color);
    }

    fn arc_points(cx: f32, cy: f32, r: f32, from_deg: f32, to_deg: f32) -> Vec<(f32, f32)> {
        let steps = ((to_deg - from_deg).abs() / 10.0).ceil().max(2.0) as usize;
        (0..=steps)
            .map(|i| {
                let a = (from_deg + (to_deg - from_deg) * i as f32 / steps as f32) * PI / 180.0;
                (cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    }

    fn ellipse_points(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<(f32, f32)> {
        (0..36)
            .map(|i| {
                let a = i as f32 * 10.0 * PI / 180.0;
                (cx + rx * a.cos(), cy + ry * a.sin())
            })
            .collect()
    }

    fn arc(&mut self, cx: f32, cy: f32, r: f32, from_deg: f32, to_deg: f32) {
        self.poly(&Self::arc_points(cx, cy, r, from_deg, to_deg), false);
    }

    /// A solid shape, for the rare icon that isn't drawn in lines.
    fn solid(&mut self, pts: &[(f32, f32)]) {
        let points: Vec<[f32; 2]> = pts.iter().map(|&(x, y)| [x, y]).collect();
        let shape = std::mem::take(&mut self.shape);
        self.shape = shape.fill(points, self.color);
    }

    fn line(&mut self, a: (f32, f32), b: (f32, f32)) {
        self.poly(&[a, b], false);
    }

    /// Rounded rectangle outline.
    fn rrect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) {
        let mut pts = Vec::new();
        pts.extend(Self::arc_points(x1 - r, y0 + r, r, -90.0, 0.0));
        pts.extend(Self::arc_points(x1 - r, y1 - r, r, 0.0, 90.0));
        pts.extend(Self::arc_points(x0 + r, y1 - r, r, 90.0, 180.0));
        pts.extend(Self::arc_points(x0 + r, y0 + r, r, 180.0, 270.0));
        self.poly(&pts, true);
    }
}

fn draw(pen: &mut Pen, icon: Icon) {
    match icon {
        Icon::Speaker => {
            pen.poly(&[(3.0, 9.0), (7.0, 9.0), (12.0, 5.0), (12.0, 19.0), (7.0, 15.0), (3.0, 15.0)], true);
            pen.arc(12.0, 12.0, 4.5, -45.0, 45.0);
            pen.arc(12.0, 12.0, 8.5, -45.0, 45.0);
        }
        Icon::Mic | Icon::MicOff => {
            pen.rrect(9.0, 2.0, 15.0, 15.0, 3.0);
            pen.arc(12.0, 11.0, 7.0, 0.0, 180.0);
            pen.line((12.0, 18.0), (12.0, 22.0));
            if icon == Icon::MicOff {
                pen.line((3.0, 3.0), (21.0, 21.0));
            }
        }
        Icon::Headphones | Icon::HeadphonesOff => {
            pen.arc(12.0, 13.0, 9.0, 180.0, 360.0);
            pen.line((3.0, 13.0), (3.0, 18.0));
            pen.line((21.0, 13.0), (21.0, 18.0));
            pen.rrect(3.0, 14.0, 8.0, 21.0, 2.0);
            pen.rrect(16.0, 14.0, 21.0, 21.0, 2.0);
            if icon == Icon::HeadphonesOff {
                pen.line((2.0, 2.0), (22.0, 22.0));
            }
        }
        Icon::Sliders => {
            for (y, knob) in [(6.0, 15.0), (12.0, 8.0), (18.0, 17.0)] {
                pen.line((3.0, y), (knob - 2.5, y));
                pen.line((knob + 2.5, y), (21.0, y));
                pen.poly(&Pen::arc_points(knob, y, 2.5, 0.0, 360.0), true);
            }
        }
        Icon::MicLocked => {
            pen.rrect(5.0, 2.0, 10.5, 12.0, 2.75);
            pen.arc(7.75, 9.0, 5.0, 0.0, 180.0);
            pen.line((7.75, 14.0), (7.75, 20.0));
            pen.rrect(14.0, 14.5, 22.0, 21.5, 1.5);
            pen.arc(18.0, 14.5, 2.6, 180.0, 360.0);
        }
        Icon::Lock => {
            pen.rrect(5.0, 11.0, 19.0, 21.0, 2.0);
            pen.arc(12.0, 11.0, 4.0, 180.0, 360.0);
        }
        Icon::Shield => pen.poly(
            &[(12.0, 2.5), (20.0, 5.5), (20.0, 11.0), (17.5, 17.0), (12.0, 21.5), (6.5, 17.0), (4.0, 11.0), (4.0, 5.5)],
            true,
        ),
        Icon::Star => {
            let points: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let r = if i % 2 == 0 { 10.0 } else { 4.2 };
                    let a = (-90.0 + i as f32 * 36.0) * PI / 180.0;
                    (12.0 + r * a.cos(), 12.8 + r * a.sin())
                })
                .collect();
            pen.poly(&points, true);
        }
        Icon::Dots => {
            for x in [5.0, 12.0, 19.0] {
                pen.poly(&Pen::arc_points(x, 12.0, 1.5, 0.0, 360.0), true);
            }
        }
        Icon::ChevronRight => pen.poly(&[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)], false),
        Icon::ChevronDown => pen.poly(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)], false),
        Icon::Eye => {
            let mut lids = Pen::arc_points(12.0, 21.0, 12.0, 225.0, 315.0);
            lids.extend(Pen::arc_points(12.0, 4.0, 12.0, 45.0, 135.0));
            pen.poly(&lids, true);
            pen.poly(&Pen::arc_points(12.0, 12.5, 2.8, 0.0, 360.0), true);
        }
        Icon::Check => pen.poly(&[(5.0, 12.5), (10.0, 17.5), (19.0, 7.0)], false),
        Icon::Cross => {
            pen.line((6.5, 6.5), (17.5, 17.5));
            pen.line((17.5, 6.5), (6.5, 17.5));
        }
        Icon::Dash => pen.line((6.5, 12.0), (17.5, 12.0)),
        Icon::SpeakerPlus => {
            pen.poly(&[(2.0, 9.0), (6.0, 9.0), (11.0, 5.0), (11.0, 19.0), (6.0, 15.0), (2.0, 15.0)], true);
            pen.line((14.5, 12.0), (21.5, 12.0));
            pen.line((18.0, 8.5), (18.0, 15.5));
        }
        Icon::Window => {
            pen.rrect(3.0, 4.0, 21.0, 20.0, 2.0);
            pen.line((3.0, 9.0), (21.0, 9.0));
        }
        Icon::Globe => {
            pen.poly(&Pen::arc_points(12.0, 12.0, 9.0, 0.0, 360.0), true);
            pen.poly(&Pen::ellipse_points(12.0, 12.0, 4.0, 9.0), true);
            pen.line((3.0, 12.0), (21.0, 12.0));
        }
        Icon::Screen | Icon::ScreenStop => {
            pen.rrect(2.5, 4.0, 21.5, 17.0, 2.0);
            pen.line((12.0, 17.0), (12.0, 20.5));
            pen.line((8.0, 20.5), (16.0, 20.5));
            if icon == Icon::Screen {
                pen.line((12.0, 14.0), (12.0, 7.5));
                pen.poly(&[(9.0, 10.0), (12.0, 7.0), (15.0, 10.0)], false);
            } else {
                pen.rrect(9.5, 8.0, 14.5, 13.0, 0.8);
            }
        }
        Icon::Update => {
            pen.line((12.0, 3.5), (12.0, 14.5));
            pen.poly(&[(7.5, 10.0), (12.0, 14.5), (16.5, 10.0)], false);
            pen.poly(&[(3.5, 15.0), (3.5, 20.0), (20.5, 20.0), (20.5, 15.0)], false);
        }
        Icon::Plus => {
            pen.line((12.0, 5.0), (12.0, 19.0));
            pen.line((5.0, 12.0), (19.0, 12.0));
        }
        Icon::Key => {
            pen.poly(&Pen::arc_points(8.0, 16.0, 4.5, 0.0, 360.0), true);
            pen.line((11.2, 12.8), (20.0, 4.0));
            pen.line((16.5, 7.5), (19.0, 10.0));
            pen.line((14.0, 10.0), (16.0, 12.0));
        }
        Icon::Power => {
            pen.arc(12.0, 13.0, 8.0, -55.0, 235.0);
            pen.line((12.0, 3.0), (12.0, 12.0));
        }
        Icon::Copy => {
            pen.rrect(8.5, 8.5, 20.0, 20.0, 2.0);
            pen.poly(&[(8.5, 15.5), (4.0, 15.5), (4.0, 4.0), (15.5, 4.0), (15.5, 8.5)], false);
        }
        Icon::ArrowRight => {
            pen.line((4.0, 12.0), (19.0, 12.0));
            pen.poly(&[(13.0, 6.0), (19.0, 12.0), (13.0, 18.0)], false);
        }
        Icon::ArrowUp => {
            pen.line((12.0, 20.0), (12.0, 5.0));
            pen.poly(&[(6.0, 11.0), (12.0, 5.0), (18.0, 11.0)], false);
        }
        Icon::ArrowDown => {
            pen.line((12.0, 4.0), (12.0, 19.0));
            pen.poly(&[(6.0, 13.0), (12.0, 19.0), (18.0, 13.0)], false);
        }
        Icon::Pencil => {
            pen.poly(&[(4.0, 20.0), (5.0, 15.0), (16.0, 4.0), (20.0, 8.0), (9.0, 19.0)], true);
            pen.line((13.5, 6.5), (17.5, 10.5));
        }
        Icon::Trash => {
            pen.line((4.0, 6.5), (20.0, 6.5));
            pen.poly(&[(9.5, 6.5), (9.5, 3.5), (14.5, 3.5), (14.5, 6.5)], false);
            pen.poly(&[(6.0, 6.5), (7.0, 20.5), (17.0, 20.5), (18.0, 6.5)], false);
        }
        Icon::File => {
            pen.poly(&[(5.0, 2.0), (14.0, 2.0), (19.0, 7.0), (19.0, 22.0), (5.0, 22.0)], true);
            pen.poly(&[(14.0, 2.0), (14.0, 7.0), (19.0, 7.0)], false);
        }
        Icon::Chat => pen
            .poly(&[(3.5, 5.0), (20.5, 5.0), (20.5, 16.0), (11.0, 16.0), (6.5, 20.0), (6.5, 16.0), (3.5, 16.0)], true),
        Icon::Bell => {
            let mut pts = vec![(5.0, 17.5), (6.5, 15.5)];
            pts.extend(Pen::arc_points(12.0, 10.5, 5.5, 180.0, 360.0));
            pts.extend([(17.5, 15.5), (19.0, 17.5)]);
            pen.poly(&pts, true);
            pen.line((10.0, 20.5), (14.0, 20.5));
        }
        Icon::Kick => {
            pen.poly(&[(13.0, 4.0), (5.0, 4.0), (5.0, 20.0), (13.0, 20.0)], false);
            pen.line((10.0, 12.0), (20.5, 12.0));
            pen.poly(&[(16.5, 8.0), (20.5, 12.0), (16.5, 16.0)], false);
        }
        Icon::Ban => {
            pen.poly(&Pen::arc_points(12.0, 12.0, 8.5, 0.0, 360.0), true);
            pen.line((6.0, 18.0), (18.0, 6.0));
        }
        Icon::Warning => {
            pen.poly(&[(12.0, 3.5), (21.5, 20.0), (2.5, 20.0)], true);
            pen.line((12.0, 9.5), (12.0, 14.0));
            pen.line((12.0, 16.8), (12.0, 17.2));
        }
        Icon::FullScreen | Icon::ExitFullScreen => {
            let (near, far, arm) = (3.5, 20.5, 6.0);
            for (x, y, dx, dy) in
                [(near, near, 1.0, 1.0), (far, near, -1.0, 1.0), (near, far, 1.0, -1.0), (far, far, -1.0, -1.0)]
            {
                if icon == Icon::ExitFullScreen {
                    let (ex, ey) = (x + dx * arm, y + dy * arm);
                    pen.poly(&[(x, ey), (ex, ey), (ex, y)], false);
                } else {
                    pen.poly(&[(x, y + dy * arm), (x, y), (x + dx * arm, y)], false);
                }
            }
        }
        Icon::Play => pen.solid(&[(7.0, 4.0), (20.0, 12.0), (7.0, 20.0)]),
        Icon::Grid => {
            let (start, cell, gap) = (4.0, 7.0, 2.0);
            for (col, row) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                let (x, y) = (start + col * (cell + gap), start + row * (cell + gap));
                pen.poly(&[(x, y), (x + cell, y), (x + cell, y + cell), (x, y + cell)], true);
            }
        }
        Icon::Crown => pen
            .poly(&[(3.0, 18.5), (3.0, 7.5), (8.0, 12.0), (12.0, 5.0), (16.0, 12.0), (21.0, 7.5), (21.0, 18.5)], true),
        Icon::Moon => {
            // Crescent: big circle arc from (21,12) round to (12,3), back along a smaller arc.
            let mut pts = Pen::arc_points(12.0, 12.0, 9.0, 0.0, 270.0);
            pts.extend(Pen::arc_points(16.5, 7.5, 6.36, 225.0, 45.0));
            pen.poly(&pts, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use rune::tooling::headless::HeadlessStepperConfig;
    use rune::{AppSpec, Cx, row};

    use super::*;

    const SIZE: (f32, f32) = (64.0, 32.0);

    struct Page;

    /// The share icon at half opacity, as a greyed-out button shows it.
    fn greyed_out(_: &Page, _: &mut Cx<Page>) -> El {
        let icon = icon(Icon::Screen, 16.0, Color::WHITE);
        row().w_full().h_full().fill(Color::BLACK).center().child(row().child(icon).layer_opacity(0.5))
    }

    #[test]
    fn a_greyed_out_icon_is_no_brighter_where_its_lines_cross() {
        let config = HeadlessStepperConfig { size: Some(SIZE), scale: 2.0, ..Default::default() };
        let app = rune::App::new(AppSpec::new("Icon", SIZE, || Page, greyed_out));
        let mut stepper = match app.headless_stepper(config) {
            Ok(stepper) => stepper,
            // CI's Linux machine has no GPU, not even a software one.
            Err(e) if cfg!(target_os = "linux") => return eprintln!("not checked: {e}"),
            Err(e) => panic!("no headless GPU: {e}"),
        };
        stepper.step_frames(3).expect("frames");
        let frame = stepper.read_rgba_buffer().expect("the frame");
        let brightest = frame.bytes.as_chunks::<4>().0.iter().map(|pixel| pixel[0]).max().expect("pixels");
        assert!((120..=136).contains(&brightest), "half of white is about 128, but a pixel is {brightest}");
    }
}
