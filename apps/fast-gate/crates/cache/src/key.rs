mod files;

use crate::{Input, Observation, Presence, Recording, Unkeyable, VerifiedRun};
use fast_gate_home::CaseKeys;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::time::SystemTime;

type Hash = [u8; 32];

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

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Key(Hash);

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
        let mut sink = context.hash();
        let mut revisions = BTreeMap::new();
        let mut recently_changed = false;
        for input in paths {
            let entry = root.capture(input, now)?;
            feed(
                &mut sink,
                input.kind.tag(),
                input.path.as_os_str().as_encoded_bytes(),
            );
            feed(&mut sink, b"input", &entry.content);
            revisions.insert(input.clone(), (entry.revision, entry.presence));
            recently_changed |= entry.recently_changed;
        }
        let key = Key(keys.for_result(&sink.finalize().into()));
        Ok(Self {
            key,
            unit: context.unit.to_owned(),
            lane: context.lane.to_owned(),
            revisions,
            recently_changed,
        })
    }

    pub fn key(&self) -> &Key {
        &self.key
    }

    /// A hit must remain current through the end of a run that reused it.
    pub fn unchanged(&self, checked_again: &Self) -> bool {
        self.key == checked_again.key && self.revisions == checked_again.revisions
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

    pub(crate) fn prove(self, after: Self, run: &VerifiedRun) -> Result<Key, Unkeyable> {
        let (run_id, unit, lane, inputs) = match &run.recording {
            Recording::Complete {
                run_id,
                unit,
                lane,
                inputs,
            } => (run_id, unit, lane, inputs),
            Recording::Incomplete(why) => return Err(why.clone()),
        };
        if run_id != &run.run_id
            || unit != &run.unit
            || unit != &self.unit
            || lane != &run.lane
            || lane != &self.lane
        {
            return Err(Unkeyable(
                "the recording belongs to another run, unit or lane".into(),
            ));
        }
        self.check_observations(inputs)?;
        if !self.unchanged(&after) {
            return Err(Unkeyable("the inputs changed while the unit ran".into()));
        }
        if self.recently_changed {
            return Err(Unkeyable(
                "an input changed less than two seconds before the run".into(),
            ));
        }
        Ok(self.key)
    }
}

impl Context<'_> {
    fn hash(&self) -> Sha256 {
        let mut sink = Sha256::new();
        feed(&mut sink, b"format", b"fast-gate-results-v1");
        feed(&mut sink, b"version", env!("CARGO_PKG_VERSION").as_bytes());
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
        }
    }
}

fn feed(sink: &mut Sha256, tag: &[u8], value: &[u8]) {
    for bytes in [tag, value] {
        sink.update((bytes.len() as u64).to_le_bytes());
        sink.update(bytes);
    }
}
