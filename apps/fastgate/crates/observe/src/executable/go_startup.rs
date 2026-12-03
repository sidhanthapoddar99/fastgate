//! Executable evidence for the static Linux Go CPU startup sequence.

use super::{Elf, integer};
use std::{fs::File, os::unix::fs::FileExt};

const PT_LOAD: u64 = 1;
const PT_DYNAMIC: u64 = 2;
const PT_INTERP: u64 = 3;
const PT_NOTE: u64 = 4;
const PF_WRITE: u64 = 2;
const NOTE_GO_BUILD_ID: u64 = 4;
const BUILD_INFO_MAGIC: &[u8] = b"\xff Go buildinf:";
const BUILD_INFO_LIMIT: u64 = 16 * 1024;
const NOTE_LIMIT: u64 = 4096;

/// Checks the inline Go build settings and Go build-ID note of a static Linux executable.
/// The recorded opens independently have to match the runtime probe's sequence.
pub fn static_go_cpu_startup(file: &File) -> bool {
    inspect(file).unwrap_or(false)
}

fn inspect(file: &File) -> Option<bool> {
    let mut header = [0; 64];
    file.read_exact_at(&mut header, 0).ok()?;
    if &header[..4] != b"\x7fELF" || header[6] != 1 {
        return Some(false);
    }
    let elf = Elf::new(file, &header)?;
    if integer(&header[16..18], elf.little)? != 2 {
        return Some(false);
    }
    let evidence = inspect_segments(&elf)?;
    Some(evidence.build_info && evidence.build_id)
}

#[derive(Default)]
struct Evidence {
    build_info: bool,
    build_id: bool,
}

fn inspect_segments(elf: &Elf<'_>) -> Option<Evidence> {
    if elf.count > 32 {
        return None;
    }
    let mut evidence = Evidence::default();
    for index in 0..elf.count {
        let mut header = [0; 56];
        let offset = elf.offset.checked_add(u64::from(index) * elf.size)?;
        let header = &mut header[..usize::try_from(elf.size).ok()?];
        elf.file.read_exact_at(header, offset).ok()?;
        let (kind, flags, offset, size) = program_header(elf, header)?;
        match kind {
            PT_DYNAMIC | PT_INTERP => return None,
            PT_LOAD if flags & PF_WRITE != 0 && !evidence.build_info => {
                let data = read_segment(elf.file, offset, size.min(BUILD_INFO_LIMIT))?;
                evidence.build_info = is_go_build_info(elf, &data);
            }
            PT_NOTE if !evidence.build_id => {
                let data = read_segment(elf.file, offset, size.min(NOTE_LIMIT))?;
                evidence.build_id = has_go_build_id(&data, elf.little);
            }
            _ => {}
        }
    }
    Some(evidence)
}

fn program_header(elf: &Elf<'_>, header: &[u8]) -> Option<(u64, u64, u64, u64)> {
    let (flags, offset, size) = if elf.wide {
        (&header[4..8], &header[8..16], &header[32..40])
    } else {
        (&header[24..28], &header[4..8], &header[16..20])
    };
    Some((
        integer(&header[..4], elf.little)?,
        integer(flags, elf.little)?,
        integer(offset, elf.little)?,
        integer(size, elf.little)?,
    ))
}

fn read_segment(file: &File, offset: u64, size: u64) -> Option<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(size).ok()?];
    file.read_exact_at(&mut bytes, offset).ok()?;
    Some(bytes)
}

fn has_go_build_id(mut notes: &[u8], little: bool) -> bool {
    while let Some((kind, name, desc, rest)) = note(notes, little) {
        if kind == NOTE_GO_BUILD_ID && name == b"Go\0\0" && (16..=1024).contains(&desc.len()) {
            return true;
        }
        notes = rest;
    }
    false
}

type Note<'a> = (u64, &'a [u8], &'a [u8], &'a [u8]);

fn note(bytes: &[u8], little: bool) -> Option<Note<'_>> {
    let size = |field| integer(bytes.get(field)?, little).and_then(|n| usize::try_from(n).ok());
    let name_len = size(0..4)?;
    let desc_len = size(4..8)?;
    let kind = integer(bytes.get(8..12)?, little)?;
    let desc_start = 12_usize.checked_add(name_len.checked_add(3)? & !3)?;
    let end = desc_start.checked_add(desc_len.checked_add(3)? & !3)?;
    Some((
        kind,
        bytes.get(12..12_usize.checked_add(name_len)?)?,
        bytes.get(desc_start..desc_start.checked_add(desc_len)?)?,
        bytes.get(end..)?,
    ))
}

fn is_go_build_info(elf: &Elf<'_>, data: &[u8]) -> bool {
    let pointer_width = if elf.wide { 8 } else { 4 };
    let encoding = if elf.little { 2 } else { 3 };
    data.chunks(16).enumerate().any(|(index, head)| {
        head.starts_with(BUILD_INFO_MAGIC)
            && head.get(14..16) == Some(&[pointer_width, encoding])
            && valid_build_settings(&data[index * 16 + 16..])
    })
}

fn valid_build_settings(data: &[u8]) -> bool {
    parse_build_settings(data).unwrap_or(false)
}

fn parse_build_settings(data: &[u8]) -> Option<bool> {
    let (version, rest) = string(data.get(16..)?)?;
    let (settings, _) = string(rest)?;
    let settings = settings.get(16..settings.len().checked_sub(16)?)?;
    let fields = [
        (b"build\tCGO_ENABLED=".as_slice(), b"0".as_slice()),
        (b"build\t-buildmode=", b"exe"),
        (b"build\t-compiler=", b"gc"),
        (b"build\tGOOS=", b"linux"),
    ];
    Some(
        version.starts_with(b"go1.")
            && fields.into_iter().all(|(prefix, value)| {
                settings
                    .split(|&b| b == b'\n')
                    .filter_map(|line| line.strip_prefix(prefix))
                    .eq([value])
            }),
    )
}

fn string(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut length = 0;
    for (i, &n) in data.iter().take(3).enumerate() {
        length |= usize::from(n & 0x7f) << (i * 7);
        if n < 0x80 {
            let end = i + 1 + length;
            return Some((data.get(i + 1..end)?, data.get(end..)?));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, process::Command};

    #[test]
    fn accepts_the_installed_go_compiler() {
        let result = Command::new("go")
            .args(["env", "GOTOOLDIR"])
            .envs([
                ("GOENV", "off"),
                ("GOFLAGS", ""),
                ("GOTOOLCHAIN", "local"),
                ("GOWORK", "off"),
            ])
            .output()
            .expect("Go toolchain");
        assert!(result.status.success(), "{result:?}");
        let dir = String::from_utf8(result.stdout).expect("Go tool directory");
        let compiler = PathBuf::from(dir.trim()).join("compile");
        let image = File::open(&compiler).expect("Go compiler image");
        assert!(static_go_cpu_startup(&image), "{}", compiler.display());
    }

    #[test]
    fn refuses_this_rust_test_executable() {
        let test = std::env::current_exe().expect("test executable");
        assert!(!static_go_cpu_startup(
            &File::open(test).expect("test image")
        ));
    }
}
