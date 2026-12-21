//! Finds the records that changed since the last refresh, in the index OSV writes newest first.

use super::archive::MALWARE;
use std::collections::HashMap;
use std::io::BufRead;

/// More changes than this cost more than the whole list.
const MOST: usize = 500;

/// This many known records in a row end the read. One is not enough, because a record can be
/// published a little after the time it carries.
const KNOWN_IN_A_ROW: usize = 200;

/// What the index says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Changes {
    /// The IDs of the changed records, newest first.
    Few(Vec<String>),
    /// Only the whole list helps.
    TooMany,
}

/// Reads the index until the records it names are the ones `known` holds, by ID with the time of
/// their last change.
pub(crate) fn read(
    index: &mut impl BufRead,
    known: &HashMap<String, String>,
    malware: bool,
) -> Result<Changes, String> {
    let (mut changed, mut empty, mut in_a_row) = (Vec::new(), true, 0);
    for line in index.lines() {
        let line = line.map_err(|e| format!("the index of changes could not be read: {e}"))?;
        let Some((time, id)) = line.trim_end().split_once(',') else {
            return Err(format!("the index of changes holds `{line}`"));
        };
        let time = moment(time);
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_');
        if id.is_empty() || !id.bytes().all(plain) {
            return Err(format!("the index of changes names a record `{id}`"));
        }
        empty = false;
        if id.starts_with(MALWARE) && !malware {
            continue;
        }
        if known.get(id).is_some_and(|known| known == time) {
            in_a_row += 1;
            if in_a_row == KNOWN_IN_A_ROW {
                break;
            }
            continue;
        }
        in_a_row = 0;
        changed.push(id.to_owned());
        if changed.len() > MOST {
            return Ok(Changes::TooMany);
        }
    }
    match empty {
        true => Err("the index of changes is empty".to_owned()),
        false => Ok(Changes::Few(changed)),
    }
}

/// A time without the zeros that end its fraction, because the index leaves them out and a record
/// may not. In this form, a later time is also a later text.
pub(crate) fn moment(time: &str) -> &str {
    let time = time.trim_end_matches('Z');
    let time = time.strip_suffix("+00:00").unwrap_or(time);
    match time.contains('.') {
        true => time.trim_end_matches('0').trim_end_matches('.'),
        false => time,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(count: usize) -> (HashMap<String, String>, String) {
        let ids = (0..count).map(|n| format!("GHSA-{n}"));
        let index = ids.clone().map(|id| format!("2026-01-01T00:00:00Z,{id}\n"));
        let known = ids.map(|id| (id, "2026-01-01T00:00:00".to_owned()));
        (known.collect(), index.collect())
    }

    #[test]
    fn the_changed_records_are_found_past_a_few_known_ones() {
        let (known, rest) = known(400);
        let index = format!(
            "2026-02-02T00:00:00.5Z,GHSA-new\n2026-02-01T00:00:00Z,MAL-1\n\
             2026-01-01T00:00:00Z,GHSA-0\n2025-12-31T00:00:00Z,GHSA-late\n{rest}broken"
        );
        let few = |malware, ids: &[&str]| {
            let ids = ids.iter().map(|id| (*id).to_owned()).collect();
            let read = read(&mut index.as_bytes(), &known, malware).expect("read");
            assert_eq!(read, Changes::Few(ids));
        };
        few(false, &["GHSA-new", "GHSA-late"]);
        few(true, &["GHSA-new", "MAL-1", "GHSA-late"]);
    }

    #[test]
    fn many_changes_ask_for_the_whole_list_and_a_strange_index_is_an_error() {
        let (_, index) = known(MOST + 1);
        let none = HashMap::new();
        let many = read(&mut index.as_bytes(), &none, false).expect("read");
        assert_eq!(many, Changes::TooMany);
        for strange in ["", "one", "2026,../x", "2026,"] {
            assert!(
                read(&mut strange.as_bytes(), &none, false).is_err(),
                "{strange}"
            );
        }
    }

    #[test]
    fn a_time_is_the_same_with_and_without_its_last_zeros() {
        assert_eq!(moment("2026-01-01T00:00:00.120Z"), "2026-01-01T00:00:00.12");
        assert_eq!(moment("2026-01-01T00:00:00.000Z"), "2026-01-01T00:00:00");
        assert_eq!(moment("2026-01-01T00:00:10Z"), "2026-01-01T00:00:10");
        assert_eq!(
            moment("2026-01-01T00:00:10.50+00:00"),
            "2026-01-01T00:00:10.5"
        );
        assert!(moment("2026-01-01T00:00:00.1Z") > moment("2026-01-01T00:00:00Z"));
    }
}
