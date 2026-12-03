//! Where a call's relative or empty path starts, from strace's `-yy` names: the working
//! directory, or the directory descriptor the call named.
//!
//! A closed launch starts the process tree with no descriptor but its own pipes and `/dev/null`,
//! so a descriptor that names no path, such as a pipe, a socket, an anonymous inode or a file
//! with no name left, was made by the tree itself. A relative path from a removed directory still
//! asks something, at least through `..`, and cannot be placed, so it makes the trace incomplete.
//!
//! strace marks a descriptor whose file has no name left after its brackets, as `3</d/w>(deleted)`,
//! and prints a real name that ends in ` (deleted)` inside them, as `3</d/w (deleted)>`. It
//! prints the working directory of `AT_FDCWD` as the kernel names it, which marks a removed
//! directory and one whose real name ends in ` (deleted)` alike, so neither can be placed.

use super::{Base, Kernel, cwd};
use crate::trace::{Parsed, fields};
use std::path::{Path, PathBuf};

const REMOVED_BASE: &str = "a relative path from a directory strace marked deleted";
const MARKED_CWD: &str = "a path from a working directory strace marked deleted";

/// Where a call's path starts.
pub(super) enum Start {
    At(Base),
    /// A descriptor that names no path, which the tree made itself.
    Pathless,
}

/// Where a relative or empty path starts: the working directory, or the directory descriptor.
pub(super) fn locate(
    trace: &mut Parsed,
    pid: u32,
    dir: Option<&str>,
    path: &Path,
) -> Option<Start> {
    let Some(text) = dir else {
        return cwd::current(trace, pid).map(|path| Start::At(Base::Cwd(path)));
    };
    let number = text.split_once('<').map_or(text, |(number, _)| number);
    if number == "AT_FDCWD" {
        return working(trace, pid, text);
    }
    number.parse::<i32>().ok()?;
    match named(text)? {
        Kernel::Path(path) => Some(Start::At(Base::Descriptor(path))),
        Kernel::Deleted(_) if !path.as_os_str().is_empty() => {
            trace.incomplete_because(REMOVED_BASE);
            None
        }
        Kernel::Deleted(_) | Kernel::Object(_) => Some(Start::Pathless),
        Kernel::FileSystem { .. } => None,
    }
}

/// Where a path from `AT_FDCWD` starts. A working directory strace marked deleted may be a removed
/// one or a real name, so no path from it, the empty one included, can be placed.
fn working(trace: &mut Parsed, pid: u32, text: &str) -> Option<Start> {
    match named(text) {
        None => cwd::current(trace, pid).map(|path| Start::At(Base::Cwd(path))),
        Some(Kernel::Path(path)) if !marked_deleted(&path) => {
            cwd::settled(trace, pid)?;
            Some(Start::At(Base::Cwd(path)))
        }
        Some(Kernel::Path(_) | Kernel::Deleted(_)) => {
            trace.incomplete_because(MARKED_CWD);
            None
        }
        Some(Kernel::Object(_) | Kernel::FileSystem { .. }) => None,
    }
}

/// strace's `-yy` name in a descriptor such as `3</p/file>`, or `None` when it printed none. A
/// file with no name left is `3</p/file>(deleted)`; a real name keeps its ` (deleted)` ending.
pub(super) fn named(text: &str) -> Option<Kernel> {
    let text = text.trim();
    let (text, removed) = match text.strip_suffix("(deleted)") {
        Some(rest) if rest.ends_with('>') => (rest, true),
        _ => (text, false),
    };
    let (_, label) = text.split_once('<')?;
    let label = label.strip_suffix('>')?;
    if !label.starts_with('/') {
        return (!removed).then(|| Kernel::Object(label.to_owned()));
    }
    let name = PathBuf::from(fields::decode(fields::annotation(text)?)?);
    Some(if removed {
        Kernel::Deleted(name)
    } else {
        Kernel::Path(name)
    })
}

/// Whether a name ends the way the kernel marks a removed directory's name.
fn marked_deleted(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(b" (deleted)")
}
