//! Shadow mode: every target runs fresh, and the run records which ones a matching verified pass
//! would have let it skip, whether the fresh run proved that same pass, and how each test
//! executable it built compares with the one its last passing run built. It never reuses, so it
//! cannot pass what a fresh run would fail.

use crate::session::TargetReport;
use fastgate_cache::ordinary::{BinaryStamp, Results};
use fastgate_workspace::config::{Run, RunKind};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// What one run's shadow learned, by target.
#[derive(Default)]
pub(super) struct Ledger {
    /// Targets whose key matched a verified pass, with the run that made it.
    would_reuse: BTreeMap<String, String>,
    /// Whether the fresh run proved the pass reuse would have given, for each target it compared.
    agreed: BTreeMap<String, bool>,
}

impl Ledger {
    pub(super) fn would_reuse(&mut self, target: &str, origin: &str) {
        self.would_reuse.insert(target.into(), origin.into());
    }

    pub(super) fn compared(&mut self, target: &str, agreed: bool) {
        self.agreed.insert(target.into(), agreed);
    }

    /// Whether the fresh run proved the pass a target that would reuse would have been given;
    /// `None` for a target that would not reuse.
    fn agreement(&self, target: &str) -> Option<Agreement> {
        self.would_reuse
            .contains_key(target)
            .then(|| match self.agreed.get(target) {
                Some(true) => Agreement::Agreed,
                Some(false) => Agreement::Disagreed,
                None => Agreement::Unchecked,
            })
    }

    /// Whether `target` would reuse while a target it shared its one build with would not. A
    /// reuse run still pays that build for the other target, so it is not time reuse saves.
    fn shares_build_with_fresh(&self, target: &str, members: &[String]) -> bool {
        self.would_reuse.contains_key(target)
            && members
                .iter()
                .any(|member| member != target && !self.would_reuse.contains_key(member))
    }

    /// The record of one target, `run` being its definition and `why` what its cache decision said.
    pub(super) fn record(
        &self,
        store: &Results,
        root: &Path,
        target: &TargetReport,
        run: Option<&Run>,
        why: String,
    ) -> Shadow {
        let proved = super::proof::judged_pass(target, crate::CaseResult::retry_free).is_some();
        let shared_build = target.build_mode == Some("group")
            && group_members(run)
                .is_some_and(|members| self.shares_build_with_fresh(&target.name, &members));
        let origin = self.would_reuse.get(&target.name).cloned();
        Shadow {
            would_reuse: origin.is_some(),
            eligible_ms: if origin.is_some() {
                saved(target.wall, target.phases.build, shared_build).as_secs_f64() * 1000.0
            } else {
                0.0
            },
            agreement: self.agreement(&target.name),
            origin,
            why,
            binaries: binaries(store, root, target, proved),
        }
    }
}

/// The targets a Rust target shares its one build with in this run, itself included; `None` when
/// it builds alone.
fn group_members(run: Option<&Run>) -> Option<Vec<String>> {
    let Some(RunKind::Rust(rust)) = run.map(|run| &run.kind) else {
        return None;
    };
    let group = rust.build.group.as_ref()?;
    let guests = group.guests.iter().map(|share| &share.name);
    Some(group.members.iter().chain(guests).cloned().collect())
}

/// The part of a target's `wall` time reuse would have saved: all of it, or without its `build`
/// when the build was shared with a target that runs anyway. A shared build of unknown length
/// counts as the whole wall time, so nothing is claimed that may not have been saved.
fn saved(wall: Duration, build: Option<Duration>, shared_build: bool) -> Duration {
    if shared_build {
        wall.saturating_sub(build.unwrap_or(wall))
    } else {
        wall
    }
}

/// One target's shadow record, as `run --json` shows it.
#[derive(Debug, Serialize)]
pub struct Shadow {
    /// A verified pass matched the target's key, so a normal run would have skipped it.
    pub would_reuse: bool,
    /// The run whose pass would have been reused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The time the fresh run took that reuse would have saved: its wall time, less its build when
    /// that build also built a target that would not reuse; 0 when it would not reuse.
    pub eligible_ms: f64,
    /// For a target that would reuse, whether the fresh run proved the same pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agreement: Option<Agreement>,
    pub why: String,
    pub binaries: Vec<Binary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Agreement {
    /// The fresh run proved the same complete pass, with the same cases.
    Agreed,
    /// The fresh run failed or proved another pass, so the key missed a change. Reuse is disabled
    /// for the target, as a disagreeing sample disables it.
    Disagreed,
    /// The run could not compare, such as when its inputs changed during the commands.
    Unchecked,
}

/// One test executable the fresh run built.
#[derive(Debug, Serialize)]
pub struct Binary {
    pub id: String,
    /// Its bytes' SHA-256, when they could be read as its build left them.
    pub sha256: Option<String>,
    pub last_pass: LastPass,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// How an executable compares with the last passing build of the same file in this checkout. A
/// build of another shape, such as a group build that unifies other features, writes another file,
/// so it is never compared with this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LastPass {
    /// No passing run in this checkout built this file.
    None,
    /// The build left the file alone.
    Unchanged,
    /// The build wrote it again with the same bytes.
    Identical,
    /// The build wrote other bytes.
    Different,
    /// Its bytes could not be read as its build left them.
    Unknown,
}

/// Compares each executable the target built with the last passing build of the same file, and
/// keeps these as the last passing ones when this run `proved` a complete pass.
fn binaries(store: &Results, root: &Path, target: &TargetReport, proved: bool) -> Vec<Binary> {
    let last = store
        .passing_binaries(root, &target.name)
        .unwrap_or_default();
    let mut kept = BTreeMap::new();
    let rows = target
        .binaries
        .iter()
        .map(|built| {
            let stamp = built.identity.as_ref().map_or_else(
                || Err("the executable could not be read when its build ended".into()),
                |identity| BinaryStamp::read(&built.path, identity),
            );
            match stamp {
                Ok(stamp) => {
                    let row = Binary {
                        id: built.id.clone(),
                        sha256: Some(stamp.sha256.clone()),
                        last_pass: compare(last.get(&built.path), &stamp),
                        why: None,
                    };
                    kept.insert(built.path.clone(), stamp);
                    row
                }
                Err(why) => Binary {
                    id: built.id.clone(),
                    sha256: None,
                    last_pass: LastPass::Unknown,
                    why: Some(why),
                },
            }
        })
        .collect();
    if proved && !kept.is_empty() {
        // A record that cannot be kept only leaves the next comparison without a last pass.
        let _ = store.keep_passing_binaries(root, &target.name, &kept);
    }
    rows
}

fn compare(last: Option<&BinaryStamp>, now: &BinaryStamp) -> LastPass {
    match last {
        None => LastPass::None,
        Some(last) if last.sha256 != now.sha256 => LastPass::Different,
        Some(last) if last.identity == now.identity => LastPass::Unchanged,
        Some(_) => LastPass::Identical,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(sha256: &str, inode: u64) -> BinaryStamp {
        BinaryStamp {
            sha256: sha256.into(),
            identity: serde_json::json!({ "inode": inode }),
        }
    }

    #[test]
    fn an_executable_compares_by_bytes_then_by_file() {
        let now = stamp("aa", 1);
        assert_eq!(compare(None, &now), LastPass::None);
        assert_eq!(compare(Some(&stamp("aa", 1)), &now), LastPass::Unchanged);
        assert_eq!(compare(Some(&stamp("aa", 2)), &now), LastPass::Identical);
        assert_eq!(compare(Some(&stamp("bb", 1)), &now), LastPass::Different);
        assert_eq!(compare(Some(&stamp("bb", 2)), &now), LastPass::Different);
    }

    #[test]
    fn a_would_reuse_the_run_could_not_compare_is_unchecked() {
        let mut ledger = Ledger::default();
        ledger.would_reuse("a", "origin");
        ledger.would_reuse("b", "origin");
        ledger.would_reuse("c", "origin");
        ledger.compared("a", true);
        ledger.compared("b", false);
        assert_eq!(ledger.agreement("a"), Some(Agreement::Agreed));
        assert_eq!(ledger.agreement("b"), Some(Agreement::Disagreed));
        assert_eq!(ledger.agreement("c"), Some(Agreement::Unchecked));
        assert_eq!(ledger.agreement("d"), None);
    }

    #[test]
    fn a_build_shared_with_a_fresh_target_is_not_counted_as_saved() {
        let mut ledger = Ledger::default();
        ledger.would_reuse("a", "origin");
        ledger.would_reuse("b", "origin");
        let members = |names: &[&str]| {
            names
                .iter()
                .map(|&name| name.to_owned())
                .collect::<Vec<_>>()
        };
        assert!(!ledger.shares_build_with_fresh("a", &members(&["a", "b"])));
        assert!(ledger.shares_build_with_fresh("a", &members(&["a", "b", "c"])));
        assert!(!ledger.shares_build_with_fresh("c", &members(&["a", "c"])));

        let (wall, build) = (Duration::from_secs(5), Some(Duration::from_secs(4)));
        assert_eq!(saved(wall, build, false), wall);
        assert_eq!(saved(wall, build, true), Duration::from_secs(1));
        assert_eq!(saved(wall, None, true), Duration::ZERO);
    }
}
