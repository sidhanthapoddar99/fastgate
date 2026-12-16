//! The files that the command a person started writes its own output to.
//!
//! A shell can send that output to a file of the project, as in `fastgate run > out.txt`. The file
//! then differs in every run and says nothing of the project. Only the process that the person
//! started holds it as its output, so that process names it to each process it starts. The file is
//! known by its identity and not by its path, so another file put at the path counts.

use super::file::{FileId, id_at, id_from_file};
use std::fs::File;
use std::path::Path;
use std::sync::OnceLock;

static FILES: OnceLock<Vec<FileId>> = OnceLock::new();

/// Keeps `files` for this process, as the one that started it named them. Only the first call
/// counts.
pub fn keep(files: Vec<FileId>) {
    let _ = FILES.set(files);
}

/// The files that [`keep`] got.
pub fn files() -> &'static [FileId] {
    FILES.get().map_or(&[], Vec::as_slice)
}

/// Whether the entry at `path`, below `root`, is one of the [`files`]. One whose identity cannot be
/// read is not.
pub fn is_at(root: &Path, path: &str) -> bool {
    !files().is_empty() && id_at(&root.join(path)).is_ok_and(|id| files().contains(&id))
}

/// The regular files that this process's own standard output and standard error lead to and that
/// are still empty. One that held something before, as with `>>`, may hold what a test reads.
pub fn of_this_process() -> Vec<FileId> {
    #[cfg(unix)]
    let streams = {
        use std::os::fd::AsFd;
        let (out, err) = (std::io::stdout(), std::io::stderr());
        [
            out.as_fd().try_clone_to_owned(),
            err.as_fd().try_clone_to_owned(),
        ]
    };
    #[cfg(windows)]
    let streams = {
        use std::os::windows::io::AsHandle;
        let (out, err) = (std::io::stdout(), std::io::stderr());
        [
            out.as_handle().try_clone_to_owned(),
            err.as_handle().try_clone_to_owned(),
        ]
    };
    let files = streams.into_iter().flatten().map(File::from);
    let is_new = |meta: std::fs::Metadata| meta.is_file() && meta.len() == 0;
    files
        .filter(|file| file.metadata().is_ok_and(is_new))
        .filter_map(|file| id_from_file(&file).ok())
        .collect()
}
