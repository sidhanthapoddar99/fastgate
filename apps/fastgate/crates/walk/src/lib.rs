//! Turns a recorded question log into a shape, after the run's processes have retired.
//!
//! It walks every asked path component by component on the live tree, checks each recorded
//! outcome and kernel name against the object it finds, reads executable headers, places each path
//! under its root, and credits an answer to the run only when it holds proof of that object from
//! before the run started to after it ended. It accounts for the run's own writes and its declared
//! scratch, lists what a unit enrols, and audits the witness that the record is whole.
//!
//! [`walk`] takes the logs of one run and its [`Roots`] and gives a [`Walked`]: the question tree,
//! what the walk saw at each of its labels, and the lane the proofs so far allow. Every path is
//! resolved from `/` the way the kernel resolves it, each mount it reaches pinned as its own root,
//! so a step that lands on another mount is still answered on that mount. A call is kept only when
//! the walk gives it the outcome the recorder logged, and a forbidden name anywhere on the way
//! leaves the run with no record.

mod cargo_generated;
mod credit;
mod enrol;
mod live;
mod producer_exec;
mod questions;
mod refusal;
mod roots;
mod scratch;
mod walked;
mod witness;

pub use cargo_generated::{CargoGeneratedOpens, CargoOverwriteEvidence, CargoReplacementEvidence};
pub use credit::{Credit, RunCredit, RunStart};
pub use enrol::{Enrolment, HostBefore, enrol, enrol_reads, enrol_reads_with_memo};
pub use producer_exec::ProducedImage;
pub use questions::proves_terminal_open;
pub use refusal::Refusal;
pub use roots::{Certified, Roots};
pub use scratch::{ArtifactProof, CargoScratch};
pub use walked::{Present, ScratchOutput, ScratchOutputKind, Seen, Walked};

use fastgate_answer::Moment;
use fastgate_observe::QuestionLog;
use fastgate_tree::Digest;
use live::Live;
use std::collections::BTreeMap;
use walked::Collect;

/// Exact check-log evidence supplied by a native adapter.
#[derive(Clone, Copy, Default)]
pub struct NativeEvidence<'a> {
    pub groups: Option<&'a BTreeMap<(u64, u32), Vec<Digest>>>,
    pub replacements: &'a [CargoReplacementEvidence],
    pub overwrites: &'a [CargoOverwriteEvidence],
}

/// The lane reason for a call whose object no kernel name proves: it returned no descriptor, so
/// the path the recorder read from the tool's memory may not be the one the kernel resolved.
pub const NO_KERNEL_NAME: &str = "no kernel name";

/// Walks the question logs of one run, every process of which has retired, against the live tree
/// below `roots`. `certified` holds what the unit's adapter certifies for its pinned tool and mode.
pub fn walk(logs: &[QuestionLog], roots: &Roots, certified: Certified) -> Result<Walked, Refusal> {
    walk_with_scratch(logs, roots, certified, None)
}

/// Walks a retired run with optional pre-launch Cargo artifact evidence. Only a caller that
/// obtained the logs from a closed, completed recorder may use the result for a real pass.
pub fn walk_with_scratch(
    logs: &[QuestionLog],
    roots: &Roots,
    certified: Certified,
    cargo: Option<CargoScratch<'_>>,
) -> Result<Walked, Refusal> {
    walk_questions(
        logs,
        roots,
        certified,
        cargo,
        &[],
        NativeEvidence::default(),
        (None, 1),
    )
}

/// Walk a retired native check using at most its verified grant's threads.
pub fn walk_native(
    logs: &[QuestionLog],
    roots: &Roots,
    certified: Certified,
    cargo: Option<CargoScratch<'_>>,
    threads: usize,
) -> Result<Walked, Refusal> {
    walk_native_with_evidence(
        logs,
        roots,
        certified,
        cargo,
        threads,
        NativeEvidence::default(),
    )
}

/// Walks a native check and attributes the labels asked by calls and output events in its last
/// log. The adapter supplies each event's groups by order and process ID.
pub fn walk_native_with_groups(
    logs: &[QuestionLog],
    roots: &Roots,
    certified: Certified,
    cargo: Option<CargoScratch<'_>>,
    threads: usize,
    groups: &BTreeMap<(u64, u32), Vec<Digest>>,
) -> Result<Walked, Refusal> {
    walk_native_with_evidence(
        logs,
        roots,
        certified,
        cargo,
        threads,
        NativeEvidence {
            groups: (!groups.is_empty()).then_some(groups),
            ..NativeEvidence::default()
        },
    )
}

/// Walks a native check with authenticated output replacements and optional group attribution.
/// These exact events belong to the final log of the check.
pub fn walk_native_with_evidence(
    logs: &[QuestionLog],
    roots: &Roots,
    certified: Certified,
    cargo: Option<CargoScratch<'_>>,
    threads: usize,
    evidence: NativeEvidence<'_>,
) -> Result<Walked, Refusal> {
    let threads = threads.clamp(
        1,
        std::thread::available_parallelism().map_or(1, usize::from),
    );
    walk_questions(
        logs,
        roots,
        certified,
        cargo,
        &[],
        evidence,
        (None, threads),
    )
}

/// Include declared file operands as ordinary read questions alongside the recorded calls.
pub fn walk_with_inputs(
    logs: &[QuestionLog],
    roots: &Roots,
    certified: Certified,
    inputs: &[std::path::PathBuf],
) -> Result<Walked, Refusal> {
    walk_questions(
        logs,
        roots,
        certified,
        None,
        inputs,
        NativeEvidence::default(),
        (None, 1),
    )
}

/// Walk a case whose authenticated payload exec belongs to this run's exact producer.
/// All subprocess events other than that exec, including opens of the same path, stay ordinary.
pub fn walk_rust_case(
    log: &QuestionLog,
    roots: &Roots,
    image: &ProducedImage,
) -> Result<Walked, Refusal> {
    if roots.has_artifacts() {
        return Err(Refusal::Unanswerable {
            label: roots.checkout().display().to_string(),
            field: "artifact roots in a Rust case walk",
        });
    }
    walk_questions(
        std::slice::from_ref(log),
        roots,
        Certified::default(),
        None,
        &[],
        NativeEvidence::default(),
        (
            Some(producer_exec::BoundExecs::Case(image.binding(log)?)),
            1,
        ),
    )
}

/// Walk Cargo using its verified lineage and only the discovery execs independently witnessed
/// by the retired producer. Discovery's other filesystem questions remain ordinary.
pub fn walk_rust_producer<'a>(
    log: &'a QuestionLog,
    roots: &Roots,
    cargo: CargoScratch<'_>,
    discovery: impl IntoIterator<Item = (u64, u32, &'a ProducedImage)>,
) -> Result<Walked, Refusal> {
    let mut payload = std::collections::BTreeMap::new();
    for (order, pid, image) in discovery {
        let binding = image.discovery(log, order, pid)?;
        if payload.insert(order, binding).is_some() {
            return Err(Refusal::Unanswered {
                order,
                call: "execve",
                path: log.cwd().to_owned(),
            });
        }
    }
    walk_questions(
        std::slice::from_ref(log),
        roots,
        Certified::default(),
        Some(cargo),
        &[],
        NativeEvidence::default(),
        (Some(producer_exec::BoundExecs::Discovery(&payload)), 1),
    )
}

fn walk_questions(
    logs: &[QuestionLog],
    roots: &Roots,
    certified: Certified,
    cargo: Option<CargoScratch<'_>>,
    inputs: &[std::path::PathBuf],
    evidence: NativeEvidence<'_>,
    (payload, threads): (Option<producer_exec::BoundExecs<'_>>, usize),
) -> Result<Walked, Refusal> {
    let walk_entry = Moment::now().map_err(Refusal::WalkClock)?;
    let mut live = Live::new()?;
    let mut collect = Collect::new(roots);
    for ancestor in logs
        .iter()
        .filter_map(questions::lease_ancestor::ephemeral_scratch)
        .flat_map(questions::lease_ancestor::ancestors)
    {
        collect.lease_ancestor(ancestor);
    }
    for path in logs.iter().flat_map(questions::directory_anchor::paths) {
        collect.directory_anchor(path);
    }
    for (index, log) in logs.iter().enumerate() {
        let check = index + 1 == logs.len();
        if check && let Some(groups) = evidence.groups {
            collect.attribute(groups);
        }
        let options = if check {
            evidence
        } else {
            NativeEvidence::default()
        };
        questions::walk(
            log,
            &mut live,
            &mut collect,
            certified,
            cargo.as_ref().map(|_| options),
            logs.len() == 1,
            (payload, threads),
        )?;
    }
    collect.group_call(None);
    scratch::expand(&mut live, &mut collect, cargo)?;
    for path in inputs {
        questions::input(&mut live, &mut collect, path)?;
    }
    collect.finish(&live, certified, walk_entry)
}

#[cfg(test)]
mod tests {
    use fastgate_process::scratch::Scratch;
    use std::path::{Path, PathBuf};

    /// A run's scratch, or the process crate's error, which this crate passes on as its own.
    fn scratch(home: &Path, run: &str) -> fastgate_diag::Result<Scratch> {
        Scratch::start(home, run, &mut Vec::new())
    }

    /// A test here that traces a real child launches it through the process crate, so a test run
    /// of this crate alone must take scratch from the fixture runtime, never the account's. The
    /// fixture folder is on disk, so scratch is either refused there as not tmpfs, or made there.
    #[test]
    fn a_test_run_of_this_crate_alone_keeps_scratch_in_the_fixture_runtime() {
        let fixture = PathBuf::from(
            std::env::var_os("FG_TEST_RUNTIME").expect("the checkout's Cargo config names one"),
        );
        let home = tempfile::tempdir().expect("home");
        let run = format!("walk-isolation-{}", std::process::id());
        match scratch(home.path(), &run) {
            Ok(scratch) => assert!(
                scratch.path().starts_with(&fixture),
                "{}",
                scratch.path().display()
            ),
            Err(fault) => assert!(
                fault.cause.contains(&fixture.display().to_string()),
                "{fault}"
            ),
        }
    }
}
