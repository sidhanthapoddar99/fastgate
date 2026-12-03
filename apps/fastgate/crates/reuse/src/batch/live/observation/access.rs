//! A candidate can claim only the effective access observed in both validation passes.

use super::Failure;
use fastgate_answer::{Kind, Root, Stamp};
use fastgate_tree::Ask;
use rustix::fs::Access;
use std::path::Path;

#[derive(Debug)]
pub(super) struct AccessProof {
    search: Result<(), Failure>,
    read: Result<(), Failure>,
    execute: Result<(), Failure>,
}

impl Default for AccessProof {
    fn default() -> Self {
        Self {
            search: Ok(()),
            read: Ok(()),
            execute: Ok(()),
        }
    }
}

impl AccessProof {
    pub(super) fn check(&mut self, root: &Root, path: &Path, ask: Ask, stamp: &Stamp) {
        let verify = |access| {
            root.verify_access(path, stamp, access)
                .map_err(Failure::from)
        };
        if stamp.kind() == Kind::Directory {
            if ask.contains(Ask::ENTER) {
                self.search = self.search.and_then(|()| verify(Access::EXEC_OK));
            }
            if ask.intersects(Ask::READ | Ask::LIST) {
                self.read = self.read.and_then(|()| verify(Access::READ_OK));
            }
        }
        if stamp.kind() == Kind::File && ask.contains(Ask::EXEC) {
            self.execute = self.execute.and_then(|()| verify(Access::EXEC_OK));
        }
    }

    pub(super) fn require(&self, ask: Ask, kind: Kind) -> Result<(), Failure> {
        if kind == Kind::Directory {
            if ask.contains(Ask::ENTER) {
                self.search?;
            }
            if ask.intersects(Ask::READ | Ask::LIST) {
                self.read?;
            }
        }
        if kind == Kind::File && ask.contains(Ask::EXEC) {
            self.execute?;
        }
        Ok(())
    }
}
