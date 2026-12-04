//! Verifies the exact protected namespace in an authenticated creation record.

use super::{CargoTargetIdentity, PATH, below, changes_target, directory, invalid, parent};
use crate::Question;
use rustix::fs::OFlags;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct TrustedCargoTarget {
    target: PathBuf,
    parent: CargoTargetIdentity,
    created: CargoTargetIdentity,
    disrupted: bool,
}

impl TrustedCargoTarget {
    pub fn capture(target: PathBuf, created: CargoTargetIdentity) -> io::Result<Self> {
        let (parent, current) = inspect(&target)?;
        if current != created {
            return Err(invalid());
        }
        Ok(Self {
            target,
            parent,
            created,
            disrupted: false,
        })
    }

    pub fn observe_topology(&mut self, call: &Question, path: &Path) {
        self.disrupted |= changes_target(&self.target, call, path);
    }

    pub fn verified(&self) -> Option<&Path> {
        (!self.disrupted
            && inspect(&self.target).is_ok_and(|state| state == (self.parent, self.created)))
        .then_some(self.target.as_path())
    }
}

fn inspect(target: &Path) -> io::Result<(CargoTargetIdentity, CargoTargetIdentity)> {
    let root = directory(parent(target)?)?;
    let name = target.file_name().ok_or_else(invalid)?;
    let parent = CargoTargetIdentity::of(&root)?;
    let opened = below(&root, Path::new(name), PATH | OFlags::DIRECTORY)?;
    let target = CargoTargetIdentity::of(opened)?;
    if !parent.protected() || !target.protected() {
        return Err(invalid());
    }
    Ok((parent, target))
}
