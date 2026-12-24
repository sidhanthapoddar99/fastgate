//! Numbers of one to ten bytes, and lists of numbers as runs, which is how files that lie in one
//! folder cost a few bytes together and not a few bytes each.

use crate::model::Print;

/// Appends `n` as a LEB128 varint.
pub(crate) fn put(out: &mut Vec<u8>, mut n: u64) {
    while n > 0x7f {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Appends `part` with its length in front.
pub(crate) fn put_sized(out: &mut Vec<u8>, part: &[u8]) {
    put(out, part.len() as u64);
    out.extend_from_slice(part);
}

/// Bytes that are read from the front. Each reading gives `None` when they do not hold what is asked.
#[derive(Clone, Copy)]
pub(crate) struct Bytes<'a>(pub(crate) &'a [u8]);

impl<'a> Bytes<'a> {
    #[inline]
    pub(crate) fn number(&mut self) -> Option<u64> {
        let (&first, rest) = self.0.split_first()?;
        if first < 0x80 {
            self.0 = rest;
            return Some(u64::from(first));
        }
        self.long_number()
    }

    fn long_number(&mut self) -> Option<u64> {
        let mut n = 0u64;
        for (at, &byte) in self.0.iter().enumerate().take(10) {
            n |= u64::from(byte & 0x7f) << (7 * at);
            if byte < 0x80 {
                self.0 = &self.0[at + 1..];
                return Some(n);
            }
        }
        None
    }

    #[inline]
    pub(crate) fn small(&mut self) -> Option<u32> {
        u32::try_from(self.number()?).ok()
    }

    pub(crate) fn byte(&mut self) -> Option<u8> {
        let (&first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(first)
    }

    #[inline]
    pub(crate) fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (part, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(part)
    }

    #[inline]
    pub(crate) fn sized(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.number()?).ok()?;
        self.take(len)
    }

    #[inline]
    pub(crate) fn print(&mut self) -> Option<Print> {
        Some(Print(self.take(16)?.try_into().ok()?))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Appends `list`, which rises with no number twice, as runs: the step from the end of the run
/// before, with its lowest bit saying that the run is longer than one, and then how much longer.
pub(crate) fn put_list(out: &mut Vec<u8>, list: &[u32]) {
    let mut end = 0u64;
    for run in list.chunk_by(|a, b| a + 1 == *b) {
        let start = u64::from(run[0]);
        let long = run.len() > 1;
        put(out, ((start - end) << 1) | u64::from(long));
        if long {
            put(out, run.len() as u64 - 2);
        }
        end = start + run.len() as u64;
    }
}

/// Calls `each` with every number of a list that fills `bytes`.
#[inline]
pub(crate) fn each_in_list(mut bytes: Bytes<'_>, mut each: impl FnMut(u32)) -> Option<()> {
    let mut end = 0u64;
    while !bytes.is_empty() {
        let token = bytes.number()?;
        let start = end.checked_add(token >> 1)?;
        let len = match token & 1 {
            1 => bytes.number()?.checked_add(2)?,
            _ => 1,
        };
        end = start.checked_add(len)?;
        let last = u32::try_from(end - 1).ok()?;
        for n in start as u32..=last {
            each(n);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_every_length_come_back() {
        let numbers = [
            0,
            1,
            127,
            128,
            16_383,
            16_384,
            u64::from(u32::MAX),
            u64::MAX,
        ];
        let mut out = Vec::new();
        numbers.iter().for_each(|&n| put(&mut out, n));
        let mut bytes = Bytes(&out);
        assert_eq!(numbers.map(|_| bytes.number().expect("whole")), numbers);
        assert_eq!(bytes.number(), None, "nothing is left");
        assert_eq!(Bytes(&[0x80; 11]).number(), None, "a number has an end");
        assert_eq!(Bytes(&[0x80]).number(), None, "a number that is cut off");
    }

    #[test]
    fn a_list_comes_back_and_a_folder_of_files_costs_a_few_bytes() {
        let lists: [&[u32]; 6] = [
            &[],
            &[0],
            &[7],
            &[0, 1],
            &[3, 4, 5, 9, 11, 12],
            &[u32::MAX - 1, u32::MAX],
        ];
        for list in lists {
            let (mut out, mut back) = (Vec::new(), Vec::new());
            put_list(&mut out, list);
            each_in_list(Bytes(&out), |n| back.push(n)).expect("whole");
            assert_eq!(back, list);
        }
        let mut out = Vec::new();
        put_list(&mut out, &(5_000..15_000).collect::<Vec<_>>());
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn a_list_past_the_last_number_is_refused() {
        let mut out = Vec::new();
        put_list(&mut out, &[u32::MAX]);
        put(&mut out, 2);
        assert_eq!(each_in_list(Bytes(&out), |_| ()), None);
    }
}
