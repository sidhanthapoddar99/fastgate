//! What the runs of a repository are charged for a service that is kept between them, and when it is
//! free for the next.
use super::*;
use fastgate_base::RunId;
use fastgate_queue::{Probe, Store};
use fastgate_run::session::RunServices;
use fastgate_schedule::{Ask, Class, Limits, Machine, Wait};
use fastgate_workspace::config::{Find, LoadOptions};
use std::fs;

fn fixture(share: &str) -> (tempfile::TempDir, Loaded, Queue) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("fastgate.toml"), "").unwrap();
    fs::create_dir_all(root.join(".fastgate/boundaries")).unwrap();
    fs::create_dir_all(root.join(".fastgate/resources")).unwrap();
    fs::write(root.join(".fastgate/boundaries/api.toml"),
        "paths=['**']\nresources=['store']\n[target.a]\nrunner='command'\nparallel=true\ncommand=['true']\n[target.b]\nrunner='command'\nparallel=true\ncommand=['true']\n[target.c]\nrunner='command'\nparallel=true\ncommand=['true']").unwrap();
    fs::write(root.join(".fastgate/resources/store.yaml"),
        format!("inputs: []\nshare: {share}\nprepare: [{{run: ['true']}}]\nrelease: [{{run: ['true']}}]\nstart: [{{run: ['true']}}]\nready: [{{run: ['true']}}]\nstop: []")).unwrap();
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
        .require(loaded, &mut req, queue)
        .unwrap();
    req
}

/// A group that wants a service fresh has it alone, and the next one gets it only once the processes
/// of the first are known to be gone.
#[test]
fn a_place_on_a_service_waits_for_the_confirmed_end_of_its_group() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let check = |name| {
        format!(
            "  {name}: {{ type: test, reads: [], run: ['true'], \
             resources: [store.db: {{ refresh: true }}] }}\n"
        )
    };
    let checks = ["a", "b"].map(check).concat();
    let line = "['true']";
    for (path, text) in [
        ("fastgate.yaml", String::new()),
        (
            "resources/store.yaml",
            format!(
                "services:\n  db: {{ run: {line}, ready: {line}, refresh: {{ run: {line} }}, \
                 cleanup: {line}, reads: [] }}\n"
            ),
        ),
        (
            "boundaries/api.yaml",
            format!("paths: ['**']\ncustom:\n{checks}"),
        ),
    ] {
        let path = root.join(".fastgate").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let file = Find::File(root.join(".fastgate/fastgate.yaml"));
    let loaded = fastgate_workspace::config::load(&LoadOptions::files_only(file)).unwrap();
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: root.join("home"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    let project = fastgate_store::ProjectId::explicit("p").unwrap();
    let grant = crate::commands::resources::Grant::new(&loaded, &home, &project, None);
    for gone in [true, false] {
        let [a, b] = ["api.a", "api.b"].map(job);
        let jobs = [a.clone(), b.clone()].into_iter();
        let mut session = RunServices::new(&loaded, jobs, 8 << 30, false, None).unwrap();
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
fn a_kept_service_is_charged_once_even_on_a_tight_host() {
    for share in ["per-worker", "run"] {
        let (_dir, loaded, mut queue) = fixture(share);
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
        )
        .unwrap();
        session.claim(&loaded, &job("a")).unwrap();
        assert!(session.claim(&loaded, &job("b")).is_ok());
    }
}

#[test]
fn warm_accounts_share_only_a_repository_prefix_project_and_home() {
    use fastgate_base::test_git::git;
    let (dir, loaded, queue) = fixture("per-worker");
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
        .require(&loaded, &mut changed_project, &queue)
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
    let (_d, separate, _) = fixture("per-worker");
    let mut other_home = queue.clone();
    other_home.store = Store::split(&root.join("queue"), &root.join("other")).unwrap();
    assert_eq!(other_home.store.root(), queue.store.root());
    let other = funds(&loaded, &other_home);
    assert_ne!(other.shared_memory, original.shared_memory);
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
}

#[cfg(all(test, target_os = "linux"))]
mod pins;

/// fastgate sized the ask itself, so it may start on less, but never on less than its container and
/// the smallest runner take: such a run could only fail.
#[test]
fn a_run_with_a_container_waits_until_the_container_fits() {
    const MIB: u64 = 1 << 20;
    let (_dir, loaded, mut queue) = fixture("run");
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
        container().require(&loaded, &mut req, &queue).unwrap();
        assert_eq!(req.ask.memory, 5 << 30);
        let lease = queue.admit(req, Wait::No, &mut |_| {});
        assert_eq!(lease.is_ok(), starts, "{free}");
        if let Ok(lease) = lease {
            container().fit(lease.memory()).unwrap();
            lease.release().unwrap();
        }
    }
}
