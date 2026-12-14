//! The attempts of one target in one run as a few bytes each, so a run of many thousand cases is
//! one small value in the store and fifty such runs are read in milliseconds.
//!
//! A packed value is one format byte, then the attempts in order of their case's number and then
//! of their own. Each attempt is the step from the case number before it, one byte that says the
//! status and what follows, and the numbers it names. Every number is a LEB128 varint.

use crate::timings::CaseRow;
use std::borrow::Cow;
use std::time::Duration;

const FORMAT: u8 = 1;

/// The statuses that take no room of their own. Any other is written out after the flags.
const STATUSES: [&str; 4] = ["passed", "failed", "not_run", "unjudged"];
const WRITTEN_OUT: u8 = 7;
const STATUS: u8 = 0b0000_0111;
const LATER_ATTEMPT: u8 = 0b0000_1000;
const DURATION: u8 = 0b0001_0000;
const CPU: u8 = 0b0010_0000;
const PEAK: u8 = 0b0100_0000;

/// One attempt of a case, which its number names among its target's cases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Attempt<'a> {
    pub number: u32,
    pub attempt: u32,
    pub status: Cow<'a, str>,
    pub duration_ns: Option<u64>,
    pub cpu_ns: Option<u64>,
    pub peak_bytes: Option<u64>,
}

impl<'a> Attempt<'a> {
    /// `row`, whose case has `number`.
    pub(super) fn of(number: u32, row: &'a CaseRow) -> Self {
        let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        Self {
            number,
            attempt: row.attempt,
            status: Cow::Borrowed(&row.status),
            duration_ns: row.duration.map(ns),
            cpu_ns: row.cpu.map(ns),
            peak_bytes: row.peak_bytes,
        }
    }

    pub(super) fn duration(&self) -> Option<Duration> {
        self.duration_ns.map(Duration::from_nanos)
    }
}

/// Packs `attempts`, which are in order of number and attempt.
pub(super) fn pack(attempts: &[Attempt<'_>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + attempts.len() * 7);
    out.push(FORMAT);
    let mut before = 0;
    for a in attempts {
        put(&mut out, u64::from(a.number - before));
        before = a.number;
        let known = STATUSES.iter().position(|known| *known == a.status);
        let code = known.and_then(|at| u8::try_from(at).ok());
        let flag = |set: bool, flag: u8| if set { flag } else { 0 };
        out.push(
            code.unwrap_or(WRITTEN_OUT)
                | flag(a.attempt != 1, LATER_ATTEMPT)
                | flag(a.duration_ns.is_some(), DURATION)
                | flag(a.cpu_ns.is_some(), CPU)
                | flag(a.peak_bytes.is_some(), PEAK),
        );
        if code.is_none() {
            put(&mut out, a.status.len() as u64);
            out.extend_from_slice(a.status.as_bytes());
        }
        if a.attempt != 1 {
            put(&mut out, u64::from(a.attempt));
        }
        for value in [a.duration_ns, a.cpu_ns, a.peak_bytes]
            .into_iter()
            .flatten()
        {
            put(&mut out, value);
        }
    }
    out
}

/// The attempts of a packed value, or `None` for one this build cannot read, so a damaged value
/// is an error and never a history with other times.
pub(super) fn unpack(packed: &[u8]) -> Option<Vec<Attempt<'_>>> {
    let (&FORMAT, mut rest) = packed.split_first()? else {
        return None;
    };
    let mut out = Vec::with_capacity(rest.len() / 5);
    let mut number = 0u32;
    while !rest.is_empty() {
        number = number.checked_add(take(&mut rest)?.try_into().ok()?)?;
        let (&flags, after) = rest.split_first()?;
        rest = after;
        let status = match flags & STATUS {
            WRITTEN_OUT => {
                let len = usize::try_from(take(&mut rest)?).ok()?;
                let (text, after) = rest.split_at_checked(len)?;
                rest = after;
                std::str::from_utf8(text).ok()?
            }
            code => STATUSES.get(usize::from(code))?,
        };
        let mut given = |flag: u8| match flags & flag {
            0 => Some(None),
            _ => take(&mut rest).map(Some),
        };
        out.push(Attempt {
            number,
            status: Cow::Borrowed(status),
            attempt: given(LATER_ATTEMPT)?.map_or(Some(1), |n| n.try_into().ok())?,
            duration_ns: given(DURATION)?,
            cpu_ns: given(CPU)?,
            peak_bytes: given(PEAK)?,
        });
    }
    Some(out)
}

fn put(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn take(from: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = from.split_first()?;
        *from = rest;
        let bits = u64::from(byte & 0x7f);
        // The tenth byte has room for one bit only.
        if shift == 63 && bits > 1 {
            return None;
        }
        value |= bits << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(number: u32, attempt: u32, status: &str) -> Attempt<'_> {
        Attempt {
            number,
            attempt,
            status: Cow::Borrowed(status),
            duration_ns: None,
            cpu_ns: None,
            peak_bytes: None,
        }
    }

    #[test]
    fn every_attempt_comes_back_as_it_was() {
        let all = [
            attempt(0, 1, "passed"),
            Attempt {
                duration_ns: Some(0),
                ..attempt(1, 1, "failed")
            },
            Attempt {
                duration_ns: Some(1_234_567_890),
                cpu_ns: Some(u64::MAX),
                peak_bytes: Some(128),
                ..attempt(1, 2, "passed")
            },
            attempt(300, 70_000, "not_run"),
            attempt(301, 1, "unjudged"),
            Attempt {
                peak_bytes: Some(1),
                ..attempt(u32::MAX, 1, "a status of a later version")
            },
        ];
        assert_eq!(unpack(&pack(&all)).as_deref(), Some(&all[..]));
        assert_eq!(unpack(&pack(&[])), Some(Vec::new()));
    }

    #[test]
    fn a_passed_case_takes_a_few_bytes() {
        let all: Vec<_> = (0..1_000)
            .map(|number| Attempt {
                duration_ns: Some(3_000_000),
                ..attempt(number, 1, "passed")
            })
            .collect();
        assert!(pack(&all).len() <= 6_001);
    }

    #[test]
    fn a_value_cut_short_or_of_another_format_is_not_read() {
        let packed = pack(&[Attempt {
            duration_ns: Some(1_234_567_890),
            ..attempt(7, 2, "a long word")
        }]);
        for len in 0..packed.len() {
            // One byte is a whole value with no attempt in it.
            assert_eq!(unpack(&packed[..len]).is_none(), len != 1, "{len} bytes");
        }
        assert!(unpack(&[&[FORMAT + 1], &packed[1..]].concat()).is_none());
        assert!(unpack(&[[FORMAT].as_slice(), &[0xff; 11]].concat()).is_none());
    }
}
