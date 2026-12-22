//! The component list: one card per part, the PSU hint and the "add a part" row.

use super::widgets::{self, semibold, weak};
use super::{AddForm, App};
use crate::i18n::{self, Lang, T, fill};
use crate::icons::{self, Glyph};
use crate::images::Images;
use crate::state::Model;
use crate::theme::{Palette, palette, space};
use eframe::egui::{self, Align, Color32, CornerRadius, Frame, Layout, Margin, Popup, RichText, Ui, vec2};
use wmpcw_model::{
    Backend, Command, Component, ComponentId, ComponentKind, NumberStyle, Origin, PriceState, PriceStatus, QuoteBasis,
    SkipReason,
};

/// What the user asked for on a card; applied after drawing.
enum Action {
    Choose(ComponentId, String),
    Details(ComponentId),
    Retry(ComponentId),
    Exclude(ComponentId, bool),
    Remove(ComponentId),
    Quantity(ComponentId, u32),
    Unpin(ComponentId),
    OpenUrl(String),
    AddPart(ComponentKind),
    ScanAgain,
}

/// How a status line is coloured.
#[derive(Clone, Copy)]
enum Tone {
    Good,
    Accent,
    Pending,
    Muted,
    Warn,
    Bad,
}

impl Tone {
    fn color(self, pal: &Palette) -> Color32 {
        match self {
            Tone::Good => pal.positive,
            Tone::Accent => pal.accent,
            Tone::Pending => pal.text_faint,
            Tone::Muted => pal.text_faint,
            Tone::Warn => pal.warning,
            Tone::Bad => pal.danger,
        }
    }
}

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.lang;
    let pal = palette(ui);
    let mut actions = Vec::new();

    ui.horizontal(|ui| {
        ui.label(semibold(T::Parts.get(lang), 18.0));
        if app.model.have_components {
            widgets::chip(ui, None, &app.model.components.len().to_string(), pal.neutral_soft, pal.text_weak);
        }
        if let Some(ms) = app.model.scan_ms {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = fill(T::ScannedIn.get(lang), &[("ms", &format!("{ms:.0}"))]);
                ui.label(weak(ui, text, 12.5));
            });
        }
    });
    ui.add_space(space::S);

    if !app.model.have_components {
        empty_state(ui, lang, app.model.busy, T::Scanning, T::ScanningHint, None, &mut actions);
    } else if app.model.components.is_empty() {
        empty_state(ui, lang, false, T::NoParts, T::NoPartsHint, Some(T::ScanAgain), &mut actions);
    } else {
        let style =
            app.model.context.as_ref().map(|c| c.region.country.number_style()).unwrap_or(NumberStyle::Continental);
        let App { model, images, backend, .. } = app;
        for component in &model.components {
            component_card(ui, model, images, backend.as_ref(), lang, style, component, &mut actions);
            ui.add_space(space::S + 2.0);
        }
    }

    if app.model.have_components && !app.model.components.iter().any(|c| c.kind == ComponentKind::PowerSupply) {
        ui.add_space(space::XS);
        psu_hint(ui, lang, &mut actions);
        ui.add_space(space::S + 2.0);
    }
    ui.add_space(space::XS);
    add_part(app, ui, &mut actions);

    for action in actions {
        match action {
            Action::Choose(id, name) => app.open_chooser(id, name),
            Action::Details(id) => app.open_details(id),
            Action::Retry(id) => app.send(Command::Reprice { component: id }),
            Action::Exclude(id, excluded) => app.send(Command::SetExcluded { component: id, excluded }),
            Action::Remove(id) => app.send(Command::Remove { component: id }),
            Action::Quantity(id, quantity) => app.send(Command::SetQuantity { component: id, quantity }),
            Action::Unpin(id) => {
                app.model.forget_today(&id);
                app.send(Command::Unpin { component: id });
            }
            Action::OpenUrl(url) => ui.ctx().open_url(egui::OpenUrl::new_tab(url)),
            Action::AddPart(kind) => {
                app.add_form = Some(AddForm { kind, text: String::new(), quantity: 1, focus: true });
            }
            Action::ScanAgain => app.send(Command::ScanHardware),
        }
    }
}

fn empty_state(ui: &mut Ui, lang: Lang, busy: bool, title: T, hint: T, button: Option<T>, actions: &mut Vec<Action>) {
    let pal = palette(ui);
    widgets::card(ui).inner_margin(space::XXL).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            if busy {
                widgets::spinner(ui, 22.0, pal.text_weak);
            } else {
                let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, icons::kind_prims(ComponentKind::Motherboard), pal.text_faint);
            }
            ui.add_space(space::S);
            ui.label(semibold(title.get(lang), 16.0));
            ui.label(weak(ui, hint.get(lang), 13.5));
            if let Some(b) = button {
                ui.add_space(space::S);
                if widgets::button(ui, b.get(lang)).clicked() {
                    actions.push(Action::ScanAgain);
                }
            }
        });
    });
}

/// The status line of a card: tone, text and an optional explanation on hover.
fn status_line(model: &Model, component: &Component, lang: Lang) -> (Tone, String, Option<String>) {
    let today = model.context.as_ref().is_none_or(|c| c.date.is_none());
    match model.state_of(component) {
        PriceState::Idle => (Tone::Pending, T::StIdle.get(lang).to_string(), None),
        PriceState::Searching => (Tone::Pending, T::StSearching.get(lang).to_string(), None),
        PriceState::Fetching => (Tone::Pending, T::StFetching.get(lang).to_string(), None),
        PriceState::Done(status) => match status {
            PriceStatus::Priced(q) => {
                let mut names: Vec<&str> = Vec::new();
                for p in &q.platforms {
                    let name = model.platform_name(&p.product.provider);
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                if names.is_empty() {
                    names.push(model.platform_name(&q.product.provider));
                }
                let platforms = i18n::join_list(lang, &names);
                let primary = names.first().copied().unwrap_or("");
                let (tone, mut text) = match &q.basis {
                    QuoteBasis::LiveOffers => match q.offer_count {
                        Some(1) => (Tone::Good, fill(T::StShopOn.get(lang), &[("platforms", &platforms)])),
                        Some(n) => (
                            Tone::Good,
                            fill(T::StShopsOn.get(lang), &[("n", &n.to_string()), ("platforms", &platforms)]),
                        ),
                        None => (Tone::Good, fill(T::StOn.get(lang), &[("platforms", &platforms)])),
                    },
                    QuoteBasis::PriceHistory => (
                        Tone::Good,
                        fill(
                            T::StHistory.get(lang),
                            &[("platform", primary), ("date", &i18n::date_short(lang, q.date))],
                        ),
                    ),
                    QuoteBasis::ArchiveSnapshot { captured, .. } => (
                        Tone::Accent,
                        fill(
                            T::StArchive.get(lang),
                            &[("date", &i18n::date_short(lang, *captured)), ("platform", primary)],
                        ),
                    ),
                };
                let mut tone = tone;
                if let Some(conv) = &q.conversion {
                    tone = Tone::Accent;
                    let same_currency = conv.original_lowest.currency == q.lowest.currency;
                    let conv_text = fill(
                        if same_currency { T::StOtherCountry } else { T::StConverted }.get(lang),
                        &[
                            ("currency", conv.original_lowest.currency.code()),
                            ("country", i18n::country_name(lang, &conv.source_country)),
                        ],
                    );
                    text = format!("{text} · {conv_text}");
                }
                (tone, text, None)
            }
            PriceStatus::NotYetAvailable { first_listed, .. } => {
                let mut text = T::StNotYet.get(lang).to_string();
                if let Some(d) = first_listed {
                    text = format!(
                        "{text} · {}",
                        fill(T::StFirstListed.get(lang), &[("date", &i18n::date_short(lang, *d))])
                    );
                }
                (Tone::Muted, text, None)
            }
            PriceStatus::NoData { reason } => {
                let key = if today { T::StNoDataToday } else { T::StNoData };
                (Tone::Warn, key.get(lang).to_string(), Some(reason.clone()))
            }
            PriceStatus::NoMatch => {
                let country = model.context.as_ref().map(|c| i18n::country_name(lang, &c.region.country).to_string());
                let text = fill(T::StNoMatch.get(lang), &[("country", country.as_deref().unwrap_or("?"))]);
                (Tone::Warn, text, Some(T::StNoMatchHint.get(lang).to_string()))
            }
            PriceStatus::Failed { message } => (Tone::Bad, T::StFailed.get(lang).to_string(), Some(message.clone())),
            PriceStatus::Skipped(reason) => (Tone::Muted, i18n::skip_text(*reason).get(lang).to_string(), None),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn component_card(
    ui: &mut Ui,
    model: &Model,
    images: &mut Images,
    backend: &dyn Backend,
    lang: Lang,
    style: NumberStyle,
    component: &Component,
    actions: &mut Vec<Action>,
) {
    let pal = palette(ui);
    let pricing = model.pricing_of(&component.id);
    let state = model.state_of(component);
    let quote = match state {
        PriceState::Done(PriceStatus::Priced(q)) => Some(q),
        _ => None,
    };
    let matched = pricing.and_then(|p| p.matched.as_ref());
    let skipped = component.skip;
    let excluded = skipped == Some(SkipReason::ExcludedByUser);
    let image_url = matched.and_then(|m| m.image_url.as_deref()).or(quote.and_then(|q| q.image_url.as_deref()));
    let narrow = ui.available_width() < 760.0;
    let price_w = if narrow { 236.0 } else { 280.0 };
    let thumb = if skipped.is_some() { 48.0 } else { 64.0 };

    widgets::card(ui).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if skipped.is_some() {
            ui.multiply_opacity(0.72);
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = space::L;
            widgets::thumbnail(ui, images, backend, image_url, component.kind, thumb);
            let main_w = (ui.available_width() - price_w - space::L).max(160.0);
            ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_width(main_w);
                ui.spacing_mut().item_spacing.y = 3.0;
                // Text rows, not controls: no minimum row height.
                ui.spacing_mut().interact_size.y = 16.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(widgets::overline(ui, i18n::kind_name(component.kind).get(lang)));
                    if component.origin == Origin::Manual {
                        tag(ui, T::AddedByYou.get(lang), pal.neutral_soft, pal.text_weak);
                    }
                    if matched.is_some_and(|m| m.pinned) {
                        tag(ui, T::YourChoice.get(lang), pal.accent_soft, pal.accent);
                    }
                    if excluded {
                        tag(ui, T::Excluded.get(lang), pal.neutral_soft, pal.text_weak);
                    }
                });
                ui.add(egui::Label::new(semibold(&component.name, 16.0)).wrap());
                if !component.summary.is_empty() {
                    ui.label(weak(ui, &i18n::summary_text(lang, &component.summary), 13.0));
                }
                if let Some(m) = matched {
                    let title = quote.and_then(|q| q.title.as_deref()).unwrap_or(&m.title);
                    product_link(ui, title, &m.product.url, lang, actions);
                }
                let (tone, text, tip) = status_line(model, component, lang);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    widgets::dot(ui, tone.color(pal));
                    let color = match tone {
                        Tone::Bad => pal.danger,
                        Tone::Warn => pal.warning,
                        _ => pal.text_weak,
                    };
                    let label = ui.add(egui::Label::new(RichText::new(text).size(13.0).color(color)).wrap());
                    if let Some(tip) = tip {
                        label.on_hover_text(tip);
                    }
                });
            });
            widgets::right_column(ui, price_w, |ui| {
                price_column(ui, lang, style, component, state);
                ui.add_space(space::S);
                card_actions(ui, model, component, state, lang, actions);
            });
        });
    });
}

fn tag(ui: &mut Ui, text: &str, fill_color: Color32, fg: Color32) {
    Frame::new().fill(fill_color).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(6, 1)).show(
        ui,
        |ui| {
            ui.label(semibold(text, 11.5).color(fg));
        },
    );
}

fn product_link(ui: &mut Ui, title: &str, url: &str, lang: Lang, actions: &mut Vec<Action>) {
    let pal = palette(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (rect, _) = ui.allocate_exact_size(vec2(13.0, 16.0), egui::Sense::hover());
        icons::paint(ui.painter(), icons::centered(rect, 12.0), icons::glyph_prims(Glyph::Link), pal.accent);
        let response = ui
            .add(
                egui::Label::new(RichText::new(title).size(13.0).color(pal.accent))
                    .truncate()
                    .sense(egui::Sense::click()),
            )
            .on_hover_text(format!("{}\n{url}", T::OpenProductPage.get(lang)));
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() && !url.is_empty() {
            actions.push(Action::OpenUrl(url.to_string()));
        }
    });
}

fn price_column(ui: &mut Ui, lang: Lang, style: NumberStyle, component: &Component, state: &PriceState) {
    let pal = palette(ui);
    ui.spacing_mut().item_spacing.y = 1.0;
    match state {
        PriceState::Done(PriceStatus::Priced(q)) => {
            let qty = component.quantity.max(1);
            ui.label(widgets::bold(q.lowest.times(qty).format(style), 21.0).color(pal.text));
            if let Some(avg) = q.average {
                let text = format!("{} {}", T::Typical.get(lang), avg.times(qty).format(style));
                ui.label(RichText::new(text).size(12.5).color(pal.text_weak));
            }
            if qty > 1 {
                let text = format!("{qty} × {}", q.lowest.format(style));
                ui.label(RichText::new(text).size(12.5).color(pal.text_faint));
            }
        }
        PriceState::Done(PriceStatus::Skipped(_)) => {}
        _ => {
            ui.label(RichText::new("—").size(21.0).color(pal.text_faint));
        }
    }
}

fn card_actions(
    ui: &mut Ui,
    model: &Model,
    component: &Component,
    state: &PriceState,
    lang: Lang,
    actions: &mut Vec<Action>,
) {
    let id = &component.id;
    let pinned = model.pricing_of(id).and_then(|p| p.matched.as_ref()).is_some_and(|m| m.pinned);
    // Right to left: the menu sits at the card's edge, the main action furthest in.
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let failed = matches!(state, PriceState::Done(PriceStatus::Failed { .. }));
        let no_match = matches!(state, PriceState::Done(PriceStatus::NoMatch));
        if component.skip.is_none() || component.origin == Origin::Manual {
            more_menu(ui, component, pinned, failed, lang, actions);
        }
        if widgets::button(ui, T::Details.get(lang)).clicked() {
            actions.push(Action::Details(id.clone()));
        }
        match component.skip {
            Some(SkipReason::ExcludedByUser) => {
                if widgets::button(ui, T::IncludeAgain.get(lang)).clicked() {
                    actions.push(Action::Exclude(id.clone(), false));
                }
            }
            Some(SkipReason::Unidentified) => {
                if widgets::primary_button(ui, T::ChooseProduct.get(lang)).clicked() {
                    actions.push(Action::Choose(id.clone(), component.name.clone()));
                }
            }
            Some(_) => {}
            None if failed => {
                if widgets::primary_button(ui, T::Retry.get(lang)).clicked() {
                    actions.push(Action::Retry(id.clone()));
                }
            }
            None => {
                let choose = if no_match {
                    widgets::primary_button(ui, T::ChooseProduct.get(lang))
                } else {
                    widgets::button(ui, T::ChooseProduct.get(lang))
                };
                if choose.clicked() {
                    actions.push(Action::Choose(id.clone(), component.name.clone()));
                }
            }
        }
    });
}

fn more_menu(ui: &mut Ui, component: &Component, pinned: bool, failed: bool, lang: Lang, actions: &mut Vec<Action>) {
    let id = &component.id;
    let response = widgets::icon_button(ui, Glyph::More, T::MoreActions.get(lang));
    Popup::menu(&response).width(230.0).show(|ui| {
        let pal = palette(ui);
        if component.skip.is_none() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(T::Quantity.get(lang)).size(13.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let qty = component.quantity.max(1);
                    if widgets::icon_button(ui, Glyph::Plus, "+1").clicked() {
                        actions.push(Action::Quantity(id.clone(), qty.saturating_add(1).min(999)));
                    }
                    ui.label(semibold(qty.to_string(), 14.0));
                    let minus = ui.add_enabled_ui(qty > 1, |ui| widgets::icon_button(ui, Glyph::Minus, "−1")).inner;
                    if minus.clicked() {
                        actions.push(Action::Quantity(id.clone(), qty - 1));
                    }
                });
            });
            widgets::separator(ui);
            if failed && menu_item(ui, T::ChooseProduct.get(lang), pal.text) {
                actions.push(Action::Choose(id.clone(), component.name.clone()));
            }
            if menu_item(ui, T::LeaveOut.get(lang), pal.text) {
                actions.push(Action::Exclude(id.clone(), true));
            }
            if pinned && menu_item(ui, T::AutoMatch.get(lang), pal.text) {
                actions.push(Action::Unpin(id.clone()));
            }
        }
        if component.origin == Origin::Manual && menu_item(ui, T::Remove.get(lang), pal.danger) {
            actions.push(Action::Remove(id.clone()));
        }
    });
}

fn menu_item(ui: &mut Ui, text: &str, color: Color32) -> bool {
    let clicked = ui
        .add(
            egui::Button::new(RichText::new(text).size(13.5).color(color))
                .frame_when_inactive(false)
                .min_size(vec2(ui.available_width(), 28.0)),
        )
        .clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn psu_hint(ui: &mut Ui, lang: Lang, actions: &mut Vec<Action>) {
    let pal = palette(ui);
    Frame::new()
        .fill(pal.accent_soft)
        .corner_radius(CornerRadius::same(crate::theme::CARD_RADIUS))
        .inner_margin(Margin::same(space::L as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::M;
                let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, icons::kind_prims(ComponentKind::PowerSupply), pal.accent);
                let text_w = (ui.available_width() - 190.0).max(200.0);
                ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_min_width(text_w);
                    ui.label(semibold(T::PsuHintTitle.get(lang), 15.0));
                    ui.add(
                        egui::Label::new(RichText::new(T::PsuHintText.get(lang)).size(13.5).color(pal.text_weak))
                            .wrap(),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::primary_button(ui, T::AddPsu.get(lang)).clicked() {
                        actions.push(Action::AddPart(ComponentKind::PowerSupply));
                    }
                });
            });
        });
}

/// Kinds offered in the "add a part" row and an example model for each.
const ADDABLE: [(ComponentKind, &str); 5] = [
    (ComponentKind::PowerSupply, "be quiet! Pure Power 12 M 750W"),
    (ComponentKind::Cooler, "Noctua NH-D15"),
    (ComponentKind::Fan, "Arctic P12 PWM PST"),
    (ComponentKind::SoundCard, "Creative Sound Blaster AE-5 Plus"),
    (ComponentKind::Other, "Corsair iCUE Commander Core XT"),
];

fn add_part(app: &mut App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let lang = app.lang;
    let pal = palette(ui);
    let mut submit: Option<(ComponentKind, String, u32)> = None;
    let mut cancel = false;
    Frame::new()
        .stroke(egui::Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(crate::theme::CARD_RADIUS))
        .inner_margin(Margin::same(space::L as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S;
                let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
                icons::paint(ui.painter(), rect, icons::glyph_prims(Glyph::Plus), pal.accent);
                ui.label(semibold(T::AddPartTitle.get(lang), 15.0));
            });
            ui.label(weak(ui, T::AddPartHint.get(lang), 13.0));
            ui.add_space(space::S);
            match &mut app.add_form {
                None => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(space::S, space::S);
                        for (kind, _) in ADDABLE {
                            let text = format!("+  {}", i18n::kind_name(kind).get(lang));
                            if widgets::button(ui, &text).clicked() {
                                actions.push(Action::AddPart(kind));
                            }
                        }
                    });
                }
                Some(form) => {
                    let example = ADDABLE.iter().find(|(k, _)| *k == form.kind).map(|(_, e)| *e).unwrap_or("…");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S;
                        ui.label(semibold(i18n::kind_name(form.kind).get(lang), 14.0));
                        let field_w = (ui.available_width() - 300.0).max(160.0);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut form.text)
                                .hint_text(fill(T::AddPartNameHint.get(lang), &[("example", example)]))
                                .desired_width(field_w)
                                .min_size(vec2(0.0, 30.0))
                                .margin(Margin::symmetric(8, 6)),
                        );
                        if form.focus {
                            edit.request_focus();
                            // The button that opens the form may be far above it.
                            edit.scroll_to_me(Some(Align::Center));
                            form.focus = false;
                        }
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let minus = ui
                            .add_enabled_ui(form.quantity > 1, |ui| widgets::icon_button(ui, Glyph::Minus, "−1"))
                            .inner;
                        if minus.clicked() {
                            form.quantity -= 1;
                        }
                        ui.label(semibold(format!("{} ×", form.quantity), 14.0)).on_hover_text(T::Quantity.get(lang));
                        if widgets::icon_button(ui, Glyph::Plus, "+1").clicked() {
                            form.quantity = (form.quantity + 1).min(999);
                        }
                        ui.spacing_mut().item_spacing.x = space::S;
                        let can_add = !form.text.trim().is_empty();
                        let add = ui.add_enabled_ui(can_add, |ui| widgets::primary_button(ui, T::Add.get(lang))).inner;
                        if can_add && (add.clicked() || enter) {
                            submit = Some((form.kind, form.text.trim().to_string(), form.quantity));
                        }
                        if widgets::button(ui, T::Cancel.get(lang)).clicked() {
                            cancel = true;
                        }
                    });
                }
            }
        });
    if let Some((kind, text, quantity)) = submit {
        app.send(Command::AddManual { kind, text, quantity });
        app.add_form = None;
    } else if cancel {
        app.add_form = None;
    }
}
