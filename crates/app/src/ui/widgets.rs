//! Small drawing helpers shared by the views: cards, chips, icon buttons, thumbnails.

use crate::icons::{self, Glyph};
use crate::images::Images;
use crate::theme::{self, CARD_RADIUS, CONTROL_RADIUS, Palette, palette, space};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Rect, Response, RichText, Role,
    Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, vec2,
};
use wmpcw_model::{Backend, ComponentKind};

/// The frame of a card.
pub fn card(ui: &Ui) -> Frame {
    let pal = palette(ui);
    Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(space::L as i8))
}

/// A text in the semibold face.
pub fn semibold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(theme::semibold()).size(size)
}

/// A text in the bold face.
pub fn bold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).family(theme::bold()).size(size)
}

/// A small upper label, e.g. the kind of a part.
pub fn overline(ui: &Ui, text: &str) -> RichText {
    semibold(text, 12.0).color(palette(ui).text_weak)
}

/// A weak (secondary) text.
pub fn weak(ui: &Ui, text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).color(palette(ui).text_weak)
}

/// A small rounded label with a background.
pub fn chip(ui: &mut Ui, glyph: Option<Glyph>, text: &str, fill: Color32, fg: Color32) -> Response {
    let font = FontId::new(12.5, theme::semibold());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, fg);
    let icon = if glyph.is_some() { 14.0 + 6.0 } else { 0.0 };
    let size = vec2(galley.size().x + icon + 20.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(12), fill);
        let mut x = rect.min.x + 10.0;
        if let Some(g) = glyph {
            let r = Rect::from_min_size(egui::pos2(x, rect.center().y - 7.0), vec2(14.0, 14.0));
            icons::paint(p, r, icons::glyph_prims(g), fg);
            x += 20.0;
        }
        p.galley(egui::pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    response
}

/// A square button that shows only an icon; `label` is the tooltip and the accessible name.
pub fn icon_button(ui: &mut Ui, glyph: Glyph, label: &str) -> Response {
    let size = 32.0;
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let pal = palette(ui);
        let p = ui.painter();
        if response.hovered() || response.is_pointer_button_down_on() {
            let fill = if response.is_pointer_button_down_on() { pal.border } else { pal.raised };
            p.rect_filled(rect, CornerRadius::same(CONTROL_RADIUS), fill);
        }
        if response.has_focus() {
            p.rect_stroke(rect, CornerRadius::same(CONTROL_RADIUS), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
        }
        let color = if enabled { pal.text_weak } else { pal.text_faint };
        let color = if response.hovered() { pal.text } else { color };
        icons::paint(p, icons::centered(rect, 16.0), icons::glyph_prims(glyph), color);
    }
    response.on_hover_text(label)
}

/// A button with an accent fill for the main action of a view.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    let pal = palette(ui);
    ui.add(
        egui::Button::new(semibold(text, 14.0).color(pal.on_accent))
            .fill(pal.accent)
            .stroke(Stroke::NONE)
            .min_size(vec2(0.0, 32.0)),
    )
}

/// A plain secondary button.
pub fn button(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(RichText::new(text).size(13.5)).min_size(vec2(0.0, 30.0)))
}

/// A quiet text-only button (no frame until hovered).
pub fn link_button(ui: &mut Ui, text: &str) -> Response {
    let pal = palette(ui);
    ui.add(
        egui::Button::new(semibold(text, 13.0).color(pal.accent)).frame_when_inactive(false).min_size(vec2(0.0, 28.0)),
    )
}

/// A coloured dot used in status lines.
pub fn dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 16.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// A picture of `size` points, or the kind's icon on a neutral tile while there is none.
pub fn thumbnail(
    ui: &mut Ui,
    images: &mut Images,
    backend: &dyn Backend,
    url: Option<&str>,
    kind: ComponentKind,
    size: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let pal = palette(ui);
    let radius = CornerRadius::same((size * 0.16).round().clamp(6.0, 14.0) as u8);
    let ppp = ui.ctx().pixels_per_point();
    let texture = url.and_then(|u| images.get(u, backend, ppp));
    match texture {
        Some(tex) => {
            // Product photos come in every aspect ratio: show the whole picture, centred on the
            // tile, instead of stretching it to a square.
            let fitted = fit_inside(rect, tex.resolution_vec2());
            if fitted != rect {
                ui.painter().rect_filled(rect, radius, pal.raised);
            }
            egui::Image::new(tex).corner_radius(radius).paint_at(ui, fitted);
        }
        None => placeholder(ui.painter(), rect, kind, pal, radius),
    }
    response
}

/// The largest rectangle with the aspect ratio of `size` that fits centred inside `outer`.
pub fn fit_inside(outer: Rect, size: Vec2) -> Rect {
    if !(size.x > 0.0 && size.y > 0.0) || !size.x.is_finite() || !size.y.is_finite() {
        return outer;
    }
    let scale = (outer.width() / size.x).min(outer.height() / size.y);
    let fitted = Rect::from_center_size(outer.center(), size * scale);
    // Pictures within half a point of the tile fill it exactly (no hairline gaps).
    if (fitted.width() - outer.width()).abs() < 0.5 && (fitted.height() - outer.height()).abs() < 0.5 {
        outer
    } else {
        fitted
    }
}

/// The neutral tile with the kind's icon.
pub fn placeholder(painter: &egui::Painter, rect: Rect, kind: ComponentKind, pal: &Palette, radius: CornerRadius) {
    painter.rect_filled(rect, radius, pal.raised);
    let icon = icons::centered(rect, rect.width() * 0.52);
    icons::paint(painter, icon, icons::kind_prims(kind), pal.text_faint);
}

/// A horizontal hairline.
pub fn separator(ui: &mut Ui) {
    let pal = palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, pal.border));
}

/// A section title inside a dialog.
pub fn section_title(ui: &mut Ui, text: &str) {
    ui.add_space(space::S);
    ui.label(semibold(text, 15.0));
    ui.add_space(2.0);
}

/// Lays out `add` right-aligned in a column of `width`.
pub fn right_column<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Max), add).inner
}

/// Font id of the proportional face at `size`.
pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// A progress bar with rounded ends.
pub fn progress(ui: &mut Ui, fraction: f32, width: f32) {
    let pal = palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(3), pal.raised.lerp_to_gamma(pal.border, 0.6));
    let f = fraction.clamp(0.0, 1.0);
    if f > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * f).max(6.0));
        p.rect_filled(fill, CornerRadius::same(3), pal.accent);
    }
}

/// A small rotating arc for "working". Unlike `egui::Spinner` it asks for about 30 frames per
/// second instead of a new frame immediately, so a busy window does not spin the CPU.
pub fn spinner(ui: &mut Ui, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if ui.is_rect_visible(rect) {
        let time = ui.input(|i| i.time);
        let start = time * 4.0;
        let sweep = std::f64::consts::PI * (1.0 + 0.5 * (time * 2.0).sin());
        let radius = size * 0.5 - 1.5;
        let n = 24;
        let points: Vec<egui::Pos2> = (0..=n)
            .map(|i| {
                let angle = start + sweep * f64::from(i) / f64::from(n);
                rect.center() + radius * vec2(angle.cos() as f32, angle.sin() as f32)
            })
            .collect();
        ui.painter().add(egui::Shape::line(points, Stroke::new(2.0, color)));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_aspect_ratio() {
        let tile = Rect::from_min_size(egui::pos2(10.0, 20.0), vec2(64.0, 64.0));
        assert_eq!(fit_inside(tile, vec2(128.0, 128.0)), tile);
        let wide = fit_inside(tile, vec2(400.0, 200.0));
        assert_eq!(wide.size(), vec2(64.0, 32.0));
        assert_eq!(wide.center(), tile.center());
        let tall = fit_inside(tile, vec2(300.0, 600.0));
        assert_eq!(tall.size(), vec2(32.0, 64.0));
        assert_eq!(fit_inside(tile, vec2(0.0, 10.0)), tile, "degenerate sizes fall back to the tile");
        assert_eq!(fit_inside(tile, vec2(f32::NAN, 10.0)), tile);
    }
}
