//! The folder that one workspace and one Cargo folder have in a checkout's RAM cache. Its name is
//! made from both, so a compiler can prove by it that its own files belong there.

use crate::builds::Entry;
use sha2::{Digest, Sha256};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Makes the folder below `root` for the crates of `workspace` whose disk files are in `output`.
pub(super) fn make(
    root: &Path,
    workspace: &Path,
    output: &Path,
    entry: Entry,
) -> Result<PathBuf, String> {
    let path = root.join(name(workspace, output));
    if path.to_str().is_none() {
        return Err("the admitted Cargo target directory is not UTF-8".into());
    }
    entry(&path)?;
    if !path.symlink_metadata().is_ok_and(|info| info.is_dir()) {
        return Err("the admitted Cargo target directory could not be verified".into());
    }
    Ok(path)
}

pub(super) fn name(workspace: &Path, output: &Path) -> String {
    let mut digest = Sha256::new();
    digest.update(workspace.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(output.as_os_str().as_encoded_bytes());
    // A folder removed and made again at the same path has a different seed.
    if let Ok(meta) = output.symlink_metadata() {
        digest.update(meta.dev().to_le_bytes());
        digest.update(meta.ino().to_le_bytes());
    }
    fastgate_base::hex::encode(digest.finalize())
}

/// Whether `dir` is the folder of `output` and of `workspace`.
pub(super) fn is(dir: &Path, workspace: &Path, output: &Path) -> bool {
    dir.file_name()
        .is_some_and(|own| own == &*name(workspace, output))
}
