//! Classifies actual paths. A relative key never turns an unknown host path into a project input.

use crate::{
    Evidence, Input, InputKind, InputSource, Presence, ReadOnlyRoot, Unkeyable, executable,
    trace::Access,
};
use std::{
    collections::BTreeMap,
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
    pub(crate) root: PathBuf,
    pub git_dirs: Vec<PathBuf>,
    pub derived: BTreeMap<PathBuf, String>,
    pub external: Vec<External>,
    pub(crate) protected: Option<ReadOnlyRoot>,
}

impl Policy {
    pub fn project(root: PathBuf) -> Self {
        Self {
            git_dirs: vec![root.join(".git")],
            root,
            derived: BTreeMap::new(),
            external: Vec::new(),
            protected: None,
        }
    }

    pub fn protected(root: ReadOnlyRoot) -> Self {
        let logical = root.path().to_owned();
        Self::projected(root, logical)
    }

    pub fn projected(root: ReadOnlyRoot, logical: PathBuf) -> Self {
        let mut policy = Self::project(logical);
        policy.protected = Some(root);
        policy
    }

    pub(crate) fn record(&self, evidence: &mut Evidence, access: Access) {
        self.record_access(evidence, access, 0);
    }

    fn record_access(&self, evidence: &mut Evidence, access: Access, depth: u32) {
        let sealed = || {
            self.protected
                .as_ref()
                .is_some_and(|root| root.binds(&self.root, &access.path, access.presence))
                .then(|| access.path.clone())
        };
        let Some(path) = access.resolved.or_else(sealed) else {
            evidence.unkeyable.insert(Unkeyable::UnboundPath);
            self.add(evidence, access.path, access.kind, access.presence);
            return;
        };
        if access.path != path {
            // The descriptor shows the object path at the syscall. The original spelling
            // can suggest a link input, but does not identify the links it traversed.
            evidence.unkeyable.insert(Unkeyable::UnboundPath);
            self.add(evidence, access.path, InputKind::Metadata, access.presence);
        }
        if access.kind == InputKind::Executable {
            if path.file_name().is_some_and(|name| name == "docker") {
                evidence.unkeyable.insert(Unkeyable::Docker);
            }
            self.interpreter(evidence, &path, depth);
        }
        self.add(evidence, path, access.kind, access.presence);
    }

    fn interpreter(&self, evidence: &mut Evidence, path: &Path, depth: u32) {
        if depth >= 5 {
            evidence.unkeyable.insert(Unkeyable::IncompleteTrace);
            return;
        }
        let file = self.protected.as_ref().and_then(|root| {
            let relative = path.strip_prefix(&self.root).ok()?;
            root.binds(&self.root, path, Presence::Present)
                .then(|| root.path().join(relative))
        });
        match executable::interpreter(file.as_deref().unwrap_or(path)) {
            Ok(Some(interpreter)) => self.record_access(
                evidence,
                Access {
                    kind: InputKind::Executable,
                    path: interpreter,
                    resolved: None,
                    presence: Presence::Present,
                },
                depth + 1,
            ),
            Ok(None) => {}
            Err(reason) => {
                evidence.unkeyable.insert(reason);
            }
        }
    }

    fn add(&self, evidence: &mut Evidence, path: PathBuf, kind: InputKind, presence: Presence) {
        if presence == Presence::Unknown {
            evidence.unkeyable.insert(Unkeyable::UnknownPresence);
        }
        if forbidden(&path) {
            evidence.unkeyable.insert(Unkeyable::ForbiddenPath);
            return;
        }
        if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
            evidence.unkeyable.insert(Unkeyable::UnboundPath);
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
            if self.protected.is_some() && kind == InputKind::Metadata {
                evidence.unkeyable.insert(Unkeyable::UnverifiedDescriptor);
                return;
            }
            if !path.symlink_metadata().is_ok_and(|m| {
                m.file_type().is_char_device() && m.rdev() == nix::sys::stat::makedev(1, device)
            }) {
                evidence.unkeyable.insert(Unkeyable::UnknownRoot(path));
            }
            return;
        }
        match self.classify(&path) {
            Some((path, source)) => {
                evidence.inputs.insert(Input {
                    kind,
                    path,
                    source,
                    presence,
                });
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
        path.components().collect()
    }
}
