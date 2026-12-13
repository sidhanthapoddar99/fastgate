use super::listing::{Listing, Unusual};
use super::refusal;
use crate::Unkeyable;
use std::{fs, io, path::Path};

pub(super) fn children(root: &Path, dir: &Path) -> Result<Option<fs::ReadDir>, Unkeyable> {
    match fastgate_base::path::canonical(dir) {
        Ok(path) if path == dir => {}
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => {
            return Err(refusal(
                "an input glob traverses an unresolved or linked directory",
            ));
        }
    }
    if dir != root {
        verify_repo_boundary(dir)?;
    }
    match fs::read_dir(dir) {
        Ok(children) => Ok(Some(children)),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(refusal("an input glob's directory could not be listed")),
    }
}

/// A literal glob prefix can jump past the nearest repository boundary.
pub(super) fn verify_repo_prefix(root: &Path, relative: &Path) -> Result<(), Unkeyable> {
    let mut prefix = root.to_owned();
    for part in relative.components() {
        prefix.push(part);
        match prefix.symlink_metadata() {
            Ok(meta) if meta.is_dir() => verify_repo_boundary(&prefix)?,
            Ok(_) => break,
            Err(why) if why.kind() == io::ErrorKind::NotFound => break,
            Err(_) => {
                return Err(refusal(
                    "an input glob's Git boundary could not be verified",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn verify_repo_boundary(dir: &Path) -> Result<(), Unkeyable> {
    match dir.join(".git").symlink_metadata() {
        Ok(_) => Err(refusal(
            "an input glob crosses into a nested Git repository",
        )),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(refusal(
            "an input glob's Git boundary could not be verified",
        )),
    }
}

/// A derived folder's inputs come from this checkout's Git inventory, which lists a submodule or
/// a nested repository as one entry and none of its files. So a folder that is, lies inside or
/// holds a nested repository is refused, because an edit there would leave the key unchanged.
pub(super) fn verify_derived_folders(
    root: &Path,
    folders: &[std::path::PathBuf],
    listing: &Listing<'_>,
    inventory: &[String],
) -> Result<(), Unkeyable> {
    for folder in folders {
        verify_repo_prefix(root, folder)?;
        let unusual = listing.unusual(root, folder, inventory)?;
        if unusual
            .iter()
            .any(|(_, entry)| matches!(entry, Unusual::Folder))
        {
            return Err(refusal(
                "a derived input folder holds a nested Git repository",
            ));
        }
    }
    Ok(())
}
