//! The React-server-components ("flight") text of a PriceSpy page.
//!
//! The pages are Next.js app-router pages. Besides the HTML they carry their data as
//! `self.__next_f.push([1,"<JSON string>"])` script calls; the decoded strings, concatenated,
//! form the flight text in which the product offers and the search cards can be found as JSON.

use serde_json::Value;
use std::collections::HashSet;

/// Start of one flight chunk inside a `<script>`.
const PUSH: &str = "self.__next_f.push([1,";

/// The decoded and concatenated flight text of a page; empty when the page has none.
pub(crate) fn flight_text(html: &str) -> String {
    let mut out = String::new();
    let mut from = 0;
    while let Some(found) = html.get(from..).and_then(|rest| rest.find(PUSH)) {
        let literal = from + found + PUSH.len();
        let Some(end) = string_literal_end(html, literal) else { break };
        if let Some(raw) = html.get(literal..end)
            && let Ok(text) = serde_json::from_str::<String>(raw)
        {
            out.push_str(&text);
        }
        from = end;
    }
    out
}

/// Byte offset just after the JSON string literal that starts at `start` (a `"`), `None` when
/// `start` is not a string or the string is not closed.
fn string_literal_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    if *bytes.get(start)? != b'"' {
        return None;
    }
    let mut i = start + 1;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Every array that follows `"<key>":` in `flight` (e.g. `"offerRows":[...]`), parsed. Arrays
/// that are not valid JSON are skipped.
pub(crate) fn arrays_named(flight: &str, key: &str) -> Vec<Vec<Value>> {
    let needle = format!("\"{key}\":[");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = flight.get(from..).and_then(|rest| rest.find(&needle)) {
        let open = from + found + needle.len() - 1;
        from = open + 1;
        let Some(text) = wmpcw_core::extract::balanced_json(flight, open) else { continue };
        if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) {
            out.push(items);
        }
    }
    out
}

/// A stable identity of a shop offer: `(shopId, shopOfferId)` of a JSON row.
pub(crate) fn offer_key(row: &Value) -> Option<(u64, String)> {
    let shop = row.get("shopId")?.as_u64()?;
    let offer = match row.get("shopOfferId")? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    Some((shop, offer))
}

/// Removes rows whose identity was already seen (the cheapest offer is listed twice).
pub(crate) fn dedupe_rows(rows: Vec<Value>) -> Vec<Value> {
    let mut seen = HashSet::new();
    rows.into_iter()
        .filter(|row| match offer_key(row) {
            Some(key) => seen.insert(key),
            None => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_decoded_and_concatenated() {
        let html = r#"<script>self.__next_f.push([0])</script><script>self.__next_f.push([1,"a:[\"x\",{\"k\":1}]\n"])</script>
<script>self.__next_f.push([1,"b:\u0026 tail"])</script>"#;
        assert_eq!(flight_text(html), "a:[\"x\",{\"k\":1}]\nb:& tail");
    }

    #[test]
    fn a_page_without_flight_data_gives_empty_text() {
        assert_eq!(flight_text("<html><body>no scripts</body></html>"), "");
        // An unterminated chunk ends the scan instead of looping or panicking.
        assert_eq!(flight_text(r#"<script>self.__next_f.push([1,"abc"#), "");
    }

    #[test]
    fn arrays_are_found_by_key_even_when_split_over_chunks() {
        let html = r#"<script>self.__next_f.push([1,"8b:[\"$\",{\"offerRows\":[{\"shopId\":1,\"shopOfferId\":\"a\"},"])</script>
<script>self.__next_f.push([1,"{\"shopId\":2,\"shopOfferId\":7}],\"other\":[1]}]\n"])</script>"#;
        let text = flight_text(html);
        let arrays = arrays_named(&text, "offerRows");
        assert_eq!(arrays.len(), 1);
        assert_eq!(arrays[0].len(), 2);
        assert_eq!(offer_key(&arrays[0][0]), Some((1, "a".to_string())));
        assert_eq!(offer_key(&arrays[0][1]), Some((2, "7".to_string())));
        assert!(arrays_named(&text, "missing").is_empty());
    }

    #[test]
    fn duplicate_rows_are_dropped() {
        let rows: Vec<Value> = serde_json::from_str(
            r#"[{"shopId":1,"shopOfferId":"a","n":1},{"shopId":2,"shopOfferId":"a"},{"shopId":1,"shopOfferId":"a","n":2},{"x":1},{"x":2}]"#,
        )
        .expect("json");
        let rows = dedupe_rows(rows);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["n"], 1);
    }
}
