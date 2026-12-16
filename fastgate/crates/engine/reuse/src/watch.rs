//! Negative evidence for an explicit promise. An open by any process counts against it.
//! Silence proves nothing: file metadata, failed operations and other state can still
//! affect a test, and the project must only name files it never depends on.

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
    ) -> Result<Self, String> {
        Ok(Self)
    }

    pub fn finish_with(
        self,
        _covered: impl FnOnce() -> Result<std::collections::BTreeSet<std::path::PathBuf>, String>,
    ) -> Result<(), String> {
        Ok(())
    }
}

impl Watch {
    #[cfg(test)]
    pub fn start(root: &std::path::Path, paths: &[String]) -> Result<Self, String> {
        Self::observe(root, paths, &[])
    }

    pub fn finish(self) -> Result<(), String> {
        self.finish_with(|| Ok(Default::default()))
    }

    #[cfg(test)]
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
