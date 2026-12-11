//! Platform strings as code units, so a path or an argument that is not Unicode keeps its exact
//! value on every platform.
//!
//! A Unix string is bytes and a Windows string is UTF-16 code units, which may hold a lone
//! surrogate. Either way the units round-trip exactly, so a value built from them is the value read.

use std::ffi::{OsStr, OsString};

/// One code unit of a platform string.
#[cfg(unix)]
pub type Unit = u8;
/// One code unit of a platform string.
#[cfg(windows)]
pub type Unit = u16;

/// A unit that no Unicode string holds on this platform: a byte that never starts or continues
/// UTF-8, or a lone surrogate.
#[cfg(unix)]
pub const NEVER_UNICODE: Unit = 0xFF;
/// A unit that no Unicode string holds on this platform: a byte that never starts or continues
/// UTF-8, or a lone surrogate.
#[cfg(windows)]
pub const NEVER_UNICODE: Unit = 0xD800;

/// The code units of `value`, exactly.
pub fn to_units(value: &OsStr) -> Vec<Unit> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStrExt::as_bytes(value).to_vec();
    #[cfg(windows)]
    return std::os::windows::ffi::OsStrExt::encode_wide(value).collect();
}

/// The platform string these code units spell, exactly.
pub fn from_units(units: &[Unit]) -> OsString {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(units.to_vec());
    #[cfg(windows)]
    return std::os::windows::ffi::OsStringExt::from_wide(units);
}

/// The units that spell ASCII `text`.
#[allow(
    clippy::useless_conversion,
    reason = "a unit is already a byte on Unix and a 16-bit unit on Windows"
)]
pub fn ascii_units(text: &str) -> Vec<Unit> {
    text.bytes().map(Unit::from).collect()
}

/// The ASCII text these units spell, or `None` when one is not ASCII.
#[allow(
    clippy::useless_conversion,
    reason = "a unit is already a byte on Unix and a 16-bit unit on Windows"
)]
pub fn ascii(units: &[Unit]) -> Option<String> {
    units
        .iter()
        .map(|unit| {
            u8::try_from(*unit)
                .ok()
                .filter(u8::is_ascii)
                .map(char::from)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_that_is_not_unicode_round_trips_exactly() {
        let mut units = to_units(OsStr::new("a:b/\u{e9}"));
        units.push(NEVER_UNICODE);
        let value = from_units(&units);
        assert!(value.to_str().is_none(), "{value:?}");
        assert_eq!(to_units(&value), units);
        assert_eq!(ascii(&to_units(OsStr::new("42"))).as_deref(), Some("42"));
        assert_eq!(ascii(&units), None);
    }
}
