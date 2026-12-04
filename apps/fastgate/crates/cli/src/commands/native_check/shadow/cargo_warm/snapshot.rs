//! Capture the existing build namespace before Cargo can consume or change it.

use super::layout::{cargo_name, valid_hash};
use fastgate_answer::{ArtifactSnapshot, GuardedRead, Kind, Root, Stamp};
use fastgate_home::{CargoRootIdentity, Home, ProjectId};
use fastgate_lint::Recording;
use fastgate_observe::{CargoFingerprintIdentity, CargoTargetIdentity};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(in super::super) struct Before {
    pub(super) root: PathBuf,
    pub snapshot: ArtifactSnapshot,
    pub(super) script_inputs: BTreeMap<PathBuf, GuardedRead>,
    identity: CargoTargetIdentity,
}

impl Before {
    pub(in super::super) fn capture(
        root: PathBuf,
        home: &Home,
        project: &ProjectId,
        scripts: bool,
    ) -> Option<Self> {
        let snapshot = ArtifactSnapshot::capture(&root).ok().flatten()?;
        let (_, stamp) = snapshot.directories().next()?;
        let created = CreatedCargoRoot::at(home, project, &root, stamp)?;
        let stamp = created.identity;
        let identity = CargoTargetIdentity {
            mount: stamp.mount,
            device: stamp.device,
            inode: stamp.inode,
            born: stamp.born,
            uid: stamp.uid,
            gid: stamp.gid,
            mode: stamp.mode,
        };
        snapshot.verify_namespace().ok()?;
        let script_inputs = if scripts {
            super::script_outputs::snapshot_inputs(&snapshot)
        } else {
            BTreeMap::new()
        };
        Some(Self {
            root,
            snapshot,
            script_inputs,
            identity,
        })
    }

    pub(in super::super) fn record(&self, recording: &Recording, unit: &str) {
        recording.prepare_cargo_fingerprints(
            unit,
            self.root.clone(),
            self.identity,
            self.fingerprints(),
        );
    }

    pub(in super::super) fn bind_absences(&self, walked: &mut fastgate_walk::Walked) {
        walked.bind_proved_cargo_absences(&self.root, &self.snapshot);
    }

    /// The observer tracks these exact pre-existing artifact and fingerprint names. Attribution to a Cargo unit
    /// and complete new compiler coverage are checked after the child retires.
    fn fingerprints(&self) -> BTreeMap<PathBuf, CargoFingerprintIdentity> {
        self.snapshot
            .entries()
            .filter(|(relative, stamp)| {
                fingerprint_location(relative) || compiler_output(relative, *stamp)
            })
            .filter_map(|(path, stamp)| Some((self.root.join(path), fingerprint_identity(stamp)?)))
            .collect()
    }
}

#[derive(PartialEq, Eq)]
pub(in super::super) struct CreatedCargoRoot {
    identity: CargoRootIdentity,
    run: String,
}

impl CreatedCargoRoot {
    pub(in super::super) fn read(home: &Home, project: &ProjectId, target: &Path) -> Option<Self> {
        let root = Root::pin(target).ok()?;
        Self::at(home, project, target, *root.stamp())
    }

    fn at(home: &Home, project: &ProjectId, target: &Path, stamp: Stamp) -> Option<Self> {
        if stamp.kind() != Kind::Directory || stamp.uid() != rustix::process::geteuid().as_raw() {
            return None;
        }
        let identity = CargoRootIdentity {
            mount: stamp.mount(),
            device: stamp.device(),
            inode: stamp.inode(),
            born: stamp.born(),
            uid: stamp.uid(),
            gid: stamp.gid(),
            mode: stamp.mode(),
        };
        let run = home
            .verified_cargo_root_creation(project, target, identity)
            .ok()??;
        Some(Self { identity, run })
    }
}

pub(super) fn fingerprint_identity(stamp: Stamp) -> Option<CargoFingerprintIdentity> {
    CargoFingerprintIdentity::new(
        stamp.mount(),
        stamp.device(),
        stamp.inode(),
        stamp.born(),
        stamp.links(),
    )
}

fn fingerprint_location(path: &Path) -> bool {
    let Some(parent) = path.parent().and_then(Path::to_str) else {
        return false;
    };
    let parts: Vec<_> = parent.split('/').collect();
    match parts.as_slice() {
        ["debug", "build", package, hash, "fingerprint"] => cargo_name(package) && valid_hash(hash),
        ["debug", ".fingerprint", package] => package
            .rsplit_once('-')
            .is_some_and(|(package, hash)| cargo_name(package) && valid_hash(hash)),
        _ => false,
    }
}

fn compiler_output(relative: &Path, stamp: Stamp) -> bool {
    stamp.mode() & 0o111 == 0
        && relative
            .extension()
            .is_some_and(|ext| ext == "d" || ext == "rmeta" || ext == "rlib")
        && relative.starts_with("debug")
        && relative
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "deps" || name == "out")
}
