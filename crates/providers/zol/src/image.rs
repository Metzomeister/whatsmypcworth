//! Recognising picture bytes. ZOL's file name extensions are not reliable: a `.png` address
//! was seen serving JPEG bytes (research/china/NOTES.md §1.10), so the bytes decide.

/// The picture format of `bytes` by its signature (`"image/jpeg"`, `"image/png"`,
/// `"image/gif"`, `"image/webp"`), `None` when the bytes are no picture (an HTML error page,
/// an empty body).
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        Some("image/webp")
    } else {
        None
    }
}
