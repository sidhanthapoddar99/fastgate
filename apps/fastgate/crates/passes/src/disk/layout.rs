//! Every name the store gives a file or a folder, spelled once, and the parsers that tell the
//! store's own names from anything else a folder holds.

use std::fmt::Write as _;

/// The file in the store's folder that names the live generation.
pub(crate) const POINTER: &str = "generation";
/// The file a reset locks, so two resets never both raise the pointer from one value. A look-up and
/// a publish never take it.
pub(crate) const RESET_LOCK: &str = "reset.lock";
/// Reset tokens for selected recipe families. An absent token preserves existing keys.
pub(crate) const TARGET_RESETS: &str = "target-resets";
/// The start of a generation's folder name; its number follows.
pub(crate) const GENERATION_PREFIX: &str = "gen-";
/// Immutable segments, one per publishing writer.
pub(crate) const SEGMENTS: &str = "seg";
/// One seal per checkout.
pub(crate) const SEALS: &str = "seals";
/// One file per refused strong key.
pub(crate) const REFUSED: &str = "refused";
/// One file per quarantined recipe.
pub(crate) const QUARANTINE: &str = "quarantine";
/// One folder per recipe, holding a begin and an end per attempt.
pub(crate) const PENDING: &str = "pending";
/// The folders a generation holds, in the order they are made.
pub(crate) const FOLDERS: [&str; 5] = [SEGMENTS, SEALS, REFUSED, QUARANTINE, PENDING];
/// The folders backup tools skip. The marks are never tagged, because a pass restored from a
/// backup without the refusals written since would be credited again.
pub(crate) const TAGGED: [&str; 2] = [SEGMENTS, SEALS];
pub(crate) const CACHEDIR_TAG: &str = "CACHEDIR.TAG";
pub(crate) const CACHEDIR_BODY: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n\
# This file is a cache directory tag created by fastgate.\n\
# For information about cache directory tags see https://bford.info/cachedir/\n";

const SEGMENT_SUFFIX: &str = ".seg";
const SEAL_SUFFIX: &str = ".seal";
const BEGIN_SUFFIX: &str = ".begin";
const END_SUFFIX: &str = ".end";
/// Digits of a zero-padded time in milliseconds, so names sort by time.
const TIME_DIGITS: usize = 20;
/// Hex digits of a 16-byte ID.
const ID_DIGITS: usize = 32;
pub(crate) const SEGMENT_NAME_BYTES: usize = TIME_DIGITS + 1 + ID_DIGITS + SEGMENT_SUFFIX.len();

pub(crate) fn generation_folder(number: u64) -> String {
    format!("{GENERATION_PREFIX}{number}")
}

/// The number of a generation folder's name, for names the store made: no sign, no leading zero.
pub(crate) fn parse_generation_folder(name: &str) -> Option<u64> {
    let digits = name.strip_prefix(GENERATION_PREFIX)?;
    canonical_number(digits)
}

/// A decimal number written the one way the store writes it.
pub(crate) fn canonical_number(digits: &str) -> Option<u64> {
    let number: u64 = digits.parse().ok()?;
    (number > 0 && number.to_string() == digits).then_some(number)
}

/// A segment's name: its publication time, then its ID, so names sort by time.
pub(crate) fn segment_name(time_ms: u64, id: &[u8; 16]) -> String {
    format!("{time_ms:0TIME_DIGITS$}-{}{SEGMENT_SUFFIX}", hex(id))
}

/// Whether `name` is a segment's name. A temporary file, a tag or anything else is not.
pub(crate) fn is_segment_name(name: &str) -> bool {
    timed(name, SEGMENT_SUFFIX).is_some()
}

/// A seal's file name for a checkout named by `digest`.
pub(crate) fn seal_name(digest: &[u8; 32]) -> String {
    format!("{}{SEAL_SUFFIX}", hex(digest))
}

/// Whether `name` is a seal's file name.
pub(crate) fn is_seal_name(name: &str) -> bool {
    name.strip_suffix(SEAL_SUFFIX)
        .is_some_and(|stem| is_hex(stem, 64))
}

/// An attempt's ID: its start time and a random part.
pub(crate) fn attempt_id(time_ms: u64, random: &[u8; 16]) -> String {
    format!("{time_ms:0TIME_DIGITS$}-{}", hex(random))
}

pub(crate) fn is_attempt_id(id: &str) -> bool {
    timed(id, "").is_some()
}

pub(crate) fn begin_name(id: &str) -> String {
    format!("{id}{BEGIN_SUFFIX}")
}

pub(crate) fn end_name(id: &str) -> String {
    format!("{id}{END_SUFFIX}")
}

/// A mark in an attempt folder: the attempt's ID and whether it is the end. Anything else, such as
/// a temporary file, is no mark.
pub(crate) fn parse_attempt_mark(name: &str) -> Option<(&str, bool)> {
    if let Some(id) = timed(name, BEGIN_SUFFIX) {
        return Some((id, false));
    }
    timed(name, END_SUFFIX).map(|id| (id, true))
}

/// The stem of `name` before `suffix`, when the stem is a time and an ID.
fn timed<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let stem = name.strip_suffix(suffix)?;
    let (time, id) = stem.split_once('-')?;
    let fits = time.len() == TIME_DIGITS && time.bytes().all(|b| b.is_ascii_digit());
    (fits && is_hex(id, ID_DIGITS)).then_some(stem)
}

/// A digest's name in a mark folder.
pub(crate) fn digest_name(digest: &[u8; 32]) -> String {
    hex(digest)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("writing to a string");
    }
    out
}

/// Lower-case hex of exactly `digits` digits, the one way the store writes it.
fn is_hex(text: &str, digits: usize) -> bool {
    text.len() == digits && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_reads_back_only_the_names_it_writes() {
        let segment = segment_name(7, &[0xab; 16]);
        assert!(is_segment_name(&segment));
        assert!(!is_segment_name(&format!(".fg-tmp-1-{segment}")));
        assert!(!is_segment_name(&segment.to_uppercase()));
        assert!(!is_segment_name(CACHEDIR_TAG));
        assert_eq!(seal_name(&[1; 32]), format!("{}.seal", "01".repeat(32)));
        let id = attempt_id(9, &[2; 16]);
        assert_eq!(
            parse_attempt_mark(&begin_name(&id)),
            Some((id.as_str(), false))
        );
        assert_eq!(
            parse_attempt_mark(&end_name(&id)),
            Some((id.as_str(), true))
        );
        assert_eq!(parse_attempt_mark(&format!("{id}.other")), None);
    }

    #[test]
    fn a_generation_folder_has_one_spelling() {
        assert_eq!(parse_generation_folder(&generation_folder(12)), Some(12));
        for odd in ["gen-012", "gen-0", "gen-+1", "gen-", "gen-1x", "generation"] {
            assert_eq!(parse_generation_folder(odd), None, "{odd}");
        }
    }
}
