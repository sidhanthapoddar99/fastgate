use super::manifest::Entry;
use super::{Mirror, MirrorManifest};
use crate::lanes::fs::{RootIdentity, entry};
use crate::lanes::journal::{Child, Kind, LaneJournal, Object, open_parent};
use crate::lanes::{Generation, LanePins};
use rustix::fd::{AsFd, AsRawFd};
use rustix::io::{Errno, Result};
use std::ffi::OsStr;
use std::sync::{Arc, Mutex};

pub(super) type StageJournal = Arc<Mutex<LaneJournal>>;

pub(super) fn claim_root(pins: &LanePins, parent: impl AsFd, name: &OsStr) -> Result<()> {
    if pins.journal().is_none() {
        return Ok(());
    }
    let parent = parent.as_fd();
    let path =
        std::fs::read_link(format!("/proc/self/fd/{}", parent.as_raw_fd())).map_err(errno)?;
    let parent_identity = RootIdentity::read(parent)?;
    if RootIdentity::read(open_parent(&path).map_err(errno)?)? != parent_identity {
        return Err(Errno::STALE);
    }
    match entry(parent, name) {
        Err(Errno::NOENT) => {}
        Err(error) => return Err(error),
        Ok(_) => return Err(Errno::EXIST),
    }
    pins.claim_object(
        "stage".into(),
        Object {
            nonce: crate::RunId::generate(),
            parent: path,
            parent_identity,
            name: name.to_str().ok_or(Errno::INVAL)?.into(),
            kind: Kind::Stage,
            bound: None,
            provider: None,
            temporary_name: None,
        },
    )
    .map_err(errno)
}

impl Mirror {
    pub(super) fn plan_children(
        &self,
        generation: &Generation,
        previous: &MirrorManifest,
        next: &MirrorManifest,
    ) -> Result<()> {
        self.update_journal(generation, |journal, owner| {
            let mut children: std::collections::BTreeMap<_, _> = self
                .inventory
                .iter()
                .map(|(path, id)| {
                    (
                        path.clone(),
                        Child {
                            previous: Some(*id),
                            create: None,
                        },
                    )
                })
                .collect();
            for (path, entry) in &next.entries {
                if previous.entries.get(path) == Some(entry) {
                    continue;
                }
                let child = children.entry(path.clone()).or_insert(Child {
                    previous: None,
                    create: None,
                });
                child.create = Some(match entry {
                    Entry::Directory => Kind::Directory,
                    Entry::File { .. } => Kind::File,
                    Entry::Symlink(_) => Kind::Symlink,
                });
            }
            journal.stage(owner, children)
        })
    }

    pub(super) fn bind_children(&self, generation: &Generation) -> Result<()> {
        self.update_journal(generation, |journal, owner| {
            journal.stage(
                owner,
                self.inventory
                    .iter()
                    .map(|(path, id)| {
                        (
                            path.clone(),
                            Child {
                                previous: Some(*id),
                                create: None,
                            },
                        )
                    })
                    .collect(),
            )
        })
    }

    pub(super) fn update_journal(
        &self,
        generation: &Generation,
        update: impl FnOnce(&mut LaneJournal, &crate::lanes::journal::Owner) -> std::io::Result<()>,
    ) -> Result<()> {
        if let Some(journal) = &self.journal {
            let mut journal = journal.lock().map_err(|_| Errno::IO)?;
            let owner = journal
                .active()
                .filter(|owner| generation.matches_journal(owner))
                .cloned()
                .ok_or(Errno::STALE)?;
            update(&mut journal, &owner).map_err(errno)?;
        }
        Ok(())
    }
}

pub(super) fn errno(error: std::io::Error) -> Errno {
    Errno::from_io_error(&error).unwrap_or(Errno::IO)
}
