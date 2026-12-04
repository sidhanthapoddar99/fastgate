//! Prove exclusive membership from the live local passwd and group databases.

use fastgate_process::io_pool::IoPool;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read};
use std::str;
use std::time::{Duration, Instant};

const PASSWD: &str = "/etc/passwd";
const GROUP: &str = "/etc/group";
const LIMIT: usize = 4 * 1024 * 1024;
static IO: IoPool = IoPool::new("fastgate-rust-accounts");

pub(super) fn prove(uid: u32, gid: u32) -> io::Result<()> {
    IO.run(Instant::now() + Duration::from_secs(2), move || {
        let (passwd, passwd_stamp) = read(PASSWD)?;
        let (group, group_stamp) = read(GROUP)?;
        exclusive(&passwd, &group, uid, gid)?;
        unchanged(PASSWD, passwd_stamp)?;
        unchanged(GROUP, group_stamp)
    })
    .map_err(|_| io::Error::other("the Cargo producer ancestor's group is not verified private"))
}

pub(super) fn no_acl(directory: &OwnedFd) -> io::Result<()> {
    match fs::fgetxattr_query(directory, "system.posix_acl_access") {
        Err(Errno::NODATA | Errno::NOTSUP) => Ok(()),
        Err(why) => Err(why.into()),
        Ok(_) => Err(io::Error::other(
            "a group-writable Cargo producer ancestor has an extended access ACL",
        )),
    }
}

fn read(path: &str) -> io::Result<(Vec<u8>, Stamp)> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(fs::open(path, flags, Mode::empty())?);
    let stat = fs::fstat(&file)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != 0
        || stat.st_mode & 0o022 != 0
    {
        return Err(Errno::PERM.into());
    }
    let mut bytes = Vec::new();
    (&file).take((LIMIT + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT || !bytes.ends_with(b"\n") {
        return Err(Errno::INVAL.into());
    }
    Ok((bytes, Stamp::from(stat)))
}

fn unchanged(path: &str, before: Stamp) -> io::Result<()> {
    let now = fs::statat(fs::CWD, path, AtFlags::SYMLINK_NOFOLLOW)?;
    if Stamp::from(now) != before {
        return Err(Errno::STALE.into());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    identity: (u64, u64),
    changed: (i64, i128),
    len: i64,
}

impl From<Stat> for Stamp {
    fn from(stat: Stat) -> Self {
        Self {
            identity: (stat.st_dev, stat.st_ino),
            changed: (stat.st_ctime, i128::from(stat.st_ctime_nsec)),
            len: stat.st_size,
        }
    }
}

pub(super) fn exclusive(passwd: &[u8], groups: &[u8], uid: u32, gid: u32) -> io::Result<()> {
    let mut owner_seen = false;
    for row in records(passwd) {
        let [name, _, user, primary, _, _, _] = fields(row)?;
        if name.is_empty() {
            return Err(Errno::INVAL.into());
        }
        let user = number(user)?;
        let primary = number(primary)?;
        if user == uid {
            if owner_seen || primary != gid {
                return Err(Errno::PERM.into());
            }
            owner_seen = true;
        } else if primary == gid {
            return Err(Errno::PERM.into());
        }
    }
    let mut group_seen = false;
    for row in records(groups) {
        let [name, _, group, members] = fields(row)?;
        if name.is_empty() {
            return Err(Errno::INVAL.into());
        }
        if number(group)? == gid {
            if group_seen || !members.is_empty() {
                return Err(Errno::PERM.into());
            }
            group_seen = true;
        }
    }
    if owner_seen && group_seen {
        Ok(())
    } else {
        Err(Errno::PERM.into())
    }
}

fn records(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split(|byte| *byte == b'\n')
        .filter(|row| !row.is_empty() && !row.starts_with(b"#"))
}

fn fields<const N: usize>(row: &[u8]) -> io::Result<[&[u8]; N]> {
    let mut fields = row.split(|byte| *byte == b':');
    let mut result = [&[][..]; N];
    for field in &mut result {
        *field = fields.next().ok_or(Errno::INVAL)?;
    }
    if fields.next().is_some() || row.contains(&b'\0') {
        return Err(Errno::INVAL.into());
    }
    Ok(result)
}

fn number(value: &[u8]) -> io::Result<u32> {
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return Err(Errno::INVAL.into());
    }
    str::from_utf8(value)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| Errno::INVAL.into())
}
