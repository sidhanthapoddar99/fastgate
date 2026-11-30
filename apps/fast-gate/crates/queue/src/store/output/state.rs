//! The durable states and the only allowed moves of a funded generation.

use super::{
    Filesystem, GenerationId, OutputCommit, OutputManifest, PublishedView, Registration,
    RootIdentity, RunId,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Generation {
    pub(super) id: GenerationId,
    pub(super) boot: String,
    pub(super) deadline: u64,
    pub(super) manifest: OutputManifest,
    pub(super) phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Phase {
    Declared,
    Reserved(Allocation),
    Filling {
        allocation: Allocation,
        root: RootIdentity,
    },
    Measured {
        allocation: Allocation,
        root: RootIdentity,
        peak: u64,
        bytes: u64,
        seal: [u8; 32],
    },
    Protecting {
        allocation: Allocation,
        root: RootIdentity,
        peak: u64,
        bytes: u64,
        seal: [u8; 32],
        control: RootIdentity,
    },
    Published {
        allocation: Allocation,
        root: RootIdentity,
        view: PublishedView,
        control: RootIdentity,
        bytes: u64,
    },
    Removing {
        allocation: Allocation,
        backing: Removal,
    },
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "root",
    rename_all = "kebab-case",
    deny_unknown_fields
)]
pub(super) enum Removal {
    Unbound,
    Bound(RootIdentity),
    Clearing(RootIdentity),
    Protected {
        root: RootIdentity,
        control: RootIdentity,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Allocation {
    pub(super) producer: Registration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) grant_parent: Option<Registration>,
    pub(super) project: String,
    pub(super) checkout: PathBuf,
    pub(super) parent: PathBuf,
    pub(super) nonce: RunId,
    pub(super) parent_id: RootIdentity,
    pub(super) filesystem: Filesystem,
}

impl Allocation {
    pub(super) fn path(&self) -> PathBuf {
        self.parent.join(format!("generation-{}", self.nonce))
    }

    pub(super) fn clearing(&self) -> PathBuf {
        self.parent.join(format!(".retiring-{}", self.nonce))
    }
}

pub(super) enum Move {
    Reserve(Allocation),
    Bind(Registration, RootIdentity),
    Collision(Registration),
    Measure(Registration, u64, u64, [u8; 32]),
    Protect(Registration, RootIdentity),
    Publish(OutputCommit),
    BeginRemove(Removal),
    ProviderRemoved(RootIdentity),
    BeginClear(RootIdentity),
    Removed,
}

impl Generation {
    pub(super) fn expired(&self, boot: &str, now: u64) -> bool {
        self.boot != boot || now >= self.deadline
    }

    pub(super) fn advance(&mut self, event: Move) -> bool {
        let phase = match (&self.phase, event) {
            (Phase::Declared, Move::Reserve(allocation))
                if id_matches(&allocation.producer, &self.id) =>
            {
                Phase::Reserved(allocation)
            }
            (Phase::Reserved(allocation), Move::Collision(producer))
                if producer == allocation.producer =>
            {
                Phase::Released
            }
            (Phase::Reserved(allocation), Move::Bind(producer, root))
                if producer == allocation.producer =>
            {
                Phase::Filling {
                    allocation: allocation.clone(),
                    root,
                }
            }
            (Phase::Filling { allocation, root }, Move::Measure(producer, peak, bytes, seal))
                if producer == allocation.producer
                    && bytes <= peak
                    && peak <= self.manifest.cap.bytes() =>
            {
                Phase::Measured {
                    allocation: allocation.clone(),
                    root: *root,
                    peak,
                    bytes,
                    seal,
                }
            }
            (
                Phase::Measured {
                    allocation,
                    root,
                    peak,
                    bytes,
                    seal,
                },
                Move::Protect(producer, control),
            ) if producer == allocation.producer => Phase::Protecting {
                allocation: allocation.clone(),
                root: *root,
                peak: *peak,
                bytes: *bytes,
                seal: *seal,
                control,
            },
            (
                Phase::Protecting {
                    allocation,
                    root,
                    bytes,
                    control,
                    seal,
                    ..
                },
                Move::Publish(commit),
            ) if commit.producer == allocation.producer
                && commit.id == self.id
                && commit.view.content == *seal =>
            {
                Phase::Published {
                    allocation: allocation.clone(),
                    root: *root,
                    bytes: *bytes,
                    control: *control,
                    view: commit.view,
                }
            }
            (Phase::Declared, Move::Removed) | (Phase::Removing { .. }, Move::Removed) => {
                Phase::Released
            }
            (Phase::Reserved(allocation), Move::BeginRemove(Removal::Unbound)) => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Unbound,
            },
            (
                Phase::Filling { allocation, root }
                | Phase::Measured {
                    allocation, root, ..
                },
                Move::BeginRemove(Removal::Bound(found)),
            ) if *root == found => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Bound(found),
            },
            (
                Phase::Protecting {
                    allocation,
                    root,
                    control,
                    ..
                }
                | Phase::Published {
                    allocation,
                    root,
                    control,
                    ..
                },
                Move::BeginRemove(Removal::Protected {
                    root: found,
                    control: journal,
                }),
            ) if *root == found && *control == journal => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Protected {
                    root: found,
                    control: journal,
                },
            },
            (
                Phase::Removing {
                    allocation,
                    backing: Removal::Protected { root, control },
                },
                Move::ProviderRemoved(retired),
            ) if *control == retired => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Bound(*root),
            },
            (
                Phase::Removing {
                    allocation,
                    backing: Removal::Bound(root),
                },
                Move::BeginClear(found),
            ) if *root == found => Phase::Removing {
                allocation: allocation.clone(),
                backing: Removal::Clearing(found),
            },
            _ => return false,
        };
        self.phase = phase;
        true
    }
}

pub(super) fn id_matches(registration: &Registration, id: &GenerationId) -> bool {
    registration.seq != 0 && &registration.run == id.producer()
}
