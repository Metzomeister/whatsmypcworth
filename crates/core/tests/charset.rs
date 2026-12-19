//! `Response::text` / `text_as` on real pages in legacy charsets.

mod support;

use bytes::Bytes;
use std::time::SystemTime;
use support::fixture;
use wmpcw_core::Response;

fn response(content_type: Option<&str>, body: Vec<u8>) -> Response {
    Response {
        status: 200,
        url: "https://example.test/".into(),
        headers: content_type.map(|ct| vec![("content-type".to_string(), ct.to_string())]).unwrap_or_default(),
        body: Bytes::from(body),
        from_cache: false,
        fetched_at: SystemTime::now(),
    }
}

const ZOL_TITLE: &str = "【AMD Ryzen 5 5600X】报价_参数_图片_论坛_AMD AMD 锐龙5 5600X CPU报价-ZOL中关村在线";

#[test]
fn gbk_by_header_and_by_meta() {
    // zol.com.cn answers `Content-Type: text/html; charset=GBK` and declares GBK in a meta tag.
    let page = fixture("charset_zol.gbk.html");
    let by_header = response(Some("text/html; charset=GBK"), page.clone());
    assert_eq!(by_header.charset().1, "header");
    assert!(by_header.text().contains(ZOL_TITLE));
    let by_meta = response(Some("text/html"), page.clone());
    assert_eq!(by_meta.charset(), (encoding_rs::GBK, "meta"));
    assert!(by_meta.text().contains(ZOL_TITLE));
    assert!(response(None, page.clone()).text_as("gb18030").contains(ZOL_TITLE));
    // Read as UTF-8 it is garbage.
    assert!(!response(Some("text/html; charset=utf-8"), page).text().contains("报价"));
}

#[test]
fn shift_jis_by_meta_only() {
    // kakaku.com sends `Content-Type: text/html` without charset; the page says `<meta charset="Shift_JIS">`.
    let r = response(Some("text/html"), fixture("charset_kakaku.sjis.html"));
    assert_eq!(r.charset(), (encoding_rs::SHIFT_JIS, "meta"));
    let text = r.text();
    assert!(text.contains("<title>AMD Ryzen 5 5600X BOX 価格比較 - 価格.com</title>"), "{}", &text[..300]);
    assert!(!text.contains('\u{fffd}'));
    assert!(r.text_as("shift_jis").contains("価格.com"));
}

#[test]
fn euc_kr_by_header_meta_and_label() {
    let page = fixture("charset_synthetic.euckr.html");
    for r in [response(Some("text/html;charset=\"EUC-KR\""), page.clone()), response(None, page.clone())] {
        let text = r.text();
        assert!(text.contains("AMD 라이젠5 5600X 최저가 비교"), "{text}");
        assert!(text.contains("189,000원"));
    }
    assert!(response(Some("text/html; charset=utf-8"), page.clone()).text_as("euc-kr").contains("최저가"));
}

#[test]
fn iso_8859_1_by_header() {
    // geizhals answers `charset=iso-8859-1`; per WHATWG that label means windows-1252 (euro sign at 0x80).
    let r = response(Some("text/html; charset=iso-8859-1"), fixture("charset_synthetic.cp1252.html"));
    let text = r.text();
    assert!(text.contains("Preisvergleich für Grafikkarten"), "{text}");
    assert!(text.contains("Größe: 1.234,56 €"));
    // Without a declaration the bytes are not UTF-8: replacement characters, no panic.
    assert!(response(None, fixture("charset_synthetic.cp1252.html")).text().contains('\u{fffd}'));
}

#[test]
fn bom_wins_over_meta_and_is_removed() {
    let mut utf8 = b"\xef\xbb\xbf<meta charset=\"gbk\">Gr\xc3\xb6\xc3\x9fe".to_vec();
    let r = response(Some("text/html"), utf8.clone());
    assert_eq!(r.charset(), (encoding_rs::UTF_8, "bom"));
    assert_eq!(r.text(), "<meta charset=\"gbk\">Größe");

    let mut utf16 = vec![0xff, 0xfe];
    for unit in "価格 1.234,56 €".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    assert_eq!(response(None, utf16).text(), "価格 1.234,56 €");

    // A header charset is used first; a matching BOM is still removed.
    utf8.truncate(3);
    utf8.extend_from_slice(b"ok");
    assert_eq!(response(Some("text/plain; charset=UTF-8"), utf8).text(), "ok");
}

#[test]
fn meta_after_2_kib_is_ignored_and_utf16_meta_means_utf8() {
    let mut late = vec![b' '; 2100];
    late.extend_from_slice(b"<meta charset=\"shift_jis\">");
    assert_eq!(response(None, late).charset(), (encoding_rs::UTF_8, "default"));
    let r = response(None, "<meta charset=\"utf-16\">Größe".as_bytes().to_vec());
    assert_eq!(r.charset(), (encoding_rs::UTF_8, "meta"));
    assert!(r.text().ends_with("Größe"));
    let xml = response(None, b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>\xe9</a>".to_vec());
    assert_eq!(xml.text(), "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><a>é</a>");
}

#[test]
fn unknown_labels_fall_back_to_utf8() {
    let r = response(Some("text/html; charset=x-unknown-thing"), "Größe".as_bytes().to_vec());
    assert_eq!(r.text(), "Größe");
    assert_eq!(r.text_as("no-such-charset"), "Größe");
    assert_eq!(response(None, b"\xff\xfeA\x00".to_vec()).text_as("utf-8"), "\u{fffd}\u{fffd}A\u{0}");
}
