//! Reuse the digest of the exact executable inode Linux has open for this process.

mod stamp;

use fastgate_store::{Home, store::engine as memo};
use rustix::fs::{self, Mode, OFlags};
use rustix::io::Errno;
use rustix::time::{ClockId, clock_gettime};
use sha2::{Digest, Sha256};
use stamp::Stamp;
use std::{
    fs::File,
    io::{self, Read},
    os::fd::AsRawFd,
};

type Hash = [u8; 32];

/// SHA-256 of the current executable. The home memo is only a speedup.
pub fn engine_digest(home: &Home) -> io::Result<Hash> {
    running(home, Memo::Kept)
}

/// [`engine_digest`] for a caller that must write nothing under the home, such as one that credits
/// a stored pass without running. It reads the memo without making any file and keeps no digest it
/// computed, so while the home has none for this image, each call hashes the whole image.
pub fn engine_digest_read_only(home: &Home) -> io::Result<Hash> {
    running(home, Memo::ReadOnly)
}

/// Whether a digest computed for the running image is kept in the home's memo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Memo {
    Kept,
    ReadOnly,
}

fn running(home: &Home, mode: Memo) -> io::Result<Hash> {
    let mut image = File::open("/proc/self/exe")?;
    let observation = Observation::verified(&image);
    digest(&mut image, home, observation, mode, hash)
}

struct Observation {
    stamp: Stamp,
    boot: String,
    began: i64,
}

impl Observation {
    fn verified(image: &File) -> Option<Self> {
        if !stamp::on_ext4(image) || !write_denied(image) {
            return None;
        }
        let stamp = Stamp::read(image)?;
        if !stamp.settled(clock_ns(ClockId::RealtimeCoarse)?) {
            return None;
        }
        Some(Self {
            stamp,
            boot: boot_id()?,
            began: clock_ns(ClockId::Realtime)?,
        })
    }

    fn recheck(&self, image: &File) -> Option<i64> {
        if Stamp::read(image)? != self.stamp {
            return None;
        }
        let coarse = clock_ns(ClockId::RealtimeCoarse)?;
        let now = clock_ns(ClockId::Realtime)?;
        (now >= self.began && self.stamp.settled(coarse)).then_some(now)
    }
}

fn write_denied(image: &File) -> bool {
    let pinned = format!("/proc/self/fd/{}", image.as_raw_fd());
    // A successful probe must leave the image intact. Never truncate or write to the descriptor.
    matches!(
        fs::open(
            pinned,
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty()
        ),
        Err(Errno::TXTBSY),
    )
}

fn digest(
    image: &mut File,
    home: &Home,
    observation: Option<Observation>,
    mode: Memo,
    full: impl FnOnce(&mut File) -> io::Result<Hash>,
) -> io::Result<Hash> {
    let Some(observation) = observation else {
        return full(image);
    };
    let read = match mode {
        Memo::Kept => memo::lookup,
        Memo::ReadOnly => memo::lookup_unchanged,
    };
    let (stamp, boot) = (&observation.stamp.key, &observation.boot);
    if let Some(digest) = read(home, stamp, boot, observation.began)
        && observation.recheck(image).is_some()
    {
        return Ok(digest);
    }
    let digest = full(image)?;
    if mode == Memo::Kept
        && let Some(now) = observation.recheck(image)
    {
        memo::remember(home, stamp, boot, now, &digest);
    }
    Ok(digest)
}

fn hash(image: &mut File) -> io::Result<Hash> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let read = image.read(&mut buffer)?;
        if read == 0 {
            return Ok(digest.finalize().into());
        }
        digest.update(&buffer[..read]);
    }
}

fn clock_ns(clock: ClockId) -> Option<i64> {
    let time = clock_gettime(clock);
    time.tv_sec
        .checked_mul(1_000_000_000)?
        .checked_add(time.tv_nsec)
}

fn boot_id() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let id = id.trim_end();
    let valid = id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    valid.then(|| id.into())
}

#[cfg(test)]
mod tests;
