use super::fault;
use fastgate_diag::Result;
use rustix::fs::{Mode, OFlags};
use serde::de::DeserializeOwned;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub(super) fn json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = text(path)?
        .ok_or_else(|| fault(format!("postsubmit report {} is missing", path.display())))?;
    serde_json::from_str(&text).map_err(|why| fault(format!("{}: {why}", path.display())))
}

pub(super) fn text(path: &Path) -> Result<Option<String>> {
    match read_short(path) {
        Ok(text) => Ok(Some(text)),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(why) => Err(fault(format!("{}: {why}", path.display()))),
    }
}

pub(in super::super) fn oracle(dir: &Path) -> Result<Option<String>> {
    let path = dir.join("parity.oracle");
    let value = text(&path)?;
    if value
        .as_ref()
        .is_some_and(|value| !Path::new(value).is_absolute() || value.contains('\0'))
    {
        return Err(fault(
            "the postsubmit Studio oracle is not an absolute path",
        ));
    }
    Ok(value)
}

fn read_short(path: &Path) -> io::Result<String> {
    const MAX_REPORT: u64 = 32 * 1024 * 1024;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::empty())?;
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular evidence file"));
    }
    let mut text = String::new();
    file.take(MAX_REPORT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_REPORT {
        return Err(io::Error::other("postsubmit evidence exceeds 32 MiB"));
    }
    Ok(text)
}
