//! Use the ordinary test coordinator inside the ladder's machine grant.

use super::machine;
use crate::commands::gate::{Admission, TARGET};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fastgate_queue::{Lease, Queue, Request, RunId};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::ffi::OsString;
use std::time::SystemTime;

pub(in crate::commands) fn gate_request(
    queue: &Queue,
    loaded: &Loaded,
    project: &ProjectId,
    picked: &Picked,
    run: &RunId,
    admission: Admission,
    warnings: &mut Vec<fastgate_diag::Diagnostic>,
) -> Result<Request, Failure> {
    let work = work(loaded, project, picked, run);
    let (mut request, _) = machine::request(queue, &work, None, None, warnings)?;
    let Admission { cap, test_only } = admission;
    request.target = TARGET.into();
    request.checkout_cap = request.checkout_cap.strictest(cap);
    size_suite(queue, &work, &mut request, test_only)?;
    if let Some(memory) = cap.memory {
        request.ask.memory = request.ask.memory.min(memory);
    }
    warnings.extend(queue.fit_shared_default_memory(&mut request)?);
    Ok(request)
}

fn size_suite(
    queue: &Queue,
    work: &machine::Work<'_>,
    request: &mut Request,
    test_only: bool,
) -> Result<(), Failure> {
    if work.picked.targets.is_empty() {
        return Ok(());
    }
    machine::serial_width(work, &mut request.ask);
    let leaves = || machine::selected_leaves(&work.loaded.config, &work.picked.targets);
    let count = leaves().count();
    // The enclosing grant must also accommodate the native checkers of a full gate.
    // Each explicit test child still asks for its own configured width.
    if !test_only || count > 1 {
        request.ask.threads_max = u32::MAX;
    }
    let (threads, memory) = queue.stable_capacity(request)?;
    if request.checkout_cap.memory.is_some() && leaves().any(|(_, kind)| machine::is_rust(kind)) {
        request.ask.memory = memory;
        return Ok(());
    }
    let parallel = (count as u64).min(u64::from(threads)).max(1);
    let ordinary = request.ask.memory;
    request.ask.memory = ordinary
        .saturating_mul(parallel)
        .saturating_add(256 << 20)
        .min(memory);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(in crate::commands) fn gate_tests(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    loaded: &Loaded,
    picked: &Picked,
    home: &Home,
    project: &ProjectId,
    mut queue: Queue,
    lease: &Lease,
) -> Result<Outcome, Failure> {
    queue.gate_jobs(lease)?;
    let command = test_command(args, picked);
    let run = RunId::generate();
    let commit = super::head_of(&loaded.root);
    let work = machine::Work {
        commit: commit.as_deref(),
        fail_fast: loaded.config.fail_fast,
        worker_command: Some(&command),
        ..work(loaded, project, picked, &run)
    };
    let coordinator = Ctx {
        run_worker: None,
        path: vec!["run".into()],
        json: true,
        ..ctx.clone()
    };
    machine::launch(&coordinator, home, &queue, Vec::new(), work)
}

fn test_command(args: &ArgMatches, picked: &Picked) -> Vec<OsString> {
    let mut words = vec![OsString::from("run"), OsString::from("--json")];
    let config = args.get_one::<std::path::PathBuf>("config");
    if let Some(config) = config {
        words.extend([OsString::from("--config"), config.as_os_str().to_owned()]);
    }
    for option in fastgate_workspace::config::OPTIONS {
        if let Some(value) = args.get_one::<String>(option.key) {
            words.extend([OsString::from(option.flag), OsString::from(value)]);
        }
    }
    if let Some(base) = picked
        .base
        .as_ref()
        .filter(|_| !picked.rust_scopes.is_empty())
    {
        // The child recomputes the scoped recipe against the same commit before its lease runs.
        words.extend(["--changed".into(), base.into()]);
    } else {
        words.push("--".into());
        words.extend(picked.targets.iter().map(OsString::from));
    }
    words
}

pub(super) fn work<'a>(
    loaded: &'a Loaded,
    project: &'a ProjectId,
    picked: &'a Picked,
    run: &'a RunId,
) -> machine::Work<'a> {
    machine::Work {
        loaded,
        project,
        picked,
        filter: None,
        run_id: run.as_str(),
        commit: None,
        started: SystemTime::now(),
        rerun: "fastgate gate",
        // The gate's supervisor holds the checkout for the worker.
        fail_fast: loaded.config.fail_fast,
        quiet: false,
        explain_cache: false,
        worker_command: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_queue::{Cap, Limits, Probe, Store, machine::Machine};
    use fastgate_workspace::config::{Find, LoadOptions};

    fn fixture() -> (tempfile::TempDir, Loaded, Queue) {
        configured("[target.t]\nrunner = 'command'\ncommand = ['true']\n")
    }

    fn configured(settings: &str) -> (tempfile::TempDir, Loaded, Queue) {
        let fixture = tempfile::tempdir().unwrap();
        let config = fixture.path().join("fastgate.toml");
        std::fs::write(&config, settings).unwrap();
        let loaded =
            fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(config))).unwrap();
        let store = Store::at(&fixture.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::from_config(&Default::default()).unwrap());
        queue.probe = Probe::Fixed(Machine::fixed(4, 16 << 30, 16 << 30));
        queue.scopes = false;
        queue.cgroups.clear();
        (fixture, loaded, queue)
    }

    fn request(
        queue: &Queue,
        loaded: &Loaded,
        cap: Cap,
    ) -> (Request, Vec<fastgate_diag::Diagnostic>) {
        let picked = crate::runview::named(loaded, &[]).unwrap();
        let mut warnings = Vec::new();
        let request = gate_request(
            queue,
            loaded,
            &ProjectId::explicit("fixture").unwrap(),
            &picked,
            &RunId::new("gate-cap").unwrap(),
            Admission {
                cap,
                test_only: false,
            },
            &mut warnings,
        )
        .unwrap();
        (request, warnings)
    }

    #[test]
    fn a_small_explicit_gate_cap_does_not_ask_to_run_alone() {
        let (_fixture, loaded, queue) = fixture();
        let cap = Cap {
            threads: Some(1),
            memory: Some(1 << 20),
            ..Cap::default()
        };
        let (request, warnings) = request(&queue, &loaded, cap);
        assert_eq!(request.ask.memory, 1 << 20);
        assert!(!request.ask.alone, "{warnings:?}");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn a_gate_with_a_tight_ancestor_still_asks_for_shared_admission() {
        let (fixture, loaded, mut queue) = fixture();
        let bound = fixture.path().join("cgroup");
        std::fs::create_dir(&bound).unwrap();
        std::fs::write(bound.join("memory.max"), (8 << 20).to_string()).unwrap();
        queue.cgroups.push(bound);
        let (request, warnings) = request(&queue, &loaded, Cap::default());
        assert_eq!(request.ask.memory, 7 << 20);
        assert!(!request.ask.alone, "{warnings:?}");
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].code.id,
            fastgate_diag::codes::queue::ESTIMATE_ABOVE.id
        );
        assert!(warnings[0].cause.contains("may run beside other work"));
    }
}
