//! The test-only display of a narrow trace carried beside the verdict.

use fastgate_observe::{Act, Base, Follow, Kernel, Question, QuestionLog};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg(feature = "test-scratch")]
pub(in crate::nextest::fork) fn fixture(
    evidence: &crate::contract::RustCaseEvidence,
) -> impl Serialize + '_ {
    use crate::case::CaseId;
    use fastgate_observe::ordinary::InputStamp;
    use std::path::Path;

    #[derive(Serialize)]
    struct Fixture<'a> {
        started_unix_ns: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        producer: Option<Observation>,
        executables: &'a [InputStamp],
        cases: Vec<Case<'a>>,
    }

    #[derive(Serialize)]
    struct Case<'a> {
        id: &'a CaseId,
        #[serde(serialize_with = "path::serialize")]
        executable: &'a Path,
        facts: &'a [(String, String)],
        observation: Observation,
    }

    Fixture {
        started_unix_ns: evidence.started_unix_ns,
        producer: evidence.producer.as_ref().map(Observation::from_log),
        executables: &evidence.executables,
        cases: evidence
            .cases
            .iter()
            .map(|record| Case {
                id: &record.id,
                executable: &record.executable,
                facts: &record.facts,
                observation: Observation::from_log(&record.observation),
            })
            .collect(),
    }
}

/// A wire view of the recorder's evidence. Decoding these bytes does not prove
/// that a run produced them or that its input answers stayed valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    #[serde(with = "path")]
    pub root: PathBuf,
    #[serde(with = "path")]
    pub cwd: PathBuf,
    pub questions: Vec<ObservedQuestion>,
    pub outputs: Vec<ObservedQuestion>,
    pub projected_openings: Vec<ObservedQuestion>,
    pub go_startup_probes: Vec<(u64, u64)>,
    pub unmarked_groups: usize,
    pub recorded_launches: Option<Vec<[u8; 32]>>,
    pub payload_order: Option<u64>,
    /// Without a separately measured identity, a credential-changing access
    /// sequence must not later be credited by replaying this wire view.
    pub access_without_identity: bool,
}

impl Observation {
    pub fn from_log(log: &QuestionLog) -> Self {
        Self {
            root: log.root().to_owned(),
            cwd: log.cwd().to_owned(),
            questions: observe(log.questions()),
            outputs: observe(log.outputs()),
            projected_openings: observe(log.projected_openings()),
            go_startup_probes: log.go_startup_probes().to_vec(),
            unmarked_groups: log.unmarked_groups(),
            recorded_launches: log.recorded_launches().map(<[_]>::to_vec),
            payload_order: log.recorded_payload_exec().map(|q| q.order),
            access_without_identity: log.verify_access_context(None).is_ok(),
        }
    }
}

fn observe(questions: &[Question]) -> Vec<ObservedQuestion> {
    questions.iter().map(ObservedQuestion::from).collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservedQuestion {
    pub order: u64,
    pub pid: u32,
    pub call: String,
    pub act: ObservedAct,
    pub base: ObservedBase,
    #[serde(with = "path")]
    pub path: PathBuf,
    pub follow: bool,
    pub flags: String,
    pub errno: Option<String>,
    pub kernel: Option<ObservedKernel>,
}

impl From<&Question> for ObservedQuestion {
    fn from(question: &Question) -> Self {
        Self {
            order: question.order,
            pid: question.pid,
            call: question.call.to_owned(),
            act: question.act.into(),
            base: (&question.base).into(),
            path: question.path.clone(),
            follow: question.follow == Follow::Follow,
            flags: question.flags.clone(),
            errno: question.outcome.errno().map(str::to_owned),
            kernel: question.kernel.as_ref().map(ObservedKernel::from),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedAct {
    Open,
    Stat,
    ReadLink,
    Attributes,
    FileSystem,
    Exec,
    Chdir,
    List,
    Change,
}

impl From<Act> for ObservedAct {
    fn from(value: Act) -> Self {
        match value {
            Act::Open => Self::Open,
            Act::Stat => Self::Stat,
            Act::ReadLink => Self::ReadLink,
            Act::Attributes => Self::Attributes,
            Act::FileSystem => Self::FileSystem,
            Act::Exec => Self::Exec,
            Act::Chdir => Self::Chdir,
            Act::List => Self::List,
            Act::Change => Self::Change,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedBase {
    Root,
    Cwd(#[serde(with = "path")] PathBuf),
    Descriptor(#[serde(with = "path")] PathBuf),
}

impl From<&Base> for ObservedBase {
    fn from(value: &Base) -> Self {
        match value {
            Base::Root => Self::Root,
            Base::Cwd(path) => Self::Cwd(path.clone()),
            Base::Descriptor(path) => Self::Descriptor(path.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedKernel {
    Path(#[serde(with = "path")] PathBuf),
    Deleted(#[serde(with = "path")] PathBuf),
    Object(String),
    FileSystem { magic: u64, flags: u64 },
}

impl From<&Kernel> for ObservedKernel {
    fn from(value: &Kernel) -> Self {
        match value {
            Kernel::Path(path) => Self::Path(path.clone()),
            Kernel::Deleted(path) => Self::Deleted(path.clone()),
            Kernel::Object(object) => Self::Object(object.clone()),
            Kernel::FileSystem { magic, flags } => Self::FileSystem {
                magic: *magic,
                flags: *flags,
            },
        }
    }
}

pub(super) mod path {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    // Keep ordinary paths compact without discarding non-UTF-8 names.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PathValue {
        Text(String),
        Bytes(Vec<u8>),
    }

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(text) => text.serialize(serializer),
            None => path.as_os_str().as_bytes().serialize(serializer),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        match PathValue::deserialize(d)? {
            PathValue::Text(text) => Ok(PathBuf::from(text)),
            PathValue::Bytes(bytes) => Ok(PathBuf::from(OsString::from_vec(bytes))),
        }
    }
}
