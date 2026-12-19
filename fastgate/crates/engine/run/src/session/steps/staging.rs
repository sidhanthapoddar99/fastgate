//! A worker can write its own run directory, including any staged regular files.
//! Preserve serial access for layouts such as pipes and links that cannot be copied.

use std::fs;
use std::io;
use std::path::Path;

pub(super) fn can_copy(source: &Path) -> bool {
    walk(source, None).is_ok()
}

pub(super) fn copy(source: &Path, destination: &Path) -> io::Result<()> {
    walk(source, Some(destination))
}

fn walk(source: &Path, destination: Option<&Path>) -> io::Result<()> {
    let mut pending = vec![(source.to_owned(), destination.map(Path::to_owned))];
    while let Some((from, to)) = pending.pop() {
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let output = to.as_ref().map(|p| p.join(entry.file_name()));
            if kind.is_dir() {
                if let Some(path) = &output {
                    fs::create_dir(path)?;
                }
                pending.push((entry.path(), output));
            } else if kind.is_file() {
                if let Some(path) = &output {
                    fs::copy(entry.path(), path)?;
                }
            } else {
                return Err(io::Error::other("special file in the staging directory"));
            }
        }
    }
    Ok(())
}
