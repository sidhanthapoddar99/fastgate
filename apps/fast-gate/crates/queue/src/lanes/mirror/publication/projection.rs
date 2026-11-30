use crate::lanes::fs::{mountinfo_id, unique_mount};
use rustix::fd::AsFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const MAX_MOUNTINFO_BYTES: u64 = 1024 * 1024;

pub(super) fn without_submounts(root: impl AsFd) -> io::Result<()> {
    check(&mountinfo()?, mountinfo_id(root)?)
}

fn mountinfo() -> io::Result<Vec<u8>> {
    let file = File::open("/proc/self/mountinfo")?;
    let mut bytes = Vec::new();
    file.take(MAX_MOUNTINFO_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MOUNTINFO_BYTES {
        return Err(Errno::FBIG.into());
    }
    Ok(bytes)
}

/// Find the mount named by the broker before helper startup. A different mount at that name,
/// stacked mounts or a changed backing mount all leave the ownership claim outstanding.
pub(super) fn publication_mount(
    path: &Path,
    parent: impl AsFd,
    label: &str,
) -> io::Result<Option<u64>> {
    let name = path.file_name().ok_or(Errno::INVAL)?;
    let topology = publication_in(
        &mountinfo()?,
        path.as_os_str().as_encoded_bytes(),
        mountinfo_id(&parent)?,
        label.as_bytes(),
    )?;
    let current = match fs::openat2(
        &parent,
        name,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) if topology.is_none() => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mount = unique_mount(&current)?;
    match topology {
        None if mount == unique_mount(parent)? => Ok(None),
        Some(id) if id == mountinfo_id(&current)? => Ok(Some(mount)),
        _ => Err(Errno::STALE.into()),
    }
}

fn publication_in(bytes: &[u8], path: &[u8], parent: u64, label: &[u8]) -> io::Result<Option<u64>> {
    let mut observed = None;
    for row in bytes
        .split(|&byte| byte == b'\n')
        .filter(|row| !row.is_empty())
    {
        let mut fields = row.split(|&byte| byte == b' ');
        let id = number(fields.next())?;
        let backing = number(fields.next())?;
        let encoded = fields.nth(2).ok_or(Errno::INVAL)?;
        if decode_path(encoded)? != path {
            continue;
        }
        let options = fields.next().ok_or(Errno::INVAL)?;
        let separator = fields.any(|field| field == b"-");
        if observed.is_some()
            || parent != backing
            || !separator
            || fields.next() != Some(b"fuse")
            || fields.next() != Some(label)
            || !options.split(|&b| b == b',').any(|field| field == b"ro")
        {
            return Err(Errno::STALE.into());
        }
        observed = Some(id);
    }
    Ok(observed)
}

fn decode_path(encoded: &[u8]) -> io::Result<Vec<u8>> {
    let mut decoded = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.iter().copied();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'\\' {
            match (bytes.next(), bytes.next(), bytes.next()) {
                (Some(b'0'), Some(b'4'), Some(b'0')) => b' ',
                (Some(b'0'), Some(b'1'), Some(b'1')) => b'\t',
                (Some(b'0'), Some(b'1'), Some(b'2')) => b'\n',
                (Some(b'1'), Some(b'3'), Some(b'4')) => b'\\',
                _ => return Err(Errno::INVAL.into()),
            }
        } else {
            byte
        };
        decoded.push(byte);
    }
    Ok(decoded)
}

fn check(bytes: &[u8], mount: u64) -> io::Result<()> {
    let mut matched = false;
    for row in bytes
        .split(|&byte| byte == b'\n')
        .filter(|row| !row.is_empty())
    {
        let mut fields = row.split(|&byte| byte == b' ');
        let id = number(fields.next())?;
        let parent = number(fields.next())?;
        if id == mount {
            matched = true;
        } else if parent == mount {
            return Err(Errno::XDEV.into());
        }
    }
    if matched {
        Ok(())
    } else {
        Err(Errno::STALE.into())
    }
}

fn number(field: Option<&[u8]>) -> io::Result<u64> {
    field
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse().ok())
        .ok_or_else(|| Errno::INVAL.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_topology_accepts_one_view_and_refuses_an_overlay() {
        let good = b"1 1 0:1 / / rw - tmpfs tmpfs rw\n10 1 0:4 / /view ro - fuse source ro\n11 1 0:5 / /dev/shm rw - tmpfs tmpfs rw\n";
        check(good, 10).unwrap();
        assert!(check(good, 20).is_err());
        let mut bad = good.to_vec();
        bad.extend(b"20 10 0:6 / /view/sub rw - tmpfs tmpfs rw\n");
        assert_eq!(
            check(&bad, 10).unwrap_err().raw_os_error(),
            Some(Errno::XDEV.raw_os_error())
        );
    }

    #[test]
    fn startup_observation_requires_the_exact_mount_name_source_and_parent() {
        let mount = b"9 1 0:3 / /owned\\040path/.source ro,nosuid - fuse exact-label ro\n";
        let path = b"/owned path/.source";
        assert_eq!(
            publication_in(mount, path, 1, b"exact-label").unwrap(),
            Some(9)
        );
        assert_eq!(
            publication_in(mount, b"/different", 1, b"exact-label").unwrap(),
            None
        );
        assert!(publication_in(mount, path, 2, b"exact-label").is_err());
        assert!(publication_in(mount, path, 1, b"foreign").is_err());
        assert!(
            publication_in(
                &[mount.as_slice(), mount.as_slice()].concat(),
                path,
                1,
                b"exact-label"
            )
            .is_err()
        );
    }
}
