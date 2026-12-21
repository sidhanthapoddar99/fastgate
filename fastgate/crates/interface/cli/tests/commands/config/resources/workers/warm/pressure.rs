use super::overlap::{barrier, wait};
use super::*;
use std::io::Write;
use std::net::TcpStream;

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
                .replace("[target.a]", "[target.a]\nthreads=2"),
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
                let _ = TcpStream::connect(cleanup.local_addr().unwrap());
                out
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
