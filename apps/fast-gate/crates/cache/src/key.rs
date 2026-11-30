mod files;

use crate::{Input, InputKind, Observation, Presence, ProtectedView, Unkeyable, ViewBinding};
use fast_gate_home::CaseKeys;
use fast_gate_observe::{RunIdentity, probe};
use fast_gate_queue::lanes::DirectoryProjection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Instant, SystemTime};

type Hash = [u8; 32];

/// Bump when the strong key changes meaning or representation.
pub const KEY_VERSION: u32 = 9;

/// Everything about the effective unit besides the project files. Tool and derived identities
/// must name verified inputs. An unknown identity makes the caller decline to construct a key.
pub struct Context<'a> {
    pub unit: &'a str,
    pub lane: &'a str,
    pub config: &'a [u8],
    pub fast_gate_binary: Hash,
    pub toolchain: &'a BTreeMap<String, Hash>,
    pub derived: &'a BTreeMap<String, Hash>,
    pub environment: &'a BTreeMap<OsString, OsString>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Key(pub(crate) Hash);

impl Key {
    pub(crate) fn hex(&self) -> String {
        let mut out = String::with_capacity(64);
        for byte in self.0 {
            write!(out, "{byte:02x}").expect("writing to a string");
        }
        out
    }
}

/// A digest for reuse across worktrees, and separate filesystem revisions for checking whether
/// this particular worktree stayed still from before the execution to after it.
pub struct Snapshot {
    key: Key,
    unit: String,
    lane: String,
    revisions: BTreeMap<Input, (Hash, Presence)>,
    recently_changed: bool,
    pub(crate) binding: Option<ViewBinding>,
    pub(crate) directory_projection: Option<DirectoryProjection>,
}

struct Captured {
    digest: Hash,
    revisions: BTreeMap<Input, (Hash, Presence)>,
    recently_changed: bool,
}

impl Snapshot {
    pub fn take(
        root: &Path,
        context: &Context<'_>,
        paths: &BTreeSet<Input>,
        keys: &CaseKeys,
        now: SystemTime,
    ) -> Result<Self, Unkeyable> {
        let root = files::Root::open(root)?;
        let captured = Self::capture(
            root,
            context.hash(),
            paths,
            (now, None),
            rustix::thread::gettid(),
        )?;
        Ok(Self::signed(context, keys, captured, None, None))
    }

    pub(crate) fn take_in(
        view: &ProtectedView,
        context: &Context<'_>,
        paths: &BTreeSet<Input>,
        keys: &CaseKeys,
        time: (SystemTime, Instant),
        recipe: Option<&Hash>,
    ) -> Result<Self, Unkeyable> {
        let mut sink = context.hash();
        if let Some(recipe) = recipe {
            feed(&mut sink, b"sealed command recipe", recipe);
        }
        feed(&mut sink, b"view manifest", &view.stamp.manifest);
        feed(&mut sink, b"view policy", &view.stamp.policy);
        feed(
            &mut sink,
            b"logical root",
            view.stamp.logical_root.as_bytes(),
        );
        let directory_projection = if paths.iter().any(|input| input.kind == InputKind::Directory) {
            let proof = view.directory_projection.ok_or_else(|| {
                Unkeyable("the directory listing has no verified stable projection".into())
            })?;
            feed(
                &mut sink,
                b"directory projection version",
                &proof.version().to_le_bytes(),
            );
            feed(&mut sink, b"directory projection policy", &proof.digest());
            Some(proof)
        } else {
            None
        };
        let binding = view.binding.clone();
        let view = view.clone();
        let paths = paths.clone();
        let (now, deadline) = time;
        let owner = rustix::thread::gettid();
        let captured = probe::within(deadline, move || -> Result<Captured, Unkeyable> {
            view.recheck()?;
            let root = files::Root::open(view.root.path())?;
            let mut captured = Self::capture(root, sink, &paths, (now, Some(deadline)), owner)?;
            // A fresh mount's ctime describes projection, not changes to its immutable bytes.
            if view.sealed_source {
                captured.recently_changed = false;
            }
            view.recheck()?;
            Ok(captured)
        })
        .map_err(|_| {
            Unkeyable("the protected snapshot could not finish before the deadline".into())
        })??;
        Ok(Self::signed(
            context,
            keys,
            captured,
            Some(binding),
            directory_projection,
        ))
    }

    fn capture(
        root: files::Root,
        mut sink: Sha256,
        paths: &BTreeSet<Input>,
        (now, deadline): (SystemTime, Option<Instant>),
        owner: rustix::process::Pid,
    ) -> Result<Captured, Unkeyable> {
        let mut revisions = BTreeMap::new();
        let mut recently_changed = false;
        for input in paths {
            if deadline.is_some_and(|end| Instant::now() >= end) {
                return Err(Unkeyable(
                    "the protected snapshot reached its deadline".into(),
                ));
            }
            let entry = root.capture(input, now, owner)?;
            feed(
                &mut sink,
                input.kind.tag(),
                input.path.as_os_str().as_encoded_bytes(),
            );
            feed(&mut sink, b"input", &entry.content);
            revisions.insert(input.clone(), (entry.revision, entry.presence));
            recently_changed |= entry.recently_changed;
        }
        Ok(Captured {
            digest: sink.finalize().into(),
            revisions,
            recently_changed,
        })
    }

    fn signed(
        context: &Context<'_>,
        keys: &CaseKeys,
        captured: Captured,
        binding: Option<ViewBinding>,
        directory_projection: Option<DirectoryProjection>,
    ) -> Self {
        Self {
            key: Key(keys.for_result(&captured.digest)),
            unit: context.unit.to_owned(),
            lane: context.lane.to_owned(),
            revisions: captured.revisions,
            recently_changed: captured.recently_changed,
            binding,
            directory_projection,
        }
    }

    pub fn key(&self) -> &Key {
        &self.key
    }

    pub(crate) fn matches_affinity(&self, cpus: &[u32]) -> bool {
        self.revisions
            .get(&Input::cpu_affinity())
            .is_some_and(|(observed, presence)| {
                *presence == Presence::Present
                    && *observed == files::affinity_digest(cpus.iter().copied())
            })
    }

    pub(crate) fn missing_paths(&self) -> Vec<std::path::PathBuf> {
        self.revisions
            .iter()
            .filter(|(_, (_, presence))| *presence == Presence::Missing)
            .map(|(input, _)| input.path.clone())
            .collect()
    }

    pub(crate) fn affinity_revision(&self) -> Option<Hash> {
        self.revisions
            .get(&Input::cpu_affinity())
            .map(|(revision, _)| *revision)
    }

    pub(crate) fn recheck_affinity(
        expected: Option<Hash>,
        owner: rustix::process::Pid,
    ) -> Result<(), Unkeyable> {
        if let Some(expected) = expected
            && expected != Self::read_affinity(owner)?
        {
            return Err(Unkeyable(
                "the observed CPU affinity changed before credit".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn read_affinity(owner: rustix::process::Pid) -> Result<Hash, Unkeyable> {
        Ok(files::affinity(owner)?.revision)
    }

    /// A hit must remain current through the end of a run that reused it.
    pub fn unchanged(&self, checked_again: &Self) -> bool {
        self.key == checked_again.key
            && self.revisions == checked_again.revisions
            && self.binding == checked_again.binding
    }

    /// Check observed existence against the snapshot, even when the input is already in the key.
    /// Both outcomes for one input cannot match a single snapshot.
    pub fn check_observations(&self, observations: &[Observation]) -> Result<(), Unkeyable> {
        for observation in observations {
            let Some((_, presence)) = self.revisions.get(&observation.input) else {
                return Err(Unkeyable(
                    "the run read an input absent from its key".into(),
                ));
            };
            if *presence != observation.presence {
                return Err(Unkeyable(
                    "an observed input's presence differs from its snapshot".into(),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn prove(
        &self,
        after: &Self,
        run: &RunIdentity,
        inputs: &[Observation],
    ) -> Result<Key, Unkeyable> {
        if run.target != self.unit || run.lane != self.lane {
            return Err(Unkeyable(
                "the recording belongs to another run, unit or lane".into(),
            ));
        }
        self.check_observations(inputs)?;
        if !self.unchanged(after) {
            return Err(Unkeyable("the inputs changed while the unit ran".into()));
        }
        if self.recently_changed {
            return Err(Unkeyable(
                "an input changed less than two seconds before the run".into(),
            ));
        }
        Ok(self.key.clone())
    }
}

impl Context<'_> {
    pub(crate) fn selector(
        &self,
        view: &ProtectedView,
        recipe: Option<&Hash>,
        keys: &CaseKeys,
    ) -> Key {
        let mut sink = self.hash();
        feed(&mut sink, b"index", b"candidate input set");
        if let Some(recipe) = recipe {
            feed(&mut sink, b"sealed command recipe", recipe);
        }
        feed(&mut sink, b"view policy", &view.stamp.policy);
        feed(
            &mut sink,
            b"logical root",
            view.stamp.logical_root.as_bytes(),
        );
        Key(keys.for_result(&sink.finalize().into()))
    }

    fn hash(&self) -> Sha256 {
        let mut sink = Sha256::new();
        feed(&mut sink, b"format", b"fast-gate-results");
        feed(&mut sink, b"key format version", &KEY_VERSION.to_le_bytes());
        feed(
            &mut sink,
            b"observation-format",
            &fast_gate_observe::VERSION.to_le_bytes(),
        );
        // The engine digest binds the exact fast-gate binary, whose bytes carry its version, so the
        // key needs no version of its own; this library crate's version is fixed and says nothing.
        feed(&mut sink, b"engine", &self.fast_gate_binary);
        feed(
            &mut sink,
            b"architecture",
            std::env::consts::ARCH.as_bytes(),
        );
        feed(&mut sink, b"unit", self.unit.as_bytes());
        feed(&mut sink, b"lane", self.lane.as_bytes());
        feed(&mut sink, b"config", self.config);
        for (kind, identities) in [
            (b"toolchain".as_slice(), self.toolchain),
            (b"derived", self.derived),
        ] {
            for (name, digest) in identities {
                feed(&mut sink, kind, name.as_bytes());
                feed(&mut sink, b"digest", digest);
            }
        }
        for (name, value) in self.environment {
            feed(&mut sink, b"env", name.as_encoded_bytes());
            feed(&mut sink, b"value", value.as_encoded_bytes());
        }
        sink
    }
}

impl crate::InputKind {
    fn tag(self) -> &'static [u8] {
        use crate::InputKind::*;
        match self {
            Content => b"content",
            Executable => b"executable",
            Metadata => b"metadata",
            Existence => b"existence",
            Directory => b"directory",
            WorkingDirectory => b"working-directory",
            CpuAffinity => b"cpu-affinity",
        }
    }
}

pub(crate) fn feed(sink: &mut Sha256, tag: &[u8], value: &[u8]) {
    for bytes in [tag, value] {
        sink.update((bytes.len() as u64).to_le_bytes());
        sink.update(bytes);
    }
}
