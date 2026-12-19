//! Notices from the backend, shown as small cards in the bottom-right corner.

use super::App;
use super::widgets;
use crate::i18n::{Lang, T};
use crate::icons::{self, Glyph};
use crate::state::Notice;
use crate::theme::{CARD_RADIUS, palette, space};
use eframe::egui::{self, Align2, CornerRadius, Frame, Id, Margin, Order, RichText, Stroke, vec2};
use std::time::{Duration, Instant};
use wmpcw_model::NoticeLevel;

/// How long information and warnings stay; errors stay until dismissed.
const LIFETIME: Duration = Duration::from_secs(8);
/// At most this many notices are shown at once (the oldest go first).
const MAX_SHOWN: usize = 4;

struct Toast {
    notice: Notice,
    shown_at: Instant,
}

/// The notices currently on screen.
#[derive(Default)]
pub(crate) struct Toasts {
    items: Vec<Toast>,
}

impl Toasts {
    pub(crate) fn push(&mut self, notice: Notice) {
        // The same notice again only refreshes its timer.
        self.items.retain(|t| t.notice != notice);
        self.items.push(Toast { notice, shown_at: Instant::now() });
        if self.items.len() > MAX_SHOWN {
            let excess = self.items.len() - MAX_SHOWN;
            self.items.drain(..excess);
        }
    }
}

/// The text for a notice: translated when its key is known, the English message otherwise.
fn text(notice: &Notice, lang: Lang) -> String {
    let key = match notice.key.as_str() {
        "pin-url-unknown" => Some(T::NoticePinUrlUnknown),
        "cache-cleared" => Some(T::NoticeCacheCleared),
        "platform-blocked" | "blocked" | "provider-blocked" => Some(T::NoticeBlocked),
        "manual-empty" => Some(T::NoticeManualEmpty),
        "state-save-failed" => Some(T::NoticeSaveFailed),
        "cache-clear-failed" => Some(T::NoticeCacheFailed),
        _ => None,
    };
    match key {
        // The failures carry the technical reason after the first colon: keep it.
        Some(k) if matches!(notice.key.as_str(), "state-save-failed" | "cache-clear-failed") => {
            match notice.message.split_once(": ") {
                Some((_, detail)) => format!("{}: {detail}", k.get(lang)),
                None => k.get(lang).to_string(),
            }
        }
        Some(k) => k.get(lang).to_string(),
        None => notice.message.clone(),
    }
}

pub(super) fn show(app: &mut App, ctx: &egui::Context) {
    let now = Instant::now();
    app.toasts.items.retain(|t| t.notice.level == NoticeLevel::Error || now.duration_since(t.shown_at) < LIFETIME);
    if app.toasts.items.is_empty() {
        return;
    }
    // Wake up exactly when the next notice expires; no repaints in between.
    let next_expiry = app
        .toasts
        .items
        .iter()
        .filter(|t| t.notice.level != NoticeLevel::Error)
        .map(|t| LIFETIME.saturating_sub(now.duration_since(t.shown_at)))
        .min();
    if let Some(wait) = next_expiry {
        ctx.request_repaint_after(wait + Duration::from_millis(20));
    }
    let lang = app.lang;
    let mut dismiss = None;
    egui::Area::new(Id::unique("toasts"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-space::XL, -space::XL))
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let pal = palette(ui);
            for (i, toast) in app.toasts.items.iter().enumerate() {
                let (glyph, color) = match toast.notice.level {
                    NoticeLevel::Info => (Glyph::Info, pal.accent),
                    NoticeLevel::Warning => (Glyph::Warning, pal.warning),
                    NoticeLevel::Error => (Glyph::Warning, pal.danger),
                };
                Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0, pal.border))
                    .corner_radius(CornerRadius::same(CARD_RADIUS))
                    .inner_margin(Margin::symmetric(14, 12))
                    .shadow(ui.visuals().popup_shadow)
                    .show(ui, |ui| {
                        ui.set_width(340.0);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = space::M;
                            let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
                            icons::paint(ui.painter(), rect, icons::glyph_prims(glyph), color);
                            let text_w = ui.available_width() - 40.0;
                            ui.allocate_ui(vec2(text_w, 0.0), |ui| {
                                ui.add(egui::Label::new(RichText::new(text(&toast.notice, lang)).size(13.5)).wrap());
                            });
                            if widgets::icon_button(ui, Glyph::Close, T::Dismiss.get(lang)).clicked() {
                                dismiss = Some(i);
                            }
                        });
                    });
                ui.add_space(space::S);
            }
        });
    if let Some(i) = dismiss
        && i < app.toasts.items.len()
    {
        app.toasts.items.remove(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(key: &str, message: &str) -> Notice {
        Notice { level: NoticeLevel::Warning, key: key.into(), message: message.into() }
    }

    #[test]
    fn known_keys_are_translated_and_others_show_the_message() {
        assert_eq!(text(&notice("pin-url-unknown", "x"), Lang::De), T::NoticePinUrlUnknown.get(Lang::De));
        assert_eq!(text(&notice("something-new", "Engine says hi"), Lang::De), "Engine says hi");
    }

    #[test]
    fn duplicates_and_overflow() {
        let mut t = Toasts::default();
        for i in 0..6 {
            t.push(notice("k", &i.to_string()));
        }
        t.push(notice("k", "5"));
        assert_eq!(t.items.len(), MAX_SHOWN);
        assert_eq!(t.items.last().map(|x| x.notice.message.as_str()), Some("5"));
    }
}
