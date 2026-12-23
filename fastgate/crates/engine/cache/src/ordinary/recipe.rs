use crate::key::feed;
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::{ffi::OsStr, path::Path};

/// The digest of `text`, in which a path of the checkout at `root` counts alike in every worktree,
/// as it does in a key.
pub fn text_digest(text: &str, root: &Path) -> String {
    let mut hash = Sha256::new();
    value(&mut hash, b"value", OsStr::new(text), root);
    hex::encode(hash.finalize())
}

pub(super) fn value(hash: &mut Sha256, field: &[u8], value: &OsStr, root: &Path) {
    let bytes = value.as_encoded_bytes();
    let prefix = root.as_os_str().as_encoded_bytes();
    if prefix.len() < 2 {
        feed(hash, field, bytes);
        return;
    }

    let mut start = 0;
    for (index, window) in bytes.windows(prefix.len()).enumerate() {
        if index < start || window != prefix || !path_boundary(bytes, index, prefix.len()) {
            continue;
        }
        feed(hash, field, &bytes[start..index]);
        feed(hash, b"worktree root reference", b"");
        start = index + prefix.len();
    }
    feed(hash, field, &bytes[start..]);
}

// Covers absolute operands, PATH entries, option values and quoted paths in command settings, and
// each of several words that a zero byte joins.
// A sibling path that merely starts with the same string retains its literal spelling.
fn path_boundary(bytes: &[u8], start: usize, length: usize) -> bool {
    let separator = |byte: u8| {
        byte.is_ascii_whitespace()
            || matches!(byte, b'\0' | b':' | b'=' | b'\'' | b'"' | b',')
            || (cfg!(windows) && byte == b';')
    };
    (start == 0 || separator(bytes[start - 1]))
        && bytes.get(start + length).is_none_or(|byte| {
            *byte == b'/' || (cfg!(windows) && *byte == b'\\') || separator(*byte)
        })
}
