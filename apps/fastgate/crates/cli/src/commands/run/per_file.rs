//! The tracked inventory and a compact, authenticated subset for a command target.

use fastgate_config::{Loaded, RunKind};
use fastgate_run::command::per_file::{self, Plan};
use crate::commands::worktree_cache::Sampled;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    inventory: [u8; 32],
    credited: Vec<usize>,
    sampled: Vec<(usize, Sampled)>,
    pub(super) credit_snapshot: [u8; 32],
}

impl Assignment {
    pub(super) fn new(
        files: &[String],
        credited: Vec<usize>,
        sampled: Vec<(usize, Sampled)>,
        credit_snapshot: [u8; 32],
    ) -> Result<Self, String> {
        let value = Self {
            inventory: fingerprint(files)?,
            credited,
            sampled,
            credit_snapshot,
        };
        // The worker plan travels in one argument. A large subset can run fresh.
        if serde_json::to_vec(&value)
            .map_err(|why| why.to_string())?
            .len()
            > 64 * 1024
        {
            return Err("the case credit list is too large to send to the worker".into());
        }
        Ok(value)
    }

    pub(super) fn plan(&self, files: Vec<String>) -> Result<Plan, String> {
        if self.inventory != fingerprint(&files)?
            || !valid_indexes(self.credited.iter().copied(), files.len())
            || !valid_indexes(
                self.sampled.iter().map(|&(index, _)| index),
                files.len(),
            )
            || self.credited.len() == files.len()
            || self
                .sampled
                .iter()
                .any(|(i, _)| self.credited.binary_search(i).is_ok())
        {
            return Err("the verified file inventory or subset changed before launch".into());
        }
        let credited = self
            .credited
            .iter()
            .map(|&index| files[index].clone())
            .collect();
        Ok(Plan { files, credited })
    }

    pub(super) fn sampled(&self, file: usize) -> Option<Sampled> {
        self.sampled.binary_search_by_key(&file, |&(index, _)| index)
            .ok()
            .map(|index| self.sampled[index].1)
    }
}

fn valid_indexes(mut indexes: impl Iterator<Item = usize>, len: usize) -> bool {
    let mut previous = None;
    indexes.all(|index| {
        let valid = index < len && previous.is_none_or(|last| last < index);
        previous = Some(index);
        valid
    })
}

fn fingerprint(files: &[String]) -> Result<[u8; 32], String> {
    let bytes = serde_json::to_vec(files).map_err(|why| why.to_string())?;
    Ok(fastgate_tree::Digest::of(&bytes).0)
}

pub(super) fn inventory(loaded: &Loaded, target: &str) -> Result<Vec<String>, String> {
    let RunKind::PerFile(settings) = &loaded.config.runs[target].kind else {
        return Err("the selected target does not run per file".into());
    };
    let tracked = tracked(loaded)?;
    per_file::inventory(&loaded.root, &tracked, settings)
}

pub(super) fn for_run(
    loaded: &Loaded,
    selected: &[String],
    job: Option<&crate::frame::TargetJob>,
) -> Result<BTreeMap<String, Plan>, String> {
    let mut targets = BTreeSet::new();
    if let Some(part) = job.and_then(|job| job.part.as_ref()) {
        targets.insert(part.as_str());
    } else {
        for target in selected {
            match &loaded.config.runs[target].kind {
                RunKind::Parts(parts) => targets.extend(parts.iter().map(String::as_str)),
                _ => {
                    targets.insert(target.as_str());
                }
            }
        }
    }
    let mut tracked_paths = None;
    let mut plans = BTreeMap::new();
    for target in targets {
        let RunKind::PerFile(settings) = &loaded.config.runs[target].kind else {
            continue;
        };
        let paths = match &tracked_paths {
            Some(paths) => paths,
            None => tracked_paths.insert(tracked(loaded)?),
        };
        let files = per_file::inventory(&loaded.root, paths, settings)?;
        let plan = match job
            .filter(|job| job.target == target)
            .and_then(|job| job.files.as_ref())
        {
            Some(assignment) => assignment.plan(files)?,
            None => Plan {
                files,
                credited: Vec::new(),
            },
        };
        plans.insert(target.to_owned(), plan);
    }
    Ok(plans)
}

fn tracked(loaded: &Loaded) -> Result<Vec<String>, String> {
    fastgate_git::Repo::open(&loaded.root)
        .and_then(|repo| repo.tracked())
        .map_err(|why| why.cause)
}

pub(super) fn failures(
    job: &crate::frame::TargetJob,
    target: &fastgate_run::session::TargetReport,
) -> Vec<String> {
    if job.files.is_none() {
        return Vec::new();
    }
    target
        .cases
        .iter()
        .filter(|case| case.status == fastgate_run::CaseStatus::Failed && !case.result.reused)
        .map(|case| case.result.id.0.clone())
        .collect()
}

pub(super) fn evidence(
    job: &crate::frame::TargetJob,
    target: &fastgate_run::session::TargetReport,
) -> crate::frame::worker::TreeEvidence {
    use crate::frame::worker::{FileTreeEvidence, TreeEvidence};
    let mut observations = BTreeMap::new();
    for observation in &target.observations {
        let identity = observation.identity();
        if identity.target == target.name && identity.run_id == job.registration.run.as_str() {
            observations
                .entry(identity.lane.as_str())
                .or_insert_with(Vec::new)
                .push(observation);
        }
    }
    // The enclosing document also holds the run identity, delimiters and verdict evidence.
    let mut remaining = crate::frame::emit::MAX_TREE_BYTES - 4096;
    let files = target
        .cases
        .iter()
        .filter_map(|case| {
            let file = &case.result.id.0;
            let logs = observations
                .get(per_file::lane(file).as_str())
                .and_then(|rows| match rows.as_slice() {
                    [single] => Some(*single),
                    _ => None,
                })
                .ok_or_else(|| "this file supplied no complete narrow recording".to_owned())
                .and_then(|observed| {
                    observed
                        .questions()
                        .map_err(super::ordinary_cache::observation_fault)
                });
            measured_row(
                FileTreeEvidence {
                    file: file.as_str(),
                    status: case.status,
                    retry_free: case.result.retries == Some(0)
                        && !case.result.retry_count_unknown
                        && case.result.earlier.is_empty(),
                    logs,
                },
                &mut remaining,
            )
        })
        .collect();
    TreeEvidence {
        identity: fastgate_observe::RunIdentity {
            target: target.name.clone(),
            run_id: job.registration.run.as_str().into(),
            lane: "files".into(),
        },
        logs: Ok(Vec::new()),
        files,
    }
}

fn measured_row(
    mut row: crate::frame::worker::FileTreeEvidence<
        &str,
        Result<&[fastgate_observe::QuestionLog], String>,
    >,
    remaining: &mut usize,
) -> Option<crate::frame::worker::FileTreeEvidence> {
    if !fits(&row, remaining) {
        row.logs = Err("this file's trace exceeded the remaining receipt limit".into());
        if !fits(&row, remaining) {
            return None;
        }
    }
    Some(crate::frame::worker::FileTreeEvidence {
        file: row.file.into(),
        status: row.status,
        retry_free: row.retry_free,
        logs: row.logs.map(<[_]>::to_vec),
    })
}

fn fits(row: &impl Serialize, remaining: &mut usize) -> bool {
    let Some(room) = remaining.checked_sub(1) else {
        return false;
    };
    let mut budget = ReceiptBudget(room);
    if serde_json::to_writer(&mut budget, row).is_err() {
        return false;
    }
    *remaining = budget.0;
    true
}

struct ReceiptBudget(usize);

impl Write for ReceiptBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("file evidence exceeded the receipt limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::worker::FileTreeEvidence;

    #[test]
    fn a_large_file_receipt_leaves_room_for_its_peer() {
        let mut room = 400;
        let large = measured_row(
            FileTreeEvidence {
                file: "a.test",
                status: fastgate_run::CaseStatus::Passed,
                retry_free: true,
                logs: Err("oversized refusal".repeat(100)),
            },
            &mut room,
        )
        .unwrap();
        assert!(large.logs.unwrap_err().contains("limit"));
        let small = measured_row(
            FileTreeEvidence {
                file: "b.test",
                status: fastgate_run::CaseStatus::Passed,
                retry_free: true,
                logs: Ok(&[]),
            },
            &mut room,
        )
        .unwrap();
        assert!(small.logs.is_ok());
    }
}
