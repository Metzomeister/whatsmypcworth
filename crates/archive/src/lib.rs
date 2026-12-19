//! Web-archive access: finding and reading archived copies of product pages.
//!
//! Backed by the Internet Archive's Wayback Machine (CDX index + raw `id_` playback).
//! CONTRACT: signatures are fixed (docs/ARCHITECTURE.md, "wmpcw-archive"); bodies marked
//! `todo!()` are to be implemented.

use wmpcw_core::{Http, HttpError, Response};
use wmpcw_model::Date;

#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The archive is offline, overloaded or too slow right now (503 page, time-outs).
    #[error("the web archive is not available right now: {0}")]
    Unavailable(String),
    #[error("unexpected answer from the web archive: {0}")]
    Parse(String),
    #[error(transparent)]
    Http(#[from] HttpError),
}

/// One archived copy of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    /// 14-digit capture time `YYYYMMDDhhmmss` (UTC).
    pub timestamp: String,
    /// The capture day (UTC).
    pub date: Date,
    /// The address exactly as it was archived (replay must use this byte for byte).
    pub original: String,
    pub status: u16,
    pub mime: String,
}

impl Capture {
    /// Address of the unmodified original bytes: `https://web.archive.org/web/{timestamp}id_/{original}`.
    pub fn raw_url(&self) -> String {
        format!("https://web.archive.org/web/{}id_/{}", self.timestamp, self.original)
    }

    /// Address a human can open in a browser: `https://web.archive.org/web/{timestamp}/{original}`.
    pub fn view_url(&self) -> String {
        format!("https://web.archive.org/web/{}/{}", self.timestamp, self.original)
    }
}

/// The content of an archived copy.
#[derive(Clone, Debug)]
pub struct ArchivedPage {
    pub capture: Capture,
    /// The original page as archived (status of the archive answer, original body and charset).
    pub response: Response,
}

/// Handle to the Wayback Machine. Cheap to clone.
#[derive(Clone)]
pub struct Wayback {
    #[allow(dead_code)]
    http: Http,
}

impl Wayback {
    pub fn new(http: Http) -> Self {
        Wayback { http }
    }

    /// Successful HTML captures (status 200) of exactly `url` with capture day in `from..=to`,
    /// ascending by time, at most one per day. `url` may be given with or without scheme and
    /// `www.`; both host forms are tried. An empty list means "nothing archived".
    pub async fn captures(&self, _url: &str, _from: Date, _to: Date) -> Result<Vec<Capture>, ArchiveError> {
        todo!("implemented by the wmpcw-archive implementer")
    }

    /// Like [`Wayback::captures`] but for every address starting with `url_prefix`
    /// (CDX `matchType=prefix`), at most `limit` rows. For finding the full address of a
    /// product whose path starts with a known id.
    pub async fn captures_by_prefix(
        &self,
        _url_prefix: &str,
        _from: Date,
        _to: Date,
        _limit: usize,
    ) -> Result<Vec<Capture>, ArchiveError> {
        todo!("implemented by the wmpcw-archive implementer")
    }

    /// The capture closest to `date` among those at most `max_before_days` before and
    /// `max_after_days` after it. Ties prefer the earlier capture.
    pub async fn nearest(
        &self,
        _url: &str,
        _date: Date,
        _max_before_days: u32,
        _max_after_days: u32,
    ) -> Result<Option<Capture>, ArchiveError> {
        todo!("implemented by the wmpcw-archive implementer")
    }

    /// Downloads the original bytes of a capture (cached forever - captures never change).
    pub async fn fetch(&self, _capture: &Capture) -> Result<ArchivedPage, ArchiveError> {
        todo!("implemented by the wmpcw-archive implementer")
    }
}
