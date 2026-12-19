//! Product pictures: download (cached 30 days), sniff, decode and scale down.

use image::imageops::FilterType;
use image::{ImageFormat, ImageReader, Limits};
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;
use wmpcw_core::{Http, Request};
use wmpcw_model::DecodedImage;

/// Disk-cache lifetime of pictures (ARCHITECTURE 3.1).
pub(crate) const PICTURE_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Pictures larger than this are refused (product photos are a few hundred kB).
const MAX_PICTURE_BYTES: usize = 8 * 1024 * 1024;
/// Largest picture side accepted for decoding (protects against decompression bombs).
const MAX_SIDE: u32 = 8192;
/// Largest `max_px` honoured.
const MAX_TARGET: u32 = 4096;

/// Downloads a picture and decodes it on a blocking thread.
pub(crate) async fn load(http: &Http, url: &str, max_px: u32) -> Result<DecodedImage, String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("not a web address: {url}"));
    }
    let request = Request::get(url).asset().cache_for(PICTURE_TTL).max_bytes(MAX_PICTURE_BYTES);
    let response = http.send(request).await.map_err(|e| e.to_string())?;
    let response = response.ok().map_err(|e| e.to_string())?;
    let body = response.body;
    tokio::task::spawn_blocking(move || decode(&body, max_px))
        .await
        .map_err(|e| format!("picture decoder stopped: {e}"))?
}

/// What the bytes look like, as far as the decoder is concerned.
fn sniff(bytes: &[u8]) -> Result<ImageFormat, String> {
    if bytes.is_empty() {
        return Err("the picture is empty".into());
    }
    // ISO-BMFF `ftyp` box with an AVIF brand.
    if let Some(brand) = bytes.get(4..12)
        && (brand == b"ftypavif" || brand == b"ftypavis")
    {
        return Err("AVIF pictures are not supported".into());
    }
    let head = bytes.get(..512).unwrap_or(bytes);
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('<') {
        return Err(if text.contains("<svg") {
            "SVG pictures are not supported".into()
        } else {
            "the address returned a web page, not a picture".into()
        });
    }
    match image::guess_format(bytes) {
        Ok(f @ (ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Gif)) => Ok(f),
        Ok(other) => Err(format!("unsupported picture format {other:?}")),
        Err(_) => Err("unknown picture format".into()),
    }
}

/// Decodes JPEG, PNG, WebP or GIF (first frame) and scales the longer side down to `max_px`
/// (Triangle filter; smaller pictures are left as they are). RGBA, 8 bit, not premultiplied.
pub(crate) fn decode(bytes: &[u8], max_px: u32) -> Result<DecodedImage, String> {
    let format = sniff(bytes)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| format!("cannot decode {format:?} picture: {e}"))?;
    let target = max_px.clamp(1, MAX_TARGET);
    let img = if img.width() > target || img.height() > target {
        img.resize(target, target, FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage { width, height, rgba: Arc::from(rgba.into_raw()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageEncoder, RgbaImage};

    fn picture(w: u32, h: u32) -> DynamicImage {
        let mut img = RgbaImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([(x * 7) as u8, (y * 5) as u8, 128, 255]);
        }
        DynamicImage::ImageRgba8(img)
    }

    fn encode(img: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        match format {
            ImageFormat::Jpeg => img.to_rgb8().write_to(&mut out, format).unwrap(),
            ImageFormat::WebP => {
                let rgba = img.to_rgba8();
                image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                    .write_image(rgba.as_raw(), rgba.width(), rgba.height(), image::ExtendedColorType::Rgba8)
                    .unwrap();
            }
            _ => img.write_to(&mut out, format).unwrap(),
        }
        out.into_inner()
    }

    #[test]
    fn png_is_scaled_keeping_the_aspect_ratio() {
        let bytes = encode(&picture(40, 20), ImageFormat::Png);
        let d = decode(&bytes, 10).unwrap();
        assert_eq!((d.width, d.height), (10, 5));
        assert_eq!(d.rgba.len(), 10 * 5 * 4);
    }

    #[test]
    fn jpeg_portrait_is_scaled_by_its_height() {
        let bytes = encode(&picture(16, 64), ImageFormat::Jpeg);
        let d = decode(&bytes, 32).unwrap();
        assert_eq!((d.width, d.height), (8, 32));
    }

    #[test]
    fn webp_smaller_than_the_limit_is_kept() {
        let bytes = encode(&picture(12, 9), ImageFormat::WebP);
        let d = decode(&bytes, 256).unwrap();
        assert_eq!((d.width, d.height), (12, 9));
        // Lossless: the first pixel survives exactly.
        assert_eq!(&d.rgba[..4], &[0, 0, 128, 255]);
    }

    #[test]
    fn gif_first_frame() {
        let bytes = encode(&picture(8, 8), ImageFormat::Gif);
        let d = decode(&bytes, 4).unwrap();
        assert_eq!((d.width, d.height), (4, 4));
    }

    #[test]
    fn garbage_avif_svg_and_html_are_errors() {
        assert!(decode(b"definitely not a picture", 64).unwrap_err().contains("unknown"));
        assert!(decode(&[], 64).is_err());
        let avif = b"\0\0\0\x1cftypavif\0\0\0\0avifmif1miaf";
        assert!(decode(avif, 64).unwrap_err().contains("AVIF"));
        let svg = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"></svg>"#;
        assert!(decode(svg, 64).unwrap_err().contains("SVG"));
        assert!(decode(b"<!DOCTYPE html><html></html>", 64).unwrap_err().contains("web page"));
        // A PNG signature followed by garbage fails in the decoder, not with a panic.
        let mut broken = encode(&picture(4, 4), ImageFormat::Png);
        broken.truncate(30);
        assert!(decode(&broken, 64).unwrap_err().contains("cannot decode"));
    }

    #[test]
    fn zero_max_px_still_gives_a_picture() {
        let bytes = encode(&picture(5, 5), ImageFormat::Png);
        let d = decode(&bytes, 0).unwrap();
        assert_eq!((d.width, d.height), (1, 1));
    }
}
