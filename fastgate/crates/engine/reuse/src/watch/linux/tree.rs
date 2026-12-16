//! Observe unlisted folders without including their names or contents in the key.
use super::{Stamp, Watch};
use fastgate_base::ignored::{CACHES, READ_BYTES, READ_FILES};
use rustix::fs::inotify::{self, WatchFlags};
use std::path::Path;

impl Watch {
    pub(super) fn add_tree(
        &mut self,
        root: &Path,
        name: &str,
        before: &mut dyn FnMut(&Path, u64),
    ) -> Result<(), String> {
        let Some(branches) = branches(root, name, before)? else {
            self.shallow.push(name.to_owned());
            return self.output(root, name, true);
        };
        for path in branches {
            self.output(&path, name, true)?;
        }
        Ok(())
    }

    // A watch on a folder sees its immediate children, including future files.
    // Enumerate before installing watches so our own walk cannot veto a pass.
    pub(super) fn output(&mut self, path: &Path, name: &str, folder: bool) -> Result<(), String> {
        Stamp::read(path, folder)?;
        let stamp = Stamp::Output;
        let mut flags = stamp.flags();
        if folder {
            flags |= WatchFlags::ONLYDIR;
        }
        let id = inotify::add_watch(&self.fd, path, flags)
            .map_err(|why| format!("cannot watch ignored folder `{name}`: {why}"))?;
        if self.names.insert(id, (path.to_owned(), stamp)).is_some() {
            return Err(format!("ambiguous ignored folder `{name}`"));
        }
        Ok(())
    }
}

fn branches(
    root: &Path,
    name: &str,
    before: &mut dyn FnMut(&Path, u64),
) -> Result<Option<Vec<std::path::PathBuf>>, String> {
    let mut pending = vec![root.to_owned()];
    let mut branches = Vec::new();
    let mut files = 0;
    let mut bytes = 0u64;
    let failed = |e| format!("cannot observe ignored folder `{name}`: {e}");
    while let Some(path) = pending.pop() {
        if branches.len() + pending.len() >= READ_FILES {
            return Ok(None);
        }
        for entry in std::fs::read_dir(&path).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let basename = entry.file_name();
            let component = basename.to_str();
            if component.is_some_and(fastgate_base::fs::own_output::private_name) {
                continue;
            }
            let file = entry.path();
            let meta = std::fs::symlink_metadata(&file).map_err(failed)?;
            if meta.is_dir() {
                if !component.is_some_and(|s| CACHES.contains(&s)) {
                    pending.push(file);
                }
            } else {
                files += 1;
                bytes = bytes.saturating_add(meta.len());
                if files > READ_FILES || bytes > READ_BYTES {
                    return Ok(None);
                }
                if !meta.is_file() {
                    return Err(format!("unwatchable entry in ignored folder `{name}`"));
                }
                before(&file, meta.len());
            }
        }
        branches.push(path);
    }
    Ok(Some(branches))
}

/// Whether this ignored path would receive a direct-child watch only.
pub fn shallow(root: &Path) -> bool {
    root.is_dir() && matches!(branches(root, "", &mut |_, _| {}), Ok(None))
}
