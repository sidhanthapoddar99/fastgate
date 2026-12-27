//! Compare a build script by the bytes it gave Cargo and the files it made.
//! Only verified Git watch destinations have a different spelling in another checkout.

use super::{Kind, Session};
use fastgate_base::{fs::regular, path::canonical};
use fastgate_reuse::compiled::Scripts;
use fastgate_workspace::git::routing::{Routing, Watch};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

impl Session {
    pub(super) fn scripts(&self, refusal: &mut Option<String>) -> Option<Scripts> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let root = &self.workspace_root;
        let pointer = root.join(".git");
        let head = pointer.join("HEAD");
        let watches = self.observed.iter().any(|(key, (_, read))| {
            read.files.keys().any(|p| {
                (p.ends_with(".git") && fastgate_base::path::lexical(p) == pointer)
                    || (p.ends_with(".git/HEAD") && fastgate_base::path::lexical(p) == head)
            }) && self
                .call_trusted
                .get(key)
                .or_else(|| self.all_compiled.get(key))
                .is_some_and(|unit| unit.kind == Kind::ScriptRun)
        });
        if !watches {
            return None;
        }
        if !can_compare(&pointer, fastgate_base::path::checkout_id(root), refusal) {
            return None;
        }
        self.script_outputs(&Routing::of(root)?)
    }

    fn script_outputs(&self, git: &Routing) -> Option<Scripts> {
        let root = &self.workspace_root;
        let mut hashes = BTreeMap::new();
        let mut watched = BTreeSet::new();
        for (key, (package, inputs)) in &self.observed {
            let unit = self
                .call_trusted
                .get(key)
                .or_else(|| self.all_compiled.get(key))?;
            let script = unit.kind == Kind::ScriptRun;
            for path in inputs.files.keys() {
                let path = fastgate_base::path::lexical(path);
                if git.watch(&path).is_some() && !script {
                    return None;
                }
            }
            if script {
                let dir = unit.unit_dir.as_ref()?;
                let digest = output(dir, package, git, &mut watched)?;
                if hashes
                    .insert(package.strip_prefix(root).ok()?, digest)
                    .is_some()
                {
                    return None;
                }
            }
        }
        if !watched.contains(&git.head) {
            return None;
        }
        let mut hash = Sha256::new();
        feed(&mut hash, git.commit.as_bytes());
        for (name, digest) in hashes {
            feed(&mut hash, name.as_os_str().as_encoded_bytes());
            hash.update(digest);
        }
        Some(Scripts {
            digest: hash.finalize().into(),
            watched,
        })
    }
}

fn can_compare(
    pointer: &Path,
    identity: Result<[u8; 16], String>,
    refusal: &mut Option<String>,
) -> bool {
    if let Err(why) = identity {
        // A linked checkout needs the lane's identity even for a local match.
        // The main checkout can still rely on its literal Git file stamps.
        if pointer.is_file() {
            refusal.get_or_insert(why);
        }
        return false;
    }
    true
}

fn feed(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn output(
    dir: &Path,
    package: &Path,
    git: &Routing,
    watched: &mut BTreeSet<PathBuf>,
) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    let data = regular::read(&dir.join("run/stdout"), 4 << 20).ok()??;
    let text = std::str::from_utf8(&data).ok()?;
    for line in text.split_inclusive('\n') {
        let prefixes = ["cargo:rerun-if-changed=", "cargo::rerun-if-changed="];
        let watch = prefixes.iter().find_map(|p| line.strip_prefix(p));
        if let Some(name) = watch {
            let path = package.join(name.trim_end_matches(['\r', '\n']));
            let clean = fastgate_base::path::lexical(&path);
            if let Some(role) = git.watch(&clean) {
                if canonical(&path).ok()? != clean {
                    return None;
                }
                watched.insert(clean);
                // A linked worktree has extra indirections. Its script must
                // still watch the same logical HEAD and branch as the producer.
                match role {
                    Watch::Link => {}
                    Watch::Head => hash.update([1, 0]),
                    Watch::Branch => hash.update([1, 1]),
                }
                continue;
            }
        }
        hash.update([0]);
        feed(&mut hash, line.as_bytes());
    }
    hash.update([2]);
    let mut remaining = 64 << 20;
    files(&mut hash, &dir.join("out"), &mut remaining, 0)?;
    Some(hash.finalize().into())
}

fn files(hash: &mut Sha256, folder: &Path, remaining: &mut usize, depth: usize) -> Option<()> {
    if depth > 32 || !fs::symlink_metadata(folder).ok()?.is_dir() {
        return None;
    }
    let entries = fs::read_dir(folder)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut entries = entries;
    entries.sort_by_key(|entry| entry.file_name());
    hash.update((entries.len() as u64).to_le_bytes());
    for entry in entries {
        feed(hash, entry.file_name().as_encoded_bytes());
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            hash.update([0]);
            files(hash, &entry.path(), remaining, depth + 1)?;
        } else if kind.is_file() {
            hash.update([1]);
            let bytes = regular::read(&entry.path(), *remaining).ok()??;
            *remaining = remaining.checked_sub(bytes.len())?;
            feed(hash, &bytes);
        } else {
            return None;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_birth_time_only_refuses_a_linked_checkouts_local_pass() {
        let root = tempfile::tempdir().unwrap();
        let pointer = root.path().join(".git");
        fs::create_dir(&pointer).unwrap();
        let missing = || Err("no birth time".to_owned());
        let mut refusal = None;
        assert!(!can_compare(&pointer, missing(), &mut refusal));
        assert_eq!(refusal, None);
        fs::remove_dir(&pointer).unwrap();
        fs::write(&pointer, "gitdir: elsewhere").unwrap();
        assert!(can_compare(&pointer, Ok([1; 16]), &mut refusal));
        assert_eq!(refusal, None);
        assert!(!can_compare(&pointer, missing(), &mut refusal));
        assert_eq!(refusal.as_deref(), Some("no birth time"));
    }
}
