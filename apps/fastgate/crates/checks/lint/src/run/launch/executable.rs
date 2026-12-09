//! Read the interpreter named by a bounded script or ELF header.

use crate::inputs::verified;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub(super) fn interpreter(path: &Path) -> io::Result<Option<PathBuf>> {
    let mut file = verified::open(path)?;
    if privileged(&file)? {
        return Err(invalid());
    }
    let mut entry = Vec::new();
    (&mut file).take(256).read_to_end(&mut entry)?;
    if let Some(script) = entry.strip_prefix(b"#!") {
        return script_path(script).map(Some).ok_or_else(invalid);
    }
    if entry.starts_with(b"\x7fELF") {
        return Elf::new(&mut file, &entry)
            .and_then(|mut elf| elf.interpreter())
            .ok_or_else(invalid);
    }
    #[cfg(target_os = "macos")]
    if matches!(
        entry.get(..4),
        Some(
            [0xfe, 0xed, 0xfa, 0xce | 0xcf]
                | [0xce | 0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe | 0xbf]
                | [0xbe | 0xbf, 0xba, 0xfe, 0xca]
        )
    ) {
        return Ok(None);
    }
    #[cfg(windows)]
    if entry.starts_with(b"MZ") {
        return Ok(None);
    }
    Err(invalid())
}

#[cfg(unix)]
fn privileged(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.mode() & 0o6000 != 0)
}

#[cfg(not(unix))]
fn privileged(_: &File) -> io::Result<bool> {
    Ok(false)
}

fn path(bytes: &[u8]) -> Option<PathBuf> {
    let path = Path::new(std::str::from_utf8(bytes).ok()?);
    path.is_absolute().then(|| path.to_owned())
}

fn script_path(entry: &[u8]) -> Option<PathBuf> {
    let start = entry.iter().position(|b| !matches!(b, b'\t' | b' '))?;
    let entry = &entry[start..];
    let last = entry
        .iter()
        .position(|b| matches!(b, b'\t' | b' ' | b'\n' | 0))?;
    path(&entry[..last])
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid executable interpreter")
}

struct Elf<'a> {
    file: &'a mut File,
    little: bool,
    wide: bool,
    offset: u64,
    size: u64,
    count: u16,
}

impl<'a> Elf<'a> {
    fn new(file: &'a mut File, header: &[u8]) -> Option<Self> {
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

    fn interpreter(&mut self) -> Option<Option<PathBuf>> {
        let mut header = [0; 56];
        for index in 0..self.count {
            let offset = self.offset.checked_add(u64::from(index) * self.size)?;
            self.file.seek(SeekFrom::Start(offset)).ok()?;
            self.file
                .read_exact(&mut header[..usize::try_from(self.size).ok()?])
                .ok()?;
            if integer(&header[..4], self.little)? == 3 {
                return self.linker(&header).ok().map(Some);
            }
        }
        Some(None)
    }

    fn linker(&mut self, header: &[u8]) -> io::Result<PathBuf> {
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
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(&mut bytes)?;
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_system_shells_implicit_interpreter_is_recovered() {
        let shell = std::fs::canonicalize("/bin/sh").expect("system shell");
        let mut file = verified::open(&shell).expect("open system shell");
        let mut header = [0; 256];
        file.read_exact(&mut header).expect("read shell header");
        let mut elf = Elf::new(&mut file, &header).expect("system shell ELF header");
        let linker = elf.interpreter().expect("valid ELF program headers");
        assert_eq!(interpreter(&shell).expect("inspect shell"), linker);
    }
}
