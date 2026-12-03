//! The hook's log: a new private file that receives its redacted output, and the excerpt a
//! finding quotes from it.

use crate::commands::queue::capture::Capture;
use crate::frame::spec::Failure;
use fastgate_diag::{Diagnostic, codes::queue};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::{fs::OpenOptionsExt, net::UnixStream};
use std::path::Path;
use std::process::Stdio;

const HEAD: usize = 1000;
const TAIL: usize = 3000;

pub(super) fn start(path: &Path, argv: &[String]) -> Result<(Capture, [Stdio; 2]), Failure> {
    let argv: Vec<_> = argv.iter().map(OsString::from).collect();
    let opened = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path);
    let (capture, out, err) = opened
        .and_then(|file| Capture::start(file, &argv, UnixStream::try_clone))
        .map_err(|error| {
            Diagnostic::error(
                &queue::QUEUE_IO,
                format!(
                    "could not open gate-check output log {}: {error}",
                    path.display()
                ),
            )
        })?;
    Ok((capture, [out, err]))
}

/// Drains the capture once the hook and everything it started have let go of its output, and
/// says what went wrong while the log was written.
pub(super) fn finish(capture: Capture) -> Vec<io::Error> {
    crate::commands::queue::capture::finish_all(vec![capture])
}

pub(super) fn excerpt(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length <= (HEAD + TAIL) as u64 {
        let mut bytes = Vec::new();
        file.take((HEAD + TAIL) as u64).read_to_end(&mut bytes)?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    let mut head = [0; HEAD];
    let mut tail = [0; TAIL];
    file.read_exact(&mut head)?;
    file.seek(SeekFrom::Start(length - TAIL as u64))?;
    file.read_exact(&mut tail)?;
    Ok(format!(
        "{}\n… {} bytes omitted …\n{}",
        String::from_utf8_lossy(&head),
        length - (HEAD + TAIL) as u64,
        String::from_utf8_lossy(&tail),
    ))
}
