use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Read};

const MAX_MOUNTINFO_BYTES: u64 = 1024 * 1024;

pub(super) fn without_submounts(mount: u64) -> io::Result<()> {
    let file = File::open("/proc/self/mountinfo")?;
    let mut bytes = Vec::new();
    file.take(MAX_MOUNTINFO_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MOUNTINFO_BYTES {
        return Err(Errno::FBIG.into());
    }
    check(&bytes, mount)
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
}
