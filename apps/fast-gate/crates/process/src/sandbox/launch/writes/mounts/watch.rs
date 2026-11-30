//! Retain the same proc mount stream from authorization through process-tree retirement.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek},
    os::fd::OwnedFd,
};

const BYTE_LIMIT: u64 = 8 << 20;

pub(super) struct MountWatch {
    info: File,
    original: Vec<u8>,
}

impl MountWatch {
    pub(super) fn open(mountinfo: OwnedFd) -> io::Result<Self> {
        if rustix::fs::fstatfs(&mountinfo)?.f_type != rustix::fs::PROC_SUPER_MAGIC {
            return Err(io::Error::other(
                "the prepare did not report a proc mount stream",
            ));
        }
        let mut info = File::from(mountinfo);
        let original = inventory(&mut info)?;
        let mut watch = Self { info, original };
        watch.finish()?;
        Ok(watch)
    }

    pub(super) fn until_exit(&mut self, supervisor: &OwnedFd) -> io::Result<()> {
        let mut fds = [
            PollFd::new(&self.info, PollFlags::PRI),
            PollFd::new(supervisor, PollFlags::IN),
        ];
        loop {
            match poll(&mut fds, None) {
                Ok(_) if !fds[0].revents().is_empty() => return Err(self.changed()),
                Ok(_) if fds[1].revents().contains(PollFlags::IN) => return self.finish(),
                Ok(_) => {
                    return Err(io::Error::other(
                        "the prepare supervisor could not be observed",
                    ));
                }
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(super) fn finish(&mut self) -> io::Result<()> {
        if self.has_event()? {
            return Err(self.changed());
        }
        let current = inventory(&mut self.info)?;
        if self.original != current {
            return Err(MountChanged::between(&self.original, &current));
        }
        if self.has_event()? {
            return Err(self.changed());
        }
        Ok(())
    }

    fn has_event(&self) -> io::Result<bool> {
        let mut fds = [PollFd::new(&self.info, PollFlags::PRI)];
        Ok(poll(&mut fds, Some(&Timespec::default()))? != 0)
    }

    fn changed(&mut self) -> io::Error {
        match inventory(&mut self.info) {
            Ok(current) => MountChanged::between(&self.original, &current),
            Err(why) => io::Error::other(MountChanged(format!("mount diff unavailable: {why}"))),
        }
    }
}

fn inventory(info: &mut File) -> io::Result<Vec<u8>> {
    info.rewind()?;
    let mut bytes = Vec::new();
    info.take(BYTE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() as u64 > BYTE_LIMIT {
        return Err(io::Error::other(
            "the prepare mount inventory was unavailable",
        ));
    }
    Ok(bytes)
}

#[derive(Debug)]
pub(super) struct MountChanged(String);

impl MountChanged {
    pub(super) fn is(error: &io::Error) -> bool {
        Self::detail(error).is_some()
    }

    pub(super) fn detail(error: &io::Error) -> Option<&str> {
        Some(&error.get_ref()?.downcast_ref::<Self>()?.0)
    }

    fn between(before: &[u8], after: &[u8]) -> io::Error {
        let before = rows(before);
        let after = rows(after);
        let mut summary = Vec::new();
        for (&id, &line) in &before {
            if !after.contains_key(id) {
                summary.push(describe("left", line));
            }
        }
        for (&id, &line) in &after {
            match before.get(id) {
                Some(old) if *old == line => {}
                Some(_) => summary.push(describe("changed", line)),
                None => summary.push(describe("appeared", line)),
            }
        }
        let detail = if summary.is_empty() {
            "no surviving difference in mountinfo".into()
        } else {
            summary.join("\n")
        };
        io::Error::other(Self(detail))
    }
}

impl std::fmt::Display for MountChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the prepare mount tree changed while it was watched\n{}",
            self.0
        )
    }
}

impl std::error::Error for MountChanged {}

fn rows(bytes: &[u8]) -> BTreeMap<&[u8], &[u8]> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let end = line.iter().position(|byte| *byte == b' ')?;
            Some((&line[..end], line))
        })
        .collect()
}

fn describe(change: &str, line: &[u8]) -> String {
    let fields: Vec<_> = line.split(|byte| *byte == b' ').collect();
    let Some((point, kind, source)) = fields.get(4).and_then(|point| {
        let sep = fields.iter().position(|field| *field == b"-")?;
        Some((*point, *fields.get(sep + 1)?, *fields.get(sep + 2)?))
    }) else {
        return format!("mount {change}, but its inventory row was unavailable");
    };
    let class = if kind.starts_with(b"fuse") && source.starts_with(b"fast-gate-source-") {
        "fast-gate source view"
    } else if kind == b"squashfs" && point.starts_with(b"/snap/") {
        "snap"
    } else if kind == b"autofs" || kind.starts_with(b"fuse.gvfs") || kind == b"fuse.portal" {
        "desktop or system automount"
    } else {
        "unidentified"
    };
    format!(
        "mount {change}: point={} type={} source={} ({class})",
        String::from_utf8_lossy(point),
        String::from_utf8_lossy(kind),
        String::from_utf8_lossy(source)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_appeared_mount_and_the_removed_mount() {
        let before = b"15 1 0:22 / /snap/app/9 ro - squashfs /dev/loop2 ro\n";
        let after = b"16 1 0:25 / /work/a\\040b ro - fuse fast-gate-source-witness ro\n";
        let diff = MountChanged::between(before, after).to_string();
        assert!(
            diff.contains("mount left: point=/snap/app/9 type=squashfs source=/dev/loop2 (snap)")
        );
        assert!(diff.contains("mount appeared: point=/work/a\\040b type=fuse source=fast-gate-source-witness (fast-gate source view)"));
        assert!(
            MountChanged::between(after, after)
                .to_string()
                .contains("no surviving difference")
        );
    }
}
