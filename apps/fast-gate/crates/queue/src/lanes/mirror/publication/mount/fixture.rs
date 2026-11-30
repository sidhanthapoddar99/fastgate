use super::{ReadOnlySource, helper, open_mount};
use crate::lanes::mirror::Snapshot;
use crate::lanes::mirror::publication::{FrozenTree, SourceTree};
use crate::lanes::{RootIdentity, fs};
use fuser::{BackgroundSession, Config, Session, SessionACL};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A fixture-only mount over a checkout's own files, with the kernel's noexec flag set.
pub struct NoexecCheckout {
    path: PathBuf,
    session: Option<BackgroundSession>,
}

impl NoexecCheckout {
    pub fn mount(path: &Path, snapshot: &Snapshot<'_>) -> io::Result<Self> {
        let root = open_mount(path)?;
        let manifest = snapshot.manifest();
        let inventory = manifest
            .entries
            .keys()
            .map(|name| {
                let (parent, entry) = fs::parent(&root, name)?;
                let fd = fs::entry(&parent, entry)?;
                Ok((name.clone(), RootIdentity::read(&fd)?))
            })
            .collect::<io::Result<_>>()?;
        let frozen = FrozenTree::capture(&root, manifest, &inventory, 1024 * 1024)?;
        let source = ReadOnlySource::new(Arc::new(SourceTree::from_frozen(frozen, manifest)?));
        let label = format!(
            "fast-gate-noexec-fixture-{}",
            crate::lanes::journal::fresh_nonce()?
        );
        let device = helper::mount_noexec(path, &label)?;
        let mut fixture = Self {
            path: path.to_owned(),
            session: None,
        };
        fixture.session = Some(
            Session::from_fd(source, device, SessionACL::Owner, Config::default())
                .and_then(Session::spawn)
                .inspect_err(|_| {
                    let _ = helper::unmount(path);
                })?,
        );
        Ok(fixture)
    }

    pub fn unmount(mut self) -> io::Result<()> {
        helper::unmount(&self.path)?;
        self.session.take().expect("live fixture").join()
    }
}

impl Drop for NoexecCheckout {
    fn drop(&mut self) {
        if self.session.is_some() && helper::unmount(&self.path).is_ok() {
            let _ = self.session.take().expect("live fixture").join();
        }
    }
}
