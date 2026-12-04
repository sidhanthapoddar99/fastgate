//! The two clocks the reader dates things by: the coarse real-time clock the kernel takes file
//! times from, and this boot's own clock for the memo.

use crate::Refused;
use rustix::time::{ClockId, clock_gettime};
use std::{fs::File, io::Read, sync::OnceLock};

const NANOS: i64 = 1_000_000_000;
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// A sample of `CLOCK_REALTIME_COARSE`, in nanoseconds since the epoch. The kernel sets a file's
/// times from this clock, or from a finer one that is never behind it, so a ctime the clock has
/// passed can never be given again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Coarse(i64);

impl Coarse {
    /// Reads the clock. A time that nanoseconds in an `i64` cannot hold reads as the earliest
    /// time, so it settles nothing.
    pub fn now() -> Self {
        let now = clock_gettime(ClockId::RealtimeCoarse);
        Self(
            now.tv_sec
                .checked_mul(NANOS)
                .and_then(|seconds| seconds.checked_add(now.tv_nsec))
                .unwrap_or(i64::MIN),
        )
    }

    pub fn from_nanos(nanos: i64) -> Self {
        Self(nanos)
    }

    pub fn nanos(self) -> i64 {
        self.0
    }
}

/// A moment on this boot's `CLOCK_BOOTTIME`, which never steps back and keeps counting through
/// suspend. Moments compare only within one boot, because the clock restarts at each boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Moment {
    boot: [u8; 16],
    nanos: u64,
}

impl Moment {
    /// The present moment on this boot.
    pub fn now() -> Result<Self, Refused> {
        let boot = *boot_id()?;
        let now = clock_gettime(ClockId::Boottime);
        let nanos = u64::try_from(now.tv_sec)
            .ok()
            .and_then(|seconds| seconds.checked_mul(NANOS.unsigned_abs()))
            .zip(u64::try_from(now.tv_nsec).ok())
            .and_then(|(seconds, nanos)| seconds.checked_add(nanos))
            .ok_or(Refused::BootUnknown)?;
        Ok(Self { boot, nanos })
    }

    /// Whether this moment came strictly before `later` on the same boot. Moments of two
    /// boots are never ordered.
    pub fn is_before(&self, later: &Moment) -> bool {
        self.boot == later.boot && self.nanos < later.nanos
    }

    pub(crate) fn encode(self) -> [u8; 24] {
        let mut bytes = [0; 24];
        bytes[..16].copy_from_slice(&self.boot);
        bytes[16..].copy_from_slice(&self.nanos.to_le_bytes());
        bytes
    }

    pub(crate) fn decode(bytes: [u8; 24]) -> Self {
        let (boot, nanos) = bytes.split_at(16);
        Self {
            boot: boot.try_into().expect("boot ID has 16 bytes"),
            nanos: u64::from_le_bytes(nanos.try_into().expect("time has eight bytes")),
        }
    }

    #[cfg(test)]
    pub(crate) fn at(boot: [u8; 16], nanos: u64) -> Self {
        Self { boot, nanos }
    }
}

fn boot_id() -> Result<&'static [u8; 16], Refused> {
    static ID: OnceLock<[u8; 16]> = OnceLock::new();
    if let Some(id) = ID.get() {
        return Ok(id);
    }
    let mut text = Vec::new();
    File::open(BOOT_ID)
        .and_then(|file| file.take(64).read_to_end(&mut text))
        .map_err(|_| Refused::BootUnknown)?;
    let id = parse_boot_id(&text).ok_or(Refused::BootUnknown)?;
    Ok(ID.get_or_init(|| id))
}

/// The 16 bytes of a boot ID written as a UUID, `8-4-4-4-12` hexadecimal digits and a newline.
fn parse_boot_id(text: &[u8]) -> Option<[u8; 16]> {
    let text = text.strip_suffix(b"\n").unwrap_or(text);
    if text.len() != 36 || [8, 13, 18, 23].iter().any(|&at| text[at] != b'-') {
        return None;
    }
    let digits: Vec<u8> = text.iter().copied().filter(|b| *b != b'-').collect();
    let (pairs, _) = digits.as_chunks::<2>();
    let mut id = [0; 16];
    for (byte, pair) in id.iter_mut().zip(pairs) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_boot_id_parses_only_in_its_own_form() {
        let id = parse_boot_id(b"0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0\n").unwrap();
        assert_eq!(id[0], 0x0f);
        assert_eq!(id[15], 0xf0);
        for bad in [
            &b"0f1e2d3c4b5a69788796a5b4c3d2e1f0"[..],
            b"0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1fg",
            b"0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f",
            b"",
        ] {
            assert_eq!(parse_boot_id(bad), None);
        }
    }

    #[test]
    fn moments_order_only_within_one_boot() {
        let early = Moment::at([1; 16], 10);
        let late = Moment::at([1; 16], 11);
        assert!(early.is_before(&late));
        assert!(!late.is_before(&early));
        assert!(!early.is_before(&early));
        assert!(!early.is_before(&Moment::at([2; 16], 11)));
    }

    #[test]
    fn this_boot_has_an_id_and_its_clock_moves_forward() {
        let first = Moment::now().unwrap();
        let second = Moment::now().unwrap();
        assert!(!second.is_before(&first));
        assert!(Coarse::now().nanos() > 0);
    }
}
