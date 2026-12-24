use super::*;

mod crash;

/// Drops the database the case made beside its copy, through the server's own superuser.
const DROP_EXTRA: &str = r#"
hp=${FASTGATE_DB_BASE_URL#*@}; hp=${hp%%/*}; port=${hp##*:}
c=$(docker ps --format '{{.ID}} {{.Ports}}' | grep ":$port->" | cut -d' ' -f1)
docker exec "$c" psql -U fastgate -d postgres -v ON_ERROR_STOP=1 \
  -c "DROP DATABASE \"${FASTGATE_DB_NAME}_extra\"" > hook.out 2>&1
"#;

/// A case that may make databases gets its copy on a server of its own beside the pool's. It makes
/// one there, and its before-drop hook drops that one, which gets its turn before the drop checks
/// that the copy's role owns nothing else.
#[test]
fn a_createdb_case_bypasses_the_pool_and_its_hook_removes_what_it_made() {
    let (sample, _fixture) = database_sample();
    std::fs::write(sample.dir.path().join("drop.sh"), DROP_EXTRA).unwrap();
    append(
        &sample,
        r#"before-drop = { command = ["sh", "drop.sh"], cases = ["isolated"] }"#,
    );
    let mut session = Pooled::with_script(
        &sample,
        "1",
        "1",
        &["--createdb-case", "isolated"],
        r#"
wait_for begin
"$1" wrap-db sh -c 'printf "%s" "$DATABASE_URL" > case-url; touch case-entered
until test -e case-release; do sleep .025; done' sh --exact isolated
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
    let url = std::fs::read_to_string(session.root.join("case-url")).unwrap();
    let extra = format!("{name}_extra");
    let create = format!("CREATE DATABASE {}", fastgate_db::wire::ident(&extra));
    (super::super::target::connect(&url).execute(&create)).unwrap();
    session.release("case-release");
    session.wait_for("case-done");
    let record = case_record(&run);
    assert_eq!(record["shard"], 1, "{record}");
    assert!(record["copy_timings"].get("pool_hit").is_none(), "{record}");
    assert!(record.get("drop_deferred").is_none(), "{record}");
    assert!(!copy_on_shard(&run, 1, name), "the copy went");
    assert!(!copy_on_shard(&run, 1, &extra), "the hook dropped it");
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
