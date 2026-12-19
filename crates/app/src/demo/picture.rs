//! Generated product pictures for the demo: a soft gradient tile with the kind's icon.

use crate::icons;
use std::sync::Arc;
use wmpcw_model::{ComponentKind, DecodedImage};

fn colors(kind: ComponentKind) -> ([f32; 3], [f32; 3]) {
    let rgb = |c: u32| [((c >> 16) & 0xff) as f32, ((c >> 8) & 0xff) as f32, (c & 0xff) as f32];
    let (a, b) = match kind {
        ComponentKind::Cpu => (0x2f4fc9, 0x6d8df7),
        ComponentKind::Gpu => (0xb8430f, 0xf2a23a),
        ComponentKind::Motherboard => (0x06684d, 0x34c48e),
        ComponentKind::Memory => (0x6a34cf, 0xb98af5),
        ComponentKind::Storage => (0x0d6680, 0x2cc4dd),
        ComponentKind::PowerSupply => (0x333b48, 0x737b88),
        ComponentKind::Cooler => (0x1f4fb8, 0x5fa0f0),
        ComponentKind::Fan => (0x0e6b64, 0x2fc6b2),
        _ => (0x454e5c, 0x9aa1ad),
    };
    (rgb(a), rgb(b))
}

/// Parses `demo://picture/<kind>/<variant>`.
pub fn parse_url(url: &str) -> Option<(ComponentKind, u32)> {
    let rest = url.strip_prefix("demo://picture/")?;
    let (kind, variant) = rest.split_once('/')?;
    Some((ComponentKind::from_key(kind)?, variant.parse().ok()?))
}

/// Renders a picture whose longer side is `max_px` (clamped to 16..=512). Variant 3 is a
/// landscape 4:3 picture, like many real product photos; the others are square.
pub fn render(kind: ComponentKind, variant: u32, max_px: u32) -> DecodedImage {
    let n = max_px.clamp(16, 512);
    let size = n as f32;
    let (c0, c1) = colors(kind);
    // Variants turn the gradient and dim it slightly, so several results look different.
    let angle = (variant % 4) as f32 * 0.55 + 0.6;
    let (dx, dy) = (angle.cos(), angle.sin());
    let dim = 1.0 - (variant % 3) as f32 * 0.07;
    let prims = icons::kind_prims(kind);
    let icon_size = 0.56;
    let icon_origin = (1.0 - icon_size) * 0.5;
    let px_in_icon = 1.0 / (size * icon_size);
    let height = if variant % 4 == 3 { n * 3 / 4 } else { n };
    // Rows of the square design that stay visible: the middle ones.
    let top = (n - height) / 2;
    let mut rgba = Vec::with_capacity((n * height * 4) as usize);
    for y in top..top + height {
        for x in 0..n {
            let u = (x as f32 + 0.5) / size;
            let v = (y as f32 + 0.5) / size;
            let t = ((u - 0.5) * dx + (v - 0.5) * dy + 0.5).clamp(0.0, 1.0);
            // Soft light from the top left.
            let glow = (1.0 - ((u - 0.25).powi(2) + (v - 0.2).powi(2)).sqrt() * 1.4).max(0.0) * 0.18;
            let mut px = [0.0f32; 3];
            for (i, p) in px.iter_mut().enumerate() {
                *p = ((c0[i] + (c1[i] - c0[i]) * t) * dim + 255.0 * glow).min(255.0);
            }
            let iu = (u - icon_origin) / icon_size;
            let iv = (v - icon_origin) / icon_size;
            let cov = if (-0.05..=1.05).contains(&iu) && (-0.05..=1.05).contains(&iv) {
                icons::coverage(prims, iu, iv, px_in_icon) * 0.94
            } else {
                0.0
            };
            for p in &mut px {
                *p += (255.0 - *p) * cov;
            }
            rgba.extend_from_slice(&[px[0] as u8, px[1] as u8, px[2] as u8, 255]);
        }
    }
    DecodedImage { width: n, height, rgba: Arc::from(rgba) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_requested_size_and_parses_urls() {
        let img = render(ComponentKind::Gpu, 2, 64);
        assert_eq!((img.width, img.height), (64, 64));
        assert_eq!(img.rgba.len(), 64 * 64 * 4);
        // The icon is drawn in near-white somewhere in the middle row.
        let row = 32 * 64 * 4;
        assert!(img.rgba[row..row + 64 * 4].chunks(4).any(|p| p[0] > 230 && p[1] > 230 && p[2] > 230));
        assert_eq!(render(ComponentKind::Cpu, 0, 4000).width, 512);
        let wide = render(ComponentKind::Gpu, 3, 64);
        assert_eq!((wide.width, wide.height, wide.rgba.len()), (64, 48, 64 * 48 * 4));
        assert_eq!(parse_url("demo://picture/psu/3"), Some((ComponentKind::PowerSupply, 3)));
        assert_eq!(parse_url("https://example.com/a.png"), None);
        assert_eq!(parse_url("demo://picture/nope/1"), None);
    }
}
