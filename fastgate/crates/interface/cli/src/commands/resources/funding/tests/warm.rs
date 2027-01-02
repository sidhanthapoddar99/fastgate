//! What the runs of a repository are charged for a service that is kept between them, and when it is
//! free for the next.
use super::files::linux::{KEPT, in_its_own_home};
use super::files::{COMMAND, WATCHED, project, read};
use super::*;
use fastgate_base::RunId;
use fastgate_queue::{Probe, Store};
use fastgate_run::session::RunServices;
use fastgate_schedule::{Ask, Class, Limits, Machine, Wait};
use std::path::Path;

/// The checks `api.a` to `api.c`, which use the same service on a machine that gives it 1 GiB.
fn fixture(service: &str) -> (tempfile::TempDir, Loaded, Queue) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let checks = ["a", "b", "c"].map(|name| (name, &["db"][..]));
    let loaded = project(root, "1GiB", &[("db", service)], (COMMAND, &checks));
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

/// A check that wants a service fresh has it alone, and the next one gets it only once the processes
/// of the first are known to be gone.
#[test]
fn a_place_on_a_service_waits_for_the_confirmed_end_of_its_check() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let check = |name| {
        format!(
            "  {name}: {{ type: test, reads: [], run: ['true'], \
             resources: [store.db: {{ refresh: true }}] }}\n"
        )
    };
    let checks = ["a", "b"].map(check).concat();
    let service = format!("services:\n  db: {{ refresh: {{ run: ['true'] }}, {KEPT} }}\n");
    fastgate_workspace::config::test_project::write(
        root,
        &[
            ("resources/store.yaml", &service),
            (
                "boundaries/api.yaml",
                &format!("paths: ['**']\ncustom:\n{checks}"),
            ),
        ],
    );
    let loaded = read(root);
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
    if !in_its_own_home("warm::a_kept_service_is_charged_once_even_on_a_tight_host") {
        return;
    }
    let (_dir, loaded, mut queue) = fixture(KEPT);
    let all = ["api.a", "api.b", "api.c"];
    queue.probe = Probe::Fixed(Machine::fixed(8, 5 << 30, 5 << 30));
    let req = request(&loaded, &queue, "tight", &all);
    assert_eq!(req.ask.memory, 2 << 30);
    let budget = Budget::selected(&loaded, &all.map(str::to_owned), None).unwrap();
    assert_eq!(budget.bytes, 1 << 30);
    assert_eq!(budget.runner(2 << 30).unwrap(), 1 << 30);
    let jobs = all.map(job).into_iter();
    let mut session = RunServices::new(&loaded, jobs, 1 << 30, false, None).unwrap();
    session.claim(&loaded, &job("api.a")).unwrap();
    assert!(session.claim(&loaded, &job("api.b")).is_ok());
}

#[test]
fn a_gate_keeps_its_reservation_when_the_remembered_size_is_lost() {
    use crate::commands::resources::Grant;
    use fastgate_run::session::ResourceGrant;

    let test = "warm::a_gate_keeps_its_reservation_when_the_remembered_size_is_lost";
    if !in_its_own_home(test) {
        return;
    }
    let (dir, first, mut queue) = fixture(KEPT);
    queue.scopes = true;
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    let home = fastgate_store::Home::open(&fastgate_store::locate().unwrap()).unwrap();
    let project = fastgate_store::ProjectId::explicit("p").unwrap();
    let db = "store.db";
    let raised = queue
        .store
        .record_service_kill("p", db, 1 << 30, 64 << 30)
        .unwrap();
    lock(&first.service_memory).insert(
        db.into(),
        ServiceMemory {
            limit: Some(raised),
            ..Default::default()
        },
    );
    let request = request(&first, &queue, "resized", &["api.a", "api.b"]);
    assert_eq!(request.ask.shared_memory.len(), 1);
    assert_eq!(request.ask.shared_memory.values().next(), Some(&(2 << 30)));
    let mut lease = queue.admit(request, Wait::No, &mut |_| {}).unwrap();
    reserve(&first, &["api.a".into(), "api.b".into()], None, &mut lease).unwrap();
    let left = ["api.a".to_owned()];
    let covered = |at: &Loaded| covers_targets(at, &home, &project, &left, &lease).unwrap();
    assert!(covered(&first));

    // A fresh load with no readable history keeps the same home setting.
    let later = read(dir.path());
    assert_eq!(later.resource_memory(db), 1 << 30);
    let grant = Grant::new(&later, &home, &project, Some(&lease));
    assert!(matches!(
        grant.kept(db, later.resource_memory(db)),
        Err(why) if why == "unfunded prepared service"
    ));
    drop(grant);
    inherit(&later, &lease);
    assert!(
        covered(&later),
        "the admission still holds even with no local history"
    );
    assert_eq!(later.resource_memory(db), raised);
    lease.release().unwrap();
}

#[test]
fn a_kept_service_is_one_only_for_a_repository_folder_project_and_queue() {
    use fastgate_base::test_git::git;
    let test = "warm::a_kept_service_is_one_only_for_a_repository_folder_project_and_queue";
    if !in_its_own_home(test) {
        return;
    }
    let (dir, loaded, queue) = fixture(KEPT);
    let root = dir.path();
    git(root, &["add", "--", ".fastgate"]);
    let author = [
        "-c",
        "user.email=test@example.org",
        "-c",
        "user.name=Fixture",
    ];
    git(root, &[&author[..], &["commit", "-qm", "config"]].concat());
    let tmp = tempfile::tempdir().unwrap();
    let peer = tmp.path().join("peer");
    git(
        root,
        &["worktree", "add", "-q", "--detach", peer.to_str().unwrap()],
    );
    let funds = |loaded: &Loaded, queue: &Queue, project: &str| {
        let mut request = request(loaded, queue, "asked", &[]);
        request.project = project.into();
        let budget = Budget::selected(loaded, &["api.a".to_owned()], None).unwrap();
        budget.require(loaded, &mut request, queue).unwrap();
        request.ask.shared_memory
    };
    // Where a project lies counts, not what the machine's settings say.
    let there = |path: &Path| {
        let home = path.join("home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::copy(root.join("home/fastgate.yaml"), home.join("fastgate.yaml")).unwrap();
        read(path)
    };
    let original = funds(&loaded, &queue, "p");
    assert_eq!(original.len(), 1);
    assert_eq!(funds(&there(&peer), &queue, "p"), original);
    assert_ne!(funds(&loaded, &queue, "another"), original);
    let mut elsewhere = queue.clone();
    elsewhere.store = Store::split(&root.join("queue"), &root.join("other")).unwrap();
    assert_eq!(elsewhere.store.root(), queue.store.root());
    assert_ne!(funds(&loaded, &elsewhere, "p"), original);
    let (_separate, separate, _) = fixture(KEPT);
    assert_ne!(funds(&separate, &queue, "p"), original);
    let nested = root.join("app");
    for path in [
        "resources/store.yaml",
        "boundaries/api.yaml",
        "fastgate.yaml",
    ] {
        let path = Path::new(".fastgate").join(path);
        std::fs::create_dir_all(nested.join(&path).parent().unwrap()).unwrap();
        std::fs::copy(root.join(&path), nested.join(&path)).unwrap();
    }
    assert_ne!(funds(&there(&nested), &queue, "p"), original);
}

// They need a slice for their services.
#[cfg(all(test, target_os = "linux"))]
mod pins;

/// fastgate sized the ask itself, so it may start on less, but never on less than its container and
/// the smallest runner take: such a run could only fail.
#[test]
fn a_run_with_a_container_waits_until_the_container_fits() {
    const MIB: u64 = 1 << 20;
    let (_dir, loaded, mut queue) = fixture(WATCHED);
    let container = || {
        let claims = vec![(JobId::Target("a".into()), sized(&["x"], 4096 * MIB))];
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

#[test]
fn a_smaller_reservation_keeps_the_live_generation_and_its_hard_limit() {
    if !in_its_own_home("warm::a_smaller_reservation_keeps_the_live_generation_and_its_hard_limit")
    {
        return;
    }
    let (dir, explicit, queue) = fixture(KEPT);
    let db = "store.db";
    lock(&explicit.service_memory).insert(
        db.into(),
        ServiceMemory {
            reservation: Some(400 << 20),
            ..Default::default()
        },
    );
    let ask = |loaded: &Loaded, checks: &[&str]| request(loaded, &queue, "one", checks).ask;
    assert_eq!(ask(&explicit, &["api.a"]).memory, 2 << 30);
    std::fs::write(dir.path().join("home/fastgate.yaml"), "{}").unwrap();
    let loaded = read(dir.path());
    let cold = ask(&loaded, &["api.a"]);
    lock(&loaded.service_memory).insert(
        db.into(),
        ServiceMemory {
            reservation: Some(400 << 20),
            ..Default::default()
        },
    );
    let warm = ask(&loaded, &["api.a"]);
    assert_eq!(ask(&loaded, &["api.b"]).memory, warm.memory);
    assert_eq!(ask(&loaded, &["api.b", "api.a"]).memory, warm.memory);
    assert_eq!(ask(&loaded, &["api.a", "api.b"]).memory, warm.memory);
    assert_eq!(warm.memory, (1 << 30) + (400 << 20));
    assert_eq!(loaded.resource_memory(db), 3 << 30);
    assert_eq!(
        cold.shared_memory.keys().next(),
        warm.shared_memory.keys().next()
    );
}

fn peak_writer(kept: &Path) -> impl Fn(u64) {
    let folder = fastgate_queue::history::of_project(kept, "p");
    let file = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .map(|f| f.path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    move |peak| {
        let data =
            serde_json::json!({"format":1, "runs":[], "service":{"uses":10, "days":{"1":peak}}});
        let tmp = file.with_extension("new");
        std::fs::write(&tmp, data.to_string()).unwrap();
        std::fs::rename(tmp, &file).unwrap();
    }
}

fn with_raised_history(gate: bool) {
    let (dir, _, mut queue) = fixture(KEPT);
    queue.scopes = true;
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    std::fs::write(dir.path().join("home/fastgate.yaml"), "{}").unwrap();
    let loaded = read(dir.path());
    let db = "store.db";
    let mib = 1u64 << 20;
    let targets = ["api.a".to_owned()];
    let kept = dir.path().join("queue");
    let other = Store::at(&kept).unwrap();
    other.record_service_kill("p", db, mib, 64 << 30).unwrap();
    let write = peak_writer(&kept);
    write(200 * mib);
    load_service_memory(&loaded, &targets, None, &queue.store, "p");
    let mut ask = request(&loaded, &queue, "one", &["api.a"]);
    if gate {
        ask.target = crate::commands::ladder::TARGET.into();
    }
    let mut lease = queue.admit(ask, Wait::No, &mut |_| {}).unwrap();
    reserve(&loaded, &targets, None, &mut lease).unwrap();
    write(400 * mib);
    let next = read(dir.path());
    load_service_memory(&next, &targets, None, &queue.store, "p");
    assert_eq!(next.resource_charge(db), 500 * mib);
    let worker = read(dir.path());
    inherit(&worker, &lease);
    if gate {
        let home = fastgate_store::Home::open(&fastgate_store::locate().unwrap()).unwrap();
        let project = fastgate_store::ProjectId::explicit("p").unwrap();
        assert!(covers_targets(&worker, &home, &project, &targets, &lease).unwrap());
    } else {
        load_service_memory(&worker, &targets, None, lease.store(), "p");
    }
    assert_eq!(worker.resource_charge(db), 256 * mib);
    RunServices::new(&worker, [job("api.a")].into_iter(), 256 * mib, false, None).unwrap();
    lease.release().unwrap();
}

#[test]
fn a_run_worker_keeps_its_admitted_charge_when_another_run_raises_it() {
    if in_its_own_home("warm::a_run_worker_keeps_its_admitted_charge_when_another_run_raises_it") {
        with_raised_history(false);
    }
}

#[test]
fn a_gate_worker_keeps_its_admitted_charge_when_another_run_raises_it() {
    if in_its_own_home("warm::a_gate_worker_keeps_its_admitted_charge_when_another_run_raises_it") {
        with_raised_history(true);
    }
}
