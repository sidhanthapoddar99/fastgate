use super::overlap::{barrier, wait};
use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::process::Output;

/// Wakes a test that still waits at the barrier, and says how the command ended.
fn ended(out: Output, barrier: &TcpListener) -> Output {
    eprintln!(
        "the command ended with {}: {}{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = TcpStream::connect(barrier.local_addr().unwrap());
    out
}

#[test]
fn cancelling_a_ticket_during_one_stop_leaves_the_next_copy_charged() {
    warm(&format!("copies: 2\n{SERVICE}"), |p, root, _, env| {
        let (listener, gate) = barrier();
        let (cleanup, hold) = barrier();
        let helper = TOOL.replace(
            "echo \"stop",
            &format!("if mkdir \"$EVENTS/first\"; then {hold}; fi\n    echo \"stop"),
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        common::write(p.dir.path(), "client.sh", &gate);
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("[target.a]", "[target.a]\nparallel=true"),
        )
        .unwrap();
        common::commit(p.dir.path(), "interrupt holding two copies");
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let peer = crate::commands::config::resources::cleanup::recovery::interrupt_collector(
            p, &fixed, RUN, listener,
        );
        drop(peer);
        let args = [
            "queue",
            "exec",
            "--json",
            "--threads",
            "12",
            "--memory",
            "64MiB",
            "--",
            "true",
        ];
        std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                let out = p.run(&args, &fixed);
                ended(out, &cleanup)
            });
            let mut active = wait(&cleanup);
            let store = queue(&fixed);
            let ticket = store.scan().unwrap().tickets.pop().unwrap();
            store.cancel(&ticket.run).unwrap();
            active.write_all(b"x").unwrap();
            assert!(!job.join().unwrap().status.success());
        });
        assert_eq!(entries(root, "stop").len(), 1);
        run(p, GC, &fixed);
        assert_eq!(entries(root, "stop").len(), 2);
    });
}

#[test]
fn expired_pre_admission_sweep_leaves_the_next_generation_untouched() {
    warm(SERVICE, |p, root, _, env| {
        let (listener, gate) = barrier();
        let helper = TOOL.replace(
            "echo \"release",
            &format!("if mkdir \"$EVENTS/first\"; then {gate}; fi\n    echo \"release"),
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("[target.b]", "[target.b]\nresources=['another']"),
        )
        .unwrap();
        fs::copy(
            p.dir.path().join(".fastgate/resources/team/web.yaml"),
            p.dir.path().join(".fastgate/resources/another.yaml"),
        )
        .unwrap();
        common::commit(p.dir.path(), "two independent generations");
        run(p, RUN, env);
        run(p, &["run", "b", "--no-cache", "--json"], env);
        assert_eq!(entries(root, "build").len(), 2);
        for id in entries(root, "build") {
            fs::File::open(p.home.path().join(".fastgate/resources").join(id))
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
        }
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("[target.a]", "[target.a]\ntimeout='5s'"),
        )
        .unwrap();
        std::thread::scope(|scope| {
            let next = scope.spawn(|| {
                let out = p.run(RUN, env);
                ended(out, &listener)
            });
            let mut peer = wait(&listener);
            let (_tx, rx) = std::sync::mpsc::channel::<()>();
            let _ = rx.recv_timeout(std::time::Duration::from_millis(5100));
            peer.write_all(b"x").unwrap();
            assert!(!next.join().unwrap().status.success());
        });
        assert_eq!(entries(root, "release").len(), 1);
        run(p, GC, env);
    });
}
