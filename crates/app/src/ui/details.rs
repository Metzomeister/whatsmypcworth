//! The details dialog: price, offers, platforms, price history and the raw detected strings.

use super::App;
use super::chooser::dialog_frame;
use super::widgets::{self, semibold, weak};
use crate::i18n::{self, Lang, T, fill};
use crate::icons::Glyph;
use crate::state::{HistoryState, date_of_day_number, day_number};
use crate::theme::{palette, space};
use eframe::egui::{self, Align, Color32, Id, Layout, Modal, RichText, ScrollArea, Ui, vec2};
use egui_plot::{GridInput, GridMark, HoverPosition, Line, Plot, PlotPoints, VLine};
use wmpcw_model::{
    Component, ComponentId, Currency, IdentityQuality, Money, NumberStyle, Origin, PriceState, PriceStatus, QuoteBasis,
};

/// One table cell.
enum Cell {
    Text(RichText),
    Link(RichText, String),
}

/// Draws the dialog; returns `false` once it should close.
pub(super) fn show(app: &mut App, ctx: &egui::Context, id: &ComponentId) -> bool {
    let Some(component) = app.model.components.iter().find(|c| &c.id == id).cloned() else {
        // Before the first component list arrives the part may still appear: keep waiting.
        // Afterwards a missing part was removed, and its details close.
        return !app.model.have_components;
    };
    app.ensure_history(id);
    let lang = app.lang;
    let style = app.model.context.as_ref().map(|c| c.region.country.number_style()).unwrap_or(NumberStyle::Continental);
    let screen = ctx.content_rect();
    let width = (screen.width() - 64.0).clamp(340.0, 900.0);
    let max_height = (screen.height() - 64.0).max(300.0);
    let mut keep = true;
    let mut open_url: Option<String> = None;

    let modal = Modal::new(Id::unique("details")).frame(dialog_frame(ctx)).show(ctx, |ui| {
        ui.set_width(width);
        ui.set_max_height(max_height - 2.0 * space::XL);
        header(app, ui, &component, &mut keep, &mut open_url);
        ui.add_space(space::M);
        widgets::separator(ui);
        ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add_space(space::S);
            price_section(app, ui, &component, style, &mut open_url);
            history_section(app, ui, id, style);
            facts_section(app, ui, &component, lang);
            raw_section(ui, &component, lang);
            ui.add_space(space::S);
        });
    });
    if modal.should_close() {
        keep = false;
    }
    if let Some(url) = open_url {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
    keep
}

fn header(app: &mut App, ui: &mut Ui, component: &Component, keep: &mut bool, open_url: &mut Option<String>) {
    let lang = app.lang;
    let pal = palette(ui);
    let pricing = app.model.pricing_of(&component.id).cloned();
    let matched = pricing.as_ref().and_then(|p| p.matched.clone());
    let image = matched.as_ref().and_then(|m| m.image_url.clone());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = space::L;
        let App { images, backend, .. } = &mut *app;
        widgets::thumbnail(ui, images, backend.as_ref(), image.as_deref(), component.kind, 96.0);
        let main_w = (ui.available_width() - 48.0).max(160.0);
        ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_min_width(main_w);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(widgets::overline(ui, i18n::kind_name(component.kind).get(lang)));
            ui.add(egui::Label::new(semibold(&component.name, 20.0)).wrap());
            if !component.summary.is_empty() {
                ui.label(weak(ui, &i18n::summary_text(lang, &component.summary), 13.5));
            }
            if let Some(m) = &matched {
                let response = ui
                    .add(
                        egui::Label::new(RichText::new(&m.title).size(13.5).color(pal.accent))
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(format!("{}\n{}", T::OpenProductPage.get(lang), m.product.url));
                if response.clicked() {
                    *open_url = Some(m.product.url.clone());
                }
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if widgets::icon_button(ui, Glyph::Close, T::Close.get(lang)).clicked() {
                *keep = false;
            }
        });
    });
}

fn price_section(app: &App, ui: &mut Ui, component: &Component, style: NumberStyle, open_url: &mut Option<String>) {
    let lang = app.lang;
    let pal = palette(ui);
    widgets::section_title(ui, T::DetailsPrice.get(lang));
    let state = app.model.state_of(component);
    let PriceState::Done(status) = &state else {
        let text = match state {
            PriceState::Searching => T::StSearching,
            PriceState::Fetching => T::StFetching,
            _ => T::StIdle,
        };
        ui.label(weak(ui, text.get(lang), 13.5));
        return;
    };
    let q = match status {
        PriceStatus::Priced(q) => q,
        PriceStatus::NotYetAvailable { first_listed, first_price } => {
            ui.label(RichText::new(T::StNotYet.get(lang)).size(14.0));
            if let Some(d) = first_listed {
                let mut text = fill(T::StFirstListed.get(lang), &[("date", &i18n::date_long(lang, *d))]);
                if let Some(p) = first_price {
                    text = format!("{text} · {}", p.format(style));
                }
                ui.label(weak(ui, text, 13.5));
            }
            return;
        }
        PriceStatus::NoData { reason } => {
            let today = app.model.context.as_ref().is_none_or(|c| c.date.is_none());
            let key = if today { T::StNoDataToday } else { T::StNoData };
            ui.label(RichText::new(key.get(lang)).size(14.0).color(pal.warning));
            ui.label(weak(ui, reason, 13.5));
            return;
        }
        PriceStatus::NoMatch => {
            let country = app.model.context.as_ref().map(|c| i18n::country_name(lang, &c.region.country).to_string());
            let text = fill(T::StNoMatch.get(lang), &[("country", country.as_deref().unwrap_or("?"))]);
            ui.label(RichText::new(text).size(14.0).color(pal.warning));
            ui.label(weak(ui, T::StNoMatchHint.get(lang), 13.5));
            return;
        }
        PriceStatus::Failed { message } => {
            ui.label(RichText::new(T::StFailed.get(lang)).size(14.0).color(pal.danger));
            ui.label(weak(ui, format!("{}: {message}", T::FailedDetail.get(lang)), 13.0));
            return;
        }
        PriceStatus::Skipped(reason) => {
            ui.label(weak(ui, i18n::skip_text(*reason).get(lang), 14.0));
            return;
        }
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S;
        ui.label(widgets::bold(q.lowest.format(style), 26.0));
        ui.label(weak(ui, T::Cheapest.get(lang), 13.5));
        if let Some(avg) = q.average {
            ui.add_space(space::M);
            ui.label(semibold(avg.format(style), 16.0));
            ui.label(weak(ui, T::Typical.get(lang), 13.5));
        }
    });
    let basis = match &q.basis {
        QuoteBasis::LiveOffers => T::BasisLive.get(lang).to_string(),
        QuoteBasis::PriceHistory => T::BasisHistory.get(lang).to_string(),
        QuoteBasis::ArchiveSnapshot { captured, .. } => {
            format!(
                "{} · {}",
                T::BasisArchive.get(lang),
                fill(T::ArchiveNote.get(lang), &[("date", &i18n::date_long(lang, *captured))])
            )
        }
    };
    ui.label(weak(ui, format!("{} · {}", basis, i18n::date_long(lang, q.date)), 13.0));
    if let QuoteBasis::ArchiveSnapshot { url, .. } = &q.basis
        && widgets::link_button(ui, T::OpenArchive.get(lang)).on_hover_text(url).clicked()
    {
        *open_url = Some(url.clone());
    }
    if let Some(conv) = &q.conversion {
        ui.add_space(space::XS);
        let rate =
            format!("1 {} = {:.4} {}", conv.original_lowest.currency.code(), conv.rate, q.lowest.currency.code());
        let same_currency = conv.original_lowest.currency == q.lowest.currency;
        let text = fill(
            if same_currency { T::OtherCountryNote } else { T::ConversionNote }.get(lang),
            &[
                ("country", i18n::country_name(lang, &conv.source_country)),
                ("original", &conv.original_lowest.format(conv.source_country.number_style())),
                ("rate", &rate),
                ("date", &i18n::date_short(lang, conv.rate_date)),
            ],
        );
        widgets::chip(ui, Some(Glyph::Globe), &text, pal.accent_soft, pal.accent);
    }

    widgets::section_title(ui, T::DetailsOffers.get(lang));
    if q.offers.is_empty() {
        ui.label(weak(ui, T::NoOffers.get(lang), 13.5));
    } else {
        let rows: Vec<Vec<Cell>> = q
            .offers
            .iter()
            .map(|o| {
                let stock = match o.in_stock {
                    Some(true) => RichText::new(T::InStock.get(lang)).color(pal.positive),
                    Some(false) => RichText::new(T::NotInStock.get(lang)).color(pal.warning),
                    None => RichText::new(T::Unknown.get(lang)).color(pal.text_faint),
                };
                let merchant = RichText::new(&o.merchant);
                vec![
                    match &o.url {
                        Some(url) => Cell::Link(merchant, url.clone()),
                        None => Cell::Text(merchant),
                    },
                    Cell::Text(stock.size(13.0)),
                    Cell::Text(semibold(o.price.format(style), 13.5)),
                ]
            })
            .collect();
        let headers = [T::ColMerchant.get(lang), T::ColStock.get(lang), T::ColPrice.get(lang)];
        table(ui, &headers, &[0.0, 150.0, 130.0], &[Align::Min, Align::Min, Align::Max], rows, open_url);
    }

    if !q.platforms.is_empty() {
        widgets::section_title(ui, T::DetailsPlatforms.get(lang));
        let rows: Vec<Vec<Cell>> = q
            .platforms
            .iter()
            .map(|p| {
                let basis = match &p.basis {
                    QuoteBasis::LiveOffers => T::BasisLive,
                    QuoteBasis::PriceHistory => T::BasisHistory,
                    QuoteBasis::ArchiveSnapshot { .. } => T::BasisArchive,
                };
                vec![
                    Cell::Link(RichText::new(app.model.platform_name(&p.product.provider)), p.product.url.clone()),
                    Cell::Text(RichText::new(basis.get(lang)).color(pal.text_weak)),
                    Cell::Text(RichText::new(p.offer_count.map(|n| n.to_string()).unwrap_or_else(|| "—".into()))),
                    Cell::Text(
                        RichText::new(p.average.map(|a| a.format(style)).unwrap_or_else(|| "—".into()))
                            .color(pal.text_weak),
                    ),
                    Cell::Text(semibold(p.lowest.format(style), 13.5)),
                ]
            })
            .collect();
        let headers = [
            T::ColPlatform.get(lang),
            T::ColBasis.get(lang),
            T::ColOffers.get(lang),
            T::Typical.get(lang),
            T::Cheapest.get(lang),
        ];
        table(
            ui,
            &headers,
            &[0.0, 140.0, 70.0, 120.0, 120.0],
            &[Align::Min, Align::Min, Align::Max, Align::Max, Align::Max],
            rows,
            open_url,
        );
    }
}

/// A simple table: the first column takes the remaining width (`0.0`), the others are fixed.
fn table(
    ui: &mut Ui,
    headers: &[&str],
    widths: &[f32],
    aligns: &[Align],
    rows: Vec<Vec<Cell>>,
    open_url: &mut Option<String>,
) {
    let pal = palette(ui);
    let total = ui.available_width();
    let fixed: f32 = widths.iter().skip(1).sum();
    let gap = space::M;
    let first = (total - fixed - gap * (widths.len().saturating_sub(1)) as f32).max(100.0);
    let width_of = |i: usize| if i == 0 { first } else { widths.get(i).copied().unwrap_or(80.0) };
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let row = |ui: &mut Ui, cells: Vec<Cell>, header: bool, open_url: &mut Option<String>| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (i, cell) in cells.into_iter().enumerate() {
                let align = aligns.get(i).copied().unwrap_or(Align::Min);
                let layout = if align == Align::Max {
                    Layout::right_to_left(Align::Center)
                } else {
                    Layout::left_to_right(Align::Center)
                };
                ui.allocate_ui_with_layout(vec2(width_of(i), if header { 24.0 } else { 30.0 }), layout, |ui| {
                    ui.set_min_size(vec2(width_of(i), if header { 24.0 } else { 30.0 }));
                    match cell {
                        Cell::Text(t) => {
                            ui.add(egui::Label::new(t).truncate());
                        }
                        Cell::Link(t, url) => {
                            let response = ui
                                .add(egui::Label::new(t.color(pal.accent)).truncate().sense(egui::Sense::click()))
                                .on_hover_text(&url);
                            if response.clicked() {
                                *open_url = Some(url);
                            }
                        }
                    }
                });
            }
        });
    };
    let header_cells = headers.iter().map(|h| Cell::Text(semibold(*h, 12.0).color(pal.text_weak))).collect();
    row(ui, header_cells, true, open_url);
    widgets::separator(ui);
    let count = rows.len();
    for (i, cells) in rows.into_iter().enumerate() {
        row(ui, cells, false, open_url);
        if i + 1 < count {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
            ui.painter().hline(rect.x_range(), rect.center().y, egui::Stroke::new(1.0, pal.border.gamma_multiply(0.6)));
        }
    }
    ui.spacing_mut().item_spacing.y = spacing;
}

fn history_section(app: &App, ui: &mut Ui, id: &ComponentId, style: NumberStyle) {
    let lang = app.lang;
    let pal = palette(ui);
    let Some(state) = app.model.history.get(id) else { return };
    widgets::section_title(ui, T::DetailsHistory.get(lang));
    match state {
        HistoryState::Loading => {
            ui.horizontal(|ui| {
                widgets::spinner(ui, 14.0, pal.text_weak);
                ui.label(weak(ui, T::HistoryLoading.get(lang), 13.5));
            });
        }
        HistoryState::Failed(reason) => {
            ui.label(weak(ui, fill(T::HistoryFailed.get(lang), &[("reason", reason)]), 13.5));
        }
        HistoryState::Ready { history, .. } if history.points.is_empty() => {
            ui.label(weak(ui, T::HistoryEmpty.get(lang), 13.5));
        }
        HistoryState::Ready { history, points } => {
            if let Some(first) = history.first_listed {
                ui.label(weak(
                    ui,
                    fill(T::HistoryFirstListed.get(lang), &[("date", &i18n::date_long(lang, first))]),
                    12.5,
                ));
            }
            let currency = history.currency;
            let min_y = points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
            let max_y = points.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
            let pad = ((max_y - min_y) * 0.12).max(1.0);
            let selected = app.model.context.as_ref().and_then(|c| c.date).map(day_number);
            let title =
                app.model.pricing_of(id).and_then(|p| p.matched.as_ref()).map(|m| m.title.clone()).unwrap_or_default();
            Plot::new(("history", id.as_str()))
                .height(220.0)
                .allow_zoom(false)
                .allow_scroll(false)
                .allow_drag(false)
                .allow_boxed_zoom(false)
                .allow_double_click_reset(false)
                .show_background(false)
                .grid_color(pal.border)
                .include_y(min_y - pad)
                .include_y(max_y + pad)
                .y_axis_min_width(64.0)
                .x_grid_spacer(month_marks)
                .x_axis_formatter(move |mark, _| {
                    date_of_day_number(mark.value).map(|d| i18n::month_year(lang, d)).unwrap_or_default()
                })
                .y_axis_formatter(move |mark, _| whole_money(mark.value, currency, style))
                .label_formatter(move |pos| match pos {
                    HoverPosition::NearDataPoint { position, .. } => {
                        let date = date_of_day_number(position.x)?;
                        let price = Money::from_major(position.y, currency).format(style);
                        Some(format!("{}\n{price}", i18n::date_short(lang, date)))
                    }
                    HoverPosition::Elsewhere { .. } => None,
                })
                .show(ui, |plot| {
                    plot.line(
                        Line::new(title, PlotPoints::from(&points[..]))
                            .color(pal.chart)
                            .width(2.0)
                            .fill((min_y - pad) as f32)
                            .fill_alpha(0.10),
                    );
                    if let Some(x) = selected {
                        plot.vline(VLine::new("", x).color(Color32::from_gray(140)).width(1.0));
                    }
                });
        }
    }
}

/// Grid marks on the first day of every n-th month, so labels read "Mar 2025".
fn month_marks(input: GridInput) -> Vec<GridMark> {
    let (lo, hi) = input.bounds;
    let (Some(start), Some(end)) = (date_of_day_number(lo), date_of_day_number(hi)) else { return Vec::new() };
    let months_span = (end.year() as i32 - start.year() as i32) * 12 + (end.month() as i32 - start.month() as i32) + 1;
    let step = match months_span {
        ..=8 => 1,
        9..=18 => 2,
        19..=36 => 4,
        37..=72 => 6,
        _ => 12,
    };
    let mut marks = Vec::new();
    let mut day = jiff::civil::date(start.year(), start.month(), 1);
    let mut guard = 0;
    while day <= end && guard < 400 {
        guard += 1;
        let month_index = day.year() as i32 * 12 + day.month() as i32 - 1;
        if month_index % step == 0 {
            let x = day_number(day);
            if x >= lo {
                marks.push(GridMark { value: x, step_size: 30.0 * f64::from(step) });
            }
        }
        match day.checked_add(jiff::Span::new().months(1)) {
            Ok(next) => day = next,
            Err(_) => break,
        }
    }
    marks
}

/// A money amount without cents, for the chart axis.
fn whole_money(value: f64, currency: Currency, style: NumberStyle) -> String {
    let text = Money::from_major(value.round(), currency).format(style);
    match style {
        NumberStyle::Continental => text.replace(",00", ""),
        NumberStyle::English => text.replace(".00", ""),
    }
}

fn facts_section(app: &App, ui: &mut Ui, component: &Component, lang: Lang) {
    widgets::section_title(ui, T::DetailsFacts.get(lang));
    let identity = match component.identity {
        IdentityQuality::Exact => T::IdExact,
        IdentityQuality::Model => T::IdModel,
        IdentityQuality::Generic => T::IdGeneric,
        IdentityQuality::Unknown => T::IdUnknown,
    };
    let origin = match component.origin {
        Origin::Detected => T::OriginDetected,
        Origin::Manual => T::OriginManual,
    };
    let mut rows: Vec<(String, String)> = vec![
        (T::FactKind.get(lang).into(), i18n::kind_name(component.kind).get(lang).into()),
        (T::FactOrigin.get(lang).into(), origin.get(lang).into()),
        (T::FactIdentity.get(lang).into(), identity.get(lang).into()),
    ];
    if let Some(pn) = &component.part_number {
        rows.push((T::FactPartNumber.get(lang).into(), pn.clone()));
    }
    if component.quantity > 1 {
        rows.push((T::Quantity.get(lang).into(), component.quantity.to_string()));
    }
    if let Some(m) = app.model.pricing_of(&component.id).and_then(|p| p.matched.as_ref()) {
        rows.push((T::FactMatch.get(lang).into(), format!("{} %", m.score)));
    }
    key_values(ui, &rows, false);
}

fn raw_section(ui: &mut Ui, component: &Component, lang: Lang) {
    if component.raw.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        widgets::section_title(ui, T::DetailsRaw.get(lang));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_button(ui, Glyph::Copy, T::CopyTooltip.get(lang)).clicked() {
                let text: String = component.raw.iter().map(|(k, v)| format!("{k}: {v}\n")).collect();
                ui.ctx().copy_text(text);
            }
        });
    });
    let rows: Vec<(String, String)> =
        component.raw.iter().map(|(k, v)| (i18n::raw_label(lang, k), v.clone())).collect();
    key_values(ui, &rows, true);
}

fn key_values(ui: &mut Ui, rows: &[(String, String)], mono: bool) {
    let pal = palette(ui);
    let key_w = (ui.available_width() * 0.32).clamp(140.0, 240.0);
    for (k, v) in rows {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(vec2(key_w, 20.0), Layout::left_to_right(Align::Min), |ui| {
                ui.set_min_width(key_w);
                ui.add(egui::Label::new(RichText::new(k).size(13.0).color(pal.text_weak)).wrap());
            });
            let value = if mono { RichText::new(v).monospace() } else { RichText::new(v).size(13.5) };
            ui.add(egui::Label::new(value).wrap());
        });
    }
}
