//! Simple vector icons, drawn with the egui painter in the UI and rasterized for the demo
//! backend's placeholder pictures. Coordinates are in a unit square (0..1, y down).

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, vec2};
use wmpcw_model::ComponentKind;

/// One drawing primitive of an icon.
#[derive(Clone, Copy, Debug)]
pub enum Prim {
    /// Rounded rectangle `(x0, y0, x1, y1, radius)`, outlined.
    Rect(f32, f32, f32, f32, f32),
    /// Rounded rectangle, filled.
    RectFill(f32, f32, f32, f32, f32),
    /// Circle `(cx, cy, r)`, outlined.
    Circle(f32, f32, f32),
    /// Circle, filled.
    Disc(f32, f32, f32),
    /// Line segment `(x0, y0, x1, y1)` with round caps.
    Line(f32, f32, f32, f32),
}

use Prim::*;

/// Icons that are not component kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Refresh,
    More,
    Close,
    Calendar,
    Plus,
    Minus,
    Link,
    Info,
    Warning,
    Globe,
    Chevron,
    Copy,
    Check,
}

const CPU: &[Prim] = &[
    Rect(0.22, 0.22, 0.78, 0.78, 0.07),
    RectFill(0.36, 0.36, 0.64, 0.64, 0.03),
    Line(0.36, 0.08, 0.36, 0.22),
    Line(0.5, 0.08, 0.5, 0.22),
    Line(0.64, 0.08, 0.64, 0.22),
    Line(0.36, 0.78, 0.36, 0.92),
    Line(0.5, 0.78, 0.5, 0.92),
    Line(0.64, 0.78, 0.64, 0.92),
    Line(0.08, 0.36, 0.22, 0.36),
    Line(0.08, 0.5, 0.22, 0.5),
    Line(0.08, 0.64, 0.22, 0.64),
    Line(0.78, 0.36, 0.92, 0.36),
    Line(0.78, 0.5, 0.92, 0.5),
    Line(0.78, 0.64, 0.92, 0.64),
];

const GPU: &[Prim] = &[
    Rect(0.06, 0.26, 0.94, 0.70, 0.06),
    Circle(0.32, 0.48, 0.13),
    Circle(0.68, 0.48, 0.13),
    Disc(0.32, 0.48, 0.035),
    Disc(0.68, 0.48, 0.035),
    Line(0.16, 0.70, 0.16, 0.80),
    Line(0.16, 0.80, 0.56, 0.80),
];

const BOARD: &[Prim] = &[
    Rect(0.14, 0.14, 0.86, 0.86, 0.06),
    RectFill(0.26, 0.26, 0.50, 0.50, 0.03),
    Rect(0.60, 0.26, 0.74, 0.50, 0.02),
    Line(0.26, 0.62, 0.74, 0.62),
    Line(0.26, 0.74, 0.62, 0.74),
];

const MEMORY: &[Prim] = &[
    Rect(0.06, 0.32, 0.94, 0.64, 0.04),
    RectFill(0.14, 0.40, 0.26, 0.54, 0.02),
    RectFill(0.32, 0.40, 0.44, 0.54, 0.02),
    RectFill(0.56, 0.40, 0.68, 0.54, 0.02),
    RectFill(0.74, 0.40, 0.86, 0.54, 0.02),
    Line(0.14, 0.74, 0.46, 0.74),
    Line(0.54, 0.74, 0.86, 0.74),
];

const STORAGE: &[Prim] = &[
    Rect(0.08, 0.34, 0.92, 0.66, 0.05),
    RectFill(0.18, 0.42, 0.40, 0.58, 0.02),
    RectFill(0.48, 0.42, 0.68, 0.58, 0.02),
    Disc(0.82, 0.50, 0.035),
];

const PSU: &[Prim] = &[
    Rect(0.10, 0.20, 0.90, 0.80, 0.07),
    Circle(0.40, 0.50, 0.19),
    Disc(0.40, 0.50, 0.05),
    Line(0.40, 0.36, 0.40, 0.44),
    Line(0.70, 0.36, 0.80, 0.36),
    Line(0.70, 0.50, 0.80, 0.50),
    Line(0.70, 0.64, 0.80, 0.64),
];

const COOLER: &[Prim] = &[
    Line(0.22, 0.20, 0.78, 0.20),
    Line(0.22, 0.32, 0.78, 0.32),
    Line(0.22, 0.44, 0.78, 0.44),
    Line(0.22, 0.56, 0.78, 0.56),
    Line(0.22, 0.68, 0.78, 0.68),
    Line(0.38, 0.12, 0.38, 0.86),
    Line(0.62, 0.12, 0.62, 0.86),
    RectFill(0.26, 0.82, 0.74, 0.90, 0.02),
];

const FAN: &[Prim] = &[
    Rect(0.10, 0.10, 0.90, 0.90, 0.10),
    Circle(0.50, 0.50, 0.30),
    Disc(0.50, 0.50, 0.07),
    Line(0.50, 0.42, 0.50, 0.26),
    Line(0.58, 0.50, 0.74, 0.50),
    Line(0.50, 0.58, 0.50, 0.74),
    Line(0.42, 0.50, 0.26, 0.50),
];

const OPTICAL: &[Prim] = &[Circle(0.50, 0.50, 0.38), Circle(0.50, 0.50, 0.10), Line(0.62, 0.30, 0.72, 0.40)];

const NETWORK: &[Prim] = &[
    Rect(0.08, 0.38, 0.92, 0.72, 0.05),
    Rect(0.62, 0.46, 0.82, 0.64, 0.02),
    RectFill(0.18, 0.48, 0.40, 0.62, 0.02),
    Line(0.24, 0.38, 0.24, 0.12),
    Line(0.44, 0.38, 0.44, 0.18),
];

const SOUND: &[Prim] = &[
    Rect(0.08, 0.30, 0.92, 0.70, 0.05),
    RectFill(0.18, 0.42, 0.40, 0.58, 0.02),
    Circle(0.62, 0.50, 0.06),
    Circle(0.80, 0.50, 0.06),
];

const EXPANSION: &[Prim] = &[
    Rect(0.08, 0.26, 0.92, 0.64, 0.05),
    RectFill(0.20, 0.36, 0.46, 0.54, 0.02),
    Line(0.20, 0.74, 0.20, 0.80),
    Line(0.32, 0.74, 0.32, 0.80),
    Line(0.44, 0.74, 0.44, 0.80),
    Line(0.56, 0.74, 0.56, 0.80),
    Line(0.68, 0.74, 0.68, 0.80),
];

const OTHER: &[Prim] =
    &[Rect(0.14, 0.14, 0.86, 0.86, 0.12), Disc(0.32, 0.50, 0.05), Disc(0.50, 0.50, 0.05), Disc(0.68, 0.50, 0.05)];

const REFRESH: &[Prim] = &[
    Line(0.80, 0.50, 0.76, 0.33),
    Line(0.76, 0.33, 0.64, 0.22),
    Line(0.64, 0.22, 0.47, 0.18),
    Line(0.47, 0.18, 0.31, 0.24),
    Line(0.31, 0.24, 0.21, 0.38),
    Line(0.21, 0.38, 0.20, 0.55),
    Line(0.20, 0.55, 0.27, 0.70),
    Line(0.27, 0.70, 0.41, 0.80),
    Line(0.41, 0.80, 0.58, 0.81),
    Line(0.58, 0.81, 0.72, 0.73),
    Line(0.80, 0.50, 0.90, 0.40),
    Line(0.80, 0.50, 0.68, 0.42),
];
const MORE: &[Prim] = &[Disc(0.24, 0.50, 0.07), Disc(0.50, 0.50, 0.07), Disc(0.76, 0.50, 0.07)];
const CLOSE: &[Prim] = &[Line(0.25, 0.25, 0.75, 0.75), Line(0.75, 0.25, 0.25, 0.75)];
const CALENDAR: &[Prim] = &[
    Rect(0.14, 0.20, 0.86, 0.86, 0.08),
    Line(0.14, 0.40, 0.86, 0.40),
    Line(0.34, 0.10, 0.34, 0.26),
    Line(0.66, 0.10, 0.66, 0.26),
    Disc(0.36, 0.60, 0.05),
    Disc(0.64, 0.60, 0.05),
];
const PLUS: &[Prim] = &[Line(0.50, 0.20, 0.50, 0.80), Line(0.20, 0.50, 0.80, 0.50)];
const MINUS: &[Prim] = &[Line(0.20, 0.50, 0.80, 0.50)];
const LINK: &[Prim] = &[
    Line(0.40, 0.20, 0.20, 0.20),
    Line(0.20, 0.20, 0.20, 0.80),
    Line(0.20, 0.80, 0.80, 0.80),
    Line(0.80, 0.80, 0.80, 0.60),
    Line(0.55, 0.20, 0.80, 0.20),
    Line(0.80, 0.20, 0.80, 0.45),
    Line(0.80, 0.20, 0.45, 0.55),
];
const INFO: &[Prim] = &[Circle(0.50, 0.50, 0.38), Line(0.50, 0.46, 0.50, 0.70), Disc(0.50, 0.32, 0.05)];
const WARNING: &[Prim] = &[
    Line(0.50, 0.12, 0.12, 0.84),
    Line(0.12, 0.84, 0.88, 0.84),
    Line(0.88, 0.84, 0.50, 0.12),
    Line(0.50, 0.38, 0.50, 0.60),
    Disc(0.50, 0.72, 0.045),
];
const GLOBE: &[Prim] = &[
    Circle(0.50, 0.50, 0.38),
    Line(0.12, 0.50, 0.88, 0.50),
    Line(0.50, 0.12, 0.50, 0.88),
    Line(0.20, 0.30, 0.80, 0.30),
    Line(0.20, 0.70, 0.80, 0.70),
];
const CHEVRON: &[Prim] = &[Line(0.28, 0.40, 0.50, 0.62), Line(0.50, 0.62, 0.72, 0.40)];
const COPY: &[Prim] = &[Rect(0.34, 0.34, 0.86, 0.86, 0.08), Rect(0.14, 0.14, 0.64, 0.64, 0.08)];
const CHECK: &[Prim] = &[Line(0.20, 0.52, 0.42, 0.74), Line(0.42, 0.74, 0.82, 0.30)];

/// The drawing of a component kind.
pub fn kind_prims(kind: ComponentKind) -> &'static [Prim] {
    match kind {
        ComponentKind::Cpu => CPU,
        ComponentKind::Gpu => GPU,
        ComponentKind::Motherboard => BOARD,
        ComponentKind::Memory => MEMORY,
        ComponentKind::Storage => STORAGE,
        ComponentKind::PowerSupply => PSU,
        ComponentKind::Cooler => COOLER,
        ComponentKind::OpticalDrive => OPTICAL,
        ComponentKind::NetworkCard => NETWORK,
        ComponentKind::SoundCard => SOUND,
        ComponentKind::ExpansionCard => EXPANSION,
        ComponentKind::Fan => FAN,
        ComponentKind::Other => OTHER,
    }
}

/// The drawing of a user-interface glyph.
pub fn glyph_prims(glyph: Glyph) -> &'static [Prim] {
    match glyph {
        Glyph::Refresh => REFRESH,
        Glyph::More => MORE,
        Glyph::Close => CLOSE,
        Glyph::Calendar => CALENDAR,
        Glyph::Plus => PLUS,
        Glyph::Minus => MINUS,
        Glyph::Link => LINK,
        Glyph::Info => INFO,
        Glyph::Warning => WARNING,
        Glyph::Globe => GLOBE,
        Glyph::Chevron => CHEVRON,
        Glyph::Copy => COPY,
        Glyph::Check => CHECK,
    }
}

/// Paints `prims` into `rect` (should be square) with the given colour; the stroke width
/// scales with the size but never gets thinner than 1.25 points.
pub fn paint(painter: &egui::Painter, rect: Rect, prims: &[Prim], color: Color32) {
    let size = rect.width().min(rect.height());
    let origin = rect.center() - vec2(size, size) * 0.5;
    let at = |x: f32, y: f32| -> Pos2 { origin + vec2(x * size, y * size) };
    let stroke = Stroke::new((size * 0.075).max(1.25), color);
    for prim in prims {
        match *prim {
            Rect(x0, y0, x1, y1, r) => {
                let rr = Rect::from_min_max(at(x0, y0), at(x1, y1));
                painter.rect_stroke(rr, CornerRadius::from(r * size), stroke, StrokeKind::Middle);
            }
            RectFill(x0, y0, x1, y1, r) => {
                let rr = Rect::from_min_max(at(x0, y0), at(x1, y1));
                painter.rect_filled(rr, CornerRadius::from(r * size), color);
            }
            Circle(cx, cy, r) => {
                painter.circle_stroke(at(cx, cy), r * size, stroke);
            }
            Disc(cx, cy, r) => {
                painter.circle_filled(at(cx, cy), r * size, color);
            }
            Line(x0, y0, x1, y1) => {
                painter.line_segment([at(x0, y0), at(x1, y1)], stroke);
                // Round caps so joined segments look continuous.
                painter.circle_filled(at(x0, y0), stroke.width * 0.5, color);
                painter.circle_filled(at(x1, y1), stroke.width * 0.5, color);
            }
        }
    }
}

/// Coverage (0..=1) of the icon at a point, for software rasterization. `px` is the size of one
/// pixel in unit coordinates; the edge is anti-aliased over one pixel.
pub fn coverage(prims: &[Prim], x: f32, y: f32, px: f32) -> f32 {
    let half_stroke = 0.075 * 0.5;
    let mut cov: f32 = 0.0;
    for prim in prims {
        let d = match *prim {
            Rect(x0, y0, x1, y1, r) => sd_round_rect(x, y, x0, y0, x1, y1, r).abs() - half_stroke,
            RectFill(x0, y0, x1, y1, r) => sd_round_rect(x, y, x0, y0, x1, y1, r),
            Circle(cx, cy, r) => (len(x - cx, y - cy) - r).abs() - half_stroke,
            Disc(cx, cy, r) => len(x - cx, y - cy) - r,
            Line(x0, y0, x1, y1) => sd_segment(x, y, x0, y0, x1, y1) - half_stroke,
        };
        cov = cov.max((0.5 - d / px).clamp(0.0, 1.0));
        if cov >= 1.0 {
            break;
        }
    }
    cov
}

fn len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

fn sd_round_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let cx = (x0 + x1) * 0.5;
    let cy = (y0 + y1) * 0.5;
    let hx = (x1 - x0) * 0.5 - r;
    let hy = (y1 - y0) * 0.5 - r;
    let qx = (x - cx).abs() - hx;
    let qy = (y - cy).abs() - hy;
    len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn sd_segment(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let (px, py) = (x - x0, y - y0);
    let (bx, by) = (x1 - x0, y1 - y0);
    let denom = bx * bx + by * by;
    let h = if denom > 0.0 { ((px * bx + py * by) / denom).clamp(0.0, 1.0) } else { 0.0 };
    len(px - bx * h, py - by * h)
}

/// A square slot for an icon of `size` points centred in `rect`.
pub fn centered(rect: Rect, size: f32) -> Rect {
    Rect::from_center_size(rect.center(), vec2(size, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_inside_and_outside() {
        // Centre of the filled CPU die is covered; a far corner is empty.
        assert!(coverage(CPU, 0.5, 0.5, 0.01) > 0.99);
        assert!(coverage(CPU, 0.01, 0.01, 0.01) < 0.01);
        // On the outline of the fan circle.
        assert!(coverage(FAN, 0.80, 0.50, 0.01) > 0.9);
    }

    #[test]
    fn every_kind_has_an_icon() {
        for kind in ComponentKind::ALL {
            assert!(!kind_prims(kind).is_empty());
        }
    }
}
