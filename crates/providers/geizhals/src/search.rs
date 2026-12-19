//! The autocomplete endpoint `/acs`, used to turn a part number or a product name into
//! Geizhals product ids.
//!
//! `GET https://<host>/acs?lang=de&loc=<loc>&o=json&k=<text>` answers with a JSON array of 15
//! slots: product hits `[id, title_html, thumbnail_url, variant_flag, id]` (at most 5), empty
//! product slots `["", "", null, null, ""]`, a category suggestion `["./?cat=...", "path"]`
//! and search-term suggestions `["./?fs=...", "<b>..</b>"]` (research/geizhals/NOTES.md,
//! Verification B). Only the product hits are kept.

use regex::Regex;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::strip_tags;
use wmpcw_model::ProductCandidate;

use crate::site::{self, Site};

/// The `/acs` address for `text` on `site`.
pub fn acs_url(site: Site, text: &str) -> String {
    format!("https://{}/acs?lang=de&loc={}&o=json&k={}", site.host, site.loc, site::encode_query_value(text))
}

/// Reads the product hits of an `/acs` answer, in the platform's order (at most `limit`).
///
/// Titles come as HTML (`<b>` highlights, `&quot;`) and are returned as plain text. The product
/// addresses point to `site`. An answer without product hits is an empty list; an answer that
/// is not the expected JSON array is a parse error.
pub fn parse_acs(body: &str, site: Site, limit: usize) -> Result<Vec<ProductCandidate>, ProviderError> {
    let value: serde_json::Value = serde_json::from_str(body.trim_start_matches('\u{feff}'))
        .map_err(|e| ProviderError::parse(format!("autocomplete answer is not JSON: {e}")))?;
    let slots = value.as_array().ok_or_else(|| ProviderError::parse("autocomplete answer is not a JSON array"))?;
    let mut out: Vec<ProductCandidate> = Vec::new();
    for slot in slots {
        if out.len() >= limit {
            break;
        }
        let Some(fields) = slot.as_array() else { continue };
        let Some(id) = fields.first().and_then(serde_json::Value::as_str).map(str::trim) else { continue };
        // Category and search-term suggestions start with "./", empty slots with "".
        if !site::is_product_id(id) || out.iter().any(|c| c.product.id == id) {
            continue;
        }
        // Geizhals' own search box treats a truthy fourth field (`isVariant = !!e[3]`) as a
        // variant group, not a product.
        if fields.get(3).is_some_and(js_truthy) {
            continue;
        }
        let Some(title_html) = fields.get(1).and_then(serde_json::Value::as_str) else { continue };
        let title = strip_tags(title_html);
        if title.is_empty() {
            continue;
        }
        let image_url = fields
            .get(2)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(str::to_string);
        out.push(ProductCandidate {
            product: site::product_ref(site, id, None),
            mpn: mpn_from_title(&title),
            title,
            image_url,
            price_hint: None,
            gtin: None,
            score: 0,
        });
    }
    Ok(out)
}

/// JavaScript truthiness of a JSON value (`null`, `false`, `0` and `""` are falsy).
fn js_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        serde_json::Value::String(s) => !s.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

/// The manufacturer part number Geizhals appends to most titles in parentheses:
/// `Crucial MX500 1TB, 2.5" / SATA 6Gb/s (CT1000MX500SSD1)` -> `CT1000MX500SSD1`.
///
/// Only a final parenthesised group counts, and only when it looks like a part number (has a
/// digit, no comma, not a revision note such as `(Rev. 2.0)`); of several alternatives
/// (`ST2000DM008 / ST2000DMA08`) the first is returned.
pub fn mpn_from_title(title: &str) -> Option<String> {
    static TRAILING_GROUP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\(([^()]{3,60})\)\s*$").expect("valid regex"));
    // Motherboard titles end with the socket, e.g. `(Intel 1700)`, `(AMD AM5)`, `(sTR5)`; some
    // titles end with an interface note such as `(PCIe 4.0)` or `(DDR5)`.
    static NOT_AN_MPN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:rev\b|rev\.|ver\b|ver\.|version\b|intel\b|amd\b|sockel\b|socket\b|lga\s?\d|am\d\b|s?trx?\d\b|fm\d\b|bga\b|pcie\b|ddr\d\b|ddr\d-)")
            .expect("valid regex")
    });
    let group = TRAILING_GROUP.captures(title)?.get(1)?.as_str();
    let first = group.split(" / ").next()?.trim();
    let looks_like_mpn = first.len() >= 4
        && first.bytes().any(|c| c.is_ascii_digit())
        && first.bytes().any(|c| c.is_ascii_alphabetic())
        && !first.contains(',')
        && !NOT_AN_MPN.is_match(first)
        && first.split_whitespace().count() <= 3;
    looks_like_mpn.then(|| first.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpn_heuristics() {
        assert_eq!(mpn_from_title("Crucial MX500 1TB (CT1000MX500SSD1)").as_deref(), Some("CT1000MX500SSD1"));
        assert_eq!(mpn_from_title("Seagate 2TB (ST2000DM008 / ST2000DMA08)").as_deref(), Some("ST2000DM008"));
        assert_eq!(mpn_from_title("Corsair RM750x 750W, ATX 2.4 (CP-9020199-EU)").as_deref(), Some("CP-9020199-EU"));
        assert_eq!(mpn_from_title("Some GPU (Rev. 2.0)"), None);
        assert_eq!(mpn_from_title("Intel Core i5-12400F, 6P/12T, 2.50-4.40GHz, boxed"), None);
        assert_eq!(mpn_from_title("Card (LHR), 8GB"), None);
        assert_eq!(mpn_from_title("Board (ATX)"), None);
        assert_eq!(mpn_from_title("GIGABYTE Z790 AORUS Elite AX (Intel 1700)"), None);
        assert_eq!(mpn_from_title("ASUS ROG Strix B650E-F Gaming WIFI (AMD AM5)"), None);
        assert_eq!(mpn_from_title("ASUS Pro WS TRX50-SAGE WIFI (sTR5)"), None);
        assert_eq!(mpn_from_title("Some board (LGA1851)"), None);
        assert_eq!(mpn_from_title("Some riser cable (PCIe 4.0)"), None);
        assert_eq!(mpn_from_title("Some board, ATX (DDR5)"), None);
        assert_eq!(mpn_from_title("Kit 32GB, DDR4-3200 (KF432C16BBK2/32)").as_deref(), Some("KF432C16BBK2/32"));
        assert_eq!(
            mpn_from_title("ASUS Prime Radeon RX 9070 XT OC, 16GB GDDR6, HDMI, 3x DP (90YV0L71-M0NA00)").as_deref(),
            Some("90YV0L71-M0NA00")
        );
        assert_eq!(mpn_from_title("AMD Ryzen 5 5600X, boxed (100-100000065BOX)").as_deref(), Some("100-100000065BOX"));
    }

    #[test]
    fn variant_groups_are_not_products() {
        let body = r#"[["123","Group",null,1,"123"],["456","Product",null,null,"456"],["789","Also",null,false,"789"],
            ["111","Zero",null,0,"111"],["222","Empty",null,"","222"],["333","Grp",null,"1","333"],["444","T",null,true,"444"]]"#;
        let ids: Vec<String> =
            parse_acs(body, crate::site::DE, 20).unwrap().into_iter().map(|c| c.product.id).collect();
        // Falsy flags in the JavaScript sense (null, false, 0, "") mark products.
        assert_eq!(ids, ["456", "789", "111", "222"]);
    }

    #[test]
    fn url_is_encoded() {
        assert_eq!(
            acs_url(crate::site::AT, "Ryzen 5 5600X"),
            "https://geizhals.at/acs?lang=de&loc=at&o=json&k=Ryzen%205%205600X"
        );
    }
}
