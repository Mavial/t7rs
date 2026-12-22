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
    use crate::screen::scale::tests::{drawn_slowly, some_picture};

    /// The still on a card is the whole screen in its own colours, with black
    /// where its shape leaves room, and nothing see-through.
    #[test]
    fn a_still_shows_the_whole_screen_in_its_own_colours() {
        let mut rng = fastrand::Rng::with_seed(1);
        for _ in 0..200 {
            let picture = some_picture(&mut rng);
            let size = [rng.usize(1..40), rng.usize(1..40)];
            let still = thumbnail(&picture, size);
            assert_eq!(still.size, size);
            for (&[r, g, b, alpha], (rgb, off)) in still.pixels.iter().zip(drawn_slowly(&picture, size[0], size[1])) {
                let near =
                    [r, g, b].into_iter().zip(rgb).all(|(got, want)| (f64::from(got) - want).abs() <= off + 1e-6);
                assert!(near && alpha == 255, "{:?}, not {rgb:?}", [r, g, b, alpha]);
            }
        }
    }
}
