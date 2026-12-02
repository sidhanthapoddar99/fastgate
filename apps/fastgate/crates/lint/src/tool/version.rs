//! Each tool's version record, read exactly. The output of `--version` must be the one line the
//! tool prints, so a wrapper's banner, or a second version beside the tool's, is refused rather
//! than taken for the tool's own.

use super::Tool;

/// The version in `output`, or why there is none: the only non-empty line must be the tool's own
/// record, `ruff 0.17.6`, `mypy 2.4.1 (compiled: yes)`, `Version: 1.95.0` (oxlint and oxfmt) or
/// `Version 7.0.2` (tsc).
pub fn version_in(tool: Tool, output: &str) -> Result<String, String> {
    let lines: Vec<&str> = output.lines().filter(|l| !l.is_empty()).collect();
    let [line] = lines.as_slice() else {
        return Err(format!("{} lines where the tool prints one", lines.len()));
    };
    let rest = match tool {
        Tool::Ruff => line.strip_prefix("ruff "),
        Tool::Ty => line.strip_prefix("ty "),
        Tool::Mypy => line.strip_prefix("mypy ").map(|r| {
            r.strip_suffix(" (compiled: yes)")
                .or_else(|| r.strip_suffix(" (compiled: no)"))
                .unwrap_or(r)
        }),
        Tool::Oxlint | Tool::Oxfmt => line.strip_prefix("Version: "),
        Tool::Tsc => line.strip_prefix("Version "),
        Tool::Clippy | Tool::Rustfmt => {
            let record = line
                .strip_prefix(tool.name())
                .and_then(|line| line.strip_prefix(' '));
            record.and_then(|record| {
                let (version, build) = record.split_once(" (")?;
                let build = build.strip_suffix(')')?;
                let (hash, date) = build.split_once(' ')?;
                (hash.len() >= 7
                    && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    && date.len() == 10
                    && date.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
                .then_some(version)
            })
        }
    };
    match rest.filter(|v| is_version(v)) {
        Some(v) => Ok(v.to_owned()),
        None => Err(format!("the line is not {}'s version record", tool.name())),
    }
}

/// Digits and dots, starting with a digit, with an optional `-` or `+` suffix of letters, digits
/// and dots, such as `0.17.6` or `1.2.0-rc.1`.
pub(crate) fn is_version(v: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_prints_its_version_its_own_way() {
        assert_eq!(version_in(Tool::Ruff, "ruff 0.17.6\n"), Ok("0.17.6".into()));
        assert_eq!(
            version_in(Tool::Mypy, "mypy 2.4.1 (compiled: yes)\n"),
            Ok("2.4.1".into())
        );
        assert_eq!(
            version_in(Tool::Oxlint, "Version: 1.95.0\n\n"),
            Ok("1.95.0".into())
        );
        assert_eq!(version_in(Tool::Tsc, "Version 7.0.2"), Ok("7.0.2".into()));
        assert_eq!(
            version_in(Tool::Oxfmt, "Version: 1.2.0-rc.1"),
            Ok("1.2.0-rc.1".into())
        );
    }

    #[test]
    fn a_banner_another_version_or_a_bare_number_is_refused() {
        assert!(version_in(Tool::Ruff, "0.17.6 wrapper\nruff 0.11.0\n").is_err());
        assert!(version_in(Tool::Ruff, "0.17.6\n").is_err());
        assert!(version_in(Tool::Oxlint, "Version: 1.95.0 (bun 1.3)").is_err());
        assert!(version_in(Tool::Tsc, "").is_err());
    }
}
