use super::*;
use fastgate_queue::machine::procs;
use std::time::Duration;

#[test]
fn gc_retires_owned_pool_leases_after_a_killed_session() {
    let (sample, _fixture) = database_sample();
    blocking_drop_hook(&sample);
    let mut session = Pooled::with_script(
        &sample,
        "2",
        "2",
        &[],
        r#"
worker=$PPID
printf '%s\n' "$worker" > worker.pending
sed 's/^.*) //' "/proc/$worker/stat" | cut -d' ' -f20 >> worker.pending
mv worker.pending worker-pid
wait_for begin
"$1" wrap-db sh -c 'true' sh --exact hold
wait_for finish
"#,
    );
    let run = session.run();
    let payload = pin_worker(&mut session);
    let retiring = two_ready(&mut session, &run).remove(0);
    session.release("begin");
    session.wait_for("drop-entered");
    assert_eq!(read_lease(&run, &retiring)["pool"], "retiring");
    let ready = two_ready(&mut session, &run);
    let lookalike = format!("fgc_{}_{:032x}", run.run, 0);
    run.management(0)
        .unwrap()
        .execute(&format!(
            "CREATE DATABASE {}",
            fastgate_db::wire::ident(&lookalike)
        ))
        .unwrap();

    let mut starter = session.child.take().unwrap();
    starter.child.kill().unwrap();
    starter.child.wait().unwrap();
    // The run's launcher watches its starter and kills the run's tree at once when the starter
    // dies, so the worker ends without any cleanup, as in a crash. Signalling it from here would
    // race that kill.
    assert!(
        procs::exited_within(&payload, Duration::from_secs(30)).unwrap(),
        "the launcher ends the worker when its starter dies"
    );
    wait_for_retirement(&store(&sample), &run.queue_run);
    assert_eq!(read_lease(&run, &retiring)["pool"], "retiring");
    // Recreate the durable record immediately after the catalog marker was published.
    set_pool_state(&run, &ready[0], "filling");
    let copies = [retiring, ready[0].clone(), ready[1].clone()];
    assert!(
        copies
            .iter()
            .all(|name| copy_present(&run, name) && role_present(&run, name))
    );

    let host = docker_host();
    let output = sample.run_env(&["db", "gc", "--json"], &[("DOCKER_HOST", &host)]);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(3), "{report}");
    let dropped = report["gc"]["dropped_copies"].as_array().unwrap();
    for name in copies {
        assert!(dropped.contains(&Value::String(name.clone())), "{report}");
        assert!(!copy_present(&run, &name));
        assert!(!role_present(&run, &name));
        assert!(!fastgate_db::lease::Lease::path(&run.cases_dir, &name).exists());
    }
    assert!(
        copy_present(&run, &lookalike),
        "GC must preserve the unmarked lookalike"
    );
}

fn pin_worker(session: &mut Pooled) -> rustix::fd::OwnedFd {
    session.wait_for("worker-pid");
    let marker = std::fs::read_to_string(session.root.join("worker-pid")).unwrap();
    let (pid, birth) = marker.trim().split_once('\n').unwrap();
    let pid = pid.parse().unwrap();
    let pinned = procs::pin(pid).unwrap();
    assert!(procs::same_process(pid, birth.parse().unwrap()));
    pinned
}
