use fast_gate_observe::{Evidence, InputSource, RunIdentity};
use fast_gate_queue::lanes::DirectoryProjection;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// What a recorder saw at a project path. Distinct operations at one path stay distinct.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    Content,
    Executable,
    Metadata,
    Existence,
    Directory,
    WorkingDirectory,
    CpuAffinity,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub path: PathBuf,
    pub kind: InputKind,
}

impl Input {
    pub(crate) fn cpu_affinity() -> Self {
        Self {
            path: ".".into(),
            kind: InputKind::CpuAffinity,
        }
    }
}

/// The lookup outcome the recorder saw for a specific operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Presence {
    Present,
    Missing,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Observation {
    pub input: Input,
    pub presence: Presence,
}

/// A reason reuse was unsafe. Messages must be safe to print and omit input values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unkeyable(pub String);

pub(crate) fn observed(
    expected: &RunIdentity,
    recording: &Evidence,
    directory_projection: Option<DirectoryProjection>,
    passed: bool,
) -> Result<Vec<Observation>, Unkeyable> {
    if recording.identity() != expected {
        return Err(Unkeyable(
            "the recording belongs to another run, unit or lane".into(),
        ));
    }
    if recording.version() != fast_gate_observe::VERSION || !recording.unkeyable().is_empty() {
        return Err(Unkeyable("the live recording is incomplete".into()));
    }
    if recording.producers_passed() != passed {
        return Err(Unkeyable(
            "the traced result disagrees with the verdict".into(),
        ));
    }
    if recording.reads_git() {
        return Err(Unkeyable("the recording reads live Git state".into()));
    }
    recording
        .inputs()
        .iter()
        .map(|seen| observation(seen, directory_projection))
        .collect()
}

pub(crate) fn observation(
    seen: &fast_gate_observe::Input,
    directory_projection: Option<DirectoryProjection>,
) -> Result<Observation, Unkeyable> {
    if seen.source != InputSource::Project {
        return Err(Unkeyable(
            "the recording has an input outside the keyed project view".into(),
        ));
    }
    let presence = match seen.presence {
        fast_gate_observe::Presence::Present => Presence::Present,
        fast_gate_observe::Presence::Missing => Presence::Missing,
        fast_gate_observe::Presence::Unknown => {
            return Err(Unkeyable(
                "the recording has an unknown lookup outcome".into(),
            ));
        }
    };
    let kind = match seen.kind {
        fast_gate_observe::InputKind::Content
        | fast_gate_observe::InputKind::NativeContent
        | fast_gate_observe::InputKind::FileBytes => InputKind::Content,
        fast_gate_observe::InputKind::Executable => InputKind::Executable,
        fast_gate_observe::InputKind::Metadata if presence == Presence::Present => {
            return Err(Unkeyable(
                "metadata from the entered view has no verified cache representation".into(),
            ));
        }
        fast_gate_observe::InputKind::Metadata => InputKind::Metadata,
        fast_gate_observe::InputKind::DirectoryListing if directory_projection.is_none() => {
            return Err(Unkeyable(
                "the directory listing has no verified stable projection".into(),
            ));
        }
        fast_gate_observe::InputKind::DirectoryListing => InputKind::Directory,
        fast_gate_observe::InputKind::WorkingDirectory => InputKind::WorkingDirectory,
    };
    Ok(Observation {
        input: Input {
            path: seen.path.clone(),
            kind,
        },
        presence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_directory_listing_cannot_use_the_portable_names_digest_as_authority() {
        let seen = fast_gate_observe::Input {
            kind: fast_gate_observe::InputKind::DirectoryListing,
            path: "assets".into(),
            source: InputSource::Project,
            presence: fast_gate_observe::Presence::Present,
        };
        assert!(
            observation(&seen, None)
                .unwrap_err()
                .0
                .contains("stable projection")
        );
    }
}
