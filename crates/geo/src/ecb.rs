//! The European Central Bank's reference-rate history (`eurofxref-hist.zip`): unzip, parse, look up.
//!
//! The file holds one row per TARGET business day since 1999-01-04, newest first, with the value of
//! one euro in each currency. Cells are `N/A` where the ECB did not publish a currency that day
//! (a currency before it was added or after it was retired, and the odd single day).

use crate::fx::FxError;
use jiff::{Span, civil::Date};
use wmpcw_model::Currency;

/// Most business-day-free days a lookup may reach back (weekend plus a long holiday, with margin).
pub(crate) const MAX_BACK_DAYS: i64 = 7;

/// Upper bound for the unzipped CSV (the real file is about 2 MB); protects against a zip bomb.
const MAX_CSV_BYTES: usize = 32 * 1024 * 1024;

/// The parsed history. Rates are "units of the currency per one euro".
#[derive(Debug)]
pub(crate) struct EcbTable {
    currencies: Vec<Currency>,
    /// Ascending, no duplicates.
    dates: Vec<Date>,
    /// `dates.len() * currencies.len()` values, row by row; `NaN` = not published.
    values: Vec<f64>,
}

impl EcbTable {
    /// Table from the downloaded zip file (the first `.csv` entry is read).
    pub fn from_zip(zip: &[u8]) -> Result<Self, FxError> {
        let csv = unzip_first_csv(zip)?;
        let text = String::from_utf8(csv).map_err(|_| parse_err("the ECB csv is not valid UTF-8"))?;
        Self::from_csv(&text)
    }

    /// Table from the CSV text: a header `Date,USD,JPY,...,` and rows `2021-06-18,1.1898,131.12,...,`
    /// in any order, with `N/A` for missing cells and an optional trailing comma.
    pub fn from_csv(csv: &str) -> Result<Self, FxError> {
        let mut lines = csv.lines();
        let header = lines.next().ok_or_else(|| parse_err("the ECB csv is empty"))?;
        let mut names: Vec<&str> = header.split(',').map(str::trim).collect();
        while names.last() == Some(&"") {
            names.pop();
        }
        if names.first().copied() != Some("Date") {
            return Err(parse_err("the ECB csv header does not start with \"Date\""));
        }
        let currencies = names
            .iter()
            .skip(1)
            .map(|name| Currency::parse(name).ok_or_else(|| parse_err(format!("bad currency column {name:?}"))))
            .collect::<Result<Vec<_>, _>>()?;
        if currencies.is_empty() {
            return Err(parse_err("the ECB csv has no currency columns"));
        }
        let width = currencies.len();

        let mut dates: Vec<Date> = Vec::new();
        let mut values: Vec<f64> = Vec::new();
        let mut skipped = 0usize;
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let mut cells = line.split(',');
            let date = cells.next().and_then(|d| d.trim().parse::<Date>().ok());
            let start = values.len();
            values.extend(cells.by_ref().take(width).map(parse_cell));
            match date {
                Some(date) if values.len() - start == width => dates.push(date),
                _ => {
                    // A damaged row: leave it out rather than misalign the table.
                    values.truncate(start);
                    skipped += 1;
                }
            }
        }
        if skipped > 0 {
            log::debug!("ECB history: skipped {skipped} unreadable row(s)");
        }
        if dates.is_empty() {
            return Err(parse_err("the ECB csv has no usable rows"));
        }
        Ok(Self::sorted(currencies, dates, values))
    }

    /// Orders the rows oldest first (the ECB file is newest first) and drops repeated dates.
    fn sorted(currencies: Vec<Currency>, dates: Vec<Date>, values: Vec<f64>) -> Self {
        let width = currencies.len();
        if dates.windows(2).all(|w| w[0] < w[1]) {
            return EcbTable { currencies, dates, values };
        }
        let mut order: Vec<usize> = (0..dates.len()).collect();
        order.sort_by_key(|&row| dates[row]); // stable: for a repeated date the first row wins
        let mut sorted_dates = Vec::with_capacity(dates.len());
        let mut sorted_values = Vec::with_capacity(values.len());
        for row in order {
            if sorted_dates.last() == Some(&dates[row]) {
                continue;
            }
            sorted_dates.push(dates[row]);
            sorted_values.extend_from_slice(&values[row * width..(row + 1) * width]);
        }
        EcbTable { currencies, dates: sorted_dates, values: sorted_values }
    }

    /// First and last day of the table.
    #[cfg(test)]
    pub fn span(&self) -> Option<(Date, Date)> {
        Some((*self.dates.first()?, *self.dates.last()?))
    }

    /// Newest day of the table.
    pub fn newest(&self) -> Option<Date> {
        self.dates.last().copied()
    }

    /// One euro in `currency` on table row `row`, if published (the euro itself is always 1).
    fn per_euro(&self, row: usize, currency: Currency) -> Option<f64> {
        if currency == Currency::EUR {
            return Some(1.0);
        }
        let col = self.currencies.iter().position(|c| *c == currency)?;
        let value = *self.values.get(row.checked_mul(self.currencies.len())?.checked_add(col)?)?;
        (value.is_finite() && value > 0.0).then_some(value)
    }

    /// `from` -> `to` on `date`: the newest row on or before `date` (at most [`MAX_BACK_DAYS`] earlier)
    /// that publishes both currencies, crossed through the euro. `None` when there is no such row.
    pub fn lookup(&self, from: Currency, to: Currency, date: Date) -> Option<(f64, Date)> {
        let upper = self.dates.partition_point(|d| *d <= date);
        let floor = date.checked_sub(Span::new().days(MAX_BACK_DAYS)).ok()?;
        for row in (0..upper).rev() {
            let day = *self.dates.get(row)?;
            if day < floor {
                break;
            }
            if let (Some(per_from), Some(per_to)) = (self.per_euro(row, from), self.per_euro(row, to)) {
                let rate = per_to / per_from;
                if rate.is_finite() && rate > 0.0 {
                    return Some((rate, day));
                }
            }
        }
        None
    }
}

/// One CSV cell: a positive number, or `NaN` for `N/A`, empty and anything unreadable.
fn parse_cell(cell: &str) -> f64 {
    match cell.trim().parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => v,
        _ => f64::NAN,
    }
}

fn parse_err(what: impl Into<String>) -> FxError {
    FxError::Parse(what.into())
}

/// `len` bytes at `at`, or `None` when the data is too short.
fn bytes(data: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    data.get(at..at.checked_add(len)?)
}

fn le_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes(data, at, 2)?.try_into().ok()?))
}

fn le_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes(data, at, 4)?.try_into().ok()?))
}

/// Contents of the first `.csv` entry of a zip archive (stored or deflated; no zip64, no encryption).
fn unzip_first_csv(zip: &[u8]) -> Result<Vec<u8>, FxError> {
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CENTRAL: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    const LOCAL: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
    let bad = || parse_err("the ECB zip file is damaged or unsupported");

    // The end-of-central-directory record sits at the end, followed only by a comment (< 64 KiB).
    let tail_start = zip.len().saturating_sub(22 + 65_535);
    let eocd = zip
        .get(tail_start..)
        .and_then(|tail| tail.windows(4).rposition(|w| w == EOCD))
        .map(|i| tail_start + i)
        .ok_or_else(bad)?;
    let entries = usize::from(le_u16(zip, eocd + 10).ok_or_else(bad)?);
    let mut pos = usize::try_from(le_u32(zip, eocd + 16).ok_or_else(bad)?).map_err(|_| bad())?;

    for _ in 0..entries {
        if bytes(zip, pos, 4).ok_or_else(bad)? != CENTRAL {
            return Err(bad());
        }
        let flags = le_u16(zip, pos + 8).ok_or_else(bad)?;
        let method = le_u16(zip, pos + 10).ok_or_else(bad)?;
        let compressed = le_u32(zip, pos + 20).ok_or_else(bad)? as usize;
        let size = le_u32(zip, pos + 24).ok_or_else(bad)? as usize;
        let name_len = usize::from(le_u16(zip, pos + 28).ok_or_else(bad)?);
        let extra_len = usize::from(le_u16(zip, pos + 30).ok_or_else(bad)?);
        let comment_len = usize::from(le_u16(zip, pos + 32).ok_or_else(bad)?);
        let local = le_u32(zip, pos + 42).ok_or_else(bad)? as usize;
        let name = bytes(zip, pos + 46, name_len).ok_or_else(bad)?;
        pos = pos.checked_add(46 + name_len + extra_len + comment_len).ok_or_else(bad)?;

        if !name.to_ascii_lowercase().ends_with(b".csv") {
            continue;
        }
        if flags & 1 != 0 || size > MAX_CSV_BYTES {
            return Err(bad());
        }
        if bytes(zip, local, 4).ok_or_else(bad)? != LOCAL {
            return Err(bad());
        }
        let local_name = usize::from(le_u16(zip, local + 26).ok_or_else(bad)?);
        let local_extra = usize::from(le_u16(zip, local + 28).ok_or_else(bad)?);
        let data = bytes(zip, local.checked_add(30 + local_name + local_extra).ok_or_else(bad)?, compressed)
            .ok_or_else(bad)?;
        let content = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_CSV_BYTES)
                .map_err(|e| parse_err(format!("the ECB zip file does not inflate: {:?}", e.status)))?,
            _ => return Err(bad()),
        };
        if content.len() != size {
            return Err(parse_err("the ECB zip file is truncated (size mismatch)"));
        }
        return Ok(content);
    }
    Err(parse_err("the ECB zip file contains no csv"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn table() -> EcbTable {
        EcbTable::from_zip(&fixture("ecb-hist-trimmed.zip")).unwrap()
    }

    fn d(s: &str) -> Date {
        s.parse().unwrap()
    }

    fn rate(t: &EcbTable, from: Currency, to: Currency, date: &str) -> Option<(f64, Date)> {
        t.lookup(from, to, d(date))
    }

    #[test]
    fn parses_zip_and_csv_to_the_same_table() {
        let from_zip = table();
        let from_csv = EcbTable::from_csv(&String::from_utf8(fixture("ecb-hist-trimmed.csv")).unwrap()).unwrap();
        assert_eq!(from_zip.dates, from_csv.dates);
        assert_eq!(from_zip.dates.len(), 14);
        assert_eq!(from_zip.currencies.len(), 41);
        assert_eq!(from_zip.span(), Some((d("1999-01-04"), d("2026-12-18"))));
        assert_eq!(from_zip.newest(), Some(d("2026-12-18")));
        // Ascending although the file is newest first.
        assert!(from_zip.dates.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn eur_to_usd_on_a_known_day() {
        let t = table();
        let (r, day) = rate(&t, Currency::EUR, Currency::USD, "2021-06-18").unwrap();
        assert_eq!((r, day), (1.1898, d("2021-06-18")));
        let (r, _) = rate(&t, Currency::USD, Currency::EUR, "2021-06-18").unwrap();
        assert!((r - 1.0 / 1.1898).abs() < 1e-12);
    }

    #[test]
    fn cross_rates_go_through_the_euro() {
        let t = table();
        // 2021-06-18: 1 EUR = 1.1898 USD = 131.12 JPY = 7.6619 CNY.
        let (usd_jpy, _) = rate(&t, Currency::USD, Currency::JPY, "2021-06-18").unwrap();
        assert!((usd_jpy - 131.12 / 1.1898).abs() < 1e-9);
        assert!((usd_jpy - 110.2).abs() < 0.1);
        let (jpy_cny, _) = rate(&t, Currency::JPY, Currency::CNY, "2021-06-18").unwrap();
        assert!((jpy_cny - 7.6619 / 131.12).abs() < 1e-12);
        // Inverse pairs multiply to one.
        let (back, _) = rate(&t, Currency::JPY, Currency::USD, "2021-06-18").unwrap();
        assert!((usd_jpy * back - 1.0).abs() < 1e-12);
    }

    #[test]
    fn weekend_takes_the_last_business_day() {
        let t = table();
        // Sunday 2021-06-20 and Saturday 2021-06-19 -> Friday 2021-06-18.
        for day in ["2021-06-19", "2021-06-20"] {
            let (r, found) = rate(&t, Currency::EUR, Currency::USD, day).unwrap();
            assert_eq!((r, found), (1.1898, d("2021-06-18")));
        }
    }

    #[test]
    fn holiday_gap_takes_the_last_business_day() {
        let t = table();
        // Good Friday and Easter Monday 2021 are TARGET holidays: no rows on 04-02 and 04-05.
        for day in ["2021-04-02", "2021-04-04", "2021-04-05"] {
            let (_, found) = rate(&t, Currency::EUR, Currency::USD, day).unwrap();
            assert_eq!(found, d("2021-04-01"), "{day}");
        }
        let (_, found) = rate(&t, Currency::EUR, Currency::USD, "2021-04-06").unwrap();
        assert_eq!(found, d("2021-04-06"));
    }

    #[test]
    fn more_than_seven_days_without_a_row_is_no_rate() {
        let t = table();
        // The row before 2021-04-01 is 2021-03-31; between 2021-06-18 and 2022-03-01 there is nothing in the fixture.
        assert!(rate(&t, Currency::EUR, Currency::USD, "2021-06-25").is_some());
        assert!(rate(&t, Currency::EUR, Currency::USD, "2021-06-26").is_none());
        assert!(rate(&t, Currency::EUR, Currency::USD, "2021-12-01").is_none());
        // After the newest row.
        assert!(rate(&t, Currency::EUR, Currency::USD, "2026-12-25").is_some());
        assert!(rate(&t, Currency::EUR, Currency::USD, "2026-12-26").is_none());
    }

    #[test]
    fn before_the_euro_there_is_no_rate() {
        let t = table();
        assert!(rate(&t, Currency::EUR, Currency::USD, "1998-12-31").is_none());
        assert!(rate(&t, Currency::EUR, Currency::USD, "1999-01-03").is_none());
        assert!(rate(&t, Currency::EUR, Currency::USD, "1990-06-01").is_none());
        assert!(rate(&t, Currency::EUR, Currency::USD, "1999-01-04").is_some());
    }

    #[test]
    fn currency_missing_in_the_table() {
        let t = table();
        // TWD, AED, SAR, VND are not ECB currencies at all.
        for cur in [Currency::TWD, Currency::AED, Currency::SAR, Currency::VND] {
            assert!(rate(&t, Currency::USD, cur, "2021-06-18").is_none());
            assert!(rate(&t, cur, Currency::EUR, "2021-06-18").is_none());
        }
        // CNY, BRL and INR are published from 2005-04-01: N/A on 2005-03-01 and 2005-03-31.
        assert!(rate(&t, Currency::EUR, Currency::CNY, "2005-03-01").is_none());
        assert!(rate(&t, Currency::EUR, Currency::CNY, "2005-03-31").is_none());
        assert!(rate(&t, Currency::EUR, Currency::CNY, "2005-04-01").is_some());
        assert!(rate(&t, Currency::EUR, Currency::USD, "2005-03-01").is_some());
    }

    #[test]
    fn a_missing_cell_falls_back_to_the_previous_business_day() {
        let t = table();
        // RUB is N/A from 2022-03-02 on (sanctions); 2022-03-01 still has it, so a few days later it is found there.
        let (_, found) = rate(&t, Currency::EUR, Currency::RUB, "2022-03-07").unwrap();
        assert_eq!(found, d("2022-03-01"));
        // ... but not after more than seven days.
        assert!(rate(&t, Currency::EUR, Currency::RUB, "2022-03-09").is_none());
        // The other currencies of 2022-03-07 are fine.
        let (_, found) = rate(&t, Currency::EUR, Currency::USD, "2022-03-07").unwrap();
        assert_eq!(found, d("2022-03-07"));
    }

    #[test]
    fn crlf_blank_lines_and_damaged_rows() {
        let csv = "Date,USD,JPY,\r\n2021-06-18,1.1898,131.12,\r\n\r\nnot-a-date,1,2,\r\n2021-06-17,1.19\r\n2021-06-16,1.2,N/A,\r\n";
        let t = EcbTable::from_csv(csv).unwrap();
        assert_eq!(t.dates, vec![d("2021-06-16"), d("2021-06-18")]);
        assert_eq!(rate(&t, Currency::EUR, Currency::USD, "2021-06-17").unwrap().1, d("2021-06-16"));
        assert!(rate(&t, Currency::EUR, Currency::JPY, "2021-06-17").is_none());
    }

    #[test]
    fn repeated_dates_keep_the_first_row() {
        let t = EcbTable::from_csv("Date,USD\n2021-06-18,1.1\n2021-06-18,9.9\n2021-06-17,1.0\n").unwrap();
        assert_eq!(t.dates.len(), 2);
        assert_eq!(rate(&t, Currency::EUR, Currency::USD, "2021-06-18").unwrap().0, 1.1);
    }

    #[test]
    fn nonsense_cells_are_missing_not_zero() {
        let t = EcbTable::from_csv("Date,USD,JPY\n2021-06-18,0,-3\n").unwrap();
        assert!(rate(&t, Currency::EUR, Currency::USD, "2021-06-18").is_none());
        assert!(rate(&t, Currency::EUR, Currency::JPY, "2021-06-18").is_none());
        let t = EcbTable::from_csv("Date,USD,JPY\n2021-06-18,inf,nan\n").unwrap();
        assert!(rate(&t, Currency::EUR, Currency::USD, "2021-06-18").is_none());
    }

    #[test]
    fn broken_csv_is_a_parse_error() {
        for csv in ["", "Date\n2021-06-18\n", "Time,USD\n", "Date,USD\n", "Date,US\n2021-06-18,1\n", "Date,USD,,JPY\n"]
        {
            assert!(matches!(EcbTable::from_csv(csv), Err(FxError::Parse(_))), "{csv:?}");
        }
        // HTML error page instead of csv.
        assert!(matches!(EcbTable::from_csv("<html><body>Error</body></html>"), Err(FxError::Parse(_))));
    }

    #[test]
    fn broken_zip_is_a_parse_error() {
        let zip = fixture("ecb-hist-trimmed.zip");
        assert!(matches!(EcbTable::from_zip(b""), Err(FxError::Parse(_))));
        assert!(matches!(EcbTable::from_zip(b"<html>503 Service Unavailable</html>"), Err(FxError::Parse(_))));
        assert!(matches!(EcbTable::from_zip(&[0x50, 0x4b, 0x05, 0x06]), Err(FxError::Parse(_))));
        // Every truncation of the file must fail cleanly (never panic).
        for len in (0..zip.len()).step_by(7) {
            assert!(EcbTable::from_zip(&zip[..len]).is_err(), "len {len}");
        }
        // Every single flipped byte must either fail cleanly or still parse, never panic.
        for i in (0..zip.len()).step_by(11) {
            let mut damaged = zip.clone();
            damaged[i] ^= 0xff;
            let _ = EcbTable::from_zip(&damaged);
        }
    }

    #[test]
    fn stored_zip_entries_work() {
        // Hand-made archive with an uncompressed (method 0) entry.
        let csv = fixture("ecb-hist-trimmed.csv");
        let name = b"x.csv";
        let mut z = Vec::new();
        z.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&(csv.len() as u32).to_le_bytes());
        z.extend_from_slice(&(csv.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        z.extend_from_slice(name);
        z.extend_from_slice(&csv);
        let central = z.len();
        z.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&(csv.len() as u32).to_le_bytes());
        z.extend_from_slice(&(csv.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&[0; 12]);
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(name);
        let central_len = z.len() - central;
        z.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 1, 0, 1, 0]);
        z.extend_from_slice(&(central_len as u32).to_le_bytes());
        z.extend_from_slice(&(central as u32).to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        assert_eq!(EcbTable::from_zip(&z).unwrap().dates.len(), 14);
    }

    /// The full 645 kB download kept in the research folder (not part of the repository's fixtures).
    #[test]
    fn real_download_if_present() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../research/geo-fx/samples/fx_ecb_hist.zip");
        let Ok(zip) = std::fs::read(path) else { return };
        let t = EcbTable::from_zip(&zip).unwrap();
        assert_eq!(t.dates.len(), 7162 - 1);
        let (usd, _) = t.lookup(Currency::EUR, Currency::USD, d("2021-06-18")).unwrap();
        assert_eq!(usd, 1.1898);
        let (krw, _) = t.lookup(Currency::EUR, Currency::KRW, d("2021-06-18")).unwrap();
        assert_eq!(krw, 1347.13);
    }
}
