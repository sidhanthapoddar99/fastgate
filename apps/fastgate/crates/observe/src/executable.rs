//! The kernel opens script and ELF interpreters as part of exec, with no separate traced syscall.

mod go_startup;
pub use go_startup::static_go_cpu_startup;

use crate::{Unkeyable, classify::forbidden};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
use std::{
    fs::File,
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{FileExt, MetadataExt},
    },
    path::{Path, PathBuf},
};

const UNSUPPORTED: &str = "executable-interpreter";

pub fn interpreter(path: &Path) -> Result<Option<PathBuf>, Unkeyable> {
    read_interpreter(&open_regular(path)?)
}

pub(crate) fn ordinary_interpreter(path: &Path) -> Result<Option<PathBuf>, Unkeyable> {
    let resolved = path.canonicalize().map_err(|_| unsupported())?;
    read_interpreter(&open_regular(&resolved)?)
}

/// Parses the interpreter from an opened, verified regular executable.
pub fn read_interpreter(file: &File) -> Result<Option<PathBuf>, Unkeyable> {
    let metadata = file.metadata().map_err(|_| Unkeyable::IncompleteTrace)?;
    if metadata.mode() & 0o6000 != 0 {
        return Err(unsupported());
    }
    let mut entry = Vec::new();
    file.take(256)
        .read_to_end(&mut entry)
        .map_err(|_| Unkeyable::IncompleteTrace)?;
    let interpreter = if let Some(script) = entry.strip_prefix(b"#!") {
        script_path(script)
    } else if entry.starts_with(b"\x7fELF") {
        return Elf::new(file, &entry)
            .and_then(|elf| elf.interpreter())
            .ok_or_else(unsupported);
    } else {
        return Err(unsupported());
    };
    interpreter.map(Some).ok_or_else(unsupported)
}

pub(crate) fn open_regular(path: &Path) -> Result<File, Unkeyable> {
    if forbidden(path) {
        return Err(Unkeyable::ForbiddenPath);
    }
    let fd = openat2(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(|_| Unkeyable::IncompleteTrace)?;
    let file = File::from(fd);
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(Unkeyable::IncompleteTrace);
    }
    Ok(file)
}

fn path(bytes: &[u8]) -> Option<PathBuf> {
    let path = Path::new(std::ffi::OsStr::from_bytes(bytes));
    (path.is_absolute() && path.to_str().is_some()).then(|| path.to_owned())
}

fn script_path(entry: &[u8]) -> Option<PathBuf> {
    let start = entry.iter().position(|b| !matches!(b, b'\t' | b' '))?;
    let entry = &entry[start..];
    let last = entry
        .iter()
        .position(|b| matches!(b, b'\t' | b' ' | b'\n' | 0))?;
    path(&entry[..last])
}

fn unsupported() -> Unkeyable {
    Unkeyable::UnsupportedOperation(UNSUPPORTED.into())
}

struct Elf<'a> {
    file: &'a File,
    little: bool,
    wide: bool,
    offset: u64,
    size: u64,
    count: u16,
}

impl<'a> Elf<'a> {
    fn new(file: &'a File, header: &[u8]) -> Option<Self> {
        let wide = match *header.get(4)? {
            1 => false,
            2 => true,
            _ => return None,
        };
        let little = match *header.get(5)? {
            1 => true,
            2 => false,
            _ => return None,
        };
        let (offset, size, count) = if wide {
            (
                integer(header.get(32..40)?, little)?,
                &header.get(54..56)?,
                &header.get(56..58)?,
            )
        } else {
            (
                integer(header.get(28..32)?, little)?,
                &header.get(42..44)?,
                &header.get(44..46)?,
            )
        };
        let size = integer(size, little)?;
        let count = u16::try_from(integer(count, little)?).ok()?;
        let expected_size = if wide { 56 } else { 32 };
        (size == expected_size && count <= 4096).then_some(Self {
            file,
            little,
            wide,
            offset,
            size,
            count,
        })
    }

    fn interpreter(&self) -> Option<Option<PathBuf>> {
        let mut header = [0; 56];
        for index in 0..self.count {
            let offset = self.offset.checked_add(u64::from(index) * self.size)?;
            self.file
                .read_exact_at(&mut header[..usize::try_from(self.size).ok()?], offset)
                .ok()?;
            if integer(&header[..4], self.little)? == 3 {
                return self.linker(&header).ok().map(Some);
            }
        }
        Some(None)
    }

    fn linker(&self, header: &[u8]) -> io::Result<PathBuf> {
        let invalid = || io::Error::other("invalid ELF interpreter");
        let (offset, size) = if self.wide {
            (&header[8..16], &header[32..40])
        } else {
            (&header[4..8], &header[16..20])
        };
        let offset = integer(offset, self.little).ok_or_else(invalid)?;
        let size = integer(size, self.little)
            .filter(|size| (2..=4096).contains(size))
            .ok_or_else(invalid)?;
        let mut bytes = vec![0; usize::try_from(size).map_err(|_| invalid())?];
        self.file.read_exact_at(&mut bytes, offset)?;
        let name = bytes.strip_suffix(&[0]).ok_or_else(invalid)?;
        path(name)
            .filter(|_| !name.contains(&0))
            .ok_or_else(invalid)
    }
}

fn integer(bytes: &[u8], little: bool) -> Option<u64> {
    Some(match bytes.len() {
        2 => u64::from(if little {
            u16::from_le_bytes(bytes.try_into().ok()?)
        } else {
            u16::from_be_bytes(bytes.try_into().ok()?)
        }),
        4 => u64::from(if little {
            u32::from_le_bytes(bytes.try_into().ok()?)
        } else {
            u32::from_be_bytes(bytes.try_into().ok()?)
        }),
        8 if little => u64::from_le_bytes(bytes.try_into().ok()?),
        8 => u64::from_be_bytes(bytes.try_into().ok()?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_shells_implicit_interpreter_is_recovered() {
        let shell = std::fs::canonicalize("/bin/sh").expect("system shell");
        let file = open_regular(&shell).expect("open system shell");
        let mut header = [0; 256];
        file.read_exact_at(&mut header, 0)
            .expect("read shell header");
        let elf = Elf::new(&file, &header).expect("system shell ELF header");
        let linker = elf.interpreter().expect("valid ELF program headers");
        assert_eq!(interpreter(&shell).expect("inspect shell"), linker);
    }
}
