//! The closed trace's exact replacement of a compiler artifact.

use crate::{CargoArtifactVersion, CargoFingerprintIdentity, CargoProgramCall};
use std::path::{Path, PathBuf};

mod inode;

pub(crate) use inode::Inode;

pub(crate) type Call = (u64, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RetiredOutput {
    pub version: CargoArtifactVersion,
    pub size: u64,
    pub modified: i64,
    pub changed: i64,
}

/// A new compiler file that replaced an exact pre-existing output. The caller must still
/// associate the compiler epoch and the destination with its authenticated rebuilt Cargo unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoOutputReplacement {
    pub(crate) destination: PathBuf,
    pub(crate) source: PathBuf,
    pub(crate) temporary_dir: PathBuf,
    pub(crate) compiler: CargoProgramCall,
    pub(crate) mkdir: Call,
    pub(crate) source_open: Call,
    pub(crate) write: Option<Call>,
    pub(crate) unlink: Option<Call>,
    pub(crate) rename: Call,
    pub(crate) rmdir: Call,
    pub(crate) temporary_questions: Vec<Call>,
    pub(crate) calls: Vec<Call>,
    pub(crate) retired: RetiredOutput,
}

impl CargoOutputReplacement {
    pub fn destination(&self) -> &Path {
        &self.destination
    }

    pub fn source(&self) -> &Path {
        &self.source
    }

    pub fn temporary_dir(&self) -> &Path {
        &self.temporary_dir
    }

    pub fn compiler(&self) -> CargoProgramCall {
        self.compiler
    }

    pub fn mkdir(&self) -> (u64, u32) {
        self.mkdir
    }

    pub fn source_open(&self) -> (u64, u32) {
        self.source_open
    }

    /// The positive byte-write event, absent only for a proved empty new file.
    pub fn write(&self) -> Option<(u64, u32)> {
        self.write
    }

    /// The explicit successful unlink when the compiler did not replace the name atomically.
    pub fn unlink(&self) -> Option<(u64, u32)> {
        self.unlink
    }

    pub fn rename(&self) -> (u64, u32) {
        self.rename
    }

    pub fn rmdir(&self) -> (u64, u32) {
        self.rmdir
    }

    pub fn temporary_questions(&self) -> &[(u64, u32)] {
        &self.temporary_questions
    }

    pub fn after(&self) -> CargoFingerprintIdentity {
        self.retired.version.identity()
    }

    pub fn calls(&self) -> &[(u64, u32)] {
        &self.calls
    }

    pub fn matches_retired_version(&self, version: CargoArtifactVersion) -> bool {
        self.retired.version == version
    }

    pub fn matches_retired(
        &self,
        identity: CargoFingerprintIdentity,
        size: u64,
        modified: i64,
        changed: i64,
    ) -> bool {
        self.after() == identity
            && self.retired.size == size
            && self.retired.modified == modified
            && self.retired.changed == changed
    }

    /// Applies the child log's order offset while preserving exact events on both sides of the
    /// rename and its compiler epoch.
    pub fn shift_orders(&mut self, offset: u64) -> Option<()> {
        self.map_orders(|order| order.checked_add(offset))
    }

    pub(crate) fn map_orders(&mut self, f: impl Fn(u64) -> Option<u64>) -> Option<()> {
        self.compiler.order = f(self.compiler.order)?;
        self.compiler.exec_order = f(self.compiler.exec_order)?;
        for (order, _) in self
            .temporary_questions
            .iter_mut()
            .chain(&mut self.calls)
            .chain([
                &mut self.mkdir,
                &mut self.source_open,
                &mut self.rename,
                &mut self.rmdir,
            ])
            .chain(self.write.iter_mut())
            .chain(self.unlink.iter_mut())
        {
            *order = f(*order)?;
        }
        Some(())
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        self.destination
            .capacity()
            .checked_add(self.source.capacity())?
            .checked_add(self.temporary_dir.capacity())?
            .checked_add(
                self.temporary_questions
                    .capacity()
                    .checked_mul(size_of::<Call>())?,
            )?
            .checked_add(self.calls.capacity().checked_mul(size_of::<Call>())?)
    }
}

/// An exact dep-info file truncated and written by the compiler that declared it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoCompilerOverwrite {
    pub(crate) path: PathBuf,
    pub(crate) compiler: CargoProgramCall,
    pub(crate) opened: Call,
    pub(crate) calls: Vec<Call>,
    pub(crate) before: CargoFingerprintIdentity,
    pub(crate) retired: CargoArtifactVersion,
}

impl CargoCompilerOverwrite {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn compiler(&self) -> CargoProgramCall {
        self.compiler
    }

    pub fn opened(&self) -> (u64, u32) {
        self.opened
    }

    pub fn calls(&self) -> &[(u64, u32)] {
        &self.calls
    }

    pub fn before(&self) -> CargoFingerprintIdentity {
        self.before
    }

    pub fn matches_retired(&self, version: CargoArtifactVersion) -> bool {
        self.retired == version
    }

    pub fn shift_orders(&mut self, offset: u64) -> Option<()> {
        self.map_orders(|order| order.checked_add(offset))
    }

    pub(crate) fn map_orders(&mut self, f: impl Fn(u64) -> Option<u64>) -> Option<()> {
        self.compiler.order = f(self.compiler.order)?;
        self.compiler.exec_order = f(self.compiler.exec_order)?;
        self.opened.0 = f(self.opened.0)?;
        for (order, _) in &mut self.calls {
            *order = f(*order)?;
        }
        Some(())
    }

    pub(crate) fn retained_bytes(&self) -> Option<usize> {
        self.path
            .capacity()
            .checked_add(self.calls.capacity().checked_mul(size_of::<Call>())?)
    }
}
