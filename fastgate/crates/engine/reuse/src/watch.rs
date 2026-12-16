//! Opens can add inputs to an explicit promise or contradict it.
//! Silence proves nothing: file metadata, failed operations and other state can still
//! affect a test, and the project must only name files it never depends on.

use std::{collections::BTreeSet, path::PathBuf};

#[derive(Debug, Default)]
pub struct Reads {
    pub paths: BTreeSet<PathBuf>,
    /// Files written and closed before their first read, without any later writes.
    pub generated: BTreeSet<PathBuf>,
    /// The first read preceded a rewrite. The final bytes must match the start.
    pub rewritten: BTreeSet<PathBuf>,
}

pub const AVAILABLE: bool = cfg!(target_os = "linux");

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{Watch, shallow};

#[cfg(not(target_os = "linux"))]
pub fn shallow(_: &std::path::Path) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
pub struct Watch;

#[cfg(not(target_os = "linux"))]
impl Watch {
    pub fn begin_build(&self) {}

    pub fn end_build(&self, _: &[std::path::PathBuf]) {}

    pub fn unwatched(&self) -> &[String] {
        &[]
    }

    pub fn observe(
        _root: &std::path::Path,
        _paths: &[String],
        _ignored: &[std::path::PathBuf],
        _before: &mut dyn FnMut(&std::path::Path, u64),
    ) -> Result<Self, String> {
        Ok(Self)
    }

    pub fn reads(self) -> Result<Reads, String> {
        Ok(Default::default())
    }
}

#[cfg(test)]
impl Watch {
    fn finish_with(
        self,
        covered: impl FnOnce() -> Result<std::collections::BTreeSet<std::path::PathBuf>, String>,
    ) -> Result<(), String> {
        let covered = covered()?;
        if let Some(path) = self.reads()?.paths.difference(&covered).next() {
            return Err(format!("read `{}`", path.display()));
        }
        Ok(())
    }

    pub fn start(root: &std::path::Path, paths: &[String]) -> Result<Self, String> {
        Self::observe(root, paths, &[], &mut |_, _| {})
    }

    pub fn finish(self) -> Result<(), String> {
        self.finish_with(|| Ok(Default::default()))
    }

    pub fn validate(root: &std::path::Path, paths: &[String]) -> Result<(), String> {
        Self::start(root, paths)?.finish()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(all(test, not(target_os = "linux")))]
#[test]
fn unsupported_hosts_rely_on_the_committed_contract() {
    Watch::validate(std::path::Path::new("."), &["guide".into()]).unwrap();
}
