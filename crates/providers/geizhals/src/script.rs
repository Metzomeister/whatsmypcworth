//! Small readers for the JavaScript object literals Geizhals inlines into its pages, and for
//! decimal numbers written by its JSON endpoints.
//!
//! The product page carries `product: { id: 2659495, name: '...', offers: [...], ... }`: keys
//! are unquoted, strings are single-quoted with `\u002d`-style escapes, and some values are
//! plain JSON arrays. These helpers split such an object into its top-level fields and decode
//! the values, without a JavaScript engine and without panicking on unexpected input.

/// Splits an object literal (`{ key: value, ... }`, as returned by
/// [`wmpcw_core::extract::balanced_json`]) into its top-level `(key, raw value)` pairs.
///
/// Values are returned as written (trimmed), e.g. `'Intel Core i5\u002d12400F'`, `139.05` or
/// `[{"t":"jpg",...}]`. Nested objects, arrays and strings are skipped as a whole. Returns `None`
/// when the text is not a well-formed object literal.
pub(crate) fn object_fields(obj: &str) -> Option<Vec<(String, &str)>> {
    let b = obj.as_bytes();
    if *b.first()? != b'{' {
        return None;
    }
    let mut i = 1;
    let mut fields = Vec::new();
    loop {
        while b.get(i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            i += 1;
        }
        let c = *b.get(i)?;
        if c == b'}' {
            return Some(fields);
        }
        let key = if c == b'\'' || c == b'"' {
            let end = string_end(b, i)?;
            let raw = obj.get(i..=end)?;
            i = end + 1;
            js_string(raw)?
        } else {
            let start = i;
            while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$') {
                i += 1;
            }
            if i == start {
                return None;
            }
            obj.get(start..i)?.to_string()
        };
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if *b.get(i)? != b':' {
            return None;
        }
        i += 1;
        let start = i;
        i = value_end(b, i)?;
        fields.push((key, obj.get(start..i)?.trim()));
    }
}

/// Index of the `,` or closing bracket that ends the value starting at `i` (depth 0).
fn value_end(b: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    loop {
        match *b.get(i)? {
            b'\'' | b'"' | b'`' => i = string_end(b, i)?,
            b'{' | b'[' | b'(' => depth += 1,
            b'}' | b']' | b')' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            b',' if depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
}

/// Index of the quote that closes the string literal opening at `start`.
fn string_end(b: &[u8], start: usize) -> Option<usize> {
    let quote = *b.get(start)?;
    let mut i = start + 1;
    loop {
        match *b.get(i)? {
            b'\\' => i += 2,
            c if c == quote => return Some(i),
            _ => i += 1,
        }
    }
}

/// Decodes a JavaScript string literal written with single or double quotes
/// (`'AMD Ryzen 5 5600X, 3.70\u002d4.60GHz'` -> `AMD Ryzen 5 5600X, 3.70-4.60GHz`).
///
/// Handles `\n \t \r \b \f \v \0`, `\xHH`, `\uHHHH` (including surrogate pairs), `\u{H..}`,
/// line continuations and escaped punctuation. Returns `None` for anything that is not a
/// complete string literal or contains a broken escape.
pub(crate) fn js_string(raw: &str) -> Option<String> {
    let quote = raw.chars().next().filter(|q| *q == '\'' || *q == '"')?;
    let inner = raw.get(1..)?.strip_suffix(quote)?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            '0' => out.push('\0'),
            '\n' => {}
            '\r' => {
                // `\` CR LF is one line continuation.
                if chars.clone().next() == Some('\n') {
                    chars.next();
                }
            }
            'x' => {
                let code = hex_value(&mut chars, 2)?;
                out.push(char::from_u32(code)?);
            }
            'u' => {
                let code = unicode_escape(&mut chars)?;
                if (0xD800..0xDC00).contains(&code) {
                    // High surrogate: a `\uDC00`-`\uDFFF` low surrogate must follow.
                    let mut look = chars.clone();
                    let low = (look.next() == Some('\\') && look.next() == Some('u'))
                        .then(|| unicode_escape(&mut look))
                        .flatten()
                        .filter(|low| (0xDC00..0xE000).contains(low));
                    match low {
                        Some(low) => {
                            chars = look;
                            out.push(char::from_u32(0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00))?);
                        }
                        None => out.push('\u{fffd}'),
                    }
                } else {
                    out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// Reads `\u` escape digits: four hex digits or `{1-6 hex digits}`.
fn unicode_escape(chars: &mut std::str::Chars<'_>) -> Option<u32> {
    if chars.clone().next() == Some('{') {
        chars.next();
        let mut value: u32 = 0;
        let mut digits = 0;
        loop {
            let c = chars.next()?;
            if c == '}' {
                return (digits > 0).then_some(value);
            }
            value = value.checked_mul(16)?.checked_add(c.to_digit(16)?)?;
            digits += 1;
            if digits > 6 {
                return None;
            }
        }
    }
    hex_value(chars, 4)
}

fn hex_value(chars: &mut std::str::Chars<'_>, digits: usize) -> Option<u32> {
    let mut value = 0u32;
    for _ in 0..digits {
        value = value * 16 + chars.next()?.to_digit(16)?;
    }
    Some(value)
}

/// Converts a decimal number as written in JSON or JavaScript (`279`, `139.05`,
/// `292.617497675084`, `99.4`) into hundredths, rounding half away from zero.
///
/// Works on the text, so no binary floating point is involved. Exponent notation, signs other
/// than a leading `-`, and empty input give `None`.
pub(crate) fn decimal_to_cents(text: &str) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (int_part, frac_part) = digits.split_once('.').unwrap_or((digits, ""));
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.bytes().all(|c| c.is_ascii_digit()) || !frac_part.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut cents: i64 = 0;
    for c in int_part.bytes() {
        cents = cents.checked_mul(10)?.checked_add(i64::from(c - b'0'))?;
    }
    let mut frac = frac_part.bytes();
    for _ in 0..2 {
        let d = frac.next().map_or(0, |c| i64::from(c - b'0'));
        cents = cents.checked_mul(10)?.checked_add(d)?;
    }
    if frac.next().is_some_and(|c| c >= b'5') {
        cents = cents.checked_add(1)?;
    }
    Some(if negative { -cents } else { cents })
}

/// [`decimal_to_cents`] for a JSON value; `None` unless it is a number (or a numeric string).
pub(crate) fn json_cents(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => decimal_to_cents(&n.to_string()),
        serde_json::Value::String(s) => decimal_to_cents(s),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_js_strings() {
        assert_eq!(
            js_string(r"'Intel Core i5\u002d12400F, 2.50\u002d4.40GHz'").unwrap(),
            "Intel Core i5-12400F, 2.50-4.40GHz"
        );
        assert_eq!(js_string(r#"'it\'s \"quoted\" \\ \x41\/'"#).unwrap(), "it's \"quoted\" \\ A/");
        assert_eq!(js_string(r#""double""#).unwrap(), "double");
        assert_eq!(js_string(r"'\uD83D\uDE00 \u{1F600}'").unwrap(), "\u{1F600} \u{1F600}");
        assert_eq!(js_string(r"'\uD83D x'").unwrap(), "\u{fffd} x");
        assert_eq!(js_string("''").unwrap(), "");
        assert!(js_string("'unterminated").is_none());
        assert!(js_string(r"'bad \u12'").is_none());
        assert!(js_string("plain").is_none());
        assert!(js_string("").is_none());
        assert!(js_string("'").is_none());
    }

    #[test]
    fn splits_object_literals() {
        let obj = "{\nid: 2392521,\nname: 'A, B: {c}',\nimages: [{\"u\":\"x,y\"}],\n'quoted key': \"v\",\nnested: {a: [1, 2], b: ')'},\nlast: true,\n}";
        let fields = object_fields(obj).unwrap();
        let keys: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["id", "name", "images", "quoted key", "nested", "last"]);
        assert_eq!(fields[1].1, "'A, B: {c}'");
        assert_eq!(fields[2].1, "[{\"u\":\"x,y\"}]");
        assert_eq!(fields[4].1, "{a: [1, 2], b: ')'}");
        assert_eq!(fields[5].1, "true");
        assert_eq!(object_fields("{}").unwrap().len(), 0);
        assert!(object_fields("{a 1}").is_none());
        assert!(object_fields("{a: 'open").is_none());
        assert!(object_fields("[1]").is_none());
        assert!(object_fields("").is_none());
    }

    #[test]
    fn decimals_become_cents_without_floats() {
        assert_eq!(decimal_to_cents("279"), Some(27_900));
        assert_eq!(decimal_to_cents("139.05"), Some(13_905));
        assert_eq!(decimal_to_cents("99.4"), Some(9_940));
        assert_eq!(decimal_to_cents("292.617497675084"), Some(29_262));
        assert_eq!(decimal_to_cents("118.714"), Some(11_871));
        assert_eq!(decimal_to_cents("0.005"), Some(1));
        assert_eq!(decimal_to_cents("-1.5"), Some(-150));
        assert_eq!(decimal_to_cents(".5"), Some(50));
        assert_eq!(decimal_to_cents(""), None);
        assert_eq!(decimal_to_cents("."), None);
        assert_eq!(decimal_to_cents("1e3"), None);
        assert_eq!(decimal_to_cents("12,5"), None);
        assert_eq!(decimal_to_cents("99999999999999999999"), None);
        assert_eq!(json_cents(&serde_json::json!(260.949999744354)), Some(26_095));
        assert_eq!(json_cents(&serde_json::json!(1490)), Some(149_000));
        assert_eq!(json_cents(&serde_json::Value::Null), None);
    }
}
