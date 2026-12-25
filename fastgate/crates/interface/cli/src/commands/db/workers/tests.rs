use super::*;
use fastgate_workspace::config::{Find, LoadOptions};
use std::fs;

fn fixture() -> (tempfile::TempDir, Loaded) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    fs::create_dir_all(root.join(".fastgate/resources")).unwrap();
    fs::create_dir(root.join("home")).unwrap();
    fs::write(
        root.join("home/fastgate.toml"),
        "[resources]\ncontainer-memory='3GiB'",
    )
    .unwrap();
    fs::write(root.join("fastgate.toml"), "").unwrap();
    for (name, most) in [("web", 9), ("small", 3)] {
        let step = "[{run: ['true']}]";
        let copies = format!("copies: {{min: 2, max: {most}}}");
        let file = format!("inputs: []\n{copies}\nstart: {step}\nready: {step}\nstop: []");
        fs::write(root.join(format!(".fastgate/resources/{name}.yaml")), file).unwrap();
    }
    fs::write(
        root.join(".fastgate/boundaries/suite.toml"),
        "paths=['**']\nresources=['web']\n\
        [target.api]\nrunner='pytest'\nsplit=false\n\
        [target.other]\nrunner='pytest'\nsplit=false\nresources=['small']",
    )
    .unwrap();
    let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    options.home = Some(root.join("home"));
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    (tmp, loaded)
}

#[test]
fn pool_split_matches_cpu_and_memory_boundaries() {
    let (_dir, loaded) = fixture();
    let pool = pools(&loaded, &["api".into()], false, None, 0)
        .unwrap()
        .expect("a ranged resource needs a pool");
    assert_eq!(pool.minimum().unwrap(), 8 * PROCESS);
    for (threads, memory, copies) in [
        (1, 8, 2),
        (8, 12, 3),
        (2, 36, 3),
        (8, 36, 9),
        (32, 36, 9),
        (8, 35, 8),
    ] {
        let split = pool.split(memory * PROCESS, threads).unwrap();
        assert_eq!(u64::from(split.copies["api"]), copies);
        let bytes = split.external;
        assert_eq!(bytes, copies * 3 * PROCESS);
    }
    assert!(pool.split(8 * PROCESS - 1, 8).is_err());
}

/// The workers of the smallest pool are processes, so they need memory and share the threads there
/// are.
#[test]
fn the_smallest_pool_runs_on_one_thread() {
    let pool = Pools {
        runner: 0,
        groups: vec![Pool {
            target: Some("api".into()),
            min: 4,
            max: 9,
            cost: PROCESS,
        }],
        shared: 0,
        mixed: false,
    };
    let mut ask = fastgate_schedule::Ask::resources(1, PROCESS);
    pool.ask(&mut ask, 40 * PROCESS, 0).unwrap();
    assert_eq!(ask.memory, 8 * PROCESS);
    assert_eq!(pool.split(20 * PROCESS, 1).unwrap().copies["api"], 4);
}

#[test]
fn competing_pools_protect_each_minimum_and_respect_individual_caps() {
    let (_dir, loaded) = fixture();
    let pools = pools(&loaded, &["api".into(), "other".into()], false, None, 0)
        .unwrap()
        .unwrap();
    assert_eq!(pools.minimum().unwrap(), 16 * PROCESS);
    assert!(pools.split(16 * PROCESS - 1, 8).is_err());
    for (gib, api, other) in [(16, 2, 2), (24, 3, 3), (72, 9, 3)] {
        let split = pools.split(gib * PROCESS, 8).unwrap();
        assert_eq!(split.copies["api"], api);
        assert_eq!(split.copies["other"], other);
        assert_eq!(split.resources, u64::from(api + other) * 3 * PROCESS);
        assert_eq!(split.resources, split.external);
    }
}

#[test]
fn mixed_resource_and_ordinary_broker_leave_room_for_the_shared_server() {
    let (tmp, _) = fixture();
    let root = tmp.path();
    fs::write(
        root.join("fastgate.toml"),
        "[database.orders]\nimage='postgres:18'\nschemas=['app']\n\
        inputs=['fastgate.toml']\nbuild-template=['true']\nenv={MODE='{url}'}",
    )
    .unwrap();
    fs::write(
        root.join(".fastgate/boundaries/commands.toml"),
        "paths=['db/**']\n[target.files]\nrunner='command'\ncommand=['true']\ndatabase='orders'",
    )
    .unwrap();
    let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    options.home = Some(root.join("home"));
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    let planned = pools(&loaded, &["api".into(), "files".into()], false, None, 0);
    if fastgate_db::cli::refusal().is_some() {
        assert!(planned.is_err());
        return;
    }
    let pools = planned.unwrap().unwrap();
    let shard = super::super::served::shard(&loaded).unwrap();
    assert_eq!(pools.minimum().unwrap(), 10 * PROCESS + shard);
    let split = pools.split(10 * PROCESS + shard, 8).unwrap();
    assert_eq!(split.external, 6 * PROCESS + shard);
    assert_eq!(split.resources, 6 * PROCESS);
}

fn broker(pools: &Pools, bytes: u64, threads: u32) -> (u32, u64) {
    let split = pools.split(bytes, threads).unwrap();
    (split.broker_workers, split.external)
}

#[test]
fn controller_memory_keeps_room_for_every_worker_and_controller() {
    let pools = Pools {
        runner: 0,
        groups: vec![
            Pool {
                target: None,
                cost: 3 * PROCESS,
                min: 2,
                max: 9
            };
            2
        ],
        shared: 0,
        mixed: false,
    };
    assert_eq!(pools.minimum().unwrap(), 16 * PROCESS);
    assert!(pools.split(16 * PROCESS - 1, 8).is_err());
    assert_eq!(broker(&pools, 16 * PROCESS, 8), (1, 12 * PROCESS));
    assert_eq!(broker(&pools, 32 * PROCESS, 8), (3, 24 * PROCESS));
    assert_eq!(broker(&pools, 32 * PROCESS, 2), (2, 18 * PROCESS));
    assert!(
        Pools {
            shared: u64::MAX,
            ..pools
        }
        .minimum()
        .is_err()
    );
}

#[test]
fn mixed_runs_charge_rust_layouts_and_leave_room_to_compile() {
    let pools = Pools {
        runner: 0,
        groups: vec![Pool {
            target: None,
            cost: 3 * PROCESS,
            min: 2,
            max: 9,
        }],
        shared: 3 * PROCESS,
        mixed: true,
    };
    assert!(pools.split(13 * PROCESS - 1, 8).is_err());
    assert_eq!(broker(&pools, 24 * PROCESS, 8), (2, 12 * PROCESS));
    assert_eq!(broker(&pools, 16 * PROCESS, 8), (1, 9 * PROCESS));
}

#[test]
fn minimum_threads_and_growth_include_fixed_siblings_and_controller() {
    use fastgate_schedule::{Ask, model::Growth};
    let pool = Pools {
        runner: 0,
        groups: vec![Pool {
            target: Some("api".into()),
            min: 3,
            max: 9,
            cost: 3 * PROCESS,
        }],
        shared: 0,
        mixed: false,
    };
    let mut ask = Ask::resources(8, PROCESS);
    ask.grow = Some(Growth {
        per_thread: PROCESS,
        most: 32 * PROCESS,
        ..Default::default()
    });
    let fixed = 3 * PROCESS;
    assert!(pool.ask(&mut ask, 15 * PROCESS - 1, fixed).is_err());
    pool.ask(&mut ask, 40 * PROCESS, fixed).unwrap();
    assert_eq!(ask.threads_min, 2);
    let growth = ask.grow.unwrap();
    assert_eq!(growth.min_memory, 15 * PROCESS);
    assert_eq!(growth.base, 7 * PROCESS);
    assert_eq!(growth.per_thread, 4 * PROCESS);
    assert_eq!(growth.most, 40 * PROCESS);
}

#[test]
fn filtered_part_has_no_pool_or_portability_claim() {
    use fastgate_run::{CaseId, contract::Filter, session::resource_order};
    let (tmp, _) = fixture();
    let root = tmp.path();
    fs::write(
        root.join(".fastgate/boundaries/suite.toml"),
        "paths=['**']\n[target.mix]\nrunner='parts'\nparts=['small','api']\n\
    [target.small]\nselection='opt-in'\nrunner='command'\ncommand=['true']\n\
    [target.api]\nselection='opt-in'\nrunner='pytest'\nsplit=false\nresources=['web']",
    )
    .unwrap();
    let opts = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    let loaded = fastgate_workspace::config::load(&opts).unwrap();
    let filter = Filter::Case(CaseId("small::small".into()));
    let jobs = loaded
        .config
        .graph
        .leaves("mix")
        .unwrap()
        .iter()
        .map(|l| l.id.clone());
    assert!(resource_order::requests(&loaded, jobs, Some(&filter), 1).is_empty());
    assert!(
        pools(&loaded, &["mix".into()], false, Some(&filter), 0)
            .unwrap()
            .is_none()
    );
}

#[test]
fn history_and_the_controller_survive_settling_and_growth() {
    let (_dir, loaded) = fixture();
    let pool = pools(&loaded, &["api".into()], false, None, 8 * PROCESS)
        .unwrap()
        .unwrap();
    let mut ask = fastgate_schedule::Ask::resources(8, 8 * PROCESS);
    ask.grow = Some(Default::default());
    pool.ask(&mut ask, 36 * PROCESS, 0).unwrap();
    // The two copies take six, and their processes two.
    let growth = ask.grow.unwrap();
    assert_eq!((growth.min_memory, ask.memory), (8 * PROCESS, 14 * PROCESS));
    assert_eq!(pool.split(14 * PROCESS, 8).unwrap().copies["api"], 2);
    assert_eq!(pool.split(17 * PROCESS, 8).unwrap().copies["api"], 3);
}

/// Other programs may hold what an earlier run used for good, so the pool then runs on less.
#[test]
fn a_pool_waits_only_a_while_for_what_an_earlier_run_used() {
    let (_dir, loaded) = fixture();
    let mut pool = pools(&loaded, &["api".into()], false, None, 10 * PROCESS)
        .unwrap()
        .unwrap();
    let mut ask = fastgate_schedule::Ask::resources(1, 12 * PROCESS);
    ask.grow = Some(Default::default());
    pool.ask(&mut ask, 36 * PROCESS, 0).unwrap();
    assert_eq!(ask.memory, 18 * PROCESS);
    // On other hosts the copies share the run's own cap, so its use counted them.
    let known = if fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        10 * PROCESS
    } else {
        16 * PROCESS
    };
    assert_eq!(ask.grow.unwrap().known, known);
    let free = 14 * PROCESS;
    let now = planned(ask.clone(), 36 * PROCESS, free);
    assert_eq!(now.is_none(), free < known, "{now:?}");
    ask.grow.as_mut().unwrap().known = 0;
    assert_eq!(planned(ask, 36 * PROCESS, free), Some(free));
    pool.settle(free, 0).unwrap();
    let split = pool.split(free, 1).unwrap();
    assert_eq!((split.copies["api"], split.protected), (2, 8 * PROCESS));
}

#[test]
fn repeated_parts_leave_only_the_funded_memory_for_shared_servers() {
    use fastgate_run::session::resource_order::{Claim, Claims};
    use fastgate_workspace::config::JobId;
    let (tmp, _) = fixture();
    let root = tmp.path();
    fs::write(
        root.join(".fastgate/boundaries/suite.toml"),
        "paths=['**']\n[target.a]\nrunner='parts'\nparts=['api']\n\
 [target.b]\nrunner='parts'\nparts=['api']\n\
 [target.api]\nselection='opt-in'\nrunner='pytest'\nsplit=false\nresources=['web']\n\
 [target.x]\nrunner='command'\ncommand=['true']\n[target.y]\nrunner='command'\ncommand=['true']",
    )
    .unwrap();
    let loaded = fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    let names = ["a", "b", "x", "y"].map(String::from);
    let pool = pools(&loaded, &names, false, None, 0).unwrap().unwrap();
    let split = pool.split(10 * PROCESS, 4).unwrap();
    assert_eq!(split.resources, 4 * PROCESS);
    let mut work = DatabaseWork {
        resources: 5 * PROCESS,
        copies: split.copies,
        case_copies: std::num::NonZeroU32::MIN,
        served: split.broker_workers,
        pool_bytes: split.resources,
        runner: 0,
        protected: split.protected,
        targets: names.into(),
        filter: None,
        checkers: false,
    };
    let available = work.ordinary_memory(&loaded, 5 * PROCESS).unwrap();
    assert_eq!(available, PROCESS);
    assert_eq!(work.ordinary_memory(&loaded, 3 * PROCESS), None);
    work.copies.insert("api".into(), 5);
    let more = "the copies need more than the pools were charged";
    assert_eq!(work.ordinary_memory(&loaded, 5 * PROCESS), None, "{more}");
    work.copies.insert("api".into(), 2);
    work.copies.insert("more".into(), 3);
    assert_eq!(work.ordinary_memory(&loaded, 5 * PROCESS), None);
    let [a, b] = ["a", "b"].map(|parent| JobId::Part {
        parent: parent.into(),
        name: "api".into(),
    });
    let [x, y] = ["x", "y"].map(|n| JobId::Target(n.into()));
    let service = |name: &str| Claim {
        shared: [(name.to_owned(), PROCESS)].into(),
        ..Default::default()
    };
    let jobs = vec![
        (a.clone(), Claim::default()),
        (b.clone(), Claim::default()),
        (x.clone(), service("x")),
        (y.clone(), service("y")),
    ];
    let mut claims = Claims::new(jobs, available, false).unwrap();
    for id in [&a, &b, &x] {
        claims.begin(id).unwrap();
    }
    assert!(claims.begin(&y).is_err());
    claims.remove(&x);
    assert!(claims.begin(&y).is_ok());
}

#[test]
fn worker_seal_binds_the_per_copy_charge() {
    use crate::frame::worker::Recipe;
    let (tmp, loaded) = fixture();
    let root = tmp.path();
    let seal = |loaded: &Loaded| {
        Recipe::new(
            loaded,
            &fastgate_schedule::Limits::test_defaults(),
            &Default::default(),
        )
    };
    fs::write(
        root.join("home/fastgate.toml"),
        "[resources]\ncontainer-memory='4GiB'",
    )
    .unwrap();
    let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    options.home = Some(root.join("home"));
    let changed = fastgate_workspace::config::load(&options).unwrap();
    assert!(seal(&loaded) != seal(&changed));
}

#[test]
fn a_mixed_gate_protects_the_controller_and_every_worker_beside_rust() {
    let pool = Pools {
        groups: vec![Pool {
            target: Some("api".into()),
            min: 9,
            max: 10,
            cost: 3 * PROCESS,
        }],
        shared: 0,
        mixed: true,
        runner: 0,
    };
    let grant = pool.split(38 * PROCESS, 8).unwrap();
    assert_eq!(grant.copies["api"], 9);
    assert_eq!(grant.external, 27 * PROCESS);
    assert_eq!(grant.protected, 11 * PROCESS);
}

#[test]
fn forecast_headroom_and_old_whole_grant_stops_cannot_make_retry_impossible() {
    use fastgate_queue::{
        Ended, Finished, Store,
        history::{Measured, MeasuredRun},
    };
    let (dir, loaded) = fixture();
    let store = Store::at(&dir.path().join("history")).unwrap();
    let history = |key: &str| {
        store
            .workload_history("p", key, fastgate_schedule::Class::Suite)
            .unwrap()
    };
    let sample = Finished {
        ended: Ended::Exited(Default::default()),
        wall_ms: 1,
        left: 0,
        measured: Some(Measured {
            at_ms: 1,
            wall_ms: 1,
            cpu_usec: None,
            peak: 7 * PROCESS / 2,
        }),
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        kernel_memory_peak: None,
        write_cap: None,
        handoff_wait: None,
        temp: None,
        unmeasured: None,
        disk_low: None,
    };
    history("pass")
        .record_whole(MeasuredRun::judged(&sample, 0).unwrap(), Some(4))
        .unwrap();
    history("old").stopped(10 * PROCESS, false, None).unwrap();
    history("retry").stopped(4 * PROCESS, false, None).unwrap();
    history("large").stopped(10 * PROCESS, false, None).unwrap();
    // The two copies take six, and a stop counted them only where they share the run's own cap.
    let copies = if fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        0
    } else {
        6 * PROCESS
    };
    for (key, ceiling, free, expected) in [
        ("large", 40, 16 * PROCESS, 16 * PROCESS),
        ("pass", 10, 39 * PROCESS / 4, 39 * PROCESS / 4),
        ("old", 16, 15 * PROCESS, 15 * PROCESS),
        ("retry", 16, 16 * PROCESS, 14 * PROCESS),
    ] {
        let record = history(key);
        let forecast = record.needs().unwrap();
        let mut pool = pools(
            &loaded,
            &["api".into()],
            false,
            None,
            record.observed().unwrap_or(0),
        )
        .unwrap()
        .unwrap();
        let mut ask = fastgate_schedule::Ask::resources(1, forecast);
        ask.grow = Some(fastgate_schedule::model::Growth {
            most: ceiling * PROCESS,
            wanted: record.wants().unwrap(),
            known: record.least(ceiling * PROCESS),
            ..Default::default()
        });
        pool.ask(&mut ask, ceiling * PROCESS, 0).unwrap();
        let (hard, known) = match key {
            // What it used is nearly all that this run may ever get.
            "pass" => (8 * PROCESS, if copies > 0 { 0 } else { 7 * PROCESS / 2 }),
            "retry" => (8 * PROCESS, 4 * PROCESS + copies),
            "large" => (8 * PROCESS, 10 * PROCESS + copies),
            // So is the old stop with the copies on top.
            _ if copies > 0 => (8 * PROCESS, 0),
            _ => (8 * PROCESS, 10 * PROCESS),
        };
        let growth = ask.grow.unwrap();
        assert_eq!((growth.min_memory, growth.known), (hard, known), "{key}");
        let granted = planned(ask, ceiling * PROCESS, free).expect("a feasible run starts");
        assert_eq!(granted, expected);
        pool.runner = record.wants().unwrap();
        pool.settle(granted, 0).unwrap();
        let split = pool.split(granted, 1).unwrap();
        assert_eq!(split.copies["api"], 2);
        assert_eq!(split.protected, granted - 6 * PROCESS);
    }
}

/// The memory the queue grants `ask` now, or `None` when it waits.
fn planned(ask: fastgate_schedule::Ask, ceiling: u64, free: u64) -> Option<u64> {
    use fastgate_base::amount::Amount;
    use fastgate_schedule::{
        Limits, Machine,
        model::Ticket,
        schedule::{Patience, Verdict, Waiter, plan},
    };
    let floor = 2 * PROCESS;
    let mut limits = Limits::test_defaults();
    limits.memory_floor = Amount::Count(floor);
    limits.reserve_memory = Some(Amount::Count(floor));
    let machine = Machine::fixed(8, ceiling + floor, free + floor);
    let budget = limits.budget(&machine).unwrap();
    let mut ticket = Ticket::fixture("retry", 1, ask.memory);
    ticket.policy.kept = budget.kept();
    ticket.ask = ask;
    let waiter = Waiter {
        ticket,
        bounds: vec![],
        patience: Patience::Its,
    };
    let result = plan(&budget, &machine, &[], &[waiter], 1000);
    match result.entries[0].1 {
        Verdict::Granted { memory, .. } => Some(memory),
        Verdict::Waits { .. } => None,
    }
}

/// How many copies the pool of `api` gets beside seven kept servers whose files hold `memory`.
fn copies_beside_seven_kept_servers(memory: &str) -> u32 {
    let (tmp, _) = fixture();
    let root = tmp.path();
    let mut boundary = "paths=['**']\n[target.api]\nrunner='pytest'\nsplit=false\n\
        resources=['web']\n"
        .to_owned();
    let mut names = vec!["api".to_owned()];
    for n in 0..7 {
        let step = "[{run: ['true']}]";
        let file = format!(
            "{memory}inputs: []\nprepare: {step}\nready: {step}\nstart: {step}\nstop: {step}\n\
             release: {step}\n"
        );
        fs::write(root.join(format!(".fastgate/resources/kept{n}.yaml")), file).unwrap();
        boundary +=
            &format!("[target.t{n}]\nrunner='command'\ncommand=['true']\nresources=['kept{n}']\n");
        names.push(format!("t{n}"));
    }
    fs::write(root.join(".fastgate/boundaries/suite.toml"), boundary).unwrap();
    let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    options.home = Some(root.join("home"));
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    let grant = 26_325_234_483;
    let budget = Budget::selected(&loaded, &names, None).unwrap();
    let pool = pools(&loaded, &names, false, None, 0).unwrap().unwrap();
    let kept = budget.fit_after(grant, pool.minimum().unwrap()).unwrap();
    assert_eq!(kept, budget.bytes, "every kept server stays funded");
    pool.split(grant - kept, 7).unwrap().copies["api"]
}

/// The pool's copies take 3 GiB each, of half the memory the kept servers leave. A controller and
/// two workers need 9 GiB of it.
#[test]
fn a_pool_gets_its_second_worker_when_the_kept_servers_say_what_they_use() {
    assert_eq!(copies_beside_seven_kept_servers("memory: 1GiB\n"), 2);
    assert_eq!(copies_beside_seven_kept_servers("memory: 768MiB\n"), 3);
}

#[test]
fn a_target_that_may_not_start_says_what_its_service_lacks() {
    use fastgate_run::session::resource_order::{Claim, Claims, Stop};
    use fastgate_workspace::config::JobId;
    let [a, b] = ["a", "b"].map(|name| JobId::Target(name.into()));
    let stop = |claim: Claim, memory| {
        let jobs = vec![(a.clone(), claim.clone()), (b.clone(), claim)];
        let mut claims = Claims::new(jobs, memory, false).unwrap();
        let first = claims.ready()[0].clone();
        claims.begin(&first).unwrap();
        claims.stop()
    };
    let private = |private| Claim {
        private,
        ..Default::default()
    };
    assert_eq!(stop(private(1), 2), None);
    assert_eq!(stop(private(2), 3), Some(Stop::Memory));
    let places = Claim {
        limited: [("kept".to_owned(), (2, 3))].into(),
        ..Default::default()
    };
    assert_eq!(stop(places, 9), Some(Stop::Copies));
}
