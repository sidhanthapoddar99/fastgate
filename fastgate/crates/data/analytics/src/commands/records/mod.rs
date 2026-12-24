//! What a command leaves beside its costs, for a later look at which runs did the same work: what
//! each target worked on, how it was built, what was asked of it and what else its pass rests on.
//! Each of the four stands on its own, and `None` always means that nobody knows it.

mod beside;
mod builds;
mod cases;
mod graph;
mod read;

pub use beside::{Added, Alike, Beside, GraphBeside, graphs_beside};
pub use builds::{BuildUse, SharedBuild, shared_builds};
pub use cases::{Listed, case_mark};
pub use graph::{Graph, Needs};
pub use read::{Kept, records, started_before};

pub(super) use beside::insert as insert_beside;
pub(super) use cases::{insert as insert_cases, prune as prune_cases};
pub(super) use graph::fill as fill_graphs;

use super::Command;
use crate::store::RECORDS_SCHEMA;
use crate::timings::nanos;
use rusqlite::{Transaction, params};
use std::time::Duration;

/// The record of one command, to write with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Records {
    /// How long it waited for a free build folder before it queued, because other runs held every
    /// one. `None`: it did not wait for one that it knows of. The wait for Cargo's own lock is a
    /// phase of the target that waited.
    pub shared_folder_wait: Option<Duration>,
    pub changed: Option<Changed>,
    /// The scripts that ran for its targets, in their order.
    pub steps: Vec<StepCost>,
    /// One for each target it was to run, or for each part of a target that has parts, and one for
    /// each unit of a gate's lint, typecheck and check steps.
    pub proofs: Vec<Proof>,
    /// The targets that took their tests from a build of another one. `None`: nobody looked, as in a
    /// command that ran no target.
    pub builds: Option<Vec<BuildUse>>,
}

/// The files that Git tracks and that were saved since the checkout's last kept command started,
/// or are deleted. A file that is as its commit has it again is not among them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changed {
    pub count: u32,
    /// The first of them, the newest first.
    pub names: Vec<String>,
}

/// One script that ran for the targets that need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCost {
    /// Whom it ran for: `test` for the targets of a run, or a gate's step.
    pub kind: String,
    pub step: String,
    /// `passed` or `failed`.
    pub status: String,
    /// From the command's start.
    pub start: Option<Duration>,
    pub wall: Duration,
    /// How long it waited until the machine had room to start it, which its time leaves out.
    pub start_wait: Option<Duration>,
}

/// What one target or one part of it worked on, and what its result rests on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Proof {
    /// `test` for a target, or the gate's step that the unit belongs to.
    pub kind: String,
    /// The target or the unit.
    pub target: String,
    pub part: Option<String>,
    /// One hash of its command, tools, settings, variables and input files, the same whatever is
    /// asked of it, however it is built and whatever became of earlier runs.
    pub work: Option<i64>,
    /// How it was really built: with its `group`, `whole` or `alone`. `None` too for one that has no
    /// such choice, or that built nothing.
    pub build: Option<String>,
    pub question: Option<Question>,
    /// One hash of the files that its result rests on and that the work does not hold: those the
    /// build read or made, and those the tests opened.
    pub evidence: Option<i64>,
    /// What became of the check of that evidence, as one of [`Proof`]'s words.
    pub checked: Option<String>,
    /// Why no pass was kept of a target that ended green.
    pub checked_why: Option<String>,
    /// When its first red result was sure, from the command's start. `None` for one with none.
    pub first_red: Option<Duration>,
    /// The scripts that it needs, in their order.
    pub needs: Option<Vec<String>>,
}

impl Proof {
    /// The kind of a target.
    pub const TEST: &str = "test";
    /// A pass of it was kept.
    pub const STORED: &str = "stored";
    /// An earlier pass answered, whose evidence is as it was.
    pub const REUSED: &str = "reused";
    /// It was red, so there is nothing to keep.
    pub const RED: &str = "red";
    /// It was green, and no pass of it was kept.
    pub const NOT_STORED: &str = "not_stored";
}

/// What was asked of a target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Question {
    /// Only the cases that the command's own filter takes.
    pub filtered: bool,
    /// Only the tests of these packages, or of one test file as Cargo's words for it, because the
    /// change reaches no other. `None`: all.
    pub packages: Option<Vec<String>>,
    /// Whether the doctests belong to it. `None` where a language has none.
    pub doctests: Option<bool>,
}

/// Names one a line, as the store keeps a list.
fn listed(names: &[String]) -> String {
    names.join("\n")
}

/// Adds `records` to the row of `c`, which is written already.
pub(super) fn insert(
    tx: &Transaction<'_>,
    c: &Command,
    records: &Records,
    known: u32,
) -> rusqlite::Result<()> {
    if known < RECORDS_SCHEMA {
        return Ok(());
    }
    let changed = records.changed.as_ref();
    tx.prepare_cached(
        "UPDATE command_run SET shared_folder_wait_ns = ?2, changed_files = ?3, changed_count = ?4
         WHERE id = ?1",
    )?
    .execute(params![
        c.id,
        records.shared_folder_wait.map(nanos),
        changed.map(|changed| listed(&changed.names)),
        changed.map(|changed| changed.count),
    ])?;
    for step in &records.steps {
        tx.prepare_cached(
            "INSERT OR REPLACE INTO command_step
               (command_id, kind, step, status, start_ns, wall_ns, start_wait_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            c.id,
            step.kind,
            step.step,
            step.status,
            step.start.map(nanos),
            nanos(step.wall),
            step.start_wait.map(nanos),
        ])?;
    }
    for proof in &records.proofs {
        insert_proof(tx, &c.id, proof)?;
    }
    builds::insert(tx, &c.id, records.builds.as_deref(), known)
}

fn insert_proof(tx: &Transaction<'_>, id: &str, p: &Proof) -> rusqlite::Result<()> {
    let question = p.question.as_ref();
    tx.prepare_cached(
        "INSERT OR REPLACE INTO command_proof
           (command_id, kind, target, part, work, build, filtered, packages, doctests, evidence,
            checked, checked_why, first_red_ns, needs)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?
    .execute(params![
        id,
        p.kind,
        p.target,
        p.part.as_deref().unwrap_or_default(),
        p.work,
        p.build,
        question.map(|asked| asked.filtered),
        question.and_then(|asked| asked.packages.as_deref().map(listed)),
        question.and_then(|asked| asked.doctests),
        p.evidence,
        p.checked,
        p.checked_why,
        p.first_red.map(nanos),
        p.needs.as_deref().map(listed),
    ])?;
    Ok(())
}
