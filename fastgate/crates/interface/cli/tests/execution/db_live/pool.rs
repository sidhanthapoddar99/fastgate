use super::*;
use fastgate_db::RunFile;
use fastgate_db::test_fixture::WAIT_LIMIT;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Output;

mod follow_ups;
mod prepared;

const CONTROLS: &str = r#"
set -eu
printf '%s' "$FASTGATE_DB_RUN_FILE" > run.pending
mv run.pending run-file
wait_for() {
  wait_for_marker "$1" finish
}
"#;

const BORROW: &str = r#"
wait_for begin
"$1" wrap-db sh -c 'printf "%s" "$FASTGATE_DB_COPY" > case-copy'
"#;

fn marker_wait_script() -> String {
    let seconds = WAIT_LIMIT.as_secs();
    format!(
        r#"
wait_for_marker() {{
  if ! timeout --foreground {seconds}s sh -c '
    until [ -e "$1" ]; do
      if [ -n "$2" ] && [ -e "$2" ]; then exit 0; fi
      sleep .025
    done
  ' sh "$1" "${{2:-}}"; then
    printf 'database fixture did not reach marker %s\n' "$1" >&2
    exit 4
  fi
  if [ ! -e "$1" ]; then exit 0; fi
}}
"#
    )
}

#[test]
fn a_ready_copy_is_offline_until_borrow_and_drops_during_the_run() {
    let (sample, _fixture) = database_sample();
    append_hooks(&sample);
    let mut session = Pooled::start(&sample);
    let run = session.run();
    let name = session.ready(&run);
    assert_eq!(ready_copies(&run), std::slice::from_ref(&name));
    assert_eq!(
        run.management(0)
            .unwrap()
            .query(&format!(
                "SELECT datallowconn, rolcanlogin FROM pg_database, pg_roles
             WHERE datname = '{name}' AND rolname = '{name}'"
            ))
            .unwrap(),
        vec![vec![Some("f".into()), Some("f".into())]],
    );
    session.release("begin");
    session.wait_for("case-done");
    assert_eq!(
        std::fs::read_to_string(session.root.join("case-copy")).unwrap(),
        name
    );
    assert!(session.root.join("after-copy").exists());
    assert!(session.root.join("before-drop").exists());
    let record = case_record(&run);
    assert_eq!(record["copy_timings"]["pool_hit"], true, "{record}");
    assert_eq!(record["drop_deferred"], true, "{record}");
    session.starter().wait_for_state(
        "the copy to retire while the session is still running",
        || (!copy_present(&run, &name)).then_some(()),
    );
    assert!(session.starter().running());
    session.release("finish");
    let output = session.finish();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fastgate_db::lease::list(&run.cases_dir).unwrap().is_empty());
}

#[test]
fn ownership_mismatch_never_reaches_the_case_or_drops_the_copy() {
    let (sample, _fixture) = database_sample();
    let mut session = Pooled::with_script(&sample, "1", "1", &[], BORROW);
    let run = session.run();
    let name = session.ready(&run);
    run.management(0)
        .unwrap()
        .execute(&format!(
            "COMMENT ON DATABASE {} IS NULL",
            fastgate_db::wire::ident(&name)
        ))
        .unwrap();
    session.release("begin");
    let output = session.finish();
    assert!(
        !sample.dir.path().join("case-copy").exists(),
        "the unauthorized borrower ran after its ownership marker was removed"
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        copy_present(&run, &name),
        "the changed marker did not authorize a drop"
    );
}

fn append_hooks(sample: &Sample) {
    use std::io::Write;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(sample.dir.path().join("fastgate.toml"))
        .unwrap();
    writeln!(
        config,
        r#"after-copy = {{ command = ["touch", "after-copy"] }}
before-drop = {{ command = ["touch", "before-drop"] }}"#
    )
    .unwrap();
}

struct Pooled {
    child: Option<Starter>,
    root: PathBuf,
}

impl Pooled {
    fn start(sample: &Sample) -> Self {
        Self::with_script(
            sample,
            "1",
            "1",
            &[],
            &format!("{BORROW}\ntouch case-done\nwait_for finish"),
        )
    }

    fn with_script(
        sample: &Sample,
        width: &str,
        depth: &str,
        extra: &[&str],
        script: &str,
    ) -> Self {
        let mut command = sample.command();
        let script = format!("{}\n{CONTROLS}\n{script}", marker_wait_script());
        command
            .env("DOCKER_HOST", docker_host())
            .args([
                "db",
                "session",
                "d",
                "--test-threads",
                width,
                "--connections-per-case",
                "2",
                "--pool-copies",
                depth,
            ])
            .args(extra)
            .args([
                "--",
                "sh",
                "-c",
                &script,
                "sh",
                env!("CARGO_BIN_EXE_fastgate"),
            ]);
        Self {
            child: Some(Starter::spawn(&mut command, sample.dir.path())),
            root: sample.dir.path().to_owned(),
        }
    }

    fn run(&mut self) -> RunFile {
        let pointer = self.root.join("run-file");
        self.starter()
            .wait_for(&pointer, "the pooled session to publish its run file");
        RunFile::read(Path::new(&std::fs::read_to_string(pointer).unwrap())).unwrap()
    }

    fn starter(&mut self) -> &mut Starter {
        self.child.as_mut().unwrap()
    }

    fn release(&self, mark: &str) {
        std::fs::write(self.root.join(mark), "").unwrap();
    }

    fn wait_for(&mut self, mark: &str) {
        let path = self.root.join(mark);
        self.starter()
            .wait_for(&path, &format!("the pooled session to write {mark}"));
    }

    fn ready(&mut self, run: &RunFile) -> String {
        self.starter()
            .wait_for_state("the pool to publish a ready copy", || {
                ready_copies(run).into_iter().next()
            })
    }

    fn finish(mut self) -> Output {
        self.child.take().unwrap().finish()
    }
}

fn ready_copies(run: &RunFile) -> Vec<String> {
    pool_leases(run)
        .into_iter()
        .filter(|doc| doc["pool"] == "ready")
        .map(|doc| doc["name"].as_str().unwrap().to_owned())
        .collect()
}

fn pool_leases(run: &RunFile) -> Vec<Value> {
    fastgate_db::lease::list(&run.cases_dir)
        .unwrap()
        .into_iter()
        .filter_map(|path| serde_json::from_slice(&std::fs::read(path).ok()?).ok())
        .collect()
}

fn case_record(run: &RunFile) -> Value {
    case_records(run)
        .next()
        .expect("the case recorded its result")
}

fn case_records(run: &RunFile) -> impl Iterator<Item = Value> {
    std::fs::read_dir(&run.cases_dir)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.len() == 21 && name.ends_with(".json"))
        })
        .filter_map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok())
}

fn copy_present(run: &RunFile, name: &str) -> bool {
    copy_on_shard(run, 0, name)
}

fn copy_on_shard(run: &RunFile, shard: usize, name: &str) -> bool {
    !run.management(shard)
        .unwrap()
        .query(&format!(
            "SELECT datname FROM pg_database WHERE datname = {}",
            fastgate_db::wire::literal(name)
        ))
        .unwrap()
        .is_empty()
}
