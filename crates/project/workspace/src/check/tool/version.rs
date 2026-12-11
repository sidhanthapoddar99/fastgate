//! The shape of a tool version a unit pins.

/// Digits and dots, starting with a digit, with an optional `-` or `+` suffix of letters, digits
/// and dots, such as `0.17.6` or `1.2.0-rc.1`.
pub fn is_version(v: &str) -> bool {
    if v.len() > 64 {
        return false;
    }
    let (core, suffix) = match v.split_once(['-', '+']) {
        Some((_, "")) => return false,
        Some((core, suffix)) => (core, suffix),
        None => (v, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.')
}
