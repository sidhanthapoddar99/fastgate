//! Files on the verified route from a checkout to its HEAD commit.
//! Only those files can stand in for a build script's Git watches.

use super::Repo;
use fastgate_base::{
    fs::regular,
    path::{canonical, lexical},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Routing {
    pub head: PathBuf,
    pub commit: String,
    pub state: [u8; 32],
    files: BTreeMap<PathBuf, Watch>,
}

#[derive(Clone, Copy)]
pub enum Watch {
    /// A step only needed when Git's directories are apart.
    Link,
    Head,
    Branch,
}

#[derive(Default)]
struct Route {
    files: BTreeMap<PathBuf, Watch>,
    hash: Sha256,
}

impl Route {
    fn observe(&mut self, path: &Path, value: &[u8]) -> Option<()> {
        self.hash.update(path.as_os_str().as_encoded_bytes());
        self.hash.update([0]);
        self.hash
            .update(format!("{:?}", path.metadata().ok()?.created().ok()?));
        self.hash.update((value.len() as u64).to_le_bytes());
        self.hash.update(value);
        Some(())
    }

    fn line(&mut self, path: &Path, role: Watch) -> Option<String> {
        let data = regular::read(path, 8192).ok()??;
        self.observe(path, &data)?;
        self.files.insert(path.to_owned(), role);
        let line = String::from_utf8(data).ok()?;
        let line = line.trim_end_matches(['\r', '\n']);
        (!line.is_empty() && !line.contains(['\r', '\n'])).then(|| line.to_owned())
    }

    fn link(&mut self, path: &Path, prefix: &str, destination: &Path) -> Option<()> {
        let value = self.line(path, Watch::Link)?;
        let there = path.parent()?.join(value.strip_prefix(prefix)?);
        (lexical(&there) == destination && canonical(&there).ok()? == destination).then_some(())
    }

    fn directories(&mut self, root: &Path, git: &Path, common: &Path) -> Option<()> {
        let pointer = root.join(".git");
        self.observe(root, &[])?;
        self.observe(git, &[])?;
        if git == common {
            return (git == pointer && !pointer.is_symlink()).then_some(());
        }
        if git.parent()? != common.join("worktrees") {
            return None;
        }
        self.link(&pointer, "gitdir: ", git)?;
        self.link(&git.join("gitdir"), "", &pointer)?;
        self.link(&git.join("commondir"), "", common)
    }

    /// A loose ref shadows any packed one. A link, symbolic hop, unknown
    /// storage format or unreadable ref never proves a routing watch.
    fn branch(&mut self, common: &Path, name: &str, commit: &str) -> Option<()> {
        if !name.starts_with("refs/heads/") {
            return None;
        }
        let path = common.join(name);
        match path.symlink_metadata() {
            Ok(_) => {
                if canonical(&path).ok()? != path || self.line(&path, Watch::Branch)? != commit {
                    return None;
                }
            }
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => {
                let packed = common.join("packed-refs");
                let data = regular::read(&packed, 16 << 20).ok()??;
                let wanted = format!("{commit} {name}");
                if !data
                    .split(|byte| *byte == b'\n')
                    .any(|line| line == wanted.as_bytes())
                {
                    return None;
                }
                self.observe(&packed, &data)?;
                self.files.insert(packed, Watch::Branch);
            }
            Err(_) => return None,
        }
        Some(())
    }
}

impl Routing {
    pub fn of(root: &Path) -> Option<Self> {
        let repo = Repo::open(root).ok()?;
        if repo.top != root {
            return None;
        }
        let common = repo.common_dir().ok()?;
        let git = canonical(&repo.git_dir).ok()?;
        let mut route = Route::default();
        route.directories(root, &git, &common)?;
        let head = git.join("HEAD");
        let value = route.line(&head, Watch::Head)?;
        let commit = repo.head().ok()??;
        if value != commit {
            route.branch(&common, value.strip_prefix("ref: ")?, &commit)?;
        }
        Some(Self {
            head,
            commit,
            state: route.hash.finalize().into(),
            files: route.files,
        })
    }

    pub fn watch(&self, path: &Path) -> Option<Watch> {
        self.files.get(path).copied()
    }
}
