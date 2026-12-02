use super::{Mirror, MirrorManifest, Snapshot, tree};
use crate::lanes::fs::{RootIdentity, entry};
use crate::lanes::journal::{
    Child, ChildClaim, Kind, LaneJournal, Object, fresh_nonce, open_parent,
};
use crate::lanes::{Generation, LanePins};
use rustix::fd::{AsFd, AsRawFd};
use rustix::io::{Errno, Result};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(super) type StageJournal = Arc<Mutex<LaneJournal>>;

pub(super) fn claim_root(pins: &LanePins, parent: impl AsFd, name: &OsStr) -> Result<OsString> {
    if pins.journal().is_none() {
        return Ok(name.to_owned());
    }
    let parent = parent.as_fd();
    let path =
        std::fs::read_link(format!("/proc/self/fd/{}", parent.as_raw_fd())).map_err(errno)?;
    let parent_identity = RootIdentity::durable(parent)?;
    if RootIdentity::durable(open_parent(&path).map_err(errno)?)? != parent_identity {
        return Err(Errno::STALE);
    }
    let nonce = fresh_nonce().map_err(errno)?;
    let name = format!(".stage-{nonce}");
    match entry(parent, OsStr::new(&name)) {
        Err(Errno::NOENT) => {}
        Err(error) => return Err(error),
        Ok(_) => return Err(Errno::EXIST),
    }
    pins.claim_object(
        "stage".into(),
        Object {
            nonce,
            parent: path,
            parent_identity,
            name: name.clone(),
            kind: Kind::Stage,
            bound: None,
            provider: None,
            temporary_name: None,
        },
    )
    .map_err(errno)?;
    Ok(name.into())
}

impl Mirror {
    pub(super) fn reconcile_claimed(
        &mut self,
        generation: &Generation,
        previous: &MirrorManifest,
        snapshot: &Snapshot<'_>,
        before_finish: impl FnMut(&Path) -> Result<()>,
    ) -> Result<()> {
        if self.journal.is_none() {
            return tree::reconcile(
                &self.root.fd,
                previous,
                snapshot,
                &mut self.inventory,
                before_finish,
            );
        }
        let next = snapshot.manifest();
        let mut children = self.plan_children(previous, next)?;
        self.update_journal(generation, |journal, owner| {
            journal.stage(owner, children.clone())
        })?;
        let prepared =
            tree::prepare_claimed(&self.root.fd, snapshot, &children, &mut self.inventory);
        for claim in children
            .values_mut()
            .filter_map(|child| child.create.as_mut())
        {
            claim.identity = self.inventory.get(&claim.name).copied();
        }
        self.update_journal(generation, |journal, owner| {
            journal.stage(owner, children.clone())
        })?;
        prepared?;
        tree::fill_claimed(&self.root.fd, snapshot, &children, before_finish)?;
        tree::promote_claimed(
            &self.root.fd,
            previous,
            next,
            &children,
            &mut self.inventory,
        )
    }

    fn plan_children(
        &self,
        previous: &MirrorManifest,
        next: &MirrorManifest,
    ) -> Result<BTreeMap<PathBuf, Child>> {
        let mut children: BTreeMap<_, _> = self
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
            let name = PathBuf::from(format!(".lane-child-{}", fresh_nonce().map_err(errno)?));
            if next.entries.contains_key(&name) || self.inventory.contains_key(&name) {
                return Err(Errno::EXIST);
            }
            let child = children.entry(path.clone()).or_insert(Child {
                previous: None,
                create: None,
            });
            child.create = Some(ChildClaim {
                name,
                identity: None,
            });
        }
        Ok(children)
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
            let mut journal = crate::lanes::journal::try_lock(journal).map_err(errno)?;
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
