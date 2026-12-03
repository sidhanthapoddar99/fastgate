use fastgate_segment::seal::CASE;

use crate::{CaseId, Error};

/// A 64-byte case row: ID, class unit, flags, credited Unix time, then reserved zero bytes.
pub(crate) struct Record<'a>(&'a [u8; CASE]);

impl<'a> Record<'a> {
    pub(crate) const fn new(bytes: &'a [u8; CASE]) -> Self {
        Self(bytes)
    }

    pub(crate) fn encode(id: CaseId, class: u32, pass: Option<u64>) -> [u8; CASE] {
        let mut row = [0u8; CASE];
        let (stored_id, fields) = row.split_at_mut(32);
        stored_id.copy_from_slice(&id.0);
        let (class_bytes, rest) = fields.split_at_mut(4);
        class_bytes.copy_from_slice(&class.to_le_bytes());
        if let Some(time) = pass {
            rest[0] = 1;
            rest[4..12].copy_from_slice(&time.to_le_bytes());
        }
        row
    }

    pub(crate) fn id(&self) -> CaseId {
        CaseId(*self.0.first_chunk::<32>().expect("fixed case ID field"))
    }

    pub(crate) fn class(&self) -> u32 {
        u32::from_le_bytes(*self.0[32..].first_chunk::<4>().expect("fixed class field"))
    }

    pub(crate) fn time(&self) -> u64 {
        u64::from_le_bytes(*self.0[40..].first_chunk::<8>().expect("fixed time field"))
    }

    pub(crate) fn validate(&self, units: u32) -> Result<(), Error> {
        if self.class() >= units {
            return Err(Error::Malformed("a case names a class outside the units"));
        }
        let flag = self.0[36];
        if flag > 1
            || (flag == 1) != (self.time() != 0)
            || self.0[37..40] != [0; 3]
            || self.0[48..] != [0; 16]
        {
            return Err(Error::Malformed("a case has an invalid pass flag or time"));
        }
        Ok(())
    }
}
