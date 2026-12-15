//! What a waiting call says, read from the memory of the program that makes it.

use super::calls::{At, Flags};
use super::kernel::{self, Call};
use std::os::fd::OwnedFd;

/// The longest path that the kernel takes, with the byte that ends it.
const LONGEST: usize = 4096;
/// Memory is read up to the end of a page, because the next one may belong to nobody.
const PAGE: u64 = 4096;
/// Most paths are shorter, and a short read costs less.
const FIRST: usize = 256;

/// Why a call could not be read in full.
pub(super) type Doubt = String;

pub(super) struct Reader<'a> {
    pub(super) listener: &'a OwnedFd,
    pub(super) call: Call,
}

impl Reader<'_> {
    /// The path at `at` as the program wrote it, from the root. `None` for an open file, which the
    /// call names by its number, and for an address that holds no path, with which the call fails.
    pub(super) fn path(&self, At(folder, path): At) -> Result<Option<String>, Doubt> {
        let Some(text) = self.text(self.call.args[path])? else {
            return Ok(None);
        };
        if text.is_empty() || text.starts_with('/') {
            return Ok(Some(text).filter(|text| !text.is_empty()));
        }
        let base = match folder.map(|folder| self.call.args[folder] as i32) {
            None | Some(libc::AT_FDCWD) => "cwd".to_owned(),
            Some(open) if open < 0 => return Ok(None),
            Some(open) => format!("fd/{open}"),
        };
        let base = match std::fs::read_link(format!("/proc/{}/{base}", self.call.thread)) {
            Ok(base) => base,
            // A number that names no open file, with which the call fails.
            Err(why) if why.kind() == std::io::ErrorKind::NotFound && self.waits() => {
                return Ok(None);
            }
            Err(_) if !self.waits() => return Ok(None),
            Err(_) => return Err("a folder that it opens files from could not be read".into()),
        };
        let base = base.to_str().filter(|base| base.starts_with('/'));
        let base = base.ok_or("it opens files from a folder that has no path")?;
        Ok(Some(format!("{}/{text}", base.trim_end_matches('/'))))
    }

    /// The text at `address` up to its NUL byte. `None` when nothing can be read there.
    pub(super) fn text(&self, address: u64) -> Result<Option<String>, Doubt> {
        let mut bytes = Vec::new();
        let mut next = address;
        while bytes.len() < LONGEST {
            let room = if bytes.is_empty() { FIRST } else { LONGEST };
            let page = (PAGE - next % PAGE) as usize;
            let mut part = vec![0; room.min(page)];
            let Ok(read) = kernel::memory(self.call.thread, next, &mut part) else {
                return Ok(None);
            };
            if let Some(end) = part[..read].iter().position(|byte| *byte == 0) {
                bytes.extend_from_slice(&part[..end]);
                // Read from a process that has ended since, it can be another one's memory.
                if !self.waits() {
                    return Ok(None);
                }
                let text = String::from_utf8(bytes);
                return text
                    .map(Some)
                    .map_err(|_| "it opens a path that is no text".into());
            }
            if read == 0 {
                return Ok(None);
            }
            bytes.extend_from_slice(&part[..read]);
            next += read as u64;
        }
        // The kernel refuses a path as long as this.
        Ok(None)
    }

    /// The flags with which the call opens a file.
    pub(super) fn flags(&self, flags: Flags) -> Result<i32, Doubt> {
        match flags {
            Flags::Arg(at) => Ok(self.call.args[at] as i32),
            Flags::Creates => Ok(libc::O_CREAT | libc::O_WRONLY | libc::O_TRUNC),
            Flags::How(at) => {
                let mut how = [0; size_of::<libc::open_how>()];
                let read = kernel::memory(self.call.thread, self.call.args[at], &mut how);
                let number = |at: usize| {
                    let bytes = how[at..].first_chunk().expect("it holds three numbers");
                    u64::from_ne_bytes(*bytes)
                };
                let resolve = number(std::mem::offset_of!(libc::open_how, resolve));
                // The path then starts from another root than the one that this process has.
                let rooted = resolve & libc::RESOLVE_IN_ROOT != 0;
                if read.ok() != Some(how.len()) || rooted {
                    return Err("it opens a file in a way that could not be read".into());
                }
                Ok(number(std::mem::offset_of!(libc::open_how, flags)) as i32)
            }
        }
    }

    /// The local socket that the call talks to, by its path, or `None` for any other address.
    pub(super) fn socket(&self, at: usize) -> Option<String> {
        let mut address = [0; size_of::<libc::sockaddr_un>()];
        let length = (self.call.args[at + 1] as usize).min(address.len());
        let into = &mut address[..length];
        let read = kernel::memory(self.call.thread, self.call.args[at], into).ok()?;
        let (family, path) = address[..read].split_first_chunk()?;
        let path = path.split(|byte| *byte == 0).next()?;
        (i32::from(u16::from_ne_bytes(*family)) == libc::AF_UNIX && path.starts_with(b"/"))
            .then(|| String::from_utf8(path.to_vec()).ok())?
    }

    pub(super) fn waits(&self) -> bool {
        kernel::waits(self.listener, &self.call)
    }
}
