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
    let mut last = String::new();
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
            if name <= last {
                return Err(OUT_OF_ORDER.to_owned());
            }
            if harmful {
                break;
            }
        }
        last = name;
        if harmful && malware != Malware::Take {
            continue;
        }
        let mut bytes = Vec::new();
        (entry.take(LONGEST_RECORD).read_to_end(&mut bytes))
            .map_err(|e| format!("{last} could not be read: {e}"))?;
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

/// Said by [`read`] when it cannot stop early.
pub(crate) const OUT_OF_ORDER: &str = "the list's records are not in order";

/// Whether the end of a zip names malware records alone. The directory at a zip's end lists its
/// entries in their own order.
pub(crate) fn ends_in_malware(end: &[u8]) -> bool {
    const ENTRY: &[u8] = b"PK\x01\x02";
    const NAME_AT: usize = 46;
    let mut names = (end.windows(ENTRY.len()).enumerate())
        .filter(|(_, bytes)| *bytes == ENTRY)
        .filter_map(|(at, _)| end.get(at + NAME_AT..))
        .peekable();
    names.peek().is_some() && names.all(|name| name.starts_with(MALWARE.as_bytes()))
}
