//! What a label is: a physical path below a root, spelled with plain names only.

use crate::Refused;
use fastgate_tree::forbidden;
use std::{os::unix::ffi::OsStrExt, path::Path};

/// The bytes of `label` once it is known to be a label: empty for the root itself, or plain names
/// joined by single `/`. A label that names a forbidden file is refused before anything else, so
/// no caller can reach one.
pub(crate) fn check(label: &Path) -> Result<&[u8], Refused> {
    if forbidden(label) {
        return Err(Refused::Forbidden);
    }
    let bytes = label.as_os_str().as_bytes();
    let plain = |name: &[u8]| !matches!(name, b"" | b"." | b"..") && !name.contains(&0);
    if bytes.is_empty() || bytes.split(|b| *b == b'/').all(plain) {
        Ok(bytes)
    } else {
        Err(Refused::NotALabel)
    }
}

/// A checked label split into the label of its folder, `None` at the top, and its last name.
/// The root's own empty label has no split.
pub(crate) fn split(label: &[u8]) -> Option<(Option<&[u8]>, &[u8])> {
    if label.is_empty() {
        return None;
    }
    Some(match label.iter().rposition(|b| *b == b'/') {
        Some(at) => (Some(&label[..at]), &label[at + 1..]),
        None => (None, label),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_plain_names_or_nothing() {
        for good in ["", "a", "a/b", "src/.hidden/x.rs", "...", "a b"] {
            assert!(check(Path::new(good)).is_ok(), "{good}");
        }
        for bad in ["/a", "a/", "a//b", "./a", "a/.", "a/../b", "..", "a\0b"] {
            assert_eq!(check(Path::new(bad)), Err(Refused::NotALabel), "{bad}");
        }
        for secret in [".env", "app/.env.local", ".cswap/x", "../.env"] {
            assert_eq!(
                check(Path::new(secret)),
                Err(Refused::Forbidden),
                "{secret}"
            );
        }
    }

    #[test]
    fn a_label_splits_at_its_last_slash() {
        assert_eq!(split(b""), None);
        assert_eq!(split(b"a"), Some((None, &b"a"[..])));
        assert_eq!(split(b"a/b/c"), Some((Some(&b"a/b"[..]), &b"c"[..])));
    }
}
