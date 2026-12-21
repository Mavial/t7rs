use std::sync::mpsc::Sender;
use std::time::Instant;

use t7_proto::ClientId;

use crate::Wake;
use crate::net::PreviewSink;
use crate::rgba::Image;
use crate::screen::scale::{Area, Scaler};
use crate::screen::{AccessUnit, Decoder, Picture};

pub type Still = (ClientId, Image);

pub fn spawn_decode(sharer: ClientId, size: [usize; 2], stills: Sender<Still>, repaint: Wake) -> PreviewSink {
    Box::new(move |au| {
        let decode = move || {
            let started = Instant::now();
            match still(&au, size) {
                Ok(image) => {
                    tracing::debug!(sharer, bytes = au.data.len(), took = ?started.elapsed(), "screen preview");
                    if stills.send((sharer, image)).is_ok() {
                        repaint();
                    }
                }
                Err(e) => tracing::warn!("screen preview: {e}"),
            }
        };
        if let Err(e) = std::thread::Builder::new().name("screen preview".into()).spawn(decode) {
            tracing::warn!("screen preview thread: {e}");
        }
    })
}

fn still(au: &AccessUnit, size: [usize; 2]) -> Result<Image, String> {
    let picture = Decoder::new()?.decode(au)?.ok_or("the keyframe made no picture")?;
    Ok(thumbnail(&picture, size))
}

fn thumbnail(picture: &Picture, size: [usize; 2]) -> Image {
    let [width, height] = size;
    let mut pixels = vec![0; width * height];
    Scaler::default().draw(picture, &mut pixels, width, Area::whole(width, height));
    let rgb = |p: u32| {
        let [b, g, r, _] = p.to_le_bytes();
        [r, g, b, 255]
    };
    Image { size, pixels: pixels.into_iter().map(rgb).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u32, height: u32, pixel: u32) -> Picture {
        Picture { width, height, pixels: vec![pixel; (width * height) as usize] }
    }

    #[test]
    fn a_wide_screen_fills_the_still() {
        let still = thumbnail(&picture(1920, 1080, 0x0012_3456), [176, 99]);
        assert_eq!(still.size, [176, 99]);
        assert!(still.pixels.iter().all(|&p| p == [0x12, 0x34, 0x56, 0xFF]));
    }

    const WHITE: [u8; 4] = [0xFF; 4];
    const BLACK: [u8; 4] = [0, 0, 0, 0xFF];

    #[test]
    fn a_square_screen_gets_black_bars_at_the_sides() {
        let still = thumbnail(&picture(1000, 1000, 0x00FF_FFFF), [320, 180]);
        let row = &still.pixels[..320];
        let white = row.iter().filter(|&&p| p == WHITE).count();
        assert_eq!(white, 180);
        assert_eq!(row[69], BLACK);
        assert_eq!(row[70], WHITE);
        assert_eq!(row[250], BLACK);
    }
}
