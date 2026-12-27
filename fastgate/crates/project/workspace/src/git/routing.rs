//! Verified routing files of a linked checkout. A redirected or unfamiliar
//! layout never supplies a substitute for a build's literal input.

use super::Repo;
use fastgate_base::{fs::regular, path::canonical};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub struct Routing {
    pub pointer: PathBuf,
    pub head: PathBuf,
    pub branch: Option<PathBuf>,
    pub state: [u8; 32],
}

fn read(path: &Path) -> Option<String> {
    let data = regular::read(path, 8192).ok()??;
    let line = String::from_utf8(data).ok()?;
    let line = line.trim_end_matches(['\r', '\n']);
    (!line.is_empty() && !line.contains(['\r', '\n'])).then(|| line.to_owned())
}

fn leads(path: &Path, prefix: &str, destination: &Path) -> Option<()> {
    let value = read(path)?;
    let there = path.parent()?.join(value.strip_prefix(prefix)?);
    (canonical(&there).ok()? == destination).then_some(())
}

impl Routing {
    pub fn of(root: &Path) -> Option<Self> {
        let repo = Repo::open(root).ok()?;
        let common = repo.common_dir().ok()?;
        let git = canonical(&repo.git_dir).ok()?;
        if git.parent()? != common.join("worktrees") || repo.top != root {
            return None;
        }
        let pointer = root.join(".git");
        let head = git.join("HEAD");
        leads(&pointer, "gitdir: ", &git)?;
        leads(&git.join("gitdir"), "", &pointer)?;
        leads(&git.join("commondir"), "", &common)?;
        let value = read(&head)?;
        let commit = repo.head().ok()??;
        let branch = if value == commit {
            None
        } else {
            let name = value.strip_prefix("ref: ")?;
            let path = common.join(name);
            if !name.starts_with("refs/heads/") || read(&path)? != commit {
                return None;
            }
            (canonical(&path).ok()? == path).then_some(())?;
            Some(path)
        };
        let mut hash = Sha256::new();
        for path in [root, git.as_path(), &pointer, &head] {
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(format!("{:?}", path.metadata().ok()?.created().ok()?));
        }
        hash.update(read(&pointer)?);
        hash.update(value);
        hash.update(commit);
        Some(Self {
            pointer,
            head,
            branch,
            state: hash.finalize().into(),
        })
    }

    pub fn watch(&self, path: &Path) -> Option<&'static str> {
        if path == self.pointer {
            Some("pointer")
        } else if path == self.head {
            Some("head")
        } else if Some(path) == self.branch.as_deref() {
            Some("branch")
        } else {
            None
        }
    }
}
