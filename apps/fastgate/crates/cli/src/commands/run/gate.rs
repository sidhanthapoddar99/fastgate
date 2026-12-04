//! Use the ordinary test coordinator inside the ladder's machine grant.

mod hits;
pub(in crate::commands) use hits::{TestCredit, gate_test_hits};

use super::{cache, machine};
use crate::commands::gate::{Admission, Lane, Samples};
use crate::commands::land::presubmit::WORKER_BASE;
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::Picked;
use clap::ArgMatches;
use fastgate_config::Loaded;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::{Lease, Priority, Queue, Request, RunId};
use std::ffi::OsString;
use std::time::SystemTime;

const LANDING_THREADS: u32 = 8;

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
    let Admission { lane, cap, landing } = admission;
    request.class = lane.scheduled_class(landing);
    if request.class == fastgate_queue::Class::Speculative {
        queue.prepare_speculative()?;
    }
    request.target = lane.target().into();
    request.checkout_cap = request.checkout_cap.strictest(cap);
    if lane != Lane::Edit {
        size_suite(queue, &work, &mut request)?;
    } else if let Some(memory) = cap.memory {
        request.ask.memory = request.ask.memory.min(memory);
    }
    if landing {
        landing_width(queue, &mut request)?;
    }
    warnings.extend(queue.fit_default_memory(&mut request)?);
    Ok(request)
}

fn landing_width(queue: &Queue, request: &mut Request) -> Result<(), Failure> {
    if request.class != fastgate_queue::Class::Speculative {
        request.priority = Priority::Landing;
    }
    let (threads, _) = queue.stable_capacity(request)?;
    if std::env::var_os("FG_LANDING_QUEUE").is_some_and(|mode| mode == "landing") {
        if threads < LANDING_THREADS {
            return Err(crate::commands::land::fault(format!(
                "a landing needs at least {LANDING_THREADS} threads (the profile offers {threads})"
            ))
            .into());
        }
        request.ask.threads_max = threads;
    } else {
        request.ask.threads_max = request
            .ask
            .threads_max
            .min(threads)
            .max(request.ask.threads_min);
    }
    request.ask.threads_min = request
        .ask
        .threads_min
        .max(LANDING_THREADS.min(request.ask.threads_max));
    Ok(())
}

fn size_suite(
    queue: &Queue,
    work: &machine::Work<'_>,
    request: &mut Request,
) -> Result<(), Failure> {
    if work.picked.targets.is_empty() {
        request.ask.threads_max = 1;
        return Ok(());
    }
    machine::serial_width(work, &mut request.ask);
    let leaves = || machine::selected_leaves(&work.loaded.config, &work.picked.targets);
    let count = leaves().count();
    if count > 1 {
        request.ask.threads_max = u32::MAX;
    }
    let (threads, memory) = queue.stable_capacity(request)?;
    if request.checkout_cap.memory.is_some() && leaves().any(|(_, kind)| machine::is_rust(kind)) {
        request.ask.memory = memory;
        return Ok(());
    }
    let lanes = (count as u64).min(u64::from(threads)).max(1);
    let ordinary = request.ask.memory;
    request.ask.memory = ordinary
        .saturating_mul(lanes)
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
    bypass: Option<&'static str>,
    gate_samples: Option<&Samples>,
) -> Result<Outcome, Failure> {
    queue.gate_jobs(lease)?;
    let command = test_command(args, picked, bypass.is_none(), ctx.landing);
    let m = ctx
        .root
        .clone()
        .try_get_matches_from(
            std::iter::once(OsString::from("fastgate")).chain(command.iter().cloned()),
        )
        .map_err(machine::output_fault)?;
    let run_args = m
        .subcommand_matches("run")
        .expect("the test rung runs `run`");
    let run = RunId::generate();
    let commit = super::head_of(&loaded.root);
    let (cache_notes, result_reuse) = reuse(bypass, run_args, picked, loaded)?;
    let tree_samples = gate_samples.map(|samples| {
        samples
            .test_tree
            .iter()
            .map(|(key, selected)| (fastgate_tree::Digest(*key), *selected))
            .collect()
    });
    let work = machine::Work {
        commit: commit.as_deref(),
        matches: Some(run_args),
        cache_notes: &cache_notes,
        result_reuse,
        tree_samples: tree_samples.as_ref(),
        gate_samples: gate_samples.map(|samples| &samples.named),
        fail_fast: !ctx.landing && loaded.config.fail_fast,
        // The gate's test rung has traced a target with no declared inputs from the start.
        trace_undeclared: true,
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

/// The test rung's cache notes, and whether it may reuse a pass. The gate's own reason wins, because
/// the inner run's `--no-cache` would only say that reuse was bypassed by request.
fn reuse<'a>(
    bypass: Option<&'static str>,
    run_args: &ArgMatches,
    picked: &'a Picked,
    loaded: &Loaded,
) -> Result<(Vec<cache::Note<'a>>, bool), Failure> {
    let guard = fastgate_run::guard::Guard::from_env()?;
    let off = cache::Off::first([(
        !matches!(guard, fastgate_run::guard::Guard::Required),
        cache::Off::Guard,
    )]);
    let bypass = bypass.or_else(|| cache::bypass(run_args, false));
    let notes = cache::notes(bypass, run_args, picked, &loaded.config.runs, off);
    Ok((notes, bypass.is_none() && off.is_none()))
}

fn test_command(args: &ArgMatches, picked: &Picked, reuse: bool, landing: bool) -> Vec<OsString> {
    let mut words = vec![OsString::from("run"), OsString::from("--json")];
    if !reuse {
        words.push("--no-cache".into());
    }
    if landing {
        words.push("--no-fail-fast".into());
    }
    if let Some(base) = args.get_one::<String>(WORKER_BASE) {
        words.extend([OsString::from("--test-presubmit"), OsString::from(base)]);
    }
    let config = args.get_one::<std::path::PathBuf>("config");
    if let Some(config) = config {
        words.extend([OsString::from("--config"), config.as_os_str().to_owned()]);
    }
    for option in fastgate_config::OPTIONS {
        if let Some(value) = args.get_one::<String>(option.key) {
            words.extend([OsString::from(option.flag), OsString::from(value)]);
        }
    }
    words.push("--".into());
    words.extend(picked.targets.iter().map(OsString::from));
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
        result_reuse: false,
        tree_samples: None,
        gate_samples: None,
        trace_undeclared: false,
        // The gate's supervisor holds the checkout for its lanes.
        checkout: None,
        matches: None,
        fail_fast: loaded.config.fail_fast,
        quiet: false,
        prepare_audit: false,
        cache_notes: &[],
        explain_cache: false,
        worker_command: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_config::{Find, LoadOptions};
    use fastgate_queue::{Cap, Limits, Probe, Store, machine::Machine};

    fn fixture() -> (tempfile::TempDir, Loaded, Queue) {
        configured("[target.t]\nrunner = 'command'\ncommand = ['true']\n")
    }

    fn configured(settings: &str) -> (tempfile::TempDir, Loaded, Queue) {
        let fixture = tempfile::tempdir().unwrap();
        let config = fixture.path().join("fastgate.toml");
        std::fs::write(&config, settings).unwrap();
        let loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(config))).unwrap();
        let store = Store::at(&fixture.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::from_config(&Default::default()).unwrap());
        queue.probe = Probe::Fixed(Machine::fixed(4, 16 << 30, 16 << 30));
        queue.scopes = false;
        queue.cgroups.clear();
        (fixture, loaded, queue)
    }

    fn edit_request(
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
                lane: Lane::Edit,
                cap,
                landing: false,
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
        let (request, warnings) = edit_request(&queue, &loaded, cap);
        assert_eq!(request.ask.memory, 1 << 20);
        assert!(!request.ask.alone, "{warnings:?}");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn an_edit_gate_with_a_tight_ancestor_still_asks_for_shared_admission() {
        let (fixture, loaded, mut queue) = fixture();
        let bound = fixture.path().join("cgroup");
        std::fs::create_dir(&bound).unwrap();
        std::fs::write(bound.join("memory.max"), (8 << 20).to_string()).unwrap();
        queue.cgroups.push(bound);
        let (request, warnings) = edit_request(&queue, &loaded, Cap::default());
        assert_eq!(request.ask.memory, 7 << 20);
        assert!(!request.ask.alone, "{warnings:?}");
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].code.id,
            fastgate_diag::codes::queue::ESTIMATE_ABOVE.id
        );
    }

    #[test]
    fn a_landing_waits_for_eight_threads_up_to_its_verified_ceiling() {
        let (_fixture, loaded, mut queue) =
            configured("[target.rust]\nrunner = 'rust'\nlib = true\n");
        queue.probe = Probe::Fixed(Machine::fixed(32, 128 << 30, 128 << 30));
        let picked = crate::runview::named(&loaded, &["rust".into()]).unwrap();
        for (ceiling, landing, expected) in
            [(4, true, 4), (8, true, 8), (16, true, 8), (16, false, 1)]
        {
            let request = gate_request(
                &queue,
                &loaded,
                &ProjectId::explicit("fixture").unwrap(),
                &picked,
                &RunId::new("gate-width").unwrap(),
                Admission {
                    lane: Lane::Suite,
                    cap: Cap {
                        threads: Some(ceiling),
                        ..Cap::default()
                    },
                    landing,
                },
                &mut Vec::new(),
            )
            .unwrap();
            assert_eq!(request.ask.threads_min, expected);
            if landing {
                assert_eq!(request.priority, Priority::Landing);
                assert_eq!(request.ask.threads_max, ceiling);
            } else {
                assert_eq!(request.priority, Priority::Normal);
            }
        }
    }
}
