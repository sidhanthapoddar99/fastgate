use std::path::PathBuf;

/// What a recorder saw at a project path. Distinct operations at one path stay distinct.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum InputKind {
    Content,
    Executable,
    Metadata,
    Existence,
    Directory,
    WorkingDirectory,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Input {
    pub path: PathBuf,
    pub kind: InputKind,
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

/// What the recorder established for a full unit. Its caller owns classifying out-of-tree
/// and derived inputs and supplies their identities with the snapshot.
pub enum Recording {
    Complete {
        run_id: String,
        unit: String,
        lane: String,
        inputs: Vec<Observation>,
    },
    Incomplete(Unkeyable),
}

/// A complete record whose owner has verified a full passing verdict from the same run.
/// Caller must withhold this on a filtered, failed, incomplete or interrupted run.
pub struct VerifiedRun {
    pub run_id: String,
    pub unit: String,
    pub lane: String,
    pub recording: Recording,
}
