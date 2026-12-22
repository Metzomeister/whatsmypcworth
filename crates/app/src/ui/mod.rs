//! The window: header, summary, component list, dialogs and notices.

mod chooser;
mod details;
mod header;
mod parts;
mod summary;
mod toasts;
mod widgets;

use crate::backend;
use crate::cli::{Options, ThemeChoice};
use crate::i18n::{Lang, T};
use crate::images::Images;
use crate::state::{HistoryState, Model, SearchState};
use crate::theme::{self, palette, space};
use eframe::egui::{self, Align, CentralPanel, Frame, Layout, ScrollArea, ThemePreference, vec2};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wmpcw_model::{Backend, Command, ComponentId, ComponentKind, Country, Date, Event, PriceState, Totals, Waker};

/// Widest the content column grows; wider windows get side margins.
const MAX_CONTENT_WIDTH: f32 = 1160.0;

/// Opens the window and runs until it is closed.
pub fn run(options: Options, launched: Instant) -> eframe::Result {
    let lang = options.lang.unwrap_or_else(Lang::from_system);
    let size = options.size.unwrap_or([1180.0, 860.0]);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(T::AppTitle.get(lang))
        .with_inner_size(size)
        .with_min_inner_size([720.0, 520.0])
        .with_app_id("WhatsMyPCWorth");
    match eframe::icon_data::from_png_bytes(WINDOW_ICON) {
        Ok(icon) => viewport = viewport.with_icon(Arc::new(icon)),
        Err(err) => log::warn!("window icon not usable: {err}"),
    }
    let native = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    eframe::run_native(
        "WhatsMyPCWorth",
        native,
        Box::new(move |cc| Ok(Box::new(App::new(cc, options, lang, launched)))),
    )
}

/// Window and taskbar icon (drawn by `assets/make_icon.py`; the exe icon is `assets/app.ico`).
const WINDOW_ICON: &[u8] = include_bytes!("../../assets/icon-128.png");

/// `--timing`: when the steps of the start-up happened, measured from `main()`.
struct Timing {
    launched: Instant,
    first_frame_reported: bool,
    idle_reported: bool,
}

impl Timing {
    fn report(&self, what: &str) {
        let ms = self.launched.elapsed().as_secs_f64() * 1000.0;
        eprintln!("timing: {what}: {ms:.1} ms after main()");
    }
}

/// An open dialog.
pub(crate) enum Dialog {
    Chooser(chooser::Chooser),
    Details(ComponentId),
}

/// The "add a part" form.
pub(crate) struct AddForm {
    kind: ComponentKind,
    text: String,
    quantity: u32,
    focus: bool,
}

/// Something to open once the parts are known (`--open-details`, `--open-chooser`).
#[derive(Clone, Copy)]
enum OpenRequest {
    Details(usize),
    Chooser(usize),
}

/// `--screenshot`: wait until idle, capture, exit.
struct ScreenshotJob {
    path: PathBuf,
    started: Instant,
    settled_frames: u32,
    /// When the window last became settled; open animations need time, not only frames.
    settled_since: Option<Instant>,
    requested: bool,
    finished: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
}

/// Totals and hints, recomputed only when the model changes.
struct SummaryCache {
    revision: u64,
    totals: Totals,
    hints: crate::state::Hints,
    difference: Option<crate::state::Difference>,
}

/// The application state behind the window.
pub struct App {
    backend: Box<dyn Backend>,
    model: Model,
    images: Images,
    lang: Lang,
    today: Date,
    frame_count: u64,
    started: bool,
    initial_country: Option<Country>,
    initial_date: Option<Date>,
    open_request: Option<OpenRequest>,
    screenshot: Option<ScreenshotJob>,
    dialog: Option<Dialog>,
    add_form: Option<AddForm>,
    toasts: toasts::Toasts,
    country_filter: String,
    /// The day shown in the date picker while a past day is selected.
    picked_date: Date,
    summary_cache: Option<SummaryCache>,
    theme_choice: ThemeChoice,
    demo: bool,
    /// `--country` must be sent as a command (the backend did not take it at creation).
    send_country: bool,
    timing: Option<Timing>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, options: Options, lang: Lang, launched: Instant) -> App {
        let ctx = cc.egui_ctx.clone();
        let waker_ctx = ctx.clone();
        let waker: Waker = Arc::new(move || waker_ctx.request_repaint());
        let backend = backend::create(&options, waker);
        let timing = options.timing.then_some(Timing { launched, first_frame_reported: false, idle_reported: false });
        if let Some(t) = &timing {
            t.report("window created, app state built");
        }
        let mut app = App::with_backend(&ctx, options, lang, backend);
        app.timing = timing;
        app
    }

    /// Sets up fonts and style on `ctx` and builds the state around an existing backend.
    fn with_backend(ctx: &egui::Context, options: Options, lang: Lang, backend: Box<dyn Backend>) -> App {
        theme::install_fonts(ctx);
        theme::apply_style(ctx);
        let theme_choice = options.theme.unwrap_or(ThemeChoice::System);
        apply_theme(ctx, theme_choice);
        let demo = backend::is_demo(&options);
        let send_country = !backend::takes_country_at_start(&options);
        if let Some(zoom) = options.zoom {
            ctx.set_zoom_factor(zoom);
        }
        let today = jiff::ZonedDateTime::now().date();
        let one_year_ago = today.checked_sub(jiff::Span::new().years(1)).unwrap_or(today);
        App {
            backend,
            model: Model::default(),
            images: Images::default(),
            lang,
            today,
            frame_count: 0,
            started: false,
            initial_country: options.country,
            initial_date: options.date.filter(|d| *d < today),
            open_request: options
                .open_details
                .map(OpenRequest::Details)
                .or(options.open_chooser.map(OpenRequest::Chooser)),
            screenshot: options.screenshot.map(|path| ScreenshotJob {
                path,
                started: Instant::now(),
                settled_frames: 0,
                settled_since: None,
                requested: false,
                finished: Arc::new(AtomicBool::new(false)),
                error: Arc::new(Mutex::new(None)),
            }),
            dialog: None,
            add_form: None,
            toasts: toasts::Toasts::default(),
            country_filter: String::new(),
            picked_date: options.date.unwrap_or(one_year_ago),
            summary_cache: None,
            theme_choice,
            demo,
            send_country,
            timing: None,
        }
    }

    fn backend_is_demo(&self) -> bool {
        self.demo
    }

    fn t(&self, key: T) -> &'static str {
        key.get(self.lang)
    }

    fn send(&self, command: Command) {
        self.backend.send(command);
    }

    /// Applies all queued backend events.
    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Some(event) = self.backend.try_recv() {
            match event {
                Event::Image { url, result } => self.images.receive(ctx, url, result),
                other => self.model.apply(other),
            }
        }
        for notice in self.model.notices.drain(..) {
            self.toasts.push(notice);
        }
    }

    fn summary(&mut self) -> &SummaryCache {
        let revision = self.model.revision;
        if self.summary_cache.as_ref().is_some_and(|c| c.revision != revision) {
            self.summary_cache = None;
        }
        let model = &self.model;
        self.summary_cache.get_or_insert_with(|| SummaryCache {
            revision,
            totals: model.totals(),
            hints: model.hints(),
            difference: model.difference_to_today(),
        })
    }

    /// Start-up steps that wait for the first frame or for the first run to finish.
    fn startup_steps(&mut self, ctx: &egui::Context) {
        if !self.started {
            if self.frame_count == 0 {
                // Paint the window once before the backend does anything.
                ctx.request_repaint();
                return;
            }
            self.started = true;
            self.send(Command::Start);
            if let Some(country) = self.initial_country.take()
                && self.send_country
            {
                self.send(Command::SetCountry(country));
            }
            return;
        }
        // Price the requested past day after today's run, so the difference can be shown.
        if self.initial_date.is_some() && self.model.ever_busy && !self.model.busy && self.model.context.is_some() {
            if let Some(date) = self.initial_date.take() {
                self.picked_date = date;
                self.send(Command::SetDate(Some(date)));
            }
            return;
        }
        if self.initial_date.is_none()
            && self.model.is_settled()
            && self.model.ever_busy
            && let Some(request) = self.open_request.take()
        {
            match request {
                OpenRequest::Details(n) => {
                    if let Some(c) = self.model.components.get(n.saturating_sub(1)) {
                        let id = c.id.clone();
                        self.open_details(id);
                    }
                }
                OpenRequest::Chooser(n) => {
                    if let Some(c) = self.model.components.get(n.saturating_sub(1)) {
                        let (id, name) = (c.id.clone(), c.name.clone());
                        self.open_chooser(id, name);
                    }
                }
            }
        }
    }

    pub(crate) fn open_details(&mut self, id: ComponentId) {
        self.ensure_history(&id);
        self.dialog = Some(Dialog::Details(id));
    }

    /// Asks for the price history of a component once it is priced (the engine knows its product
    /// and the market of the price only then). Called while
    /// its details are open, so a match that arrives later (or a new run, which forgets all
    /// histories) still gets its chart.
    pub(crate) fn ensure_history(&mut self, id: &ComponentId) {
        let has_product =
            self.model.pricing_of(id).is_some_and(|p| p.matched.is_some() && matches!(p.state, PriceState::Done(_)));
        if has_product && !self.model.history.contains_key(id) {
            self.model.history.insert(id.clone(), HistoryState::Loading);
            self.model.revision += 1;
            self.send(Command::LoadHistory { component: id.clone() });
        }
    }

    pub(crate) fn open_chooser(&mut self, id: ComponentId, name: String) {
        let chooser = chooser::Chooser::new(id.clone(), name.clone());
        self.start_search(&id, &name);
        self.dialog = Some(Dialog::Chooser(chooser));
    }

    pub(crate) fn start_search(&mut self, id: &ComponentId, query: &str) {
        let query = query.trim().to_string();
        if query.is_empty() {
            return;
        }
        self.model.search.insert(id.clone(), SearchState::Pending { query: query.clone() });
        self.model.revision += 1;
        self.send(Command::SearchProducts { component: id.clone(), query });
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let refresh = ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::F5) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::R)
        });
        if refresh {
            self.send(Command::PriceAll { force_refresh: true });
        }
    }

    fn screenshot_step(&mut self, ctx: &egui::Context) {
        let settled = self.model.is_settled()
            && self.model.ever_busy
            && self.images.pending() == 0
            && self.initial_date.is_none()
            && self.open_request.is_none();
        let Some(job) = &mut self.screenshot else { return };
        if job.finished.load(Ordering::SeqCst) {
            if let Ok(guard) = job.error.lock()
                && let Some(err) = guard.as_ref()
            {
                eprintln!("screenshot failed: {err}");
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !job.requested {
            job.settled_frames = if settled { job.settled_frames + 1 } else { 0 };
            job.settled_since = if settled { job.settled_since.or(Some(Instant::now())) } else { None };
            let calm = job.settled_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(900));
            let timed_out = job.started.elapsed() > Duration::from_secs(60);
            // A few settled frames, so textures are uploaded and layouts have converged.
            if (job.settled_frames >= 4 && calm) || timed_out {
                job.requested = true;
                let path = job.path.clone();
                let finished = job.finished.clone();
                let error = job.error.clone();
                let waker = ctx.clone();
                ctx.request_screenshot(move |image| {
                    if let Err(e) = save_png(&path, &image)
                        && let Ok(mut slot) = error.lock()
                    {
                        *slot = Some(e);
                    }
                    finished.store(true, Ordering::SeqCst);
                    waker.request_repaint();
                });
            }
        }
        // Screenshot mode only: keep frames coming until the capture is done.
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn content(&mut self, ui: &mut egui::Ui) {
        let pal = palette(ui);
        let frame = Frame::new().fill(pal.bg);
        CentralPanel::default().frame(frame).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let avail = ui.available_width();
                let pad = if avail < 900.0 { space::L } else { space::XL };
                let width = (avail - 2.0 * pad).clamp(200.0, MAX_CONTENT_WIDTH);
                let left = ((avail - width) / 2.0).max(0.0);
                ui.add_space(space::XL);
                ui.allocate_ui_with_layout(vec2(avail, 0.0), Layout::left_to_right(Align::Min), |ui| {
                    ui.add_space(left);
                    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(width);
                        summary::show(self, ui);
                        ui.add_space(space::XL);
                        parts::show(self, ui);
                    });
                });
                ui.add_space(space::XXL);
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

impl App {
    /// One frame of the whole window.
    fn frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // The window may stay open past midnight.
        self.today = jiff::ZonedDateTime::now().date();
        self.drain_events(&ctx);
        self.shortcuts(&ctx);
        header::show(self, ui);
        self.content(ui);
        match self.dialog.take() {
            Some(Dialog::Chooser(chooser)) => self.dialog = chooser::show(self, &ctx, chooser).map(Dialog::Chooser),
            Some(Dialog::Details(id)) if details::show(self, &ctx, &id) => self.dialog = Some(Dialog::Details(id)),
            Some(Dialog::Details(_)) | None => {}
        }
        toasts::show(self, &ctx);
        self.startup_steps(&ctx);
        self.screenshot_step(&ctx);
        self.timing_step();
        self.frame_count += 1;
    }
}

impl App {
    /// `--timing`: the second frame starts right after the first one was presented (the first
    /// frame asks for it), so that is when the window is on screen.
    fn timing_step(&mut self) {
        let settled = self.model.ever_busy && !self.model.busy && self.model.have_components;
        let Some(t) = &mut self.timing else { return };
        if self.frame_count == 0 {
            t.report("first frame built");
        } else if !t.first_frame_reported {
            t.first_frame_reported = true;
            t.report("first frame on screen");
        }
        if settled && !t.idle_reported {
            t.idle_reported = true;
            t.report("engine idle (scan, region and prices done)");
        }
    }
}

fn apply_theme(ctx: &egui::Context, choice: ThemeChoice) {
    ctx.set_theme(match choice {
        ThemeChoice::System => ThemePreference::System,
        ThemeChoice::Dark => ThemePreference::Dark,
        ThemeChoice::Light => ThemePreference::Light,
    });
}

fn save_png(path: &std::path::Path, image: &egui::ColorImage) -> Result<(), String> {
    let [w, h] = image.resolution();
    let (w, h) = (u32::try_from(w).map_err(|e| e.to_string())?, u32::try_from(h).map_err(|e| e.to_string())?);
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    image::save_buffer_with_format(path, image.as_raw(), w, h, image::ExtendedColorType::Rgba8, image::ImageFormat::Png)
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests;
