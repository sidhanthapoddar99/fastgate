//! Start a test binary's cases as soon as Cargo reports it linked, while Cargo still builds the
//! rest. Cargo's messages arrive as it prints them, from the Cargo this target runs or, while
//! another target of the run builds the group, from that build's live copy. Each test binary the
//! target takes is listed and its cases join the target's queue at once.
//!
//! Cargo holds the target's own slots while it builds, so an early case runs only on a slot that
//! a target of the run lends, the target's own included while it waits for another target's
//! build. The run never runs more than its width.
//!
//! Nothing that ran early counts until the build is judged. A binary's early cases count only when
//! the build gives the target exactly that binary, still the same file with the same variables,
//! and its final listing selects exactly the cases that ran early. Any other binary's early
//! results are dropped and its cases run again after the build.

use super::cargo::{Artifact, Binary, BuildMessages};
use super::harness::{self, Choice, Inventory};
use super::pool::slots::Ended;
use crate::metadata::runner::{Metadata, Package};
use fastgate_base::fs::inspect::Identity;
use fastgate_base::sync::lock;
use fastgate_exec::process::drain::Watch;
use fastgate_run::case::CaseId;
use fastgate_run::contract::RunCtx;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How long the reader waits for Cargo's next piece before it checks whether the build ended.
const TICK: Duration = Duration::from_millis(20);
/// How often the reader looks for a lent slot to list a binary on.
const SLOT_TICK: Duration = Duration::from_millis(10);

/// The watch that copies each piece of Cargo's stdout to the reader, and the reader's end.
pub(super) fn channel() -> (Watch, mpsc::Receiver<Vec<u8>>) {
    let (send, receive) = mpsc::channel::<Vec<u8>>();
    let send = Mutex::new(send);
    let watch: Watch = Arc::new(move |piece: &[u8]| {
        let send = lock(&send);
        let _ = send.send(piece.to_vec());
    });
    (watch, receive)
}

/// One binary whose cases started early, as it was when they were listed.
pub(super) struct Started {
    binary: Arc<Binary>,
    identity: Identity,
    ids: BTreeSet<CaseId>,
}

/// What decides which early binaries and cases are the target's.
pub(super) struct Early<'r, 'c> {
    pub ctx: &'r RunCtx<'c>,
    pub metadata: &'r Metadata,
    /// The packages and kinds whose tests the target takes from a group's build, or `None` when
    /// the build is the target's own and every test is its.
    pub own: Option<(
        &'r BTreeSet<String>,
        &'r fastgate_workspace::config::RustTargets,
    )>,
    /// The width every binary's `RUST_TEST_THREADS` names.
    pub threads: String,
    pub runtime: Vec<(String, String)>,
    pub choice: Choice<'r>,
    pub allowed: &'r (dyn Fn(&CaseId) -> bool + Sync),
    pub member: &'r super::pool::slots::Member,
    /// The gate early listings pass, so none runs while Cargo's processes are proved retired.
    pub quiet: &'r super::pool::quiet::Quiet,
    pub deadline: Instant,
}

/// Cargo's messages read so far.
#[derive(Default)]
struct Reading {
    line: Vec<u8>,
    messages: BuildMessages,
    /// The executables already handed on.
    seen: BTreeSet<std::path::PathBuf>,
    /// Set once the messages cannot be followed, so nothing more starts early.
    lost: bool,
}

impl Early<'_, '_> {
    /// Reads Cargo's pieces until `done` and every piece is read, and adds the cases of each test
    /// binary of the target as it links. Gives the binaries whose cases it added.
    pub(super) fn follow(
        &self,
        pieces: mpsc::Receiver<Vec<u8>>,
        done: &AtomicBool,
        add: &dyn Fn(Vec<Arc<harness::Case>>),
    ) -> Vec<Started> {
        let mut reading = Reading::default();
        let mut started = Vec::new();
        let mut authorized = None;
        loop {
            let piece = match pieces.recv_timeout(TICK) {
                Ok(piece) => piece,
                Err(mpsc::RecvTimeoutError::Timeout) if !done.load(Ordering::Acquire) => {
                    fastgate_base::trace::record_poll_wakeup();
                    continue;
                }
                Err(_) => return started,
            };
            for binary in self.read(&mut reading, &piece) {
                if done.load(Ordering::Acquire) {
                    return started;
                }
                if !*authorized.get_or_insert_with(|| {
                    self.ctx
                        .launcher
                        .authorize_native_cases(super::clock::real(self.deadline))
                        .is_ok()
                }) {
                    return started;
                }
                if let Some(one) = self.start(binary, done, add) {
                    started.push(one);
                }
            }
        }
    }

    /// The binaries a piece of Cargo's output completes.
    fn read(&self, reading: &mut Reading, piece: &[u8]) -> Vec<Binary> {
        let mut found = Vec::new();
        for line in lines(&mut reading.line, piece) {
            let line = line.trim_ascii();
            if reading.lost || line.is_empty() {
                continue;
            }
            let before = reading.messages.artifacts.len();
            if reading.messages.feed(self.ctx, line, false).is_err() {
                reading.lost = true;
                continue;
            }
            if reading.messages.artifacts.len() > before {
                found.extend(self.linked(reading));
            }
        }
        found
    }

    /// The test binaries the target takes that the newest artifact message leaves ready to run.
    fn linked(&self, reading: &mut Reading) -> Vec<Binary> {
        let artifacts = &reading.messages.artifacts;
        let ready: Vec<_> = artifacts
            .iter()
            .filter(|artifact| artifact.is_test() && self.takes(artifact))
            .filter(|artifact| {
                let package = self.metadata.find(&artifact.package_id);
                package.is_some_and(|package| has_programs(artifact, package, artifacts))
            })
            .filter_map(Artifact::executable)
            .filter(|executable| !reading.seen.contains(*executable))
            .map(Path::to_owned)
            .collect();
        ready
            .into_iter()
            .filter_map(|executable| {
                let binary = self.binary(&reading.messages, &executable);
                reading.seen.insert(executable);
                binary
            })
            .collect()
    }

    /// The test binary at `executable`, when its variables can be told from the messages so far.
    fn binary(&self, messages: &BuildMessages, executable: &Path) -> Option<Binary> {
        let mut messages = messages.clone();
        messages
            .artifacts
            .retain(|artifact| !artifact.is_test() || self.takes(artifact));
        // A dynamic runtime needs a rustc call to place; such a target starts after its build.
        if messages.needs_runtime(self.ctx) {
            return None;
        }
        let text = executable.to_str()?;
        let binary = messages
            .binaries_now(self.ctx, self.metadata)
            .ok()?
            .into_iter()
            .find(|binary| binary.executable == text)?;
        Some(self.configured(binary))
    }

    pub(super) fn configured(&self, mut binary: Binary) -> Binary {
        // The loader, package identity and funded width have the final word.
        binary.env.splice(..0, self.runtime.iter().cloned());
        binary
            .env
            .push(("RUST_TEST_THREADS".into(), self.threads.clone()));
        binary
    }

    fn takes(&self, artifact: &Artifact) -> bool {
        self.own
            .is_none_or(|(own, targets)| super::group::takes(own, targets, artifact))
    }

    /// Lists `binary` on a lent slot and adds the cases the target runs.
    fn start(
        &self,
        binary: Binary,
        done: &AtomicBool,
        add: &dyn Fn(Vec<Arc<harness::Case>>),
    ) -> Option<Started> {
        let identity = Identity::of_plain_file(Path::new(&binary.executable))?;
        let (slot, memory) = loop {
            if done.load(Ordering::Acquire) || super::clock::now() >= self.deadline {
                return None;
            }
            // It holds neither while it waits for the other.
            if let Some(slot) = self.member.borrow()
                && let Some(memory) = self.member.memory(crate::jobs::CASE_BYTES, &|| true).ok()?
            {
                break (slot, memory);
            }
            fastgate_base::trace::record_poll_wakeup();
            std::thread::sleep(SLOT_TICK);
        };
        let Some(_active) = self.quiet.enter() else {
            // A failed return stops the run inside `end`, and an early start only steps aside.
            let _ = memory.end(Ended::NotStarted);
            return None;
        };
        let binary = Arc::new(binary);
        let mut ended = Ended::NotStarted;
        let choice = (self.choice, self.deadline);
        let listed = harness::discover_one(self.ctx, &binary, choice, &mut ended);
        drop(slot);
        memory.end(ended).ok()?;
        let Inventory { cases, .. } = listed.ok()?;
        let cases: Vec<_> = cases
            .into_iter()
            .filter(|case| (self.allowed)(&case.id))
            .collect();
        let ids = cases.iter().map(|case| case.id.clone()).collect();
        add(cases);
        Some(Started {
            binary,
            identity,
            ids,
        })
    }
}

/// Whether every program of its package that `test` may start is built. Cargo reports an integration
/// test before its package's programs, or even links it before them, and the programs' paths are
/// among its variables. One that Cargo leaves out, as for a feature that is off, is never reported,
/// so such a test starts after the build.
fn has_programs(test: &Artifact, package: &Package, artifacts: &[Artifact]) -> bool {
    let is = |kind: &[String], name: &str| kind.first().is_some_and(|kind| kind == name);
    if !is(&test.target.kind, "test") && !is(&test.target.kind, "bench") {
        return true;
    }
    let mut programs = package.targets.iter().filter(|one| is(&one.kind, "bin"));
    programs.all(|program| {
        artifacts.iter().any(|artifact| {
            !artifact.is_test()
                && artifact.package_id == package.id
                && artifact.target.kind == program.kind
                && artifact.target.name == program.name
        })
    })
}

/// The early binaries judged against the build.
pub(super) struct Checked {
    /// The cases the target still has to run: every selected case except those of sound early
    /// binaries.
    pub rest: Vec<Arc<harness::Case>>,
    /// The early binaries that are not what the build gave, whose early results never count.
    pub stale: Vec<Arc<Binary>>,
    /// Each stale binary's name with what changed, for the target's log.
    pub why: Vec<String>,
}

/// Judges each early binary: it is sound when the build gave the same binary, it is still the same
/// file, and its final listing selects exactly the cases that ran early.
pub(super) fn check(
    started: &[Started],
    binaries: &[Arc<Binary>],
    inventory: &Inventory,
    allowed: &dyn Fn(&CaseId) -> bool,
) -> Checked {
    let mut early = BTreeSet::new();
    let (mut stale, mut why) = (Vec::new(), Vec::new());
    for one in started {
        let listed: BTreeSet<_> = inventory
            .cases
            .iter()
            .filter(|case| case.binary.id == one.binary.id && allowed(&case.id))
            .map(|case| case.id.clone())
            .collect();
        match changed(one, binaries, &listed) {
            None => early.extend(listed),
            Some(what) => {
                why.push(format!("{}: {what}", one.binary.id));
                stale.push(Arc::clone(&one.binary));
            }
        }
    }
    let rest = inventory
        .cases
        .iter()
        .filter(|case| allowed(&case.id) && !early.contains(&case.id))
        .cloned()
        .collect();
    Checked { rest, stale, why }
}

/// What makes an early binary another one than the build gave, or `None` when it is the same.
fn changed(
    one: &Started,
    binaries: &[Arc<Binary>],
    listed: &BTreeSet<CaseId>,
) -> Option<&'static str> {
    let Some(built) = binaries.iter().find(|built| built.id == one.binary.id) else {
        return Some("the build did not give it");
    };
    if **built != *one.binary {
        Some("its path or variables changed")
    } else if Identity::of_plain_file(Path::new(&built.executable)).as_ref() != Some(&one.identity)
    {
        Some("its file changed")
    } else {
        (*listed != one.ids).then_some("its list of cases changed")
    }
}

/// The whole lines `piece` completes, each with its newline. A line's start waits in `partial`
/// until a later piece ends it.
fn lines(partial: &mut Vec<u8>, piece: &[u8]) -> Vec<Vec<u8>> {
    let mut whole = Vec::new();
    for part in piece.split_inclusive(|byte| *byte == b'\n') {
        partial.extend_from_slice(part);
        if part.ends_with(b"\n") {
            whole.push(std::mem::take(partial));
        }
    }
    whole
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binary(dir: &Path, id: &str) -> Arc<Binary> {
        let executable = dir.join(id);
        std::fs::write(&executable, id).unwrap();
        Arc::new(Binary {
            id: id.to_owned(),
            executable: executable.to_str().unwrap().to_owned(),
            cwd: dir.to_owned(),
            env: vec![("RUST_TEST_THREADS".into(), "2".into())],
        })
    }

    /// Records `binary` as listed early with the cases `names`.
    fn started(binary: &Arc<Binary>, names: &[&str]) -> Started {
        Started {
            binary: Arc::clone(binary),
            identity: Identity::of_plain_file(Path::new(&binary.executable)).unwrap(),
            ids: names
                .iter()
                .map(|name| CaseId(format!("{} {name}", binary.id)))
                .collect(),
        }
    }

    fn inventory(cases: &[(&Arc<Binary>, &str)]) -> Inventory {
        Inventory {
            cases: cases
                .iter()
                .map(|(binary, name)| harness::Case::listed(binary, name))
                .collect(),
            skipped: Vec::new(),
        }
    }

    fn ids(cases: &[Arc<harness::Case>]) -> Vec<&str> {
        cases.iter().map(|case| case.id.0.as_str()).collect()
    }

    #[test]
    fn a_sound_early_binary_leaves_only_the_other_binaries_cases_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (binary(dir.path(), "a"), binary(dir.path(), "b"));
        let listed = inventory(&[(&a, "one"), (&a, "two"), (&b, "three")]);
        let checked = check(&[started(&a, &["one", "two"])], &[a, b], &listed, &|_| true);
        assert!(checked.stale.is_empty());
        assert_eq!(ids(&checked.rest), ["b three"]);
    }

    #[test]
    fn a_binary_the_build_gave_other_variables_is_stale_and_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let early = binary(dir.path(), "a");
        let mut built = (*early).clone();
        built
            .env
            .push(("LD_LIBRARY_PATH".into(), "/elsewhere".into()));
        let built = Arc::new(built);
        let listed = inventory(&[(&built, "one")]);
        let checked = check(&[started(&early, &["one"])], &[built], &listed, &|_| true);
        assert_eq!(checked.stale.len(), 1);
        assert_eq!(checked.why, ["a: its path or variables changed"]);
        assert_eq!(ids(&checked.rest), ["a one"]);
    }

    #[test]
    fn a_binary_rewritten_after_its_early_listing_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let a = binary(dir.path(), "a");
        let early = started(&a, &["one"]);
        std::fs::remove_file(&a.executable).unwrap();
        std::fs::write(&a.executable, "relinked, longer").unwrap();
        let listed = inventory(&[(&a, "one")]);
        let checked = check(&[early], &[Arc::clone(&a)], &listed, &|_| true);
        assert_eq!(checked.stale.len(), 1);
        assert_eq!(checked.why, ["a: its file changed"]);
        assert_eq!(ids(&checked.rest), ["a one"]);
    }

    #[test]
    fn a_binary_whose_final_listing_differs_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let a = binary(dir.path(), "a");
        let listed = inventory(&[(&a, "one"), (&a, "two")]);
        let checked = check(
            &[started(&a, &["one"])],
            &[Arc::clone(&a)],
            &listed,
            &|_| true,
        );
        assert_eq!(checked.stale.len(), 1);
        assert_eq!(checked.why, ["a: its list of cases changed"]);
        assert_eq!(ids(&checked.rest), ["a one", "a two"]);
    }

    #[test]
    fn a_binary_the_build_did_not_give_is_stale() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (binary(dir.path(), "a"), binary(dir.path(), "b"));
        let listed = inventory(&[(&b, "three")]);
        let checked = check(&[started(&a, &["one"])], &[b], &listed, &|_| true);
        assert_eq!(checked.stale.len(), 1);
        assert_eq!(checked.why, ["a: the build did not give it"]);
        assert_eq!(ids(&checked.rest), ["b three"]);
    }

    #[test]
    fn only_the_cases_the_target_runs_are_compared_and_left_to_run() {
        let dir = tempfile::tempdir().unwrap();
        let a = binary(dir.path(), "a");
        let listed = inventory(&[(&a, "one"), (&a, "other")]);
        let runs = |id: &CaseId| id.0 != "a other";
        let checked = check(&[started(&a, &["one"])], &[Arc::clone(&a)], &listed, &runs);
        assert!(checked.stale.is_empty());
        assert!(checked.rest.is_empty());
    }

    #[test]
    fn an_integration_test_waits_for_every_program_of_its_package() {
        let package: Package = serde_json::from_value(serde_json::json!({
            "id": "app", "name": "app", "version": "0.1.0", "manifest_path": "/w/app/Cargo.toml",
            "targets": [
                {"name": "app", "kind": ["lib"], "doctest": true, "crate_types": ["lib"], "test": true},
                {"name": "one", "kind": ["bin"], "doctest": false, "crate_types": ["bin"], "test": true},
                {"name": "two", "kind": ["bin"], "doctest": false, "crate_types": ["bin"], "test": true},
                {"name": "it", "kind": ["test"], "doctest": false, "crate_types": ["bin"], "test": true},
            ],
        }))
        .unwrap();
        let artifact = |name: &str, kind: &str, test: bool| -> Artifact {
            serde_json::from_value(serde_json::json!({
                "package_id": "app", "manifest_path": "/w/app/Cargo.toml",
                "target": {"name": name, "kind": [kind]}, "profile": {"test": test},
                "executable": format!("/w/target/debug/{name}"),
            }))
            .unwrap()
        };
        let (unit, it) = (artifact("app", "lib", true), artifact("it", "test", true));
        let own_tests = artifact("two", "bin", true);
        let mut built = vec![artifact("one", "bin", false), own_tests.clone()];
        assert!(!has_programs(&it, &package, &built));
        assert!(has_programs(&unit, &package, &built));
        assert!(has_programs(&own_tests, &package, &built));
        built.push(artifact("two", "bin", false));
        assert!(has_programs(&it, &package, &built));
    }

    #[test]
    fn a_line_split_across_pieces_is_read_once_it_ends() {
        let mut partial = Vec::new();
        assert_eq!(
            lines(&mut partial, b"{\"a\":1}\n{\"b"),
            [b"{\"a\":1}\n".to_vec()]
        );
        assert!(lines(&mut partial, b"\":").is_empty());
        assert_eq!(
            lines(&mut partial, b"2}\n\n"),
            [b"{\"b\":2}\n".to_vec(), b"\n".to_vec()]
        );
        assert!(partial.is_empty());
    }
}
