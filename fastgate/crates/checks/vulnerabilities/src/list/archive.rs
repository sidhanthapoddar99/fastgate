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
        if malware == Malware::LeaveAndStop {
            if harmful {
                break;
            }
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
/// bytes. The zip holds its entries in the order of that directory.
pub(crate) fn malware_comes_last(directory: &mut impl Read, size: u32) -> std::io::Result<bool> {
    const ENTRY: &[u8] = b"PK\x01\x02";
    let (mut left, mut harmful) = (u64::from(size), false);
    while left > 0 {
        let mut head = [0; 46];
        directory.read_exact(&mut head)?;
        let long = |at: usize| u64::from(u16::from_le_bytes([head[at], head[at + 1]]));
        let (name, rest) = (long(28), long(30) + long(32));
        if !head.starts_with(ENTRY) {
            return Ok(false);
        }
        let mut text = Vec::new();
        directory.by_ref().take(name).read_to_end(&mut text)?;
        std::io::copy(&mut directory.by_ref().take(rest), &mut std::io::sink())?;
        let one = text.starts_with(MALWARE.as_bytes());
        if harmful && !one {
            return Ok(false);
        }
        harmful |= one;
        left = left.saturating_sub(head.len() as u64 + name + rest);
    }
    Ok(harmful)
}
