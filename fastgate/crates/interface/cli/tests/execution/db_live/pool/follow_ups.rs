use super::*;

mod crash;

const HOLD_FIRST_DROP: &str = r#"
wait_for begin
"$1" wrap-db sh -c 'true' sh --exact hold &
first=$!
wait_for drop-entered
"$1" wrap-db sh -c 'true' sh --exact follow
touch second-done
wait "$first"
wait_for finish
"#;

#[test]
fn a_ready_copy_on_either_shared_shard_serves_the_next_case() {
    let (sample, _fixture) = database_sample();
    append(&sample, "shards = 2");
    let mut session = Pooled::with_script(
        &sample,
        "1",
        "1",
        &[],
        r#"
for turn in $(seq 1 8); do
  wait_for "begin-$turn"
  "$1" wrap-db sh -c 'printf "%s" "$FASTGATE_DB_COPY" > "$1"' sh "copy-$turn"
  touch "done-$turn"
done
wait_for finish
"#,
    );
    let run = session.run();
    assert_eq!(run.ports.len(), 2);
    let mut used = Vec::new();
    for turn in 1..=8 {
        let name = session.ready(&run);
        assert!(!used.contains(&name), "a used copy returned to the pool");
        let lease = read_lease(&run, &name);
        session.release(&format!("begin-{turn}"));
        session.wait_for(&format!("done-{turn}"));
        let actual = std::fs::read_to_string(session.root.join(format!("copy-{turn}"))).unwrap();
        assert_eq!(actual, name, "a shared shard already had a ready copy");
        let record = case_records(&run)
            .find(|record| record["copy"] == name)
            .unwrap();
        assert_eq!(record["shard"], lease["shard"]);
        assert_eq!(record["copy_timings"]["pool_hit"], true, "{record}");
        used.push(name);
    }
    session.release("finish");
    expect_exit(session.finish(), 0);
}

#[test]
fn the_worker_drains_another_copy_after_an_ownership_refusal() {
    let (sample, _fixture) = database_sample();
    let mut session = Pooled::with_script(&sample, "2", "2", &[], "wait_for finish");
    let run = session.run();
    let ready = two_ready(&mut session, &run);
    let [refused, removable] = ready.as_slice() else {
        unreachable!("two ready copies")
    };
    run.management(0)
        .unwrap()
        .execute(&format!(
            "COMMENT ON DATABASE {} IS NULL",
            fastgate_db::wire::ident(refused)
        ))
        .unwrap();
    // Present a fenced retirement lease whose next real SQL proof must fail.
    set_pool_state(&run, refused, "retiring");
    session.starter().wait_for_state(
        "the worker to remove the independent copy after the refusal",
        || (!fastgate_db::lease::Lease::path(&run.cases_dir, removable).exists()).then_some(()),
    );
    assert!(!copy_present(&run, removable));
    assert!(!role_present(&run, removable));
    assert!(copy_present(&run, refused));
    assert_eq!(read_lease(&run, refused)["pool"], "retiring");
    session.release("finish");
    let stderr = expect_exit(session.finish(), 3);
    assert!(
        stderr.contains("lacks the copy ownership marker"),
        "{stderr}"
    );
}

#[test]
fn a_full_retirement_budget_drops_the_next_copy_synchronously() {
    let (sample, _fixture) = database_sample();
    blocking_drop_hook(&sample);
    let mut session = Pooled::with_script(&sample, "2", "1", &[], HOLD_FIRST_DROP);
    let run = session.run();
    let first = session.ready(&run);
    session.release("begin");
    session.wait_for("second-done");
    assert_eq!(read_lease(&run, &first)["pool"], "retiring");
    let other = case_records(&run)
        .find(|record| record["case"] == "follow")
        .unwrap();
    let name = other["copy"].as_str().unwrap();
    assert_eq!(other["status"], "passed", "{other}");
    assert!(other.get("drop_deferred").is_none(), "{other}");
    assert!(!fastgate_db::lease::Lease::path(&run.cases_dir, name).exists());
    assert!(!copy_present(&run, name));
    assert!(!role_present(&run, name));
    session.release("drop-release");
    session.release("finish");
    expect_exit(session.finish(), 0);
}

#[test]
fn a_createdb_case_bypasses_the_shared_pool() {
    let (sample, _fixture) = database_sample();
    let mut session = Pooled::with_script(
        &sample,
        "1",
        "1",
        &["--createdb-case", "isolated"],
        r#"
wait_for begin
"$1" wrap-db sh -c 'touch case-entered; until test -e case-release; do sleep .025; done' sh --exact isolated
touch case-done
wait_for finish
"#,
    );
    let run = session.run();
    let shared = session.ready(&run);
    session.release("begin");
    session.wait_for("case-entered");
    let lease = pool_leases(&run)
        .into_iter()
        .find(|lease| lease["case"] == "isolated")
        .unwrap();
    let name = lease["name"].as_str().unwrap();
    assert_eq!(lease["shard"], 1, "{lease}");
    assert_eq!(ready_copies(&run), [shared]);
    assert!(copy_on_shard(&run, 1, name));
    assert_eq!(
        run.management(1)
            .unwrap()
            .query(&format!(
                "SELECT rolcreatedb, pg_has_role(rolname, 'pg_signal_backend', 'member')
                 FROM pg_roles WHERE rolname = {}",
                fastgate_db::wire::literal(name)
            ))
            .unwrap(),
        vec![vec![Some("t".into()), Some("t".into())]],
        "it may drop its own databases while PostgreSQL's cleanup works in them"
    );
    session.release("case-release");
    session.wait_for("case-done");
    let record = case_record(&run);
    assert_eq!(record["shard"], 1, "{record}");
    assert!(record["copy_timings"].get("pool_hit").is_none(), "{record}");
    assert!(record.get("drop_deferred").is_none(), "{record}");
    assert!(!copy_on_shard(&run, 1, name));
    session.release("finish");
    expect_exit(session.finish(), 0);
}

fn two_ready(session: &mut Pooled, run: &RunFile) -> Vec<String> {
    session
        .starter()
        .wait_for_state("the pool to publish both ready copies", || {
            let names = ready_copies(run);
            (names.len() == 2).then_some(names)
        })
}

fn read_lease(run: &RunFile, name: &str) -> Value {
    let path = fastgate_db::lease::Lease::path(&run.cases_dir, name);
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn set_pool_state(run: &RunFile, name: &str, state: &str) {
    let mut document = read_lease(run, name);
    document["pool"] = state.into();
    let path = fastgate_db::lease::Lease::path(&run.cases_dir, name);
    let _ =
        fastgate_base::fs::atomic::write(&path, &serde_json::to_vec(&document).unwrap()).unwrap();
}

fn role_present(run: &RunFile, name: &str) -> bool {
    !run.management(0)
        .unwrap()
        .query(&format!(
            "SELECT rolname FROM pg_roles WHERE rolname = {}",
            fastgate_db::wire::literal(name)
        ))
        .unwrap()
        .is_empty()
}

fn append(sample: &Sample, text: &str) {
    use std::io::Write;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(sample.dir.path().join("fastgate.toml"))
        .unwrap();
    writeln!(config, "{text}").unwrap();
}

fn blocking_drop_hook(sample: &Sample) {
    append(
        sample,
        r#"before-drop = { command = ["sh", "drop.sh"], cases = ["hold"] }"#,
    );
    std::fs::write(
        sample.dir.path().join("drop.sh"),
        format!(
            r#"
set -eu
{}
test ! -e drop-entered || exit 0
touch drop-entered
wait_for_marker drop-release
"#,
            marker_wait_script()
        ),
    )
    .unwrap();
}

fn expect_exit(output: Output, code: i32) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{stderr}");
    stderr.into_owned()
}
