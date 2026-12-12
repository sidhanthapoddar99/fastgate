//! One spelling for a path that a platform can write two ways.
//!
//! On Windows `canonicalize` returns the verbatim form (`\\?\C:\…`), while a path from the user,
//! the environment or a tool has the plain form (`C:\…`). The two forms never compare equal, so
//! every resolved path is kept in the plain form where one exists. Windows also writes `\` between
//! names, while the path glob dialect and Git write `/`. On Unix every helper here returns its
//! input unchanged. A checkout file label is written with `/` on every platform.

use std::borrow::Cow;
use std::io;
use std::path::{Component, Path, PathBuf};

/// `path` with every link resolved, in the plain form where one names the same file.
pub fn canonical(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// `path` without the Windows verbatim prefix where the plain form names the same file. A path
/// with no such form keeps its prefix.
pub fn plain(path: PathBuf) -> PathBuf {
    plain_on(path, cfg!(windows))
}

/// The UTF-8 text of `path` with the platform's separator written as `/`, the separator of the
/// path glob dialect, or `None` for a path that is not UTF-8.
pub fn slashes(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    Some(with_slashes(text, std::path::MAIN_SEPARATOR).into_owned())
}

/// Whether `file` is a checkout file label: names joined by `/`, none of them empty, `.` or `..`,
/// with no NUL, that the platform reads as plain names. Windows also refuses a `\`, which it
/// reads as a separator, and a `:`, which names a drive or a stream.
pub fn checkout_label(file: &str) -> bool {
    label_on(file, cfg!(windows))
}

fn label_on(file: &str, windows: bool) -> bool {
    !file.is_empty()
        && !file.contains('\0')
        && (!windows || !file.contains(['\\', ':']))
        && file
            .split('/')
            .all(|piece| !matches!(piece, "" | "." | ".."))
        && Path::new(file)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn with_slashes(text: &str, separator: char) -> Cow<'_, str> {
    if separator == '/' {
        text.into()
    } else {
        text.replace(separator, "/").into()
    }
}

fn plain_on(path: PathBuf, windows: bool) -> PathBuf {
    if !windows {
        return path;
    }
    let Some(text) = path.to_str() else {
        return path;
    };
    match crate::fs::windows_rules::comparable(text) {
        Cow::Owned(form) if names_survive(&form) => PathBuf::from(form),
        Cow::Borrowed(form) if form != text && names_survive(form) => PathBuf::from(form),
        _ => path,
    }
}

/// Whether Windows reads every name of a plain path as written. It drops a trailing dot or space
/// and reads a device name such as `NUL` or `com1.txt` as the device, but a verbatim path keeps
/// both as ordinary names, so such a path has no plain form.
fn names_survive(form: &str) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    form.split('\\').skip(1).all(|name| {
        let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
        let numbered = matches!(stem.as_bytes(), [a, b, c, digit]
            if digit.is_ascii_digit()
                && ([*a, *b, *c].eq_ignore_ascii_case(b"COM")
                    || [*a, *b, *c].eq_ignore_ascii_case(b"LPT")));
        !name.ends_with(['.', ' '])
            && !numbered
            && !DEVICES
                .iter()
                .any(|device| stem.eq_ignore_ascii_case(device))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_windows(text: &str) -> String {
        plain_on(PathBuf::from(text), true)
            .to_str()
            .expect("UTF-8")
            .to_owned()
    }

    #[test]
    fn a_verbatim_drive_or_share_path_takes_its_plain_form_on_windows() {
        assert_eq!(plain_windows(r"\\?\C:\fg\home"), r"C:\fg\home");
        assert_eq!(plain_windows(r"\\?\UNC\host\share\x"), r"\\host\share\x");
        assert_eq!(plain_windows(r"C:\fg\home"), r"C:\fg\home");
    }

    #[test]
    fn a_verbatim_path_whose_names_windows_would_rewrite_keeps_its_prefix() {
        for kept in [
            r"\\?\Volume{0b1c}\x",
            r"\\?\C:\fg\nul",
            r"\\?\C:\fg\Com1.txt",
            r"\\?\C:\fg\aux .log",
            r"\\?\C:\fg\name.",
            r"\\?\C:\fg\name ",
        ] {
            assert_eq!(plain_windows(kept), kept);
        }
        assert_eq!(plain_windows(r"\\?\C:\fg\com10"), r"C:\fg\com10");
        assert_eq!(plain_windows(r"\\?\C:\fg\console"), r"C:\fg\console");
    }

    #[test]
    fn a_checkout_label_is_plain_names_joined_by_slashes() {
        for label in ["a.spec", "cases/example.spec", "x/y/z"] {
            assert!(checkout_label(label), "{label}");
        }
        for not in [
            "", "/abs", "a//b", "a/", "./a", "a/./b", "a/../b", "..", "a\0b",
        ] {
            assert!(!checkout_label(not), "{not:?}");
        }
    }

    #[test]
    fn a_windows_checkout_label_excludes_native_separators_and_stream_names() {
        assert!(label_on("cases/example.spec", true));
        assert!(!label_on(r"cases\example.spec", true));
        assert!(!label_on("cases/example.spec:other", true));
        assert!(label_on("cases/example.spec:other", false));
    }

    #[test]
    fn outside_windows_a_path_is_never_rewritten() {
        let path = PathBuf::from(r"\\?\C:\x");
        assert_eq!(plain_on(path.clone(), false), path);
        assert_eq!(plain(PathBuf::from("/a/b")), PathBuf::from("/a/b"));
    }

    #[test]
    fn the_platform_separator_is_written_as_a_slash() {
        assert_eq!(with_slashes(r"logs\dev\**", '\\'), "logs/dev/**");
        assert_eq!(with_slashes(r"C:\p\gen/**", '\\'), "C:/p/gen/**");
        assert_eq!(with_slashes(r"a\*b", '/'), r"a\*b");
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_path_is_resolved_and_spelled_as_before() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(
            canonical(dir.path()).expect("resolves"),
            dir.path().canonicalize().expect("resolves")
        );
        assert_eq!(slashes(Path::new("/a/b\\c")).as_deref(), Some("/a/b\\c"));
    }
}
