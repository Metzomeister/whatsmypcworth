//! The header: product name, country, date, refresh and the menu.

use super::widgets::{self, semibold};
use super::{App, apply_theme};
use crate::cli::ThemeChoice;
use crate::i18n::{self, Lang, T};
use crate::icons::{self, Glyph};
use crate::theme::{CONTROL_RADIUS, palette, space};
use eframe::egui::{
    self, Align, CornerRadius, Frame, Layout, Margin, Popup, PopupCloseBehavior, RichText, Role, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, WidgetInfo, vec2,
};
use wmpcw_model::{Command, Country, RegionSource};

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let pal = palette(ui);
    let narrow = ui.ctx().content_rect().width() < 1040.0;
    let frame = Frame::new().fill(pal.surface).inner_margin(Margin::symmetric(space::XL as i8, 10));
    egui::Panel::top("header").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            logo(ui);
            if !narrow {
                ui.label(semibold(app.t(T::AppTitle), 17.0));
            }
            if app.backend_is_demo() {
                widgets::chip(ui, None, app.t(T::Demo), pal.warning_soft, pal.warning)
                    .on_hover_text(app.t(T::DemoTooltip));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                menu(app, ui);
                let refresh = widgets::icon_button(ui, Glyph::Refresh, app.t(T::RefreshTooltip));
                if refresh.clicked() {
                    app.send(Command::PriceAll { force_refresh: true });
                }
                if app.model.busy {
                    widgets::spinner(ui, 16.0, pal.text_weak).on_hover_text(app.t(T::Updating));
                }
                ui.add_space(space::S);
                date_control(app, ui);
                ui.add_space(space::S);
                country_control(app, ui);
            });
        });
    });
}

fn logo(ui: &mut Ui) {
    let pal = palette(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(8), pal.accent);
    icons::paint(
        ui.painter(),
        icons::centered(rect, 20.0),
        icons::kind_prims(wmpcw_model::ComponentKind::Cpu),
        pal.on_accent,
    );
}

/// A button that looks like a drop-down: optional code badge, text, chevron.
fn select_button(ui: &mut Ui, badge: Option<&str>, text: &str, accessible: &str) -> egui::Response {
    let pal = palette(ui);
    let font = widgets::font(14.0);
    let badge_font = egui::FontId::new(11.5, crate::theme::semibold());
    let text_galley = ui.painter().layout_no_wrap(text.to_string(), font, pal.text);
    let badge_galley = badge.map(|b| ui.painter().layout_no_wrap(b.to_string(), badge_font, pal.text_weak));
    let badge_w = badge_galley.as_ref().map(|g| g.size().x + 12.0 + 8.0).unwrap_or(0.0);
    let width = 12.0 + badge_w + text_galley.size().x + 8.0 + 14.0 + 10.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, accessible));
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        let p = ui.painter();
        p.rect(rect, CornerRadius::same(CONTROL_RADIUS), visuals.bg_fill, visuals.bg_stroke, StrokeKind::Inside);
        if response.has_focus() {
            p.rect_stroke(rect, CornerRadius::same(CONTROL_RADIUS), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
        }
        let mut x = rect.min.x + 12.0;
        if let Some(g) = badge_galley {
            let bw = g.size().x + 12.0;
            let br = egui::Rect::from_min_size(egui::pos2(x, rect.center().y - 10.0), vec2(bw, 20.0));
            p.rect_filled(br, CornerRadius::same(5), pal.neutral_soft);
            p.galley(egui::pos2(br.min.x + 6.0, br.center().y - g.size().y / 2.0), g, pal.text_weak);
            x += bw + 8.0;
        }
        let ty = rect.center().y - text_galley.size().y / 2.0;
        p.galley(egui::pos2(x, ty), text_galley, pal.text);
        let chevron = egui::Rect::from_center_size(egui::pos2(rect.max.x - 17.0, rect.center().y), vec2(14.0, 14.0));
        icons::paint(p, chevron, icons::glyph_prims(Glyph::Chevron), pal.text_weak);
    }
    response
}

/// Two or more joined toggle buttons; returns the index clicked.
fn segmented(ui: &mut Ui, labels: &[&str], selected: usize) -> Option<usize> {
    let pal = palette(ui);
    let mut clicked = None;
    Frame::new().fill(pal.raised).corner_radius(CornerRadius::same(CONTROL_RADIUS)).inner_margin(Margin::same(3)).show(
        ui,
        |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            // In a right-to-left layout the first item ends up on the right; reverse to keep reading order.
            let reversed = ui.layout().prefer_right_to_left();
            let order: Vec<usize> =
                if reversed { (0..labels.len()).rev().collect() } else { (0..labels.len()).collect() };
            for i in order {
                let label = labels[i];
                let on = i == selected;
                let text = if on {
                    semibold(label, 13.5).color(pal.text)
                } else {
                    RichText::new(label).size(13.5).color(pal.text_weak)
                };
                let fill = if on { pal.surface } else { egui::Color32::TRANSPARENT };
                let button = egui::Button::new(text)
                    .fill(fill)
                    .stroke(if on { Stroke::new(1.0, pal.border) } else { Stroke::NONE })
                    .corner_radius(CornerRadius::same(CONTROL_RADIUS - 2))
                    .min_size(vec2(0.0, 26.0))
                    .frame_when_inactive(on);
                if ui.add(button).clicked() && !on {
                    clicked = Some(i);
                }
            }
        },
    );
    clicked
}

fn country_control(app: &mut App, ui: &mut Ui) {
    let lang = app.lang;
    let (code, name, source) = match &app.model.context {
        Some(c) => (
            c.region.country.code().to_string(),
            i18n::country_name(lang, &c.region.country).to_string(),
            Some(c.region.source),
        ),
        None => (String::new(), app.t(T::DetectingRegion).to_string(), None),
    };
    let badge = (!code.is_empty()).then_some(code.as_str());
    let response = select_button(ui, badge, &name, app.t(T::CountryTooltip));
    let source_text = source.map(|s| match s {
        RegionSource::IpGeolocation => T::SourceIp,
        RegionSource::SystemLocale => T::SourceLocale,
        RegionSource::Manual => T::SourceManual,
        RegionSource::Default => T::SourceDefault,
    });
    let tip = match source_text {
        Some(s) => format!("{}\n{}", app.t(T::CountryTooltip), s.get(lang)),
        None => app.t(T::CountryTooltip).to_string(),
    };
    let response = response.on_hover_text(tip);
    if response.clicked() {
        app.country_filter.clear();
    }
    let search_hint = app.t(T::CountrySearchHint);
    Popup::menu(&response).width(290.0).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let pal = palette(ui);
        let edit = ui.add(
            egui::TextEdit::singleline(&mut app.country_filter).hint_text(search_hint).desired_width(f32::INFINITY),
        );
        if !edit.has_focus() && app.country_filter.is_empty() {
            edit.request_focus();
        }
        let filter = app.country_filter.trim().to_lowercase();
        let current = app.model.context.as_ref().map(|c| c.region.country);
        let mut chosen: Option<Country> = None;
        ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            let mut countries: Vec<(Country, String)> =
                Country::all().map(|c| (c, i18n::country_name(lang, &c).to_string())).collect();
            countries.sort_by_cached_key(|(_, name)| sort_key(name));
            for (country, label) in countries {
                if !filter.is_empty()
                    && !label.to_lowercase().contains(&filter)
                    && !country.code().to_lowercase().starts_with(&filter)
                {
                    continue;
                }
                let selected = current == Some(country);
                let text = format!("{}   {}", country.code(), label);
                let rich =
                    if selected { semibold(text, 13.5).color(pal.accent) } else { RichText::new(text).size(13.5) };
                if ui.add(egui::Button::selectable(selected, rich).min_size(vec2(ui.available_width(), 28.0))).clicked()
                {
                    chosen = Some(country);
                }
            }
        });
        if let Some(country) = chosen {
            app.send(Command::SetCountry(country));
            ui.close();
        }
        widgets::separator(ui);
        if ui
            .add(egui::Button::new(RichText::new(app.t(T::DetectCountry)).size(13.5)).frame_when_inactive(false))
            .clicked()
        {
            app.send(Command::DetectRegion);
            ui.close();
        }
    });
}

/// Sort key of a country name: umlauts count as their base letter (so "Österreich" sorts under O).
fn sort_key(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            'ä' => 'a',
            'ö' => 'o',
            'ü' => 'u',
            'é' | 'è' => 'e',
            c => c,
        })
        .collect()
}

fn date_control(app: &mut App, ui: &mut Ui) {
    let lang = app.lang;
    let current = app.model.context.as_ref().and_then(|c| c.date);
    // Laid out right to left: quick choices, picker, then the segmented switch.
    if let Some(day) = current {
        quick_choices(app, ui);
        if app.picked_date != day && !Popup::is_any_open(ui.ctx()) {
            app.picked_date = day;
        }
        let mut picked = app.picked_date;
        let response = ui
            .add(
                egui_extras::DatePickerButton::new(&mut picked)
                    .id_salt("price-date")
                    .show_icon(false)
                    .format(i18n::picker_format(lang))
                    .calendar_week(false)
                    .start_end_years(2010..=app.today.year())
                    .reverse_years(true),
            )
            .on_hover_text(app.t(T::DateTooltip));
        if response.changed() || picked != app.picked_date {
            let picked = picked.min(app.today.yesterday().unwrap_or(app.today));
            app.picked_date = picked;
            app.send(Command::SetDate(Some(picked)));
        }
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        icons::paint(ui.painter(), rect, icons::glyph_prims(Glyph::Calendar), palette(ui).text_weak);
    }
    let labels = [app.t(T::Today), app.t(T::PastDay)];
    let selected = usize::from(current.is_some());
    let choice = segmented(ui, &labels, selected);
    match choice {
        Some(0) => app.send(Command::SetDate(None)),
        Some(_) => {
            let day = app.picked_date.min(app.today.yesterday().unwrap_or(app.today));
            app.send(Command::SetDate(Some(day)));
        }
        None => {}
    }
}

fn quick_choices(app: &mut App, ui: &mut Ui) {
    let response = widgets::icon_button(ui, Glyph::Chevron, app.t(T::QuickChoices));
    Popup::menu(&response).show(|ui| {
        let today = app.today;
        let choices: [(T, jiff::Span); 5] = [
            (T::OneMonthAgo, jiff::Span::new().months(1)),
            (T::SixMonthsAgo, jiff::Span::new().months(6)),
            (T::OneYearAgo, jiff::Span::new().years(1)),
            (T::TwoYearsAgo, jiff::Span::new().years(2)),
            (T::ThreeYearsAgo, jiff::Span::new().years(3)),
        ];
        for (label, span) in choices {
            let Ok(day) = today.checked_sub(span) else { continue };
            let text = format!("{}  ·  {}", label.get(app.lang), i18n::date_short(app.lang, day));
            if ui.add(egui::Button::new(RichText::new(text).size(13.5)).frame_when_inactive(false)).clicked() {
                app.picked_date = day;
                app.send(Command::SetDate(Some(day)));
                ui.close();
            }
        }
    });
}

fn menu(app: &mut App, ui: &mut Ui) {
    let response = widgets::icon_button(ui, Glyph::More, app.t(T::Menu));
    Popup::menu(&response).width(240.0).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let pal = palette(ui);
        ui.label(RichText::new(app.t(T::Language)).size(12.0).color(pal.text_weak));
        let langs = [Lang::De, Lang::En];
        let selected = langs.iter().position(|l| *l == app.lang).unwrap_or(0);
        if let Some(i) = segmented(ui, &["Deutsch", "English"], selected) {
            app.lang = langs[i];
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(T::AppTitle.get(app.lang).to_string()));
        }
        ui.add_space(space::XS);
        ui.label(RichText::new(app.t(T::Theme)).size(12.0).color(pal.text_weak));
        let themes = [ThemeChoice::System, ThemeChoice::Dark, ThemeChoice::Light];
        let labels = [app.t(T::ThemeSystem), app.t(T::ThemeDark), app.t(T::ThemeLight)];
        let selected = themes.iter().position(|t| *t == app.theme_choice).unwrap_or(0);
        if let Some(i) = segmented(ui, &labels, selected) {
            app.theme_choice = themes[i];
            apply_theme(ui.ctx(), app.theme_choice);
        }
        ui.add_space(space::XS);
        widgets::separator(ui);
        if ui.add(egui::Button::new(RichText::new(app.t(T::ScanAgain)).size(13.5)).frame_when_inactive(false)).clicked()
        {
            app.send(Command::ScanHardware);
            ui.close();
        }
        if ui
            .add(egui::Button::new(RichText::new(app.t(T::ClearCache)).size(13.5)).frame_when_inactive(false))
            .clicked()
        {
            app.send(Command::ClearCache);
            ui.close();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::sort_key;

    #[test]
    fn umlauts_sort_as_their_base_letter() {
        let mut names = vec!["Zypern", "Österreich", "Norwegen", "Polen", "Ägypten"];
        names.sort_by_key(|n| sort_key(n));
        assert_eq!(names, ["Ägypten", "Norwegen", "Österreich", "Polen", "Zypern"]);
    }
}
