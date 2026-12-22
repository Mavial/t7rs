//! Constrain image fetch, decoding and resize before pixels reach the UI.

use std::io::{Cursor, Read};
use std::net::IpAddr;
use std::time::Duration;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageReader, Limits};
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use crate::rgba::Image;

pub const MAX_ENCODED: u64 = 8 * 1024 * 1024;
pub const MAX_DIMENSION: u32 = 4096;
const MAX_DECODED: u64 = 64 * 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageSize {
    Thumbnail,
    Expanded,
}

pub fn is_image_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["png", "jpg", "jpeg", "gif", "webp"].iter().any(|image| ext.eq_ignore_ascii_case(image))
    })
}

#[cfg(windows)]
pub fn video_poster(path: &std::path::Path) -> Result<Image, String> {
    use windows::Storage::FileProperties::{ThumbnailMode, ThumbnailType};
    use windows::Storage::{StorageFile, Streams::DataReader};
    let path = windows::core::HSTRING::from(path.as_os_str());
    let file = StorageFile::GetFileFromPathAsync(&path).map_err(error)?.join().map_err(error)?;
    let thumbnail = file
        .GetThumbnailAsyncOverloadDefaultOptions(ThumbnailMode::VideosView, 480)
        .map_err(error)?
        .join()
        .map_err(error)?;
    let size = thumbnail.Size().map_err(error)?;
    if thumbnail.Type().map_err(error)? != ThumbnailType::Image || !(1..=MAX_ENCODED).contains(&size) {
        return Err("No video poster available".into());
    }
    let reader = DataReader::CreateDataReader(&thumbnail.GetInputStreamAt(0).map_err(error)?).map_err(error)?;
    let count = reader.LoadAsync(size as u32).map_err(error)?.join().map_err(error)?;
    if u64::from(count) != size {
        return Err("Incomplete video poster".into());
    }
    let mut bytes = vec![0; count as usize];
    reader.ReadBytes(&mut bytes).map_err(error)?;
    decode(&bytes, ImageSize::Thumbnail)
}

pub fn link(word: &str) -> Option<Uri> {
    let trimmed = word.trim_start_matches(['<', '(', '[']).trim_end_matches(['>', ')', ']', '.', ',', '!', '?']);
    web_url(trimmed)
}

pub fn web_url(text: &str) -> Option<Uri> {
    let url: Uri = text.parse().ok()?;
    if !url.scheme_str().is_some_and(|scheme| matches!(scheme, "http" | "https"))
        || url.authority().is_none_or(|a| a.as_str().contains('@'))
    {
        return None;
    }
    Some(url)
}

pub fn fetch(url: &Uri) -> Result<Option<Image>, String> {
    let config = Config::builder()
        .proxy(None)
        .max_redirects(3)
        .timeout_global(Some(Duration::from_secs(10)))
        .timeout_resolve(Some(Duration::from_secs(4)))
        .build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), PublicResolver);
    let mut response =
        agent.get(url.clone()).header("Accept", "image/png,image/jpeg,image/gif,image/webp").call().map_err(error)?;
    if response
        .headers()
        .get("content-type")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|value| value.starts_with("text/"))
    {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    response.body_mut().as_reader().take(MAX_ENCODED + 1).read_to_end(&mut bytes).map_err(error)?;
    if !is_image_name(url.path()) && image::guess_format(&bytes).is_err() {
        return Ok(None);
    }
    decode(&bytes, ImageSize::Thumbnail).map(Some)
}

#[derive(Debug)]
struct PublicResolver;

impl Resolver for PublicResolver {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if !uri.scheme_str().is_some_and(|s| matches!(s, "http" | "https"))
            || uri.authority().is_none_or(|a| a.as_str().contains('@'))
        {
            return Err(ureq::Error::HostNotFound);
        }
        let mut safe = self.empty();
        for &address in &DefaultResolver::default().resolve(uri, config, timeout)? {
            if public_address(address.ip()) {
                safe.push(address);
            }
        }
        if safe.is_empty() { Err(ureq::Error::HostNotFound) } else { Ok(safe) }
    }
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || matches!(a, 0 | 240..=255 | 224..=239)
                || (a == 100 && (64..=127).contains(&b))
                || (a == 198 && matches!(b, 18 | 19))
                || (a == 192 && b == 0 && c == 0))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && matches!(b, 0 | 0xdb8))
        }
    }
}

pub fn decode(bytes: &[u8], size: ImageSize) -> Result<Image, String> {
    if bytes.len() as u64 > MAX_ENCODED {
        return Err("Image is too large to preview".into());
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(error)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    let image = reader.decode().map_err(error)?;
    let (width, height) = match size {
        ImageSize::Thumbnail => (512, 320),
        ImageSize::Expanded => (1920, 1200),
    };
    let image = if image.width() > width || image.height() > height { image.thumbnail(width, height) } else { image }
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    Ok(Image { size, pixels: image.pixels().map(|pixel| pixel.0).collect() })
}

pub fn clipboard_thumbnail(image: &Image) -> Result<Image, String> {
    let [width, height] = image.size;
    if width == 0 || height == 0 || width.max(height) > MAX_DIMENSION as usize {
        return Err("Clipboard images can be up to 4096 × 4096 pixels".into());
    }
    let scale = (144.0 / width as f32).min(80.0 / height as f32).min(1.0);
    let w = ((width as f32 * scale).round() as usize).max(1);
    let h = ((height as f32 * scale).round() as usize).max(1);
    let pixels =
        (0..h).flat_map(|y| (0..w).map(move |x| image.pixels[y * height / h * width + x * width / w])).collect();
    Ok(Image { size: [w, h], pixels })
}

pub fn clipboard_png(image: &Image) -> Result<Vec<u8>, String> {
    let [width, height] = image.size;
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(image.pixels.as_flattened(), width as u32, height as u32, ExtendedColorType::Rgba8)
        .map_err(error)?;
    if bytes.len() as u64 > MAX_ENCODED {
        return Err("Clipboard image is too large. Save it to disk and attach it as a file".into());
    }
    Ok(bytes)
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn fetch_and_resolver_block_non_public_addresses() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let done = Arc::new(AtomicBool::new(false));
        let hit = Arc::new(AtomicBool::new(false));
        let server_done = Arc::clone(&done);
        let server_hit = Arc::clone(&hit);
        let png = clipboard_png(&Image { size: [1, 1], pixels: vec![[10, 20, 30, 255]] }).unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept()
                && !server_done.load(Ordering::Acquire)
            {
                server_hit.store(true, Ordering::Release);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    png.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&png);
            }
        });

        let local_uri: Uri = format!("http://{addr}/image.png").parse().unwrap();
        let result = fetch(&local_uri);
        done.store(true, Ordering::Release);
        let _ = TcpStream::connect(addr);
        server.join().unwrap();
        assert!(result.is_err(), "fetch should refuse loopback address");
        assert!(!hit.load(Ordering::Acquire), "fetch must not connect to loopback");

        let config = Config::default();
        let blocked = [
            "ftp://1.1.1.1:21/a.png",
            "http://user@1.1.1.1/a.png",
            "http://0.0.0.0/a.png",
            "http://10.0.0.1/a.png",
            "http://100.64.0.1/a.png",
            "http://100.127.255.254/a.png",
            "http://127.0.0.1/a.png",
            "http://169.254.169.254/a.png",
            "http://172.16.0.1/a.png",
            "http://192.0.0.1/a.png",
            "http://192.0.2.1/a.png",
            "http://192.168.1.1/a.png",
            "http://198.18.0.1/a.png",
            "http://198.19.255.254/a.png",
            "http://224.0.0.1/a.png",
            "http://240.0.0.1/a.png",
            "http://255.255.255.255/a.png",
            "http://[::]/a.png",
            "http://[::1]/a.png",
            "http://[::ffff:127.0.0.1]/a.png",
            "http://[::ffff:1.1.1.1]/a.png",
            "http://[fc00::1]/a.png",
            "http://[fd12::1]/a.png",
            "http://[fe80::1]/a.png",
            "http://[ff02::1]/a.png",
            "http://[2001::1]/a.png",
            "http://[2001:db8::1]/a.png",
            "http://[2002:c000:0201::1]/a.png",
        ];
        for raw in blocked {
            let uri: Uri = raw.parse().unwrap();
            assert!(PublicResolver.resolve(&uri, &config, NextTimeout::default()).is_err(), "{raw} should be blocked");
        }

        let allowed = [
            "http://1.1.1.1/a.png",
            "https://93.184.216.34/a.png",
            "http://100.63.255.255/a.png",
            "http://100.128.0.0/a.png",
            "http://192.0.1.1/a.png",
            "http://198.17.255.255/a.png",
            "http://198.20.0.0/a.png",
            "https://[2001:4860:4860::8888]/a.png",
            "http://[2001:1::1]/a.png",
            "http://[2001:db9::1]/a.png",
            "http://[2003::1]/a.png",
        ];
        for raw in allowed {
            let uri: Uri = raw.parse().unwrap();
            assert!(PublicResolver.resolve(&uri, &config, NextTimeout::default()).is_ok(), "{raw} should be allowed");
        }
    }

    #[test]
    fn decode_and_clipboard_thumbnail_enforce_bounds_and_sizing() {
        use image::codecs::png::{CompressionType, FilterType};

        let encode_png = |w: u32, h: u32, color: ExtendedColorType| {
            let bpp = usize::from(color.bits_per_pixel()) / 8;
            let raw = vec![0u8; w as usize * h as usize * bpp];
            let mut out = Vec::new();
            PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::NoFilter)
                .write_image(&raw, w, h, color)
                .unwrap();
            out
        };

        let mut too_big = encode_png(1, 1, ExtendedColorType::Rgba8);
        too_big.resize(MAX_ENCODED as usize + 1, 0);
        assert!(decode(&too_big, ImageSize::Thumbnail).is_err());

        let too_wide = encode_png(MAX_DIMENSION + 1, 1, ExtendedColorType::Rgba8);
        assert!(decode(&too_wide, ImageSize::Thumbnail).is_err());
        let too_tall = encode_png(1, MAX_DIMENSION + 1, ExtendedColorType::Rgba8);
        assert!(decode(&too_tall, ImageSize::Thumbnail).is_err());

        let too_many_bytes = encode_png(2900, 2900, ExtendedColorType::Rgba16);
        assert!(decode(&too_many_bytes, ImageSize::Thumbnail).is_err());

        let wide = encode_png(2048, 128, ExtendedColorType::Rgba8);
        assert_eq!(decode(&wide, ImageSize::Thumbnail).unwrap().size, [512, 32]);
        assert_eq!(decode(&wide, ImageSize::Expanded).unwrap().size, [1920, 120]);

        let tall = encode_png(160, 1600, ExtendedColorType::Rgba8);
        assert_eq!(decode(&tall, ImageSize::Thumbnail).unwrap().size, [32, 320]);
        assert_eq!(decode(&tall, ImageSize::Expanded).unwrap().size, [120, 1200]);

        let small = encode_png(64, 32, ExtendedColorType::Rgba8);
        assert_eq!(decode(&small, ImageSize::Thumbnail).unwrap().size, [64, 32]);
        assert_eq!(decode(&small, ImageSize::Expanded).unwrap().size, [64, 32]);

        let solid = |w, h| Image { size: [w, h], pixels: vec![[1, 2, 3, 255]; w * h] };
        assert!(clipboard_thumbnail(&solid(0, 10)).is_err());
        assert!(clipboard_thumbnail(&solid(10, 0)).is_err());
        assert!(clipboard_thumbnail(&solid(MAX_DIMENSION as usize + 1, 1)).is_err());
        assert!(clipboard_thumbnail(&solid(1, MAX_DIMENSION as usize + 1)).is_err());
        assert_eq!(clipboard_thumbnail(&solid(40, 20)).unwrap().size, [40, 20]);
        assert_eq!(clipboard_thumbnail(&solid(288, 160)).unwrap().size, [144, 80]);
        assert_eq!(clipboard_thumbnail(&solid(4096, 1)).unwrap().size, [144, 1]);
        assert_eq!(clipboard_thumbnail(&solid(1, 4096)).unwrap().size, [1, 80]);
    }
}
