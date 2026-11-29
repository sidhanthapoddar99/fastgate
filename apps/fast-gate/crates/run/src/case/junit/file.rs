//! The report file a runner wrote: read only when it is the runner's own, and kept masked.

use super::parse;
use crate::case::CaseResult;
use std::path::Path;

/// The cases in the report a runner wrote at `path`: `None` when it wrote none, an error when the
/// file is not the runner's own, cannot be read, or is not a whole JUnit document. The file is then
/// replaced by its text through `mask`, a report or not, because a file kept in the run's folder
/// holds raw test output, secrets included.
pub fn read_kept(
    path: &Path,
    mask: &dyn Fn(&str) -> String,
) -> Result<Option<Vec<CaseResult>>, String> {
    let Some(xml) = read_own(path)? else {
        return Ok(None);
    };
    let parsed = parse(&xml);
    replace(path, &mask(&xml)).map_err(|e| format!("it could not be replaced masked: {e}"))?;
    parsed.map(Some)
}

/// The text of the regular file at `path`, `None` when there is none. A link, anything that is not
/// a regular file, and a file of another owner than the folder it lies in are refused before a
/// byte is read: the folder is the run's own, so only the runner can have put a file of its owner
/// there, and nothing outside it is ever read or replaced through a name in it.
fn read_own(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let folder = path
        .parent()
        .ok_or_else(|| format!("{} has no folder", path.display()))?;
    let owner = std::fs::metadata(folder)
        .map_err(|e| format!("{} could not be looked at: {e}", folder.display()))?
        .uid();
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(format!(
                "{} is a link, not a report the runner wrote",
                path.display()
            ));
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.uid() != owner {
        return Err(format!(
            "{} belongs to another user than its folder",
            path.display()
        ));
    }
    let mut xml = String::new();
    file.read_to_string(&mut xml)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(xml))
}

/// Puts `text` at `path` by a new file renamed over the old name, so the name is replaced, never
/// written through.
fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let fresh = path.with_extension("masked.tmp");
    let _ = std::fs::remove_file(&fresh);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&fresh)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&fresh, path)
}
