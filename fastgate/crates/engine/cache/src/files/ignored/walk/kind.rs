//! Which of the known kinds a folder that Git ignores is. A folder of no known kind counts file by
//! file.

use super::Walk;
use crate::files::Stop;
use crate::files::ignored::{name, python};
use fastgate_base::fs::regular;
use fastgate_base::ignored::{CACHE_TAG, CARGO_MARKER, Tag, cache_tag};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use crate::outputs::cache_name;

/// What an ignored folder is, by what lies in it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// An output by its tag or its name, as [`crate::outputs`] tells.
    Cache,
    Cargo,
    /// Another checkout of this repository, with tests of its own.
    Worktree,
    Node,
    Python,
    Vendor,
    /// Anything else. Each file counts.
    Files,
}

/// One entry of a folder.
pub(super) struct Child {
    pub(super) name: String,
    pub(super) folder: bool,
    pub(super) link: bool,
    /// Whether it is a link that leads to a folder.
    pub(super) folder_link: bool,
    pub(super) size: u64,
    pub(super) program: bool,
}

impl Walk<'_> {
    pub(super) fn kind(&self, path: &str, children: &[Child]) -> Result<Kind, Stop> {
        let has = |name: &str| children.iter().any(|child| child.name == name);
        let vendor = || has("modules.txt") || has("composer");
        let tag = || {
            let tagged = has(CACHE_TAG).then(|| cache_tag(&self.look.root.join(path)));
            tagged.flatten()
        };
        Ok(if has(python::CONFIG) {
            Kind::Python
        } else if has(CARGO_MARKER) {
            Kind::Cargo
        } else if let Some(tag) = tag() {
            match tag {
                Tag::Cargo => Kind::Cargo,
                Tag::Other => Kind::Cache,
            }
        } else if has(".git") && self.worktree(path)? {
            Kind::Worktree
        } else if self.wanted.vendor && name(path) == "vendor" && vendor() {
            Kind::Vendor
        } else {
            Kind::Files
        })
    }

    /// Whether this repository lists the folder as one of its own worktrees.
    fn worktree(&self, path: &str) -> Result<bool, Stop> {
        let mark = self.look.root.join(path).join(".git");
        let Ok(Some(text)) = regular::read(&mark, 1 << 16) else {
            return Ok(false);
        };
        let text = String::from_utf8_lossy(&text);
        let folder = text.trim().strip_prefix("gitdir:").map(str::trim);
        let folder =
            folder.and_then(|folder| fastgate_base::path::canonical(Path::new(folder)).ok());
        let own = self
            .repo
            .common_dir()
            .map(|common| common.join("worktrees"));
        let (Some(folder), Ok(own)) = (folder, own) else {
            return Ok(false);
        };
        let back = regular::read(&folder.join("gitdir"), 1 << 16)
            .ok()
            .flatten();
        let back = back.map(|back| PathBuf::from(String::from_utf8_lossy(&back).trim()));
        let real = |path: &Path| fastgate_base::path::canonical(path).ok();
        Ok(folder.parent() == Some(&own) && back.and_then(|back| real(&back)) == real(&mark))
    }
}

/// The kinds that a name alone tells.
pub(super) fn known(name: &str) -> Option<Kind> {
    match name {
        "node_modules" => Some(Kind::Node),
        name if cache_name(name) => Some(Kind::Cache),
        _ => None,
    }
}

/// A program or a library that a program loads.
pub fn runs(name: &str, meta: &fs::Metadata) -> bool {
    let ending = name.rsplit_once('.').map(|(_, ending)| ending);
    #[cfg(unix)]
    let executable = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
    #[cfg(windows)]
    let executable = meta.is_file() && ending == Some("exe");
    executable || library(ending)
}

/// Whether the name alone says that a program starts the file or loads it.
pub(in crate::files::ignored) fn runs_by_name(path: &Path) -> bool {
    let ending = path.extension().and_then(OsStr::to_str);
    library(ending) || cfg!(windows) && ending == Some("exe")
}

fn library(ending: Option<&str>) -> bool {
    matches!(ending, Some("dll" | "so" | "dylib" | "wasm"))
}
