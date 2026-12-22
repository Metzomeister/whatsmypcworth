//! The product chooser: search the platforms, pick a result, or paste a product page address.

use super::App;
use super::widgets::{self, semibold, weak};
use crate::i18n::{T, fill};
use crate::icons::Glyph;
use crate::state::SearchState;
use crate::theme::{CARD_RADIUS, palette, space};
use eframe::egui::{self, Align, CornerRadius, Frame, Id, Layout, Margin, Modal, RichText, ScrollArea, Stroke, vec2};
use wmpcw_model::{Command, ComponentId, ComponentKind, NumberStyle, ProductCandidate};

/// State of an open chooser dialog.
pub(crate) struct Chooser {
    component: ComponentId,
    name: String,
    query: String,
    url: String,
    focus_search: bool,
}

impl Chooser {
    pub(crate) fn new(component: ComponentId, name: String) -> Chooser {
        Chooser { component, query: name.clone(), name, url: String::new(), focus_search: true }
    }
}

enum Outcome {
    Keep,
    Close,
    Pin(ProductCandidate),
    PinUrl(String),
    Unpin,
    Search(String),
}

/// Draws the dialog; returns it again while it stays open.
pub(super) fn show(app: &mut App, ctx: &egui::Context, mut chooser: Chooser) -> Option<Chooser> {
    let lang = app.lang;
    let style = app.model.context.as_ref().map(|c| c.region.country.number_style()).unwrap_or(NumberStyle::Continental);
    let screen = ctx.content_rect();
    let width = (screen.width() - 64.0).clamp(320.0, 760.0);
    let list_height = (screen.height() - 330.0).clamp(160.0, 520.0);
    let mut outcome = Outcome::Keep;
    let current = app.model.pricing_of(&chooser.component).and_then(|p| p.matched.clone());
    let kind = app
        .model
        .components
        .iter()
        .find(|comp| comp.id == chooser.component)
        .map(|comp| comp.kind)
        .unwrap_or(ComponentKind::Other);

    let modal = Modal::new(Id::unique("chooser")).frame(dialog_frame(ctx)).show(ctx, |ui| {
        let pal = palette(ui);
        ui.set_width(width);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.label(semibold(T::ChooserTitle.get(lang), 20.0));
                ui.label(weak(ui, fill(T::ChooserFor.get(lang), &[("name", &chooser.name)]), 13.5));
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if widgets::icon_button(ui, Glyph::Close, T::Close.get(lang)).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
        ui.add_space(space::M);

        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut chooser.query)
                    .hint_text(T::SearchHint.get(lang))
                    .desired_width(ui.available_width() - 110.0)
                    .min_size(vec2(0.0, 32.0))
                    .margin(Margin::symmetric(10, 7)),
            );
            if chooser.focus_search {
                edit.request_focus();
                chooser.focus_search = false;
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if widgets::primary_button(ui, T::Search.get(lang)).clicked() || enter {
                outcome = Outcome::Search(chooser.query.clone());
            }
        });
        ui.add_space(space::S);

        // Borrowed out of the model for this frame (and put back below) instead of copying the list.
        let search = app.model.search.remove(&chooser.component);
        Frame::new().fill(pal.bg).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical().max_height(list_height).auto_shrink([false, true]).show(ui, |ui| match &search {
                None => message_row(ui, T::SearchEnterName.get(lang), false),
                Some(SearchState::Pending { .. }) => {
                    message_row(ui, T::Searching.get(lang), true);
                }
                Some(SearchState::Done { result: Err(err), .. }) => {
                    message_row(ui, &format!("{}: {err}", T::SearchFailed.get(lang)), false);
                }
                Some(SearchState::Done { result: Ok(list), .. }) if list.is_empty() => {
                    message_row(ui, T::NoResults.get(lang), false);
                }
                Some(SearchState::Done { result: Ok(list), .. }) => {
                    for (i, candidate) in list.iter().enumerate() {
                        if i > 0 {
                            widgets::separator(ui);
                        }
                        let is_current = current.as_ref().is_some_and(|m| m.product == candidate.product);
                        if candidate_row(app, ui, candidate, is_current, style, kind) {
                            outcome = Outcome::Pin(candidate.clone());
                        }
                    }
                }
            });
        });
        if let Some(search) = search {
            app.model.search.insert(chooser.component.clone(), search);
        }

        ui.add_space(space::M);
        ui.label(semibold(T::PasteAddress.get(lang), 13.5));
        ui.horizontal(|ui| {
            let edit = ui.add(
                egui::TextEdit::singleline(&mut chooser.url)
                    .hint_text(T::PasteHint.get(lang))
                    .desired_width(ui.available_width() - 140.0)
                    .min_size(vec2(0.0, 30.0))
                    .margin(Margin::symmetric(10, 6)),
            );
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can_use = !chooser.url.trim().is_empty();
            let clicked = ui.add_enabled_ui(can_use, |ui| widgets::button(ui, T::UseAddress.get(lang))).inner.clicked();
            if can_use && (clicked || enter) {
                outcome = Outcome::PinUrl(chooser.url.trim().to_string());
            }
        });
        ui.add_space(space::M);
        ui.horizontal(|ui| {
            if current.as_ref().is_some_and(|m| m.pinned) && widgets::link_button(ui, T::AutoMatch.get(lang)).clicked()
            {
                outcome = Outcome::Unpin;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, T::Close.get(lang)).clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
    });
    if modal.should_close() {
        outcome = Outcome::Close;
    }
    let id = chooser.component.clone();
    match outcome {
        Outcome::Keep => Some(chooser),
        Outcome::Close => None,
        Outcome::Search(query) => {
            app.start_search(&id, &query);
            Some(chooser)
        }
        Outcome::Pin(candidate) => {
            app.model.forget_today(&id);
            app.send(Command::PinProduct { component: id, candidate });
            None
        }
        Outcome::PinUrl(url) => {
            app.model.forget_today(&id);
            app.send(Command::PinUrl { component: id, url });
            None
        }
        Outcome::Unpin => {
            app.model.forget_today(&id);
            app.send(Command::Unpin { component: id });
            None
        }
    }
}

/// The frame shared by the dialogs.
pub(super) fn dialog_frame(ctx: &egui::Context) -> Frame {
    let pal = if ctx.global_style().visuals.dark_mode { &crate::theme::DARK } else { &crate::theme::LIGHT };
    Frame::new()
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(CARD_RADIUS + 4))
        .inner_margin(Margin::same(space::XL as i8))
        .shadow(ctx.global_style().visuals.window_shadow)
}

fn message_row(ui: &mut egui::Ui, text: &str, spinner: bool) {
    let pal = palette(ui);
    ui.add_space(space::XL);
    ui.vertical_centered(|ui| {
        if spinner {
            widgets::spinner(ui, 18.0, pal.text_weak);
        }
        ui.label(RichText::new(text).size(13.5).color(pal.text_weak));
    });
    ui.add_space(space::XL);
}

/// One search result; returns `true` when the user picked it.
fn candidate_row(
    app: &mut App,
    ui: &mut egui::Ui,
    c: &ProductCandidate,
    is_current: bool,
    style: NumberStyle,
    kind: ComponentKind,
) -> bool {
    let lang = app.lang;
    let pal = palette(ui);
    let mut picked = false;
    Frame::new().inner_margin(Margin::symmetric(8, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::M;
            let App { images, backend, .. } = &mut *app;
            widgets::thumbnail(ui, images, backend.as_ref(), c.image_url.as_deref(), kind, 52.0);
            let right_w = 210.0;
            let main_w = (ui.available_width() - right_w - space::M).max(120.0);
            ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_width(main_w);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.add(egui::Label::new(semibold(&c.title, 14.0)).wrap());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let platform = app.model.platform_name(&c.product.provider).to_string();
                    let mut meta = platform;
                    if let Some(mpn) = &c.mpn {
                        meta = format!("{meta} · {mpn}");
                    }
                    ui.label(weak(ui, meta, 12.5));
                    if is_current {
                        widgets::chip(ui, None, T::Current.get(lang), pal.accent_soft, pal.accent);
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, T::UseThis.get(lang)).clicked() {
                    picked = true;
                }
                ui.allocate_ui_with_layout(vec2(100.0, 40.0), Layout::top_down(Align::Max), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    match c.price_hint {
                        Some(p) => ui.label(semibold(p.format(style), 15.0)),
                        None => ui.label(RichText::new("—").size(15.0).color(pal.text_faint)),
                    };
                    if c.score > 0 {
                        ui.label(weak(ui, fill(T::Match.get(lang), &[("n", &c.score.to_string())]), 12.0));
                    }
                });
            });
        });
    });
    picked
}
