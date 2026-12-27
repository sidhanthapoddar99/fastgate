//! A worker's report: an anonymous file the coordinator makes and hands to the worker as its
//! stdout, so nothing derived from the run's recipe goes to argv, the environment or a file anyone
//! else can name.
//!
//! [`Report`] starts with a 32-byte seal, and what the coordinator hands the worker may follow it.
//! The worker checks the seal before it writes, then empties the file, so a worker started for an
//! older recipe cannot report for a newer one. [`Capture`] has
//! a fixed capacity, and a report that reaches it is refused.

use super::Link;
use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::process::Stdio;

/// The length of a report's seal.
pub const SEAL: usize = 32;

/// The most that a coordinator hands a worker in its report.
const HANDED: u64 = 32 << 20;

const CHANGED: &str = "the execution recipe changed while the job waited";

/// A report that starts with a seal the worker must find there.
#[derive(Debug)]
pub struct Report {
    file: File,
}

impl Report {
    /// A new report holding `seal` at offset 0 and `handed` after it, with the shared offset left
    /// at 0. `name` names the native link's memfd, so a reader of `/proc/<pid>/fd` can tell the
    /// reports apart.
    pub fn create(link: Link, name: &CStr, seal: &[u8; SEAL], handed: &[u8]) -> io::Result<Report> {
        let file = match link {
            #[cfg(target_os = "linux")]
            Link::Native => {
                use std::os::unix::fs::FileExt;
                let file = File::from(rustix::fs::memfd_create(
                    name,
                    rustix::fs::MemfdFlags::CLOEXEC,
                )?);
                file.write_all_at(seal, 0)?;
                file.write_all_at(handed, SEAL as u64)?;
                file
            }
            Link::Portable => {
                let _ = name;
                use std::io::Write;
                let mut file = tempfile::tempfile()?;
                file.write_all(seal)?;
                file.write_all(handed)?;
                file.rewind()?;
                file
            }
        };
        Ok(Report { file })
    }

    /// The report as a worker's stdout. It shares the report's offset.
    pub fn stdout(&self) -> io::Result<Stdio> {
        self.file.try_clone().map(Stdio::from)
    }

    /// Another handle on the report, sharing its offset.
    pub fn try_clone(&self) -> io::Result<File> {
        self.file.try_clone()
    }

    /// The report's file, for the coordinator to read once the worker has ended.
    pub fn into_file(self) -> File {
        self.file
    }
}

/// In the worker, before it checks a seal or writes: all that its coordinator put in its report, a
/// seal included. `None` when that is too much, and for a stdout that cannot be read back.
pub fn handed() -> Option<Vec<u8>> {
    let report = stdout_file().ok()?;
    reads_back(&report).ok()?.then(|| handed_in(report))?
}

/// Reads all of `report` and leaves the shared offset where it was.
pub(super) fn handed_in(mut report: File) -> Option<Vec<u8>> {
    let offset = report.stream_position().ok()?;
    report.rewind().ok()?;
    let mut bytes = Vec::new();
    let read = (&mut report).take(HANDED + 1).read_to_end(&mut bytes);
    report.seek(io::SeekFrom::Start(offset)).ok()?;
    (read.ok()? as u64 <= HANDED).then_some(bytes)
}

/// In the worker: checks that its stdout starts with `seal`, then empties it so the worker's own
/// report starts at offset 0. Any other start is an error, and so is a short report. A stdout that
/// is a pipe, as a producer home gives where its output always comes through pipes, cannot be read
/// back, so the worker writes `seal` there first and its reader checks it before it keeps the rest.
pub fn verify_stdout(link: Link, seal: &[u8; SEAL]) -> io::Result<()> {
    match link {
        #[cfg(target_os = "linux")]
        Link::Native => verify_native(&io::stdout(), seal),
        Link::Portable => {
            let report = stdout_file()?;
            if reads_back(&report)? {
                verify_portable(report, seal)
            } else {
                echo_seal(report, seal)
            }
        }
    }
}

/// Whether `report` is a file on disk, which the worker can read its seal back from, rather than
/// a pipe. Windows names a pipe a plain file, but one with no times, which a file on disk always
/// has.
pub(super) fn reads_back(report: &File) -> io::Result<bool> {
    let meta = report.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Ok(meta.is_file() && meta.creation_time() != 0)
    }
    #[cfg(unix)]
    {
        Ok(meta.is_file())
    }
}

/// Writes `seal` first on a stdout that cannot be read back, for its reader to check.
pub(super) fn echo_seal(mut report: File, seal: &[u8; SEAL]) -> io::Result<()> {
    use std::io::Write;
    io::stdout().flush()?;
    report.write_all(seal)?;
    report.flush()
}

/// Reads the seal in place, with no move of the shared offset, then truncates.
#[cfg(target_os = "linux")]
pub(super) fn verify_native(report: &impl std::os::fd::AsFd, seal: &[u8; SEAL]) -> io::Result<()> {
    let mut found = [0; SEAL];
    let read = rustix::io::pread(report, &mut found, 0)?;
    rustix::fs::ftruncate(report, 0)?;
    if read != found.len() || *seal != found {
        return Err(io::Error::other(CHANGED));
    }
    Ok(())
}

/// Reads the seal from the start, then truncates and rewinds, so the shared offset is back at 0.
pub(super) fn verify_portable(mut report: File, seal: &[u8; SEAL]) -> io::Result<()> {
    report.rewind()?;
    let mut found = [0; SEAL];
    report.read_exact(&mut found)?;
    report.set_len(0)?;
    report.rewind()?;
    if *seal == found {
        Ok(())
    } else {
        Err(io::Error::other(CHANGED))
    }
}

/// An early refusal can precede verification, leaving the coordinator's input at offset zero.
/// Never truncate a pipe or output a writer has already started. A reader must see extra output.
pub fn before_refusal() -> io::Result<()> {
    let mut report = stdout_file()?;
    if reads_back(&report)? && report.stream_position()? == 0 {
        report.set_len(0)?;
    }
    Ok(())
}

fn stdout_file() -> io::Result<File> {
    #[cfg(unix)]
    let handle = {
        use std::os::fd::AsFd;
        io::stdout().as_fd().try_clone_to_owned()?
    };
    #[cfg(windows)]
    let handle = {
        use std::os::windows::io::AsHandle;
        io::stdout().as_handle().try_clone_to_owned()?
    };
    Ok(File::from(handle))
}

/// A report of at most `capacity` bytes. The native link seals a memfd at that size, so a write
/// past it fails in the worker. The portable link cannot seal a file, so a report that grows past
/// it is refused when it is read. Either way a full report never certifies anything.
#[derive(Debug)]
pub struct Capture {
    file: File,
    capacity: usize,
}

/// What a [`Capture`] held once its writer ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    /// The text the writer wrote.
    Text(String),
    /// The writer reached the capacity, so the report may be cut.
    Full,
    /// The file held fewer bytes than the writer's offset says it wrote.
    Short,
}

impl Capture {
    pub fn create(link: Link, name: &CStr, capacity: usize) -> io::Result<Capture> {
        let file = match link {
            #[cfg(target_os = "linux")]
            Link::Native => {
                use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
                let file = File::from(memfd_create(
                    name,
                    MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
                )?);
                file.set_len(capacity as u64)?;
                fcntl_add_seals(&file, SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)?;
                file
            }
            Link::Portable => {
                let _ = name;
                let file = tempfile::tempfile()?;
                file.set_len(capacity as u64)?;
                file
            }
        };
        Ok(Capture { file, capacity })
    }

    /// The handle the worker writes through. It shares the capture's offset, which is how the
    /// reader learns how much was written.
    pub fn writer(&self) -> io::Result<File> {
        self.file.try_clone()
    }

    /// After the writer ended, the bytes it wrote.
    pub fn take(&mut self) -> io::Result<Taken> {
        let length = self.file.stream_position()?;
        if length >= self.capacity as u64 {
            return Ok(Taken::Full);
        }
        self.file.rewind()?;
        let mut contents = String::with_capacity(length as usize);
        (&mut self.file)
            .take(length)
            .read_to_string(&mut contents)?;
        if contents.len() as u64 != length {
            return Ok(Taken::Short);
        }
        Ok(Taken::Text(contents))
    }
}
