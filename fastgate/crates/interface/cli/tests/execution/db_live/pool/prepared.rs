//! A pooled copy's case that leaves a prepared transaction: what it left is rolled back while the
//! copy still takes connections, before its before-drop hook and before its fence, and nothing of
//! another database is touched.

use super::*;

/// The case holds its copy until the test has left a prepared transaction in it.
const HOLD_FOR_PREPARED: &str = r#"
wait_for begin
"$1" wrap-db sh -c 'printf "%s" "$DATABASE_URL" > case-url
printf "%s" "$FASTGATE_DB_COPY" > case-copy
until [ -e prepared ]; do sleep .02; done'
touch case-done
wait_for finish
"#;

/// Changes the row the prepared transaction holds, through the server's own superuser, and gives
/// up after 20 seconds, so a hook that waits on the transaction's locks fails. Then it prepares a
/// transaction of its own, which the fenced copy's drop must end.
const UPDATE_HELD_ROW: &str = r#"
hp=${FASTGATE_DB_BASE_URL#*@}; hp=${hp%%/*}; port=${hp##*:}
c=$(docker ps --format '{{.ID}} {{.Ports}}' | grep ":$port->" | cut -d' ' -f1)
timeout 20 docker exec "$c" psql -U fastgate -d "$FASTGATE_DB_NAME" -v ON_ERROR_STOP=1 \
  -c "UPDATE held.seeded SET n = 2" > hook.out 2>&1
docker exec "$c" psql -U fastgate -d "$FASTGATE_DB_NAME" -v ON_ERROR_STOP=1 \
  -c "BEGIN; UPDATE held.seeded SET n = 4; PREPARE TRANSACTION 'fg_by_hook'" >> hook.out 2>&1
touch hooked
"#;

fn configure(sample: &Sample, hook: bool) {
    use std::io::Write;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(sample.dir.path().join("fastgate.toml"))
        .unwrap();
    writeln!(config, r#"settings = ["max_prepared_transactions=2"]"#).unwrap();
    if hook {
        std::fs::write(sample.dir.path().join("drop.sh"), UPDATE_HELD_ROW).unwrap();
        writeln!(config, r#"before-drop = {{ command = ["sh", "drop.sh"] }}"#).unwrap();
    }
}

#[test]
fn a_pooled_copy_rolls_back_what_its_case_prepared_before_its_hook_and_fence() {
    for hook in [true, false] {
        let (sample, _fixture) = database_sample();
        configure(&sample, hook);
        let mut session = Pooled::with_script(&sample, "1", "1", &[], HOLD_FOR_PREPARED);
        let run = session.run();
        session.ready(&run);
        session.release("begin");
        session.wait_for("case-copy");
        let name = std::fs::read_to_string(session.root.join("case-copy")).unwrap();
        let url = std::fs::read_to_string(session.root.join("case-url")).unwrap();
        let mut copy = super::super::target::connect(&url);
        copy.execute("CREATE SCHEMA held; CREATE TABLE held.seeded (n int); INSERT INTO held.seeded VALUES (1)")
            .unwrap();
        copy.execute("BEGIN; UPDATE held.seeded SET n = 3; PREPARE TRANSACTION 'fg_holds_row'")
            .unwrap();
        let mut other = run.management(0).unwrap();
        other
            .execute("BEGIN; CREATE TABLE unrelated (); PREPARE TRANSACTION 'fg_unrelated'")
            .unwrap();
        drop((copy, other));
        session.release("prepared");
        session.wait_for("case-done");
        session.starter().wait_for_state("the copy to retire", || {
            (!copy_present(&run, &name)).then_some(())
        });
        if hook {
            assert!(session.root.join("hooked").exists());
            let said = std::fs::read_to_string(session.root.join("hook.out")).unwrap();
            assert!(said.contains("UPDATE 1"), "{hook}: {said}");
        }
        let kept = run
            .management(0)
            .unwrap()
            .query("SELECT gid FROM pg_prepared_xacts")
            .unwrap();
        assert_eq!(kept, vec![vec![Some("fg_unrelated".to_owned())]], "{hook}");
        let mut management = run.management(0).unwrap();
        management
            .execute("ROLLBACK PREPARED 'fg_unrelated'")
            .unwrap();
        management
            .execute("DROP TABLE IF EXISTS unrelated")
            .unwrap();
        session.release("finish");
        let output = session.finish();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{hook}: {said}");
    }
}

/// Drops the database the case made beside its copy, through the server's own superuser.
const DROP_EXTRA: &str = r#"
hp=${FASTGATE_DB_BASE_URL#*@}; hp=${hp%%/*}; port=${hp##*:}
c=$(docker ps --format '{{.ID}} {{.Ports}}' | grep ":$port->" | cut -d' ' -f1)
docker exec "$c" psql -U fastgate -d postgres -v ON_ERROR_STOP=1 \
  -c "DROP DATABASE \"${FASTGATE_DB_NAME}_extra\"" > hook.out 2>&1
"#;

/// A case that may make databases, on a server that other runs reuse, makes one beside its copy,
/// and its before-drop hook drops it. With nothing prepared to end, the hook gets its turn before
/// the drop checks the copy's ownership, so the copy goes.
#[test]
fn a_hook_still_removes_what_a_createdb_case_made_before_the_drop_checks() {
    let (sample, _fixture) = database_sample();
    std::fs::write(sample.dir.path().join("drop.sh"), DROP_EXTRA).unwrap();
    let hook = r#"before-drop = { command = ["sh", "drop.sh"], cases = ["isolated"] }"#;
    let config = sample.dir.path().join("fastgate.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{text}{hook}\n")).unwrap();
    let mut session = Pooled::with_script(
        &sample,
        "1",
        "1",
        &["--createdb-case", "isolated"],
        r#"
wait_for begin
"$1" wrap-db sh -c 'printf "%s" "$DATABASE_URL" > case-url
printf "%s" "$FASTGATE_DB_COPY" > case-copy
until test -e case-release; do sleep .025; done' sh --exact isolated
touch case-done
wait_for finish
"#,
    );
    let run = session.run();
    session.release("begin");
    session.wait_for("case-copy");
    let name = std::fs::read_to_string(session.root.join("case-copy")).unwrap();
    let url = std::fs::read_to_string(session.root.join("case-url")).unwrap();
    let extra = format!("{name}_extra");
    super::super::target::connect(&url)
        .execute(&format!(
            "CREATE DATABASE {}",
            fastgate_db::wire::ident(&extra)
        ))
        .unwrap();
    session.release("case-release");
    session.wait_for("case-done");
    assert!(!copy_on_shard(&run, 1, &name), "the copy went");
    assert!(
        !copy_on_shard(&run, 1, &extra),
        "the hook dropped what the case made"
    );
    session.release("finish");
    let output = session.finish();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
}
