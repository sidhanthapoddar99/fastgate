use super::*;
use fastgate_workspace::config::{Find, LoadOptions};
use std::fs;

mod queued;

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
    let pool =
        pools(&loaded, &["api".into()], false, None, 0).expect("a ranged resource needs a pool");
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
        assert_eq!(split.bytes, copies * 3 * PROCESS);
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
            target: "api".into(),
            min: 4,
            max: 9,
            cost: PROCESS,
        }],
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
    let pools = pools(&loaded, &["api".into(), "other".into()], false, None, 0).unwrap();
    assert_eq!(pools.minimum().unwrap(), 16 * PROCESS);
    assert!(pools.split(16 * PROCESS - 1, 8).is_err());
    for (gib, api, other) in [(16, 2, 2), (24, 3, 3), (72, 9, 3)] {
        let split = pools.split(gib * PROCESS, 8).unwrap();
        assert_eq!(split.copies["api"], api);
        assert_eq!(split.copies["other"], other);
        assert_eq!(split.bytes, u64::from(api + other) * 3 * PROCESS);
    }
}

/// A pool for `target` whose copies take 3 GiB each.
fn pool_of(target: &str, min: u32, max: u32) -> Pool {
    Pool {
        target: target.into(),
        min,
        max,
        cost: 3 * PROCESS,
    }
}

/// The copies the pool of `api` gets, and what all copies take.
fn granted(pools: &Pools, bytes: u64, threads: u32) -> (u32, u64) {
    let split = pools.split(bytes, threads).unwrap();
    (split.copies["api"], split.bytes)
}

#[test]
fn controller_memory_keeps_room_for_every_worker_and_controller() {
    let mut pools = Pools {
        runner: 0,
        groups: vec![pool_of("api", 2, 9), pool_of("other", 2, 9)],
        mixed: false,
    };
    assert_eq!(pools.minimum().unwrap(), 16 * PROCESS);
    assert!(pools.split(16 * PROCESS - 1, 8).is_err());
    assert_eq!(granted(&pools, 16 * PROCESS, 8), (2, 12 * PROCESS));
    assert_eq!(granted(&pools, 32 * PROCESS, 8), (4, 24 * PROCESS));
    assert_eq!(granted(&pools, 32 * PROCESS, 2), (3, 18 * PROCESS));
    pools.groups[1].cost = u64::MAX;
    assert!(pools.minimum().is_err());
}

#[test]
fn mixed_runs_leave_room_to_compile() {
    let pools = Pools {
        runner: 0,
        groups: vec![pool_of("api", 2, 9)],
        mixed: true,
    };
    assert!(pools.split(10 * PROCESS - 1, 8).is_err());
    assert_eq!(granted(&pools, 24 * PROCESS, 8), (4, 12 * PROCESS));
    assert_eq!(granted(&pools, 16 * PROCESS, 8), (2, 6 * PROCESS));
}

#[test]
fn minimum_threads_and_growth_include_fixed_siblings_and_controller() {
    use fastgate_schedule::{Ask, model::Growth};
    let pool = Pools {
        runner: 0,
        groups: vec![pool_of("api", 3, 9)],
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
    assert!(pools(&loaded, &["mix".into()], false, Some(&filter), 0).is_none());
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
    let pool = pools(&loaded, &names, false, None, 0).unwrap();
    let split = pool.split(10 * PROCESS, 4).unwrap();
    assert_eq!(split.bytes, 4 * PROCESS);
    let mut work = DatabaseWork {
        resources: 5 * PROCESS,
        copies: split.copies,
        case_copies: std::num::NonZeroU32::MIN,
        pool_bytes: split.bytes,
        protected: split.protected,
        targets: names.into(),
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
        groups: vec![pool_of("api", 9, 10)],
        mixed: true,
        runner: 0,
    };
    let grant = pool.split(38 * PROCESS, 8).unwrap();
    assert_eq!(grant.copies["api"], 9);
    assert_eq!(grant.bytes, 27 * PROCESS);
    assert_eq!(grant.protected, 11 * PROCESS);
}
