//! Reads one language's whole list, a zip of one JSON file per record, while it downloads.

use super::fetch::Answer;
use super::record::Advisory;
use crate::language::Language;
use std::io::Read;
use zip::read::read_zipfile_from_stream;

/// No record is near this long, so a longer one is a broken file.
const LONGEST_RECORD: u64 = 64 << 20;

/// What every record of malware is named.
pub(crate) const MALWARE: &str = "MAL-";

/// The records of one zip.
#[derive(Debug, Default)]
pub(crate) struct Records {
    pub(crate) advisories: Vec<Advisory>,
    /// Entries that are no record this program reads.
    pub(crate) unread: usize,
}

/// Which malware records to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Malware {
    Take,
    Leave,
    /// Every one of them comes after every other record, so the read ends at the first.
    LeaveAndStop,
}

/// Reads every record. The zip checks each one against its CRC-32, and a download that ended early
/// is an error, because the zip's own directory never came.
pub(crate) fn read(
    language: Language,
    answer: &mut Answer,
    malware: Malware,
) -> Result<Records, String> {
    let mut records = Records::default();
    loop {
        let entry = read_zipfile_from_stream(&mut answer.body);
        let Some(entry) = entry.map_err(|e| format!("the list could not be read: {e}"))? else {
            break;
        };
        let name = entry
            .name()
            .map_err(|e| format!("the list holds a bad name: {e}"))?;
        let name = name.into_owned();
        let harmful = name.starts_with(MALWARE);
        if harmful && malware == Malware::LeaveAndStop {
            break;
        }
        if harmful && malware != Malware::Take {
            continue;
        }
        let mut bytes = Vec::new();
        // One byte more, so the read comes to the entry's end, where its CRC is checked.
        (entry.take(LONGEST_RECORD + 1).read_to_end(&mut bytes))
            .map_err(|e| format!("{name} could not be read: {e}"))?;
        if bytes.len() as u64 > LONGEST_RECORD {
            return Err(format!("{name} is too long for a record"));
        }
        match Advisory::read(language, &bytes) {
            Ok(advisory) => records.advisories.push(advisory),
            Err(_) => records.unread += 1,
        }
    }
    match records.advisories.is_empty() {
        true => Err("the list holds no record this fastgate can read".to_owned()),
        false => Ok(records),
    }
}

/// Where a zip's directory is: its first byte and its length, from the zip's last bytes. `None` when
/// they do not say, as in a zip of more than 4 GB.
pub(crate) fn directory(end: &[u8]) -> Option<(u32, u32)> {
    const LAST: &[u8] = b"PK\x05\x06";
    let at = end.windows(LAST.len()).rposition(|bytes| bytes == LAST)?;
    let number = |from: usize| {
        let bytes = end.get(at + from..at + from + 4)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    };
    let (size, start) = (number(12)?, number(16)?);
    (size != u32::MAX && start != u32::MAX && size > 0).then_some((start, size))
}

/// Whether every malware record comes after every other one, by a zip's whole directory of `size`
/// bytes. It says so only where the zip holds its entries in the order of that directory.
pub(crate) fn malware_comes_last(directory: &mut impl Read, size: u32) -> std::io::Result<bool> {
    const ENTRY: &[u8] = b"PK\x01\x02";
    let (mut left, mut harmful) = (u64::from(size), false);
    let mut before = None;
    while left > 0 {
        let mut head = [0; 46];
        directory.read_exact(&mut head)?;
        let long = |at: usize| u64::from(u16::from_le_bytes([head[at], head[at + 1]]));
        let (name, rest) = (long(28), long(30) + long(32));
        let place = u32::from_le_bytes([head[42], head[43], head[44], head[45]]);
        // One at the largest number has its place elsewhere, so it says nothing here.
        let in_order = before.is_none_or(|before| before < place) && place != u32::MAX;
        if !head.starts_with(ENTRY) || !in_order {
            return Ok(false);
        }
        before = Some(place);
        let mut text = vec![0; usize::try_from(name).unwrap_or_default()];
        directory.read_exact(&mut text)?;
        let skipped = std::io::copy(&mut directory.by_ref().take(rest), &mut std::io::sink())?;
        let Some(after) = left.checked_sub(head.len() as u64 + name + rest) else {
            return Ok(false);
        };
        if skipped != rest {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let one = text.starts_with(MALWARE.as_bytes());
        if harmful && !one {
            return Ok(false);
        }
        harmful |= one;
        left = after;
    }
    Ok(harmful)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory entry of a file that starts at `place`.
    fn entry(name: &str, place: u32) -> Vec<u8> {
        let mut entry = vec![0; 46];
        entry[..4].copy_from_slice(b"PK\x01\x02");
        entry[28] = u8::try_from(name.len()).expect("a short name");
        entry[42..].copy_from_slice(&place.to_le_bytes());
        entry.extend(name.bytes());
        entry
    }

    #[test]
    fn malware_comes_last_only_where_the_files_lie_in_the_directorys_order() {
        let last = |entries: &[Vec<u8>], more: usize| {
            let bytes = entries.concat();
            let size = u32::try_from(bytes.len() + more).expect("a small zip");
            malware_comes_last(&mut &bytes[..], size)
        };
        let (known, harmful) = (entry("GHSA-1.json", 0), entry("MAL-1.json", 90));
        assert!(last(&[known.clone(), harmful.clone()], 0).expect("read"));
        assert!(!last(&[harmful.clone(), known.clone()], 0).expect("read"));
        // The directory names the malware last, and its file lies first.
        let after = entry("GHSA-1.json", 200);
        assert!(!last(&[after, harmful.clone()], 0).expect("read"));
        let elsewhere = entry("MAL-1.json", u32::MAX);
        assert!(!last(&[known.clone(), elsewhere], 0).expect("read"));
        assert!(last(&[known, harmful], 9).is_err(), "it ended early");
    }
}
