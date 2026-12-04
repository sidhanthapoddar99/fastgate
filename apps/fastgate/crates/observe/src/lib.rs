//! Observes one guarded execution. Only the recorder produces in-memory execution evidence.

mod cargo;
mod classify;
mod dep_info;
mod executable;
pub mod ordinary;
pub use executable::{
    interpreter as executable_interpreter, read_interpreter as executable_interpreter_file,
    static_go_cpu_startup,
};
pub mod probe;
mod readonly;
mod record;
mod trace;

pub use cargo::{
    CargoArtifactVersion, CargoBookkeeping, CargoCompilerOverwrite, CargoFingerprintIdentity,
    CargoFingerprintReplacement, CargoFingerprintRewrite, CargoHomeIdentity, CargoHomeWitness,
    CargoMountView, CargoOutputReplacement, CargoProgram, CargoProgramCall, CargoScriptCall,
    CargoScriptEnvironment, CargoScriptEpoch, CargoScriptExec, CargoScriptFileWrite,
    CargoScriptRole, CargoScripts, CargoTargetIdentity, ColdCargoMount,
};
pub use classify::{External, Policy, forbidden};
pub use dep_info::{RustcDepInfo, rustc_dep_info_file, rustc_dep_info_paths};
pub use readonly::{ReadOnlyRoot, RootIdentity};
pub use record::{NarrowStart, Recorder, TRACER, Trace, WriteTraceDiagnostics, tracer_supported};
pub use trace::{
    AccessRequest, Act, Base, Follow, Kernel, OpenedDevices, Outcome, Question, QuestionLog,
    WriteEvidence,
};

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub const VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunIdentity {
    pub run_id: String,
    pub target: String,
    pub lane: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    Content,
    /// A declared native input whose bytes matter even when installed outside the checkout.
    NativeContent,
    Executable,
    FileBytes,
    Metadata,
    DirectoryListing,
    WorkingDirectory,
}

/// The state witnessed by the operation, independent of its later snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Presence {
    Present,
    Missing,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputSource {
    Project,
    Derived { producer: String },
    External { provider: String, identity: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Input {
    pub kind: InputKind,
    pub path: PathBuf,
    pub source: InputSource,
    pub presence: Presence,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unkeyable {
    TracerUnavailable,
    IncompleteTrace,
    FinalizationTimedOut,
    AuditProbeTimedOut,
    UnboundPath,
    UnknownPresence,
    ContradictoryPresence,
    UnsupportedOperation(String),
    UnknownRoot(PathBuf),
    ForbiddenPath,
    Docker,
    Network,
    UnverifiedDescriptor,
    SandboxDenied,
    ObservedSandbox,
    IoUring,
    UnobservedStep(String),
    InheritedEnvironment,
    InvalidEnvironmentName,
    Filtered,
}

/// Checks a variable name without admitting a value or other payload into a recording.
pub fn valid_environment_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

/// Evidence from the active launcher. Persisted audits never deserialize into this type.
#[derive(Debug)]
pub struct Evidence {
    identity: RunIdentity,
    inputs: BTreeSet<Input>,
    unkeyable: BTreeSet<Unkeyable>,
    reads_git: bool,
    environment: BTreeSet<String>,
    protected_root: Option<RootIdentity>,
    producers_passed: bool,
    affinity: Option<Vec<u32>>,
    ordinary: Option<Vec<ordinary::InputStamp>>,
    ordinary_gap: Option<Unkeyable>,
    questions: Option<Vec<QuestionLog>>,
}

impl Evidence {
    fn new(identity: RunIdentity) -> Self {
        Self {
            identity,
            inputs: BTreeSet::new(),
            unkeyable: BTreeSet::new(),
            reads_git: false,
            environment: BTreeSet::new(),
            protected_root: None,
            producers_passed: false,
            affinity: None,
            ordinary: None,
            ordinary_gap: None,
            questions: None,
        }
    }

    fn record_environment(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            if valid_environment_name(&name) {
                self.environment.insert(name);
            } else {
                self.unkeyable.insert(Unkeyable::InvalidEnvironmentName);
            }
        }
    }

    pub fn ordinary_trace_incomplete(&self) -> bool {
        self.ordinary_gap.is_some()
            || self.unkeyable.iter().any(|why| {
                matches!(
                    why,
                    Unkeyable::IncompleteTrace
                        | Unkeyable::TracerUnavailable
                        | Unkeyable::UnverifiedDescriptor
                        | Unkeyable::IoUring
                )
            })
    }

    pub fn ordinary_pass(&self) -> Result<&[ordinary::InputStamp], Unkeyable> {
        if let Some(why) = self
            .ordinary_gap
            .as_ref()
            .or_else(|| self.unkeyable.iter().next())
        {
            return Err(why.clone());
        }
        self.ordinary
            .as_deref()
            .filter(|inputs| !inputs.is_empty() && self.producers_passed)
            .ok_or(Unkeyable::IncompleteTrace)
    }

    /// The question logs of a narrow recording, one per producer in the order each ended, when
    /// every one is complete and nothing made the run unkeyable. A failing run has logs too.
    pub fn questions(&self) -> Result<&[QuestionLog], Unkeyable> {
        if let Some(why) = self.unkeyable.iter().next() {
            return Err(why.clone());
        }
        self.questions
            .as_deref()
            .filter(|logs| !logs.is_empty())
            .ok_or(Unkeyable::IncompleteTrace)
    }

    pub fn version(&self) -> u32 {
        VERSION
    }

    pub fn identity(&self) -> &RunIdentity {
        &self.identity
    }

    pub fn protected_root(&self) -> Option<RootIdentity> {
        self.protected_root
    }

    /// This alone does not prove the runner's full case verdict.
    pub fn producers_passed(&self) -> bool {
        self.producers_passed
    }

    /// The exact current-thread affinity returned by a supported traced lookup.
    pub fn cpu_affinity(&self) -> Option<&[u32]> {
        self.affinity.as_deref()
    }

    pub fn inputs(&self) -> &BTreeSet<Input> {
        &self.inputs
    }

    pub fn unkeyable(&self) -> &BTreeSet<Unkeyable> {
        &self.unkeyable
    }

    pub fn reads_git(&self) -> bool {
        self.reads_git
    }

    /// Paths that carry a secret cannot become reusable inputs or appear in a persisted audit.
    pub fn hide_private_paths(&mut self, private: impl Fn(&str) -> bool) {
        if let Some(ordinary) = &mut self.ordinary {
            let length = ordinary.len();
            ordinary.retain(|input| !input.path().to_str().is_some_and(&private));
            if ordinary.len() != length {
                self.unkeyable.insert(Unkeyable::ForbiddenPath);
            }
        }
        let before = self.inputs.len() + self.unkeyable.len();
        self.inputs
            .retain(|input| !input.path.to_str().is_some_and(&private));
        self.unkeyable.retain(|reason| match reason {
            Unkeyable::UnknownRoot(path) => !private(&path.to_string_lossy()),
            Unkeyable::UnsupportedOperation(text) | Unkeyable::UnobservedStep(text) => {
                !private(text)
            }
            _ => true,
        });
        if self.inputs.len() + self.unkeyable.len() != before {
            self.unkeyable.insert(Unkeyable::ForbiddenPath);
        }
        if self
            .questions
            .as_ref()
            .is_some_and(|logs| logs.iter().any(|log| private_log(log, &private)))
        {
            self.questions = None;
            self.unkeyable.insert(Unkeyable::ForbiddenPath);
        }
    }

    pub fn declared_environment(&self) -> &BTreeSet<String> {
        &self.environment
    }
}

fn private_log(log: &QuestionLog, private: &impl Fn(&str) -> bool) -> bool {
    let named = |path: &Path| private(&path.to_string_lossy());
    named(log.root())
        || named(log.cwd())
        || log.private_scratch().is_some_and(named)
        || log
            .questions()
            .iter()
            .chain(log.outputs())
            .chain(log.projected_openings())
            .any(|question| {
                let directory = question.base.directory();
                named(directory)
                    || named(&question.path)
                    || named(&directory.join(&question.path))
                    || private(&question.flags)
                    || log.scratch_symlink(question.order).is_some_and(|target| {
                        named(target)
                            || directory
                                .join(&question.path)
                                .parent()
                                .is_some_and(|parent| named(&parent.join(target)))
                    })
                    || match &question.kernel {
                        Some(Kernel::Path(path) | Kernel::Deleted(path)) => named(path),
                        Some(Kernel::Object(name)) => private(name),
                        Some(Kernel::FileSystem { .. }) | None => false,
                    }
            })
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    #[test]
    fn a_secret_spanning_the_directory_and_relative_name_refuses_the_narrow_log() {
        let mut evidence = Evidence::new(RunIdentity {
            run_id: "run".into(),
            target: "test".into(),
            lane: "whole".into(),
        });
        evidence.questions = Some(vec![QuestionLog::from_parts(
            "/work".into(),
            "/work".into(),
            vec![Question {
                order: 0,
                pid: 1,
                call: "openat",
                act: Act::Open,
                base: Base::Descriptor("/work/private".into()),
                path: "value".into(),
                follow: Follow::Follow,
                flags: "O_RDONLY".into(),
                outcome: Outcome::Ok,
                kernel: None,
            }],
            Vec::new(),
            0,
        )]);
        evidence.hide_private_paths(|text| text.contains("private/value"));
        assert_eq!(evidence.questions(), Err(Unkeyable::ForbiddenPath));
        assert!(evidence.questions.is_none());
    }
}
