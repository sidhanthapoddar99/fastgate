use super::*;

pub(super) fn age(p: &Project, root: &Path) {
    let generation = &entries(root, "build")[0];
    let folder = p.home.path().join(".fastgate/resources").join(generation);
    fs::File::open(folder)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
}

#[test]
fn warm_idle_generation_is_released_on_the_next_admission() {
    warm(SERVICE, |p, root, _, env| {
        run(p, RUN, env);
        age(p, root);
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 2);
        assert_eq!(entries(root, "release").len(), 1);
        run(p, GC, env);
    });
}

const PRESSURE: &[&str] = &[
    "queue",
    "exec",
    "--json",
    "--no-wait",
    "--threads",
    "1",
    "--memory",
    "96GiB",
    "--",
    "true",
];

fn large(p: &Project) {
    let home = p.home.path().join(".fastgate");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("fastgate.toml"),
        "[resources]\ncontainer-memory='40GiB'",
    )
    .unwrap();
}

#[test]
fn warm_idle_charge_makes_room_before_a_memory_wait() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        large(p);
        run(p, RUN, &fixed);
        assert_eq!(entries(root, "build").len(), 1);
        run(p, PRESSURE, &fixed);
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}

#[test]
fn failed_warm_release_leaves_an_unrelated_ticket_waiting_for_capacity() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        large(p);
        run(p, RUN, &fixed);
        fs::write(root.join("no-release"), "").unwrap();
        let (doc, out) = p.json(PRESSURE, &fixed);
        assert!(
            !out.status.success() && doc.to_string().contains("FG8004"),
            "{doc}"
        );
        assert_eq!(entries(root, "release").len(), 1);
        fs::remove_file(root.join("no-release")).unwrap();
        run(p, GC, &fixed);
    });
}

#[test]
fn warm_dead_borrower_returns_threads_before_admission() {
    warm(SERVICE, |p, root, _, env| {
        let (listener, gate) = super::overlap::barrier();
        common::write(
            p.dir.path(),
            "client.sh",
            &format!("if mkdir \"$LOG.once\"; then {gate}; fi\n{CLIENT}"),
        );
        common::commit(p.dir.path(), "interrupt a borrower");
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let peer = crate::commands::config::resources::cleanup::recovery::interrupt_collector(
            p, &fixed, RUN, listener,
        );
        drop(peer);
        run(p, RUN, &fixed);
        assert_eq!(entries(root, "stop").len(), 2);
        assert_eq!(entries(root, "build").len(), 1);
        run(p, GC, &fixed);
    });
}

#[test]
fn expired_admission_still_commits_a_release_that_already_started() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        large(p);
        let (listener, gate) = super::overlap::barrier();
        let helper = TOOL.replace("echo \"release", &format!("{gate}\n    echo \"release"));
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        common::commit(p.dir.path(), "hold release across admission expiry");
        run(p, RUN, &fixed);
        fixed.push(("FG_TEST_ADMISSION_TIMEOUT_MS", "1000"));
        let wait = PRESSURE
            .iter()
            .copied()
            .filter(|v| *v != "--no-wait")
            .collect::<Vec<_>>();
        std::thread::scope(|scope| {
            let active = scope.spawn(|| {
                let out = p.run(&wait, &fixed);
                let _ = std::net::TcpStream::connect(listener.local_addr().unwrap());
                out
            });
            let mut peer = super::overlap::wait(&listener);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            assert!(
                rx.recv_timeout(std::time::Duration::from_millis(1100))
                    .is_err()
            );
            drop(tx);
            std::io::Write::write_all(&mut peer, b"x").unwrap();
            assert!(!active.join().unwrap().status.success());
        });
        assert_eq!(entries(root, "release").len(), 1);
        let (doc, _) = p.json(&["resources", "status", "--json"], &fixed);
        assert_eq!(doc["resources"], serde_json::json!([]), "{doc}");
    });
}

// The fixed machine has 128 GiB, an 8 GiB reserve
// and a 1 GiB service. Leave 128 MiB for other work.
const MEMORY: &[&str] = &[
    "queue",
    "exec",
    "--json",
    "--no-wait",
    "--threads",
    "1",
    "--memory",
    "121728MiB",
    "--",
    "true",
];

#[test]
fn warm_collection_holds_a_real_helper_grant_until_the_release_exits() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let (listener, gate) = super::overlap::barrier();
        let helper = TOOL.replace("echo \"release", &format!("{gate}\n    echo \"release"));
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        fixed.push((common::LIGHT_JOBS.0, "8192"));
        common::commit(p.dir.path(), "hold recovery helper");
        run(p, RUN, &fixed);
        let all = [
            "queue",
            "exec",
            "--json",
            "--no-wait",
            "--threads",
            "12",
            "--memory",
            "64MiB",
            "--",
            "true",
        ];
        run(p, &all, &fixed);
        run(p, MEMORY, &fixed);
        std::thread::scope(|scope| {
            let gc = scope.spawn(|| {
                let out = p.run(GC, &fixed);
                let _ = std::net::TcpStream::connect(listener.local_addr().unwrap());
                out
            });
            let mut peer = super::overlap::wait(&listener);
            let (doc, other) = p.json(&all, &fixed);
            let (pressure, competed) = p.json(MEMORY, &fixed);
            let q = queue(&fixed);
            let leases = q.scan().unwrap().leases;
            let helper = leases.iter().find(|l| l.lease.grant.threads == 1).unwrap();
            let cancellation = p.run(
                &["queue", "cancel", helper.lease.run().as_str(), "--json"],
                &fixed,
            );
            let resources = p.home.path().join(".fastgate/resources");
            std::io::Write::write_all(&mut peer, b"x").unwrap();
            let out = gc.join().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            assert!(
                !other.status.success() && doc.to_string().contains("FG8004"),
                "{doc}"
            );
            assert!(leases.iter().any(|l| l.lease.kept_service()));
            assert!(
                !cancellation.status.success(),
                "cleanup accepted cancellation"
            );
            let disk = serde_json::to_string(&helper.lease.ticket.disk).unwrap();
            assert!(disk.contains(resources.to_str().unwrap()), "{disk}");
            assert!(
                !competed.status.success() && pressure.to_string().contains("FG8004"),
                "{pressure}"
            );
            assert_eq!(helper.lease.grant.memory, 256 << 20);
            assert_eq!(helper.lease.grant.memory, helper.lease.ticket.ask.memory);
        });
        assert_eq!(entries(root, "release"), entries(root, "build"));
        run(p, &all, &fixed);
    });
}

#[test]
fn warm_killed_collector_stays_charged_until_scope_recovery() {
    warm(SERVICE, |p, root, _, env| {
        let (listener, gate) = super::overlap::barrier();
        let helper = TOOL.replace(
            "echo \"release",
            &format!("if mkdir \"$EVENTS/first\"; then {gate}; fi\n    echo \"release"),
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let env = &fixed[..];
        common::commit(p.dir.path(), "hold the first release");
        run(p, RUN, env);
        let peer = crate::commands::config::resources::cleanup::recovery::interrupt_collector(
            p, env, GC, listener,
        );
        let store = queue(env);
        assert_eq!(store.registered_services().unwrap().len(), 2);
        run(p, MEMORY, env);
        assert_eq!(
            store.registered_services().unwrap().len(),
            1,
            "the helper alone returned enough memory"
        );
        assert!(entries(root, "release").is_empty());
        run(p, GC, env);
        drop(peer);
        assert_eq!(entries(root, "release"), entries(root, "build"));
        assert!(store.registered_services().unwrap().is_empty());
    });
}
