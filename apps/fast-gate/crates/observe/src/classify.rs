//! Classifies actual paths. A relative key never turns an unknown host path into a project input.

use crate::{Evidence, Input, InputKind, InputSource, Unkeyable, executable, trace::Access};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct External {
    /// The canonical absolute root, independently verified by the provider.
    pub root: PathBuf,
    pub provider: String,
    pub identity: String,
}

#[derive(Debug, Clone)]
pub struct Policy {
    pub root: PathBuf,
    pub git_dirs: Vec<PathBuf>,
    pub derived: BTreeMap<PathBuf, String>,
    pub external: Vec<External>,
}

impl Policy {
    pub fn project(root: PathBuf) -> Self {
        Self {
            git_dirs: vec![root.join(".git")],
            root,
            derived: BTreeMap::new(),
            external: Vec::new(),
        }
    }

    pub(crate) fn record(&self, evidence: &mut Evidence, access: Access) {
        self.record_access(evidence, access, 0);
    }

    fn record_access(&self, evidence: &mut Evidence, access: Access, depth: u32) {
        let mut hops = Vec::new();
        let path = match resolve(&access.path, true, &mut hops) {
            Ok(path) => path,
            Err(reason) => {
                evidence.unkeyable.insert(reason);
                return;
            }
        };
        for hop in hops {
            self.add(evidence, hop, InputKind::Metadata);
        }
        if let Some(resolved) = access.resolved {
            let direct = resolve(&resolved, false, &mut Vec::new());
            if direct.as_ref() != Ok(&path) {
                evidence.unkeyable.insert(Unkeyable::IncompleteTrace);
            }
            self.add(evidence, resolved, access.kind);
        }
        if access.kind == InputKind::Executable {
            if path.file_name().is_some_and(|name| name == "docker") {
                evidence.unkeyable.insert(Unkeyable::Docker);
            }
            self.interpreter(evidence, &path, depth);
        }
        self.add(evidence, path, access.kind);
    }

    fn interpreter(&self, evidence: &mut Evidence, path: &Path, depth: u32) {
        if depth >= 5 {
            evidence.unkeyable.insert(Unkeyable::IncompleteTrace);
            return;
        }
        match executable::interpreter(path) {
            Ok(Some(interpreter)) => self.record_access(
                evidence,
                Access {
                    kind: InputKind::Executable,
                    path: interpreter,
                    resolved: None,
                },
                depth + 1,
            ),
            Ok(None) => {}
            Err(reason) => {
                evidence.unkeyable.insert(reason);
            }
        }
    }

    fn add(&self, evidence: &mut Evidence, path: PathBuf, kind: InputKind) {
        if forbidden(&path) {
            evidence.unkeyable.insert(Unkeyable::ForbiddenPath);
            return;
        }
        if self.git_dirs.iter().any(|dir| path.starts_with(dir)) {
            evidence.reads_git = true;
        }
        if let Some(device) = match path.to_str() {
            Some("/dev/null") => Some(3),
            Some("/dev/zero") => Some(5),
            _ => None,
        } {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            if !path.symlink_metadata().is_ok_and(|m| {
                m.file_type().is_char_device() && m.rdev() == nix::sys::stat::makedev(1, device)
            }) {
                evidence.unkeyable.insert(Unkeyable::UnknownRoot(path));
            }
            return;
        }
        match self.classify(&path) {
            Some((path, source)) => {
                evidence.inputs.insert(Input { kind, path, source });
            }
            None => {
                evidence.unkeyable.insert(Unkeyable::UnknownRoot(path));
            }
        }
    }

    fn classify(&self, path: &Path) -> Option<(PathBuf, InputSource)> {
        if let Ok(relative) = path.strip_prefix(&self.root) {
            let source = self
                .derived
                .iter()
                .filter(|(root, _)| relative.starts_with(root))
                .max_by_key(|(root, _)| root.components().count())
                .map_or(InputSource::Project, |(_, producer)| InputSource::Derived {
                    producer: producer.clone(),
                });
            return Some((key_path(relative), source));
        }
        let external = self
            .external
            .iter()
            .filter(|e| {
                !e.provider.is_empty() && !e.identity.is_empty() && path.starts_with(&e.root)
            })
            .max_by_key(|e| e.root.components().count())?;
        Some((
            key_path(path.strip_prefix(&external.root).ok()?),
            InputSource::External {
                provider: external.provider.clone(),
                identity: external.identity.clone(),
            },
        ))
    }
}

pub fn forbidden(path: &Path) -> bool {
    path.components().any(|c| {
        let name = c.as_os_str().as_encoded_bytes();
        name == b".cswap"
            || name == b".env"
            || (name.starts_with(b".env.") && name != b".env.template")
    })
}

fn key_path(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        path.to_owned()
    }
}

fn resolve(path: &Path, follow_last: bool, hops: &mut Vec<PathBuf>) -> Result<PathBuf, Unkeyable> {
    if !path.is_absolute() {
        return Err(Unkeyable::IncompleteTrace);
    }
    let mut rest = path.to_owned();
    for _ in 0..=40 {
        match walk(&rest, follow_last, hops)? {
            Walk::Done(path) => return Ok(path),
            Walk::Link(path) => rest = path,
        }
    }
    Err(Unkeyable::IncompleteTrace)
}

enum Walk {
    Done(PathBuf),
    Link(PathBuf),
}

fn walk(path: &Path, follow_last: bool, hops: &mut Vec<PathBuf>) -> Result<Walk, Unkeyable> {
    let mut walked = PathBuf::from("/");
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::Normal(name) => walked.push(name),
            Component::ParentDir => {
                walked.pop();
                continue;
            }
            _ => continue,
        }
        if forbidden(&walked) {
            return Err(Unkeyable::ForbiddenPath);
        }
        if parts.peek().is_none() && !follow_last {
            continue;
        }
        match fs::read_link(&walked) {
            Ok(link) => {
                hops.push(walked.clone());
                walked.pop();
                return Ok(Walk::Link(
                    walked.join(link).join(parts.collect::<PathBuf>()),
                ));
            }
            Err(e) if matches!(e.raw_os_error(), Some(2 | 20 | 22)) => {}
            Err(_) => return Err(Unkeyable::IncompleteTrace),
        }
    }
    Ok(Walk::Done(walked))
}
