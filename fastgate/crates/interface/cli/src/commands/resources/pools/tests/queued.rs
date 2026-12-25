//! What a pool asks of the queue, and what it does with the grant.
use super::*;

#[test]
fn history_and_the_controller_survive_settling_and_growth() {
    let (_dir, loaded) = fixture();
    let pool = pools(&loaded, &["api".into()], false, None, 8 * PROCESS).unwrap();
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
    let mut pool = pools(&loaded, &["api".into()], false, None, 10 * PROCESS).unwrap();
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
    let pool = pools(&loaded, &names, false, None, 0).unwrap();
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
