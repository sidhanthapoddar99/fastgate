//! Detect inherited inputs which closing a launch would take away from a checker.

use rustix::fs::OFlags;
use std::{fs, io};

pub(super) fn refusal() -> Option<String> {
    match inheritable() {
        Ok(None) => None,
        Ok(Some(fd)) => Some(format!(
            "the plain launch has an inheritable descriptor ({fd})"
        )),
        Err(why) => Some(format!(
            "inheritable descriptors could not be checked: {why}"
        )),
    }
}

fn inheritable() -> io::Result<Option<u32>> {
    for entry in fs::read_dir("/proc/self/fdinfo")? {
        let entry = entry?;
        let fd = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
            .ok_or_else(|| io::Error::other("a descriptor number could not be read"))?;
        if fd <= 2 {
            continue;
        }
        let info = match fs::read_to_string(entry.path()) {
            Ok(info) => info,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(why) => return Err(why),
        };
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .and_then(|raw| u32::from_str_radix(raw.trim(), 8).ok())
            .ok_or_else(|| io::Error::other("a descriptor has no readable flags"))?;
        if flags & OFlags::CLOEXEC.bits() == 0 {
            return Ok(Some(fd));
        }
    }
    Ok(None)
}
