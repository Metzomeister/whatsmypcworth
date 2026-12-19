//! The operating system's region setting (what the user chose, not where the machine is).

use crate::ip::accept_country;
use wmpcw_model::Country;

/// See [`crate::system_country`].
pub(crate) fn system_country() -> Option<Country> {
    #[cfg(windows)]
    {
        windows_region()
    }
    #[cfg(not(windows))]
    {
        let get = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        // POSIX precedence: LC_ALL beats LC_MESSAGES beats LANG; the first non-empty one decides.
        let value = get("LC_ALL").or_else(|| get("LC_MESSAGES")).or_else(|| get("LANG"))?;
        country_from_locale_name(&value)
    }
}

/// `GetUserDefaultGeoName` ("DE"; sometimes a numeric UN M.49 code, which is rejected), then the
/// region subtag of `GetUserDefaultLocaleName` ("de-DE").
#[cfg(windows)]
fn windows_region() -> Option<Country> {
    use windows_sys::Win32::Globalization::{GetUserDefaultGeoName, GetUserDefaultLocaleName};

    /// `LOCALE_NAME_MAX_LENGTH` (including the terminating NUL).
    const LOCALE_NAME_MAX_LENGTH: usize = 85;

    fn to_string(buf: &[u16], written: i32) -> Option<String> {
        // `written` counts the terminating NUL; 0 means failure.
        let len = usize::try_from(written).ok()?.checked_sub(1)?;
        Some(String::from_utf16_lossy(buf.get(..len)?))
    }

    let mut geo = [0u16; 16];
    // SAFETY: `geo` is a valid, writable buffer of exactly the length (in UTF-16 units) passed along.
    let n = unsafe { GetUserDefaultGeoName(geo.as_mut_ptr(), geo.len() as i32) };
    if let Some(country) = to_string(&geo, n).as_deref().and_then(accept_country) {
        return Some(country);
    }

    let mut locale = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: `locale` is a valid, writable buffer of exactly the length (in UTF-16 units) passed along.
    let n = unsafe { GetUserDefaultLocaleName(locale.as_mut_ptr(), locale.len() as i32) };
    to_string(&locale, n).as_deref().and_then(country_from_locale_name)
}

/// Region of a locale name: `de-DE` and `zh-Hans-CN` (BCP 47), `de_DE.UTF-8` and `sr_RS@latin`
/// (POSIX). `None` for names without a region (`en`, `C`, `POSIX`, `zh-Hans`), for numeric regions
/// (`es-419`) and for two-letter subtags that are not in the region position (`en-u-ca-gregory`).
pub(crate) fn country_from_locale_name(name: &str) -> Option<Country> {
    let name = name.trim();
    // Drop ".charset" and "@modifier" of POSIX names.
    let name = name.split(['.', '@']).next().unwrap_or(name);
    // BCP 47 order: language, optional four-letter script, then the region. Only that position counts:
    // later two-letter subtags are extensions or variants ("u-ca", "x-..."), not countries.
    let mut parts = name.split(['-', '_']).skip(1).peekable();
    if parts.peek().is_some_and(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic())) {
        parts.next();
    }
    parts.next().filter(|p| p.len() == 2).and_then(accept_country)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_names() {
        assert_eq!(country_from_locale_name("de-DE"), Some(Country::DE));
        assert_eq!(country_from_locale_name("en-US"), Some(Country::US));
        assert_eq!(country_from_locale_name("zh-Hans-CN"), Some(Country::CN));
        assert_eq!(country_from_locale_name("de_AT.UTF-8"), Some(Country::AT));
        assert_eq!(country_from_locale_name("en_GB@euro"), Some(Country::GB));
        assert_eq!(country_from_locale_name("sr-Latn-RS"), Country::parse("RS"));
    }

    #[test]
    fn locale_names_without_region() {
        assert_eq!(country_from_locale_name("en"), None);
        assert_eq!(country_from_locale_name("C"), None);
        assert_eq!(country_from_locale_name("POSIX"), None);
        assert_eq!(country_from_locale_name("C.UTF-8"), None);
        assert_eq!(country_from_locale_name("es-419"), None);
        assert_eq!(country_from_locale_name(""), None);
        // A region that is only a pseudo code is no country.
        assert_eq!(country_from_locale_name("en-XX"), None);
        // Two-letter subtags outside the region position are extensions or variants, not countries.
        assert_eq!(country_from_locale_name("en-u-ca-gregory"), None);
        assert_eq!(country_from_locale_name("zh-Hans"), None);
        assert_eq!(country_from_locale_name("de-1996-fo"), None);
        // Windows sort-order suffix and BCP 47 extensions after a real region.
        assert_eq!(country_from_locale_name("de-DE_phoneb"), Some(Country::DE));
        assert_eq!(country_from_locale_name("th-TH-u-nu-thai"), Country::parse("TH"));
        assert_eq!(country_from_locale_name("fil_PH.UTF-8"), Country::parse("PH"));
    }

    #[test]
    fn system_country_does_not_panic() {
        // The answer depends on the machine; it only has to be a sane two-letter code if present.
        if let Some(c) = system_country() {
            assert_eq!(c.code().len(), 2);
        }
    }
}
