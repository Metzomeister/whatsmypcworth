//! Messages between the user interface and the engine.
//!
//! The UI never blocks: it sends [`Command`]s and drains [`Event`]s once per frame.
//! The engine does all I/O on its own threads and wakes the UI after queuing an event.

use crate::component::{Component, ComponentId, ComponentKind};
use crate::money::Currency;
use crate::pricing::{ComponentPricing, PriceHistory, ProductCandidate};
use crate::region::{Country, Region};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// How far back a platform can tell prices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryDepth {
    /// Current prices only.
    None,
    /// Own price history covering roughly this many days.
    Days(u32),
    /// Own price history since the product was first listed.
    Full,
    /// Past prices only through web-archive copies (patchy).
    ArchiveOnly,
}

/// A price platform used for the current region.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub homepage: String,
    pub history: HistoryDepth,
    /// `true` when the platform is not from the user's country and its prices are converted.
    pub fallback: bool,
}

/// The settings all prices of one pricing run refer to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PricingContext {
    /// Increases whenever region or date change. Events of older generations are obsolete.
    pub generation: u64,
    pub region: Region,
    /// Currency every price of this run is reported in.
    pub currency: Currency,
    /// `None` = today, `Some` = prices as of that day.
    pub date: Option<Date>,
    /// Platforms consulted, in order of preference.
    pub providers: Vec<ProviderSummary>,
}

/// UI -> engine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    /// Scan the hardware, detect the region and price everything. Sent once at start-up.
    Start,
    /// Scan the hardware again (manual components are kept) and price the result.
    ScanHardware,
    /// Look the region up again from the IP address, then re-price.
    DetectRegion,
    /// Use this country instead of the detected one, then re-price.
    SetCountry(Country),
    /// Price as of this day (`None` = today), then re-price.
    SetDate(Option<Date>),
    /// Price all components again. `force_refresh` bypasses cached answers.
    PriceAll {
        force_refresh: bool,
    },
    /// Price one component again.
    Reprice {
        component: ComponentId,
    },
    /// Free-text product search for the "choose product" dialog.
    SearchProducts {
        component: ComponentId,
        query: String,
    },
    /// Use this product for the component from now on.
    PinProduct {
        component: ComponentId,
        candidate: ProductCandidate,
    },
    /// Use the product behind this page address (must belong to a supported platform).
    PinUrl {
        component: ComponentId,
        url: String,
    },
    /// Forget the user's product choice and match automatically again.
    Unpin {
        component: ComponentId,
    },
    /// Add a part the scan cannot see (power supply, cooler, fans ...).
    AddManual {
        kind: ComponentKind,
        text: String,
        quantity: u32,
    },
    Remove {
        component: ComponentId,
    },
    SetQuantity {
        component: ComponentId,
        quantity: u32,
    },
    /// Leave a component out of the total (or include it again).
    SetExcluded {
        component: ComponentId,
        excluded: bool,
    },
    /// Download and decode a picture; the longer side is scaled down to `max_px`.
    LoadImage {
        url: String,
        max_px: u32,
    },
    /// Load the price history of the product matched to a component.
    LoadHistory {
        component: ComponentId,
    },
    /// Delete all cached downloads.
    ClearCache,
}

/// A decoded picture, ready to upload as a texture (RGBA, 8 bit, not premultiplied).
#[derive(Clone, PartialEq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DecodedImage({}x{})", self.width, self.height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeLevel {
    Info,
    Warning,
    Error,
}

/// Engine -> UI.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    ScanStarted,
    /// The complete component list (after a scan or any edit). Replaces the previous list.
    Components {
        components: Vec<Component>,
        scan_ms: Option<f32>,
        warnings: Vec<String>,
    },
    /// Region, currency, date and platforms of the pricing run that starts now.
    Context(PricingContext),
    /// New pricing state of one component. Ignore it when `generation` is not the current one.
    Pricing {
        generation: u64,
        component: ComponentId,
        pricing: ComponentPricing,
    },
    SearchResults {
        component: ComponentId,
        query: String,
        result: Result<Vec<ProductCandidate>, String>,
    },
    History {
        component: ComponentId,
        result: Result<PriceHistory, String>,
    },
    Image {
        url: String,
        result: Result<DecodedImage, String>,
    },
    /// Something the user should know (a platform is unreachable, the cache was cleared ...).
    /// `message` is English; `key` is a stable id the UI may use to show a translated text.
    Notice {
        level: NoticeLevel,
        key: String,
        message: String,
    },
    /// `true` when background work started, `false` when everything finished.
    Busy(bool),
}

/// Called by the engine from any thread after it queued an event, so the UI repaints.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// The engine as the UI sees it. Implemented by the real engine and by the demo backend.
pub trait Backend: Send {
    /// Queues a command. Never blocks.
    fn send(&self, command: Command);
    /// Returns the next pending event, if any. Never blocks.
    fn try_recv(&self) -> Option<Event>;
}
