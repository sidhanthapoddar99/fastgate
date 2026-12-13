//! Systemd uses hyphens in a slice name to encode its ancestry. The rules are plain text, so
//! every platform can read the unit names a record holds.

use sha2::{Digest, Sha256};

/// Maximum systemd unit name length in bytes, excluding the terminating NUL.
pub const MAX_UNIT_BYTES: usize = 255;
const WIDTH: usize = 12;
const ALPHABET: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";

/// One kind byte and 55 bits of the logical or registration identity.
pub fn component(kind: char, identity: &str) -> String {
    let digest = Sha256::digest(identity);
    let bits = u64::from_be_bytes(digest[..8].try_into().expect("SHA-256 prefix"));
    let mut name = String::with_capacity(WIDTH);
    name.push(kind);
    for shift in (0..55).step_by(5) {
        name.push(char::from(ALPHABET[((bits >> shift) & 31) as usize]));
    }
    name
}

pub fn is_component(name: &str, kind: char) -> bool {
    name.len() == WIDTH
        && name
            .strip_prefix(kind)
            .is_some_and(|id| id.bytes().all(|byte| ALPHABET.contains(&byte)))
}

/// Build the unit name for a single level. The caller validates it before submission.
pub fn slice_unit(parent: Option<&str>, component: &str) -> String {
    match parent {
        Some(parent) => format!("{}-{component}.slice", parent.trim_end_matches(".slice")),
        None => format!("{component}.slice"),
    }
}

/// Whether systemd must refuse `unit` for its length. StartTransientUnit checks the name before it
/// builds a job, so no unit by this name can exist, even when the reply to its submission was lost.
pub fn impossible(unit: &str) -> bool {
    unit.len() > MAX_UNIT_BYTES
}

pub fn check(unit: &str, logical: &str) -> Result<(), String> {
    if !impossible(unit) {
        return Ok(());
    }
    Err(format!(
        "cannot start {logical}: slice nesting requires a {}-byte unit name (systemd allows {MAX_UNIT_BYTES})",
        unit.len()
    ))
}

#[cfg(test)]
#[test]
fn fixed_width_slice_names_fit_to_the_computed_depth() {
    assert!(impossible(&"a".repeat(256)) && !impossible(&"a".repeat(255)));
    let maximum_depth = (MAX_UNIT_BYTES + 1 - ".slice".len()) / (WIDTH + 1);
    assert_eq!(maximum_depth, 19);
    let mut parent = None;
    for index in 0..maximum_depth {
        let unit = slice_unit(parent.as_deref(), &component('q', &index.to_string()));
        assert_eq!(check(&unit, "nested run"), Ok(()));
        parent = Some(unit);
    }
    let unit = slice_unit(parent.as_deref(), &component('r', "the named capture"));
    let error = check(&unit, "the named capture").unwrap_err();
    assert!(error.contains("the named capture") && error.contains("255"));
}
