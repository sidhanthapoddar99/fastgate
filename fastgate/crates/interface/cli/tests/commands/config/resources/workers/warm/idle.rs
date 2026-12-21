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
