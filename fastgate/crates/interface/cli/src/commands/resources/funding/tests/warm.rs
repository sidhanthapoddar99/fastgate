//! The queue takes complete batches across runs. Within a lease the
//! coordinator may hand out only the batches that actually fit.
use super::*;
use fastgate_base::RunId;
use fastgate_queue::{Probe, Store};
use fastgate_run::session::RunServices;
use fastgate_schedule::{Ask, Class, Limits, Machine, Wait};
use fastgate_workspace::config::{Find, LoadOptions};
use std::fs;

fn fixture(share: &str, copies: u32, limit: u32) -> (tempfile::TempDir, Loaded, Queue) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("fastgate.toml"), "").unwrap();
    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    fs::create_dir_all(root.join(".fastgate/resources")).unwrap();
    fs::write(root.join(".fastgate/boundaries/api.toml"),
        "paths=['**']\nresources=['store']\n[target.a]\nrunner='command'\nparallel=true\ncommand=['true']\n[target.b]\nrunner='command'\nparallel=true\ncommand=['true']\n[target.c]\nrunner='command'\nparallel=true\ncommand=['true']").unwrap();
    fs::write(root.join(".fastgate/resources/store.yaml"),
        format!("inputs: []\nshare: {share}\ncopies: {copies}\nmax-copies: {limit}\nprepare: [{{run: ['true']}}]\nrelease: [{{run: ['true']}}]\nstart: [{{run: ['true']}}]\nready: [{{run: ['true']}}]\nstop: []")).unwrap();
    let loaded = fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(
        root.join("fastgate.toml"),
    )))
    .unwrap();
    let mut queue = Queue::new(
        Store::at(&root.join("queue")).unwrap(),
        Limits::test_defaults(),
    );
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(16, 64 << 30, 64 << 30));
    queue.cgroups.clear();
    (dir, loaded, queue)
}

fn request(loaded: &Loaded, queue: &Queue, id: &str, names: &[&str]) -> Request {
    let mut req = Request {
        run: RunId::new(id).unwrap(),
        worktree: loaded.root.clone(),
        project: "p".into(),
        target: "test".into(),
        class: Class::Suite,
        ask: Ask::resources(2, 1 << 30),
        cap: Default::default(),
        expected_ms: None,
        pace: None,
        builds: None,
        checkout_cap: Default::default(),
    };
    let selected = names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    Budget::selected(loaded, &selected, None)
        .unwrap()
        .require(loaded, &mut req, queue, 0)
        .unwrap();
    req
}

#[test]
fn warm_copy_places_are_atomic_across_runs() {
    let (_dir, loaded, queue) = fixture("per-worker", 2, 3);
    let ask = |name| {
        queue.admit(
            request(&loaded, &queue, name, &["a"]),
            Wait::No,
            &mut |_| {},
        )
    };
    let lease = ask("one").unwrap();
    let Err(why) = ask("two") else {
        panic!("second run acquired a partial batch")
    };
    assert!(
        why.cause.contains("resource:store:") && why.cause.contains("1 is free"),
        "{why:?}"
    );
    lease.release().unwrap();
    ask("three").unwrap().release().unwrap();
}

#[test]
fn warm_copy_capacity_is_whole_batches_within_one_run() {
    let (_dir, loaded, queue) = fixture("per-worker", 2, 5);
    let jobs = ["a", "b", "c"].map(job);
    let mut session =
        RunServices::new(&loaded, jobs.clone().into_iter(), 6 << 30, false, None, 1).unwrap();
    assert_eq!(session.ready().len(), 2);
    session.claim(&loaded, &jobs[0]).unwrap();
    session.claim(&loaded, &jobs[1]).unwrap();
    assert!(session.ready().is_empty());
    assert!(session.claim(&loaded, &jobs[2]).is_err());
    let ask = request(&loaded, &queue, "batch", &["a", "b", "c"]);
    let slot = ask.ask.slots.values().next().unwrap();
    assert_eq!((slot.count, slot.capacity, slot.per_thread), (4, 5, false));
}

#[test]
fn warm_run_sharing_claims_only_one_copy_for_all_consumers() {
    let (_dir, loaded, queue) = fixture("run", 1, 3);
    let ask = request(&loaded, &queue, "all", &["a", "b", "c"]);
    let slot = ask.ask.slots.values().next().expect("shared run copy");
    assert_eq!((slot.count, slot.capacity, slot.per_thread), (1, 3, false));
}

#[test]
fn warm_copy_places_require_confirmed_worker_retirement() {
    let (dir, loaded, _queue) = fixture("per-worker", 2, 2);
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: dir.path().join("home"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    let project = fastgate_store::ProjectId::explicit("p").unwrap();
    let grant = crate::commands::resources::Grant::new(&loaded, &home, &project, None);
    for gone in [true, false] {
        let [a, b] = ["a", "b"].map(job);
        let mut session = RunServices::new(
            &loaded,
            [a.clone(), b.clone()].into_iter(),
            4 << 30,
            false,
            None,
            1,
        )
        .unwrap();
        session.claim(&loaded, &a).unwrap();
        assert!(!session.ready().contains(&b));
        let released = session.release(&grant, &a, gone);
        assert_eq!(session.includes(&a), !gone);
        assert_eq!(session.ready().contains(&b), gone);
        assert_eq!(session.claim(&loaded, &b).is_ok(), gone);
        assert_eq!(released.is_ok(), gone);
    }
}

#[test]
fn warm_copy_waves_need_one_generation_allowance_even_on_a_tight_host() {
    for share in ["per-worker", "run"] {
        let count = if share == "run" { 1 } else { 2 };
        let (_dir, loaded, mut queue) = fixture(share, count, 5);
        queue.probe = Probe::Fixed(Machine::fixed(8, 5 << 30, 5 << 30));
        let req = request(&loaded, &queue, "tight", &["a", "b", "c"]);
        assert_eq!(req.ask.memory, 2 << 30);
        let budget =
            Budget::selected(&loaded, &["a".into(), "b".into(), "c".into()], None).unwrap();
        assert_eq!(budget.bytes, 1 << 30);
        assert_eq!(budget.runner(2 << 30).unwrap(), 1 << 30);
        let mut session = RunServices::new(
            &loaded,
            ["a", "b", "c"].map(job).into_iter(),
            1 << 30,
            false,
            None,
            1,
        )
        .unwrap();
        session.claim(&loaded, &job("a")).unwrap();
        assert!(session.claim(&loaded, &job("b")).is_ok());
    }
}

#[test]
fn warm_accounts_share_only_a_repository_prefix_project_and_home() {
    use fastgate_base::test_git::git;
    let (dir, loaded, queue) = fixture("per-worker", 2, 3);
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["add", "--", "fastgate.toml", ".fastgate"]);
    git(
        root,
        &[
            "-c",
            "user.email=test@example.org",
            "-c",
            "user.name=Fixture",
            "commit",
            "-qm",
            "config",
        ],
    );
    let tmp = tempfile::tempdir().unwrap();
    let peer = tmp.path().join("peer");
    git(
        root,
        &["worktree", "add", "-q", "--detach", peer.to_str().unwrap()],
    );
    let funds = |settings: &Loaded, q: &Queue| request(settings, q, "asked", &["a"]).ask;
    let original = funds(&loaded, &queue);
    assert_eq!(original.shared_memory.len(), 1);
    let mut changed_project = request(&loaded, &queue, "peer", &["a"]);
    changed_project.project = "another".into();
    changed_project.ask = Ask::resources(2, 1 << 30);
    Budget::selected(&loaded, &["a".into()], None)
        .unwrap()
        .require(&loaded, &mut changed_project, &queue, 0)
        .unwrap();
    assert_ne!(original.shared_memory, changed_project.ask.shared_memory);
    let read = |path: &std::path::Path| {
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::File(
            path.join("fastgate.toml"),
        )))
        .unwrap()
    };
    let other = funds(&read(&peer), &queue);
    assert_eq!(other.shared_memory, original.shared_memory);
    assert_eq!(other.slots, original.slots);
    let (_d, separate, _) = fixture("per-worker", 2, 3);
    let mut other_home = queue.clone();
    other_home.store = Store::split(&root.join("queue"), &root.join("other")).unwrap();
    assert_eq!(other_home.store.root(), queue.store.root());
    let other = funds(&loaded, &other_home);
    assert_ne!(other.shared_memory, original.shared_memory);
    assert_ne!(other.slots, original.slots);
    assert_ne!(
        funds(&separate, &queue).shared_memory,
        original.shared_memory
    );
    let nested = root.join("app");
    for path in [
        "fastgate.toml",
        ".fastgate/resources/store.yaml",
        ".fastgate/boundaries/api.toml",
    ] {
        fs::create_dir_all(nested.join(path).parent().unwrap()).unwrap();
        fs::copy(root.join(path), nested.join(path)).unwrap();
    }
    let inner = funds(&read(&nested), &queue);
    assert_ne!(inner.shared_memory, original.shared_memory);
    assert_ne!(inner.slots, original.slots);
}

#[cfg(all(test, target_os = "linux"))]
mod pins;

/// fastgate sized the ask itself, so it may start on less, but never on less than its container and
/// the smallest runner take: such a run could only fail.
#[test]
fn a_run_with_a_container_waits_until_the_container_fits() {
    const MIB: u64 = 1 << 20;
    let (_dir, loaded, mut queue) = fixture("run", 1, 1);
    let container = || {
        let claims = vec![(JobId::Target("a".into()), sized(&["x"], 0, 4096 * MIB))];
        let order = Order::plan(claims, false).unwrap();
        Budget {
            bytes: order.parallel,
            order: Some((order, 4096 * MIB)),
            ..Default::default()
        }
    };
    for (free, starts) in [(3900, false), (4200, false), (4400, true)] {
        let floor = 1536 * MIB;
        queue.probe = Probe::Fixed(Machine::fixed(16, 64 << 30, free * MIB + floor));
        let mut req = request(&loaded, &queue, &format!("free-{free}"), &[]);
        req.ask.grow = Some(fastgate_schedule::model::Growth {
            most: 32 << 30,
            ..Default::default()
        });
        container().require(&loaded, &mut req, &queue, 0).unwrap();
        assert_eq!(req.ask.memory, 5 << 30);
        let lease = queue.admit(req, Wait::No, &mut |_| {});
        assert_eq!(lease.is_ok(), starts, "{free}");
        if let Ok(lease) = lease {
            container().fit(lease.memory()).unwrap();
            lease.release().unwrap();
        }
    }
}
