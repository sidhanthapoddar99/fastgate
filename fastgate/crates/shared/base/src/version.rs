//! Strict `MAJOR.MINOR.PATCH` version parsing shared across config and CLI.

use std::sync::OnceLock;

static RUNNING: OnceLock<String> = OnceLock::new();

/// Says which version of fastgate this process is. The program sets it once, before it does
/// anything else, because only it knows the published version.
pub fn set_running(version: &str) {
    let _ = RUNNING.set(version.to_owned());
}

/// The version of fastgate that this process is; `None` where no program has said it.
pub fn running() -> Option<&'static str> {
    RUNNING.get().map(String::as_str)
}

/// Strict `MAJOR.MINOR.PATCH` version string with no leading zeros.
pub const VERSION_PATTERN: &str = r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$";

/// Parses a strict `MAJOR.MINOR.PATCH` version string into `(major, minor, patch)`.
pub fn parse_semver(text: &str) -> Option<(u64, u64, u64)> {
    let mut fields = text.split('.');
    let major = parse_component(fields.next()?)?;
    let minor = parse_component(fields.next()?)?;
    let patch = parse_component(fields.next()?)?;
    fields.next().is_none().then_some((major, minor, patch))
}

fn parse_component(field: &str) -> Option<u64> {
    if field.is_empty()
        || (field.len() > 1 && field.starts_with('0'))
        || !field.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    field.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strict_semver_and_rejects_leading_zeros() {
        assert_eq!(parse_semver("0.1.214"), Some((0, 1, 214)));
        assert_eq!(parse_semver("0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_semver("10.20.30"), Some((10, 20, 30)));
        assert_eq!(parse_semver("01.2.3"), None);
        assert_eq!(parse_semver("0.01.0"), None);
        assert_eq!(parse_semver("0.2"), None);
        assert_eq!(parse_semver("0.2.0.1"), None);
        assert_eq!(parse_semver("0.2.0-rc1"), None);
        assert_eq!(parse_semver(""), None);
    }
}
