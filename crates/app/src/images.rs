//! Product pictures as GPU textures, cached by URL and requested only when first shown.

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use wmpcw_model::{Backend, Command, DecodedImage};

enum Slot {
    Pending,
    Ready(TextureHandle),
    /// The load failed at this time; it is tried again after [`RETRY_AFTER`].
    Failed(Instant),
}

/// A failed picture is requested again after this time (the network may be back).
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// Pictures are decoded for the largest slot and shown smaller elsewhere (list, chooser):
/// mipmaps keep them sharp without shimmering when the GPU shrinks them more than 2x.
const PICTURE_TEXTURE: TextureOptions =
    TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR };

/// Texture cache keyed by picture URL.
#[derive(Default)]
pub struct Images {
    slots: HashMap<String, Slot>,
}

/// Size (in points) of the largest place a picture is shown at; textures are decoded for it.
pub const LARGEST_SLOT_PT: f32 = 112.0;

impl Images {
    /// The texture for `url`, asking the backend for it the first time.
    pub fn get(&mut self, url: &str, backend: &dyn Backend, pixels_per_point: f32) -> Option<&TextureHandle> {
        let url = display_url(url);
        let retry = matches!(self.slots.get(url.as_ref()), Some(Slot::Failed(at)) if at.elapsed() >= RETRY_AFTER);
        if retry || !self.slots.contains_key(url.as_ref()) {
            let max_px = (LARGEST_SLOT_PT * pixels_per_point.max(1.0)).ceil().clamp(64.0, 512.0) as u32;
            backend.send(Command::LoadImage { url: url.to_string(), max_px });
            self.slots.insert(url.to_string(), Slot::Pending);
        }
        match self.slots.get(url.as_ref()) {
            Some(Slot::Ready(tex)) => Some(tex),
            _ => None,
        }
    }

    /// Stores a decoded picture (or remembers that it failed, so the placeholder stays).
    pub fn receive(&mut self, ctx: &egui::Context, url: String, result: Result<DecodedImage, String>) {
        let slot = match result {
            Ok(img) => match to_color_image(&img) {
                Some(color) => Slot::Ready(ctx.load_texture(url.clone(), color, PICTURE_TEXTURE)),
                None => Slot::Failed(Instant::now()),
            },
            Err(err) => {
                log::debug!("picture {url} not available: {err}");
                Slot::Failed(Instant::now())
            }
        };
        self.slots.insert(url, slot);
    }

    /// Number of pictures requested but not answered yet.
    pub fn pending(&self) -> usize {
        self.slots.values().filter(|s| matches!(s, Slot::Pending)).count()
    }
}

/// The address to load for a picture shown at up to [`LARGEST_SLOT_PT`] points.
///
/// Geizhals' search answers carry its smallest thumbnails (`-t.webp`, 37x40 px; `-s.webp`,
/// 56x60 px), which look blurred in a 64 pt slot. The CDN serves every size of a picture under
/// the same content hash, so these are swapped for the medium size (`-m.webp`, about
/// 260x280 px, ~12 kB) - sharp up to 200 % scaling and still cheap. Everything else is loaded
/// as given.
pub fn display_url(url: &str) -> Cow<'_, str> {
    const PREFIX: &str = "https://gzhls.at/pix/";
    let Some(rest) = url.strip_prefix(PREFIX) else { return Cow::Borrowed(url) };
    // rest = "<h2>/<h2>/<hash>-<size>.webp"
    let Some(stem) = rest.strip_suffix(".webp") else { return Cow::Borrowed(url) };
    let Some((path, size)) = stem.rsplit_once('-') else { return Cow::Borrowed(url) };
    let well_formed = path.split('/').count() == 3 && path.chars().all(|c| c == '/' || c.is_ascii_hexdigit());
    if well_formed && matches!(size, "t" | "s") {
        Cow::Owned(format!("{PREFIX}{path}-m.webp"))
    } else {
        Cow::Borrowed(url)
    }
}

fn to_color_image(img: &DecodedImage) -> Option<ColorImage> {
    let w = usize::try_from(img.width).ok()?;
    let h = usize::try_from(img.height).ok()?;
    if w == 0 || h == 0 || img.rgba.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], &img.rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn small_geizhals_thumbnails_are_swapped_for_the_medium_size() {
        let t = "https://gzhls.at/pix/79/3f/793f3f471918e5a1-t.webp";
        assert_eq!(display_url(t), "https://gzhls.at/pix/79/3f/793f3f471918e5a1-m.webp");
        let s = "https://gzhls.at/pix/5e/e1/5ee193c8532a881e-s.webp";
        assert_eq!(display_url(s), "https://gzhls.at/pix/5e/e1/5ee193c8532a881e-m.webp");
        for unchanged in [
            "https://gzhls.at/pix/5e/e1/5ee193c8532a881e-l.webp",
            "https://gzhls.at/pix/5e/e1/5ee193c8532a881e-n.webp?ogircp",
            "https://gzhls.at/i/39/25/2392524-n0.jpg",
            "https://gzhls.at/pix/../x-t.webp",
            "https://example.com/pix/5e/e1/5ee193c8532a881e-t.webp",
        ] {
            assert_eq!(display_url(unchanged), unchanged);
        }
    }

    #[test]
    fn rejects_inconsistent_pictures() {
        let ok = DecodedImage { width: 2, height: 1, rgba: Arc::from(vec![0u8; 8]) };
        assert!(to_color_image(&ok).is_some());
        let short = DecodedImage { width: 2, height: 2, rgba: Arc::from(vec![0u8; 8]) };
        assert!(to_color_image(&short).is_none());
        let empty = DecodedImage { width: 0, height: 0, rgba: Arc::from(Vec::new()) };
        assert!(to_color_image(&empty).is_none());
    }
}
