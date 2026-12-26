//! The folders a shared library names for its own needs: its `DT_RUNPATH` and `DT_RPATH`, read
//! from its dynamic section. The linker searches them for the libraries that one needs.

/// The words of the library's `RUNPATH` and `RPATH`, each split at `:`. Nothing for a file that is
/// not an ELF shared library, such as a linker script or an archive. An error for one whose
/// dynamic section cannot be read.
pub(crate) fn runpaths(bytes: &[u8]) -> Result<Vec<String>, String> {
    if !bytes.starts_with(b"\x7fELF") {
        return Ok(Vec::new());
    }
    let elf = Elf::of(bytes)?;
    if elf.half(16)? != ET_DYN {
        return Ok(Vec::new());
    }
    let headers = elf.headers()?;
    let Some(dynamic) = headers.iter().find(|header| header.kind == PT_DYNAMIC) else {
        return Ok(Vec::new());
    };
    let entries = elf.dynamic(dynamic)?;
    let table = entries.iter().find(|(tag, _)| *tag == DT_STRTAB);
    let named: Vec<u64> = entries
        .iter()
        .filter(|(tag, _)| *tag == DT_RUNPATH || *tag == DT_RPATH)
        .map(|(_, value)| *value)
        .collect();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let table = table
        .ok_or("a library names a runpath but no string table")?
        .1;
    let table = offset_of(&headers, table).ok_or("a library's string table lies in no part")?;
    let mut words = Vec::new();
    for at in named {
        let text = elf.text(table.checked_add(at).ok_or(BROKEN)?)?;
        words.extend(text.split(':').map(str::to_owned));
    }
    Ok(words)
}

/// The loader a program names in its `PT_INTERP`: `Some` for an ELF program that the system's
/// loader starts, `None` for a file that is not ELF or names none, such as a static program. An
/// error for an ELF file whose headers cannot be read.
#[cfg(target_os = "linux")]
pub(crate) fn interpreter(bytes: &[u8]) -> Result<Option<String>, String> {
    if !bytes.starts_with(b"\x7fELF") {
        return Ok(None);
    }
    let elf = Elf::of(bytes)?;
    let headers = elf.headers()?;
    let Some(named) = headers.iter().find(|header| header.kind == PT_INTERP) else {
        return Ok(None);
    };
    elf.text(named.offset).map(|text| Some(text.to_owned()))
}

/// Whether an ELF binary built in the build folder is an executable or a shared library/module.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ElfKind {
    Executable,
    SharedLib,
}

/// Classifies an ELF file as an executable (`ET_EXEC`, PIE with `PT_INTERP` or `DF_1_PIE`) or a
/// shared/module library (`ET_DYN` without those). Returns `Ok(None)` for non-ELF files and `.o`
/// relocatables (`ET_REL`).
#[cfg(target_os = "linux")]
pub(crate) fn kind(bytes: &[u8]) -> Result<Option<ElfKind>, String> {
    if !bytes.starts_with(b"\x7fELF") {
        return Ok(None);
    }
    let elf = Elf::of(bytes)?;
    match elf.half(16)? {
        ET_EXEC => Ok(Some(ElfKind::Executable)),
        ET_DYN => {
            let headers = elf.headers()?;
            if headers.iter().any(|header| header.kind == PT_INTERP) {
                return Ok(Some(ElfKind::Executable));
            }
            if let Some(dynamic) = headers.iter().find(|header| header.kind == PT_DYNAMIC) {
                let entries = elf.dynamic(dynamic)?;
                let pie = entries
                    .iter()
                    .any(|(tag, val)| *tag == DT_FLAGS_1 && (*val & DF_1_PIE) != 0);
                if pie {
                    return Ok(Some(ElfKind::Executable));
                }
            }
            Ok(Some(ElfKind::SharedLib))
        }
        _ => Ok(None),
    }
}

const BROKEN: &str = "a library's dynamic section is cut off";
#[cfg(target_os = "linux")]
const ET_EXEC: u64 = 2;
const ET_DYN: u64 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
#[cfg(target_os = "linux")]
const PT_INTERP: u32 = 3;
const DT_STRTAB: u64 = 5;
const DT_RPATH: u64 = 15;
const DT_RUNPATH: u64 = 29;
#[cfg(target_os = "linux")]
const DT_FLAGS_1: u64 = 0x6fff_fffb;
#[cfg(target_os = "linux")]
const DF_1_PIE: u64 = 0x0800_0000;

struct Elf<'a> {
    bytes: &'a [u8],
    wide: bool,
    little: bool,
}

/// One program header: its kind, where its bytes lie in the file and where they load.
struct Header {
    kind: u32,
    offset: u64,
    address: u64,
    size: u64,
}

impl<'a> Elf<'a> {
    fn of(bytes: &'a [u8]) -> Result<Self, String> {
        let wide = match bytes.get(4) {
            Some(1) => false,
            Some(2) => true,
            _ => return Err("an ELF file of no known class".to_owned()),
        };
        let little = match bytes.get(5) {
            Some(1) => true,
            Some(2) => false,
            _ => return Err("an ELF file of no known byte order".to_owned()),
        };
        Ok(Self {
            bytes,
            wide,
            little,
        })
    }

    /// The number of `size` bytes at `at`.
    fn number(&self, at: u64, size: usize) -> Result<u64, String> {
        let at = usize::try_from(at).map_err(|_| BROKEN)?;
        let end = at.checked_add(size).ok_or(BROKEN)?;
        let bytes = self.bytes.get(at..end).ok_or(BROKEN)?;
        let mut all = [0u8; 8];
        match self.little {
            true => all[..size].copy_from_slice(bytes),
            false => all[8 - size..].copy_from_slice(bytes),
        }
        Ok(match self.little {
            true => u64::from_le_bytes(all),
            false => u64::from_be_bytes(all),
        })
    }

    fn half(&self, at: u64) -> Result<u64, String> {
        self.number(at, 2)
    }

    /// A word of the file's class: 8 bytes wide, else 4.
    fn word(&self, at: u64) -> Result<u64, String> {
        self.number(at, if self.wide { 8 } else { 4 })
    }

    fn headers(&self) -> Result<Vec<Header>, String> {
        let (table, size, count) = match self.wide {
            true => (self.word(32)?, self.half(54)?, self.half(56)?),
            false => (self.word(28)?, self.half(42)?, self.half(44)?),
        };
        let mut headers = Vec::new();
        for index in 0..count {
            let at = table.checked_add(index * size).ok_or(BROKEN)?;
            let kind = u32::try_from(self.number(at, 4)?).map_err(|_| BROKEN)?;
            let header = match self.wide {
                true => Header {
                    kind,
                    offset: self.word(at + 8)?,
                    address: self.word(at + 16)?,
                    size: self.word(at + 32)?,
                },
                false => Header {
                    kind,
                    offset: self.word(at + 4)?,
                    address: self.word(at + 8)?,
                    size: self.word(at + 16)?,
                },
            };
            headers.push(header);
        }
        Ok(headers)
    }

    /// Each tag and value of the dynamic section, up to its end.
    fn dynamic(&self, section: &Header) -> Result<Vec<(u64, u64)>, String> {
        let step = if self.wide { 16 } else { 8 };
        let half = step / 2;
        let mut entries = Vec::new();
        let mut at = section.offset;
        let end = section.offset.checked_add(section.size).ok_or(BROKEN)?;
        while at < end {
            let tag = self.word(at)?;
            if tag == 0 {
                return Ok(entries);
            }
            entries.push((tag, self.word(at + half)?));
            at += step;
        }
        Err(BROKEN.to_owned())
    }

    /// The text that ends with a zero byte at `at`.
    fn text(&self, at: u64) -> Result<&'a str, String> {
        let at = usize::try_from(at).map_err(|_| BROKEN)?;
        let rest = self.bytes.get(at..).ok_or(BROKEN)?;
        let end = rest.iter().position(|byte| *byte == 0).ok_or(BROKEN)?;
        std::str::from_utf8(&rest[..end]).map_err(|_| "a runpath that is no text".to_owned())
    }
}

/// Where in the file the loaded address `address` lies.
fn offset_of(headers: &[Header], address: u64) -> Option<u64> {
    let load = headers.iter().filter(|header| header.kind == PT_LOAD);
    let mut holds =
        load.filter(|header| address >= header.address && address - header.address < header.size);
    holds
        .next()
        .map(|header| header.offset + (address - header.address))
}

#[cfg(test)]
mod tests;
