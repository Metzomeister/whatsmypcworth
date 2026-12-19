//! The search result page: the product cards.
//!
//! The page lists up to ~48 products as HTML cards (`data-test="ProductGridCard"`). The JSON-LD
//! `ItemList` holds only the first six and can miss the exact product, so the cards are the
//! source of ids, names and pictures; the numeric price of a card comes from the card data in
//! the flight text, or from the `ItemList` when the card data is missing.

use crate::rsc;
use regex::Regex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;
use wmpcw_core::ProviderError;
use wmpcw_core::extract::{decode_entities, json_ld_blocks, strip_tags};

/// One product of a search result page.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Card {
    /// Product id (shared by all sites of the group).
    pub id: u64,
    /// Product name.
    pub title: String,
    /// Picture address (280 px box), when the card shows one.
    pub image_url: Option<String>,
    /// Cheapest price in major units of the site's currency, when the product has offers.
    pub price: Option<f64>,
    /// Currency code the page states for `price`, when it does.
    pub currency: Option<String>,
}

/// Marker that starts every product card.
const CARD: &str = "data-test=\"ProductGridCard\"";

static NAME_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)data-test="ProductCardProductName"[^>]*?href="[^"]*?[?&]p=(\d+)[^"]*"[^>]*>(.*?)</a>"#)
        .expect("valid regex")
});
static IMG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<img\b[^>]*?\bsrc="([^"]+)""#).expect("valid regex"));
/// Card data in the flight text: `{"id":5588360,"imageUrl":"...","name":"...","price":123.99,...}`.
static CARD_DATA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""id":(\d+),"imageUrl":"(?:[^"\\]|\\.)*","name":"(?:[^"\\]|\\.)*","price":([0-9]+(?:\.[0-9]+)?)"#)
        .expect("valid regex")
});

/// Parses a search result page into its cards, in page order, each product once.
///
/// An empty list means the search found nothing.
///
/// # Errors
/// [`ProviderError::Parse`] when the page is no search result page at all (neither cards nor the
/// result data the page always carries).
pub(crate) fn parse_search_page(html: &str) -> Result<Vec<Card>, ProviderError> {
    let flight = rsc::flight_text(html);
    let prices = card_prices(&flight);
    let item_list = item_list(html);

    let mut cards: Vec<Card> = Vec::new();
    let mut parts = html.split(CARD);
    parts.next(); // text before the first card
    for part in parts {
        let Some(link) = NAME_LINK.captures(part) else { continue };
        let (Some(id), Some(inner)) = (link.get(1).and_then(|m| m.as_str().parse::<u64>().ok()), link.get(2)) else {
            continue;
        };
        let title = strip_tags(inner.as_str());
        if title.is_empty() || cards.iter().any(|c| c.id == id) {
            continue;
        }
        let image_url = IMG.captures(part).and_then(|c| c.get(1)).map(|m| decode_entities(m.as_str()));
        let (price, currency) = match prices.get(&id) {
            Some(price) => (Some(*price), None),
            None => item_list.iter().find(|c| c.id == id).map_or((None, None), |c| (c.price, c.currency.clone())),
        };
        cards.push(Card { id, title, image_url, price, currency });
    }
    if cards.is_empty() {
        // Layout change fallback: the (capped) JSON-LD list is better than nothing.
        cards = item_list;
    }
    if cards.is_empty() && !is_result_page(html, &flight) {
        return Err(ProviderError::parse("search page has neither product cards nor result data"));
    }
    Ok(cards)
}

/// Numeric card prices by product id from the flight text.
fn card_prices(flight: &str) -> HashMap<u64, f64> {
    CARD_DATA
        .captures_iter(flight)
        .filter_map(|c| Some((c.get(1)?.as_str().parse().ok()?, c.get(2)?.as_str().parse().ok()?)))
        .collect()
}

/// The products of the JSON-LD `ItemList` (at most six).
fn item_list(html: &str) -> Vec<Card> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?&]p=(\d+)").expect("valid regex"));
    let mut out = Vec::new();
    for block in json_ld_blocks(html) {
        if block.get("@type").and_then(Value::as_str) != Some("ItemList") {
            continue;
        }
        let Some(items) = block.get("itemListElement").and_then(Value::as_array) else { continue };
        for item in items.iter().filter_map(|i| i.get("item")) {
            let id = item
                .get("@id")
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
                .and_then(|u| ID.captures(u))
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<u64>().ok());
            let title = item.get("name").and_then(Value::as_str).map(strip_tags).filter(|n| !n.is_empty());
            let (Some(id), Some(title)) = (id, title) else { continue };
            if out.iter().any(|c: &Card| c.id == id) {
                continue;
            }
            let offer = item.get("offers");
            out.push(Card {
                id,
                title,
                image_url: item.get("image").and_then(Value::as_str).map(str::to_string),
                price: offer.and_then(|o| o.get("price")).and_then(Value::as_f64),
                currency: offer.and_then(|o| o.get("priceCurrency")).and_then(Value::as_str).map(str::to_string),
            });
        }
    }
    out
}

/// Does the page look like a (possibly empty) search result page?
fn is_result_page(html: &str, flight: &str) -> bool {
    flight.contains("\"totalHitCount\"") || flight.contains("viewSearchResults") || html.contains("totalHitCount")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH_5600X: &str = include_str!("../tests/fixtures/search_gb_5600x.html");
    const SEARCH_3070: &str = include_str!("../tests/fixtures/search_gb_3070trio_any.html");
    const SEARCH_MPN: &str = include_str!("../tests/fixtures/search_gb_mpn_CMK16GX4M2B3200C16.html");
    const SEARCH_SE: &str = include_str!("../tests/fixtures/search_se_5600x.html");
    const CHALLENGE: &str = include_str!("../tests/fixtures/challenge_ledenicheur_fr.html");

    #[test]
    fn five_six_hundred_x_cards() {
        let cards = parse_search_page(SEARCH_5600X).expect("cards");
        assert!(cards.len() >= 4, "{cards:?}");
        let first = &cards[0];
        assert_eq!(first.id, 5588360);
        assert_eq!(first.title, "AMD Ryzen 5 5600X 3.7GHz Socket AM4 Box");
        assert_eq!(
            first.image_url.as_deref(),
            Some("https://media.pji.nu/d95598fb-f144-4231-97d1-476325bfd22e.webp?height=280&width=280")
        );
        assert_eq!(first.price, Some(123.99));
        let ids: Vec<u64> = cards.iter().take(4).map(|c| c.id).collect();
        assert_eq!(ids, vec![5588360, 5981131, 5659995, 15829196]);
        let mpk = cards.iter().find(|c| c.id == 5981131).expect("MPK");
        assert!(mpk.title.ends_with("MPK"));
        assert_eq!(mpk.price, Some(231.4));
        let mut seen = std::collections::HashSet::new();
        assert!(cards.iter().all(|c| seen.insert(c.id)), "an id appears twice");
    }

    #[test]
    fn discontinued_products_have_cards_without_price() {
        let cards = parse_search_page(SEARCH_3070).expect("cards");
        let trio = cards.iter().find(|c| c.id == 5509021).expect("MSI Gaming X Trio");
        assert_eq!(trio.title, "MSI GeForce RTX 3070 Gaming X Trio 8GB");
        assert_eq!(trio.price, None);
        assert!(trio.image_url.as_deref().is_some_and(|u| u.starts_with("https://media.pji.nu/")));
        assert!(cards.iter().any(|c| c.id == 5776520));
    }

    #[test]
    fn part_number_search_finds_exactly_the_product() {
        let cards = parse_search_page(SEARCH_MPN).expect("cards");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, 3294850);
        assert!(cards[0].title.contains("CMK16GX4M2B3200C16"));
    }

    #[test]
    fn swedish_cards() {
        let cards = parse_search_page(SEARCH_SE).expect("cards");
        let boxed = cards.iter().find(|c| c.id == 5588360).expect("Box");
        assert!(boxed.title.contains("Ryzen 5 5600X"));
        assert!(boxed.price.is_some_and(|p| p > 1000.0), "{boxed:?}");
        assert_eq!(cards[0].id, 5659995, "page order is kept");
    }

    #[test]
    fn no_hits_is_an_empty_list_not_an_error() {
        // Shape of a result page without hits: no cards, the result data says so.
        let html = r#"<html><body><script>self.__next_f.push([1,"d:{\"totalHitCount\":{\"count\":0,\"orMore\":false}}"])</script></body></html>"#;
        assert_eq!(parse_search_page(html).expect("ok"), Vec::new());
    }

    #[test]
    fn other_pages_are_parse_errors() {
        assert!(matches!(
            parse_search_page("<html><body>Just a moment...</body></html>"),
            Err(ProviderError::Parse(_))
        ));
        assert!(matches!(parse_search_page(""), Err(ProviderError::Parse(_))));
        // The Cloudflare challenge of ledenicheur.fr is not a result page either.
        assert!(matches!(parse_search_page(CHALLENGE), Err(ProviderError::Parse(_))));
    }

    #[test]
    fn item_list_is_the_fallback_when_cards_are_missing() {
        let html = r#"<script async="" type="application/ld+json">{"@context":"https://schema.org","@type":"ItemList","itemListElement":[
            {"@type":"ListItem","position":1,"item":{"@type":"Product","@id":"https://pricespy.co.uk/product.php?p=77","name":"Thing &amp; Co","image":"https://media.pji.nu/x.webp?height=280\u0026width=280","offers":{"@type":"Offer","price":12.5,"priceCurrency":"GBP"}}}]}</script>"#;
        let cards = parse_search_page(html).expect("cards");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].id, 77);
        assert_eq!(cards[0].title, "Thing & Co");
        assert_eq!(cards[0].price, Some(12.5));
        assert_eq!(cards[0].currency.as_deref(), Some("GBP"));
    }
}
