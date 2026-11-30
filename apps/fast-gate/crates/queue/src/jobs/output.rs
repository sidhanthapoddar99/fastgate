//! The identity and limits of a graph's shared output generation.

use crate::model::{Ask, LockMode, Registration, RunId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::path::PathBuf;

/// A logical generation name. Use of this name still requires the queue's published proof.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerationId {
    invocation: Registration,
    producer: RunId,
}

impl GenerationId {
    pub fn planned(invocation: Registration, producer: RunId) -> Self {
        Self {
            invocation,
            producer,
        }
    }

    pub fn invocation(&self) -> &Registration {
        &self.invocation
    }

    pub fn producer(&self) -> &RunId {
        &self.producer
    }
}

/// The measured allowance and backing for the produced bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum OutputCap {
    Ram { bytes: NonZeroU64 },
    Disk { bytes: NonZeroU64, backing: PathBuf },
}

/// All readers are declared at graph freeze, including ones still blocked by dependencies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputManifest {
    pub producer: RunId,
    pub consumers: BTreeSet<RunId>,
    pub logical_root: PathBuf,
    pub cap: OutputCap,
    pub reader: ReaderRoom,
    pub provider_ram: u64,
}

impl OutputManifest {
    /// Add the shared backing and the funded reader to the producer's own request.
    /// Use this before publication to test the same charge the queue will apply.
    pub fn fund_producer(&self, ask: &mut Ask) -> Result<(), &'static str> {
        let out_memory = match self.cap {
            OutputCap::Ram { bytes } => bytes.get(),
            OutputCap::Disk { .. } => 0,
        };
        let overflow = "the funded producer request exceeds the queue's capacity format";
        let memory = ask
            .memory
            .checked_add(out_memory)
            .and_then(|value| value.checked_add(self.reader.memory.get()))
            .and_then(|value| value.checked_add(self.provider_ram))
            .ok_or(overflow)?;
        let reader_threads = self.reader.threads.get();
        let threads_min = ask
            .threads_min
            .checked_add(reader_threads)
            .ok_or(overflow)?;
        let threads_max = ask
            .threads_max
            .checked_add(reader_threads)
            .ok_or(overflow)?;
        ask.memory = memory;
        ask.threads_min = threads_min;
        ask.threads_max = threads_max;
        for (name, mode) in &self.reader.locks {
            let claim = ask.locks.entry(name.clone()).or_insert(*mode);
            if *mode == LockMode::Exclusive {
                *claim = *mode;
            }
        }
        Ok(())
    }
}

impl OutputCap {
    pub(crate) fn bytes(&self) -> u64 {
        match self {
            Self::Ram { bytes } | Self::Disk { bytes, .. } => bytes.get(),
        }
    }
}

/// The least working grant reserved for a reader while the generation remains charged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReaderRoom {
    pub threads: std::num::NonZeroU32,
    pub memory: NonZeroU64,
    #[serde(default)]
    pub locks: BTreeMap<String, LockMode>,
}

impl ReaderRoom {
    /// Freeze the supported reader resource shape before the producer can obtain a grant.
    pub fn for_asks<'a>(
        asks: impl IntoIterator<Item = &'a crate::model::Ask>,
    ) -> Result<Self, &'static str> {
        let mut locks = BTreeMap::new();
        let (mut threads, mut memory) = (0, 0);
        for ask in asks {
            if ask.alone || !ask.slots.is_empty() {
                return Err("funded output readers cannot run alone or claim counted slots");
            }
            threads = threads.max(ask.threads_min);
            memory = memory.max(ask.memory);
            for (name, mode) in &ask.locks {
                let held = locks.entry(name.clone()).or_insert(*mode);
                if *mode == LockMode::Exclusive {
                    *held = *mode;
                }
            }
        }
        Ok(Self {
            threads: std::num::NonZeroU32::new(threads)
                .ok_or("shared output readers need a positive thread minimum")?,
            memory: NonZeroU64::new(memory).ok_or("shared output readers need a memory budget")?,
            locks,
        })
    }
}

/// The one durable publication and pass written into the producer's settled job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputCommit {
    pub(crate) id: GenerationId,
    pub(crate) producer: Registration,
    pub(crate) view: SealedOutput,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealedOutput {
    pub(crate) path: PathBuf,
    pub(crate) identity: crate::lanes::RootIdentity,
    pub(crate) digest: [u8; 32],
    pub(crate) content: [u8; 32],
}

/// The generation ownership the coordinator bound into its exact worker input.
#[derive(Clone, Copy, Debug, Default)]
pub struct JobOutputs<'a> {
    pub produces: Option<&'a GenerationId>,
    pub reads: &'a [GenerationId],
}

/// Expected uses sealed into the ticket and carried by the physical lease.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputBindings {
    pub(crate) produces: Option<GenerationId>,
    pub(crate) reads: Vec<GenerationId>,
}

impl OutputBindings {
    pub(crate) fn is_empty(&self) -> bool {
        self.produces.is_none() && self.reads.is_empty()
    }
}

impl From<JobOutputs<'_>> for OutputBindings {
    fn from(uses: JobOutputs<'_>) -> Self {
        Self {
            produces: uses.produces.cloned(),
            reads: uses.reads.to_vec(),
        }
    }
}

/// Which access to a generation the enclosing job must prove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputRole {
    Producer,
    Reader,
}

/// Role-specific evidence for the running job's view.
#[derive(Debug)]
pub enum OutputView {
    Producer {
        generation: GenerationId,
        root: PathBuf,
    },
    Reader {
        generation: GenerationId,
        root: PathBuf,
        digest: [u8; 32],
    },
}

impl OutputView {
    pub fn root(&self) -> &std::path::Path {
        match self {
            Self::Producer { root, .. } | Self::Reader { root, .. } => root,
        }
    }
}

impl crate::Lease {
    /// The supplied generation is a lookup key. The enclosing lease proves the actual job.
    pub fn verify_output_view(
        &self,
        generation: &GenerationId,
        role: OutputRole,
    ) -> fast_gate_diag::Result<OutputView> {
        if !self.is_inherited() {
            use fast_gate_diag::{Diagnostic, codes::queue as code};
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "a shared output view requires a verified enclosing job",
            )
            .into());
        }
        self.store
            .verify_output_view(&self.record().ticket.registration(), generation, role)
    }
}

/// A private, already-funded place for the retired producer's provider setup.
#[derive(Debug)]
pub struct OutputProviderRoot {
    pub(crate) control: PathBuf,
    pub(crate) identity: crate::lanes::RootIdentity,
    pub(crate) parent: PathBuf,
    pub(crate) limit: NonZeroU64,
}

impl OutputProviderRoot {
    pub fn control(&self) -> &std::path::Path {
        &self.control
    }

    pub fn identity(&self) -> crate::lanes::RootIdentity {
        self.identity
    }

    pub fn parent(&self) -> &std::path::Path {
        &self.parent
    }

    pub fn snapshot_limit(&self) -> NonZeroU64 {
        self.limit
    }
}
