//! The summary card: the total (the hero), the typical total, progress and hints.

use super::App;
use super::widgets::{self, bold, semibold};
use crate::i18n::{self, T, fill};
use crate::icons::Glyph;
use crate::theme::{palette, space};
use eframe::egui::{self, Align, Layout, RichText, Ui, vec2};
use wmpcw_model::NumberStyle;

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.lang;
    let style = app.model.context.as_ref().map(|c| c.region.country.number_style()).unwrap_or(NumberStyle::Continental);
    let date = app.model.context.as_ref().and_then(|c| c.date);
    let busy = app.model.busy;
    let have_context = app.model.context.is_some();
    let (platforms, references) = match &app.model.context {
        Some(c) => {
            // Once prices are in, name only the platforms that actually delivered one; a past day is
            // often answered by a single platform, and listing the others would be wrong.
            let mut used: Vec<&str> = Vec::new();
            for pricing in app.model.pricing.values() {
                if let Some(q) = pricing.quote() {
                    used.push(q.product.provider.as_str());
                    used.extend(q.platforms.iter().map(|p| p.product.provider.as_str()));
                }
            }
            let delivered = |id: &str| used.is_empty() || used.contains(&id);
            let own: Vec<&str> =
                c.providers.iter().filter(|p| !p.fallback && delivered(&p.id)).map(|p| p.name.as_str()).collect();
            let refs: Vec<&str> =
                c.providers.iter().filter(|p| p.fallback && delivered(&p.id)).map(|p| p.name.as_str()).collect();
            let own_text = i18n::join_list(lang, &own);
            let refs_text = (!refs.is_empty())
                .then(|| fill(T::ReferenceMarkets.get(lang), &[("platforms", &i18n::join_list(lang, &refs))]));
            if own.is_empty() { (refs.join(", "), None) } else { (own_text, refs_text) }
        }
        None => (String::new(), None),
    };
    let summary = app.summary();
    let totals = summary.totals.clone();
    let has_typical = totals.average != totals.lowest;
    let hints = summary.hints.clone();
    let difference = summary.difference;
    let pal = palette(ui);
    let narrow = ui.available_width() < 760.0;

    widgets::card(ui).inner_margin(space::XL).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let stats_w = if narrow { 200.0 } else { 260.0 };
        ui.horizontal_top(|ui| {
            let main_w = (ui.available_width() - stats_w - space::L).max(200.0);
            ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_width(main_w);
                let heading = match date {
                    None => T::WorthToday.get(lang).to_string(),
                    Some(d) => fill(T::WorthOn.get(lang), &[("date", &i18n::date_long(lang, d))]),
                };
                ui.label(RichText::new(heading).size(15.0).color(pal.text_weak));
                ui.add_space(2.0);
                if totals.priced > 0 {
                    let size = if narrow { 40.0 } else { 48.0 };
                    ui.label(bold(totals.lowest.format(style), size).color(pal.text));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new(T::Cheapest.get(lang)).size(13.5).color(pal.text_weak));
                        // Without a single typical price (price histories only record the cheapest)
                        // the "typical" total would just repeat the cheapest one.
                        if has_typical {
                            ui.label(RichText::new("·").size(13.5).color(pal.text_faint));
                            ui.label(RichText::new(T::Typical.get(lang)).size(13.5).color(pal.text_weak));
                            let typical = ui.label(semibold(totals.average.format(style), 13.5).color(pal.text));
                            if totals.average_incomplete {
                                typical.on_hover_text(T::TypicalIncompleteHint.get(lang));
                            }
                        }
                    });
                } else {
                    ui.label(bold("—", 48.0).color(pal.text_faint));
                    let text = if !have_context {
                        T::WaitingForStart
                    } else if busy || totals.pending {
                        T::NoPricesYet
                    } else {
                        T::NoPricesForDay
                    };
                    ui.label(RichText::new(text.get(lang)).size(13.5).color(pal.text_weak));
                }
                if let Some(diff) = difference {
                    ui.add_space(space::S);
                    let cents = diff.amount.cents;
                    let amount = wmpcw_model::Money::new(cents.saturating_abs(), diff.amount.currency).format(style);
                    let (mut text, glyph) = match cents.signum() {
                        1 => (fill(T::MoreThanToday.get(lang), &[("amount", &amount)]), Glyph::Plus),
                        -1 => (fill(T::LessThanToday.get(lang), &[("amount", &amount)]), Glyph::Minus),
                        _ => (T::SameAsToday.get(lang).to_string(), Glyph::Check),
                    };
                    if !diff.complete {
                        let n = diff.compared.to_string();
                        let key = if diff.compared == 1 { T::ComparedOne } else { T::ComparedMany };
                        text = format!("{text} · {}", fill(key.get(lang), &[("n", &n)]));
                    }
                    let chip = widgets::chip(ui, Some(glyph), &text, pal.accent_soft, pal.accent);
                    if !diff.complete {
                        chip.on_hover_text(T::ComparedHint.get(lang));
                    }
                }
            });
            ui.add_space(space::L);
            ui.allocate_ui_with_layout(vec2(stats_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.add_space(6.0);
                let parts = fill(
                    T::PartsPriced.get(lang),
                    &[("n", &totals.priced.to_string()), ("m", &totals.priceable.to_string())],
                );
                ui.label(semibold(parts, 14.0));
                ui.add_space(2.0);
                let done = if totals.priceable == 0 { 0.0 } else { totals.priced as f32 / totals.priceable as f32 };
                widgets::progress(ui, done, stats_w);
                if totals.pending || busy {
                    ui.add_space(2.0);
                    ui.label(RichText::new(T::StillPricing.get(lang)).size(12.5).color(pal.text_weak));
                }
                if !platforms.is_empty() {
                    ui.add_space(space::M);
                    ui.label(RichText::new(T::PricesFrom.get(lang)).size(12.5).color(pal.text_weak));
                    ui.add(egui::Label::new(semibold(platforms.as_str(), 13.0)).wrap());
                    if let Some(refs) = &references {
                        ui.add(egui::Label::new(RichText::new(refs.as_str()).size(12.5).color(pal.text_faint)).wrap());
                    }
                }
            });
        });

        // Icon, text, warning colour, explanation on hover.
        let mut chips: Vec<(Glyph, String, bool, Option<&str>)> = Vec::new();
        if !hints.converted_from.is_empty() {
            let codes: Vec<&str> = hints.converted_from.iter().map(|c| c.code()).collect();
            let list = i18n::join_list(lang, &codes);
            chips.push((Glyph::Globe, fill(T::HintConverted.get(lang), &[("currencies", &list)]), false, None));
        }
        if hints.not_yet_available > 0 {
            let text = match hints.not_yet_available {
                1 => T::HintNotYetOne.get(lang).to_string(),
                n => fill(T::HintNotYetMany.get(lang), &[("n", &n.to_string())]),
            };
            chips.push((Glyph::Calendar, text, false, None));
        }
        if hints.from_archive > 0 {
            let text = match hints.from_archive {
                1 => T::HintArchiveOne.get(lang).to_string(),
                n => fill(T::HintArchiveMany.get(lang), &[("n", &n.to_string())]),
            };
            chips.push((Glyph::Info, text, false, None));
        }
        if hints.without_price > 0 && !totals.pending {
            let text = match hints.without_price {
                1 => T::HintMissingOne.get(lang).to_string(),
                n => fill(T::HintMissingMany.get(lang), &[("n", &n.to_string())]),
            };
            chips.push((Glyph::Warning, text, true, None));
        }
        if totals.average_incomplete && totals.priced > 0 && has_typical {
            let tip = Some(T::TypicalIncompleteHint.get(lang));
            chips.push((Glyph::Info, T::HintTypicalIncomplete.get(lang).to_string(), false, tip));
        }
        if !chips.is_empty() {
            ui.add_space(space::L);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(space::S, space::S);
                for (glyph, text, warn, tip) in chips {
                    let (fill_color, fg) =
                        if warn { (pal.warning_soft, pal.warning) } else { (pal.neutral_soft, pal.text_weak) };
                    let chip = widgets::chip(ui, Some(glyph), &text, fill_color, fg);
                    if let Some(tip) = tip {
                        chip.on_hover_text(tip);
                    }
                }
            });
        }
    });
}
