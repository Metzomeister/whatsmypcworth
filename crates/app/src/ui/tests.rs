//! Headless frames of the whole window against the demo backend.

use super::*;
use crate::demo::{DemoBackend, DemoConfig};
use eframe::egui::{RawInput, Rect, pos2};

std::thread_local! {
    static CLOCK: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// Input for one frame; the clock advances a quarter second per frame so animations finish.
fn raw_input(width: f32, height: f32) -> RawInput {
    let time = CLOCK.with(|c| {
        c.set(c.get() + 0.25);
        c.get()
    });
    RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))),
        time: Some(time),
        ..Default::default()
    }
}

fn app(ctx: &egui::Context, options: Options, lang: Lang) -> App {
    let waker: Waker = Arc::new(|| {});
    let config = DemoConfig { delay_scale: 0.0, ..DemoConfig::default() };
    App::with_backend(ctx, options, lang, Box::new(DemoBackend::new(waker, config)))
}

/// One frame; texture uploads are dropped (there is no GPU here).
fn frame(ctx: &egui::Context, app: &mut App, size: (f32, f32)) -> egui::FullOutput {
    let mut output = ctx.run_ui(raw_input(size.0, size.1), |ui| app.frame(ui));
    output.textures_delta.clear();
    output
}

/// Runs frames until `done` holds (or 400 frames passed); returns the last output.
fn run_until(
    ctx: &egui::Context,
    app: &mut App,
    size: (f32, f32),
    mut done: impl FnMut(&App) -> bool,
) -> egui::FullOutput {
    let mut output = frame(ctx, app, size);
    for _ in 0..400 {
        if done(app) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
        output = frame(ctx, app, size);
    }
    output
}

fn settled(app: &App) -> bool {
    app.model.is_settled() && app.model.ever_busy && app.images.pending() == 0
}

#[test]
fn whole_window_settles_and_then_stops_repainting() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx, Options { demo: true, ..Options::default() }, Lang::En);
    run_until(&ctx, &mut app, (1280.0, 900.0), settled);
    assert!(settled(&app), "the demo never settled");
    assert!(app.model.components.len() >= 10);
    let totals = app.model.totals();
    assert!(totals.priced >= 6, "priced {}", totals.priced);
    // Two more frames without input: nothing may ask for another frame.
    let _ = frame(&ctx, &mut app, (1280.0, 900.0));
    let output = frame(&ctx, &mut app, (1280.0, 900.0));
    let causes = ctx.repaint_causes();
    let delay = output.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay);
    assert_eq!(delay, Some(Duration::MAX), "an idle window must not schedule repaints: {causes:?}");
}

#[test]
fn past_day_details_and_chooser_render_in_both_languages() {
    for (lang, size) in [(Lang::De, (900.0, 700.0)), (Lang::En, (1500.0, 950.0))] {
        let ctx = egui::Context::default();
        let date = jiff::civil::date(2024, 6, 30);
        let options = Options { demo: true, date: Some(date), open_details: Some(1), ..Options::default() };
        let mut app = app(&ctx, options, lang);
        run_until(&ctx, &mut app, size, |a| {
            settled(a)
                && a.initial_date.is_none()
                && a.open_request.is_none()
                && a.model.context.as_ref().and_then(|c| c.date) == Some(date)
        });
        assert_eq!(app.model.context.as_ref().and_then(|c| c.date), Some(date));
        assert!(app.model.difference_to_today().is_some(), "difference to today is known");
        assert!(app.model.hints().not_yet_available >= 1);
        assert!(matches!(app.dialog, Some(Dialog::Details(_))), "details opened");
        run_until(&ctx, &mut app, size, settled);
        let cpu = ComponentId::new("cpu-0");
        assert!(app.model.history.get(&cpu).is_some_and(|h| !matches!(h, HistoryState::Loading)));

        let name = app.model.components[1].name.clone();
        let id = app.model.components[1].id.clone();
        app.dialog = None;
        app.open_chooser(id.clone(), name);
        run_until(&ctx, &mut app, size, settled);
        assert!(
            matches!(app.model.search.get(&id), Some(SearchState::Done { result: Ok(list), .. }) if !list.is_empty())
        );
        assert!(matches!(app.dialog, Some(Dialog::Chooser(_))));
    }
}

#[test]
fn details_opened_before_the_match_still_get_their_history() {
    let ctx = egui::Context::default();
    let mut app = app(&ctx, Options { demo: true, ..Options::default() }, Lang::En);
    let gpu = ComponentId::new("gpu-0");
    // Opened on the very first frame: no product is matched yet, so nothing can be loaded.
    let _ = frame(&ctx, &mut app, (1280.0, 900.0));
    app.open_details(gpu.clone());
    assert!(!app.model.history.contains_key(&gpu));
    run_until(&ctx, &mut app, (1280.0, 900.0), |a| {
        settled(a) && matches!(a.model.history.get(&gpu), Some(HistoryState::Ready { .. }))
    });
    assert!(matches!(app.model.history.get(&gpu), Some(HistoryState::Ready { .. })), "history was never requested");
    assert!(matches!(app.dialog, Some(Dialog::Details(_))));
}
