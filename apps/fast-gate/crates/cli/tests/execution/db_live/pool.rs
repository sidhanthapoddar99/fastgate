use super::*;
use fast_gate_db::RunFile;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Child, Output};

mod follow_ups;

const CONTROLS: &str = r#"
set -eu
printf '%s' "$FASTGATE_DB_RUN_FILE" > run.pending
mv run.pending run-file
wait_for() {
  for n in $(seq 1 1200); do
    if [ -e "$1" ]; then return; fi
    if [ -e finish ]; then exit 0; fi
    sleep .025
  done
  exit 4
}
"#;

const SCRIPT: &str = r#"
wait_for begin
"$1" wrap-db sh -c 'printf "%s" "$FASTGATE_DB_COPY" > case-copy'
touch case-done
wait_for finish
"#;

#[test]
fn a_ready_copy_is_offline_until_borrow_and_drops_during_the_run() {
    let (sample, _fixture) = database_sample();
    append_hooks(&sample);
    let mut session = Pooled::start(&sample);
    let run = session.run();
    let name = ready(&run);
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
    until(
        || "the pooled case did not finish".into(),
        || session.root.join("case-done").exists(),
    );
    assert_eq!(
        std::fs::read_to_string(session.root.join("case-copy")).unwrap(),
        name
    );
    assert!(session.root.join("after-copy").exists());
    assert!(session.root.join("before-drop").exists());
    let record = case_record(&run);
    assert_eq!(record["copy_timings"]["pool_hit"], true, "{record}");
    assert_eq!(record["drop_deferred"], true, "{record}");
    until(
        || "the copy did not retire while the session was still running".into(),
        || !copy_present(&run, &name),
    );
    assert!(
        session
            .child
            .as_mut()
            .unwrap()
            .try_wait()
            .unwrap()
            .is_none()
    );
    session.release("finish");
    let output = session.finish();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        fast_gate_db::lease::list(&run.cases_dir)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ownership_mismatch_never_reaches_the_case_or_drops_the_copy() {
    let (sample, _fixture) = database_sample();
    let session = Pooled::start(&sample);
    let run = session.run();
    let name = ready(&run);
    run.management(0)
        .unwrap()
        .execute(&format!(
            "COMMENT ON DATABASE {} IS NULL",
            fast_gate_db::wire::ident(&name)
        ))
        .unwrap();
    session.release("begin");
    let output = session.finish();
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!sample.dir.path().join("case-copy").exists());
    assert!(
        copy_present(&run, &name),
        "the changed marker did not authorize a drop"
    );
}

fn append_hooks(sample: &Sample) {
    use std::io::Write;
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(sample.dir.path().join("fast-gate.toml"))
        .unwrap();
    writeln!(
        config,
        r#"after-copy = {{ command = ["touch", "after-copy"] }}
before-drop = {{ command = ["touch", "before-drop"] }}"#
    )
    .unwrap();
}

struct Pooled {
    child: Option<Child>,
    root: PathBuf,
}

impl Pooled {
    fn start(sample: &Sample) -> Self {
        Self::with_script(sample, "1", "1", &[], SCRIPT)
    }

    fn with_script(
        sample: &Sample,
        width: &str,
        depth: &str,
        extra: &[&str],
        script: &str,
    ) -> Self {
        let child = sample
            .command()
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
                &format!("{CONTROLS}\n{script}"),
                "sh",
                env!("CARGO_BIN_EXE_fast-gate"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the pooled test session");
        Self {
            child: Some(child),
            root: sample.dir.path().to_owned(),
        }
    }

    fn run(&self) -> RunFile {
        let pointer = self.root.join("run-file");
        until(|| "the pool did not start".into(), || pointer.exists());
        RunFile::read(Path::new(&std::fs::read_to_string(pointer).unwrap())).unwrap()
    }

    fn release(&self, mark: &str) {
        std::fs::write(self.root.join(mark), "").unwrap();
    }

    fn wait_for(&self, mark: &str) {
        until(
            || format!("the pooled fixture never wrote {mark}"),
            || self.root.join(mark).is_file(),
        );
    }

    fn finish(mut self) -> Output {
        self.child.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            for mark in ["begin", "finish", "drop-release", "case-release"] {
                self.release(mark);
            }
            let _ = child.wait_with_output();
        }
    }
}

fn ready(run: &RunFile) -> String {
    let mut name = None;
    until(
        || "the pool did not refill".into(),
        || {
            name = ready_copies(run).into_iter().next();
            name.is_some()
        },
    );
    name.unwrap()
}

fn ready_copies(run: &RunFile) -> Vec<String> {
    pool_leases(run)
        .into_iter()
        .filter(|doc| doc["pool"] == "ready")
        .map(|doc| doc["name"].as_str().unwrap().to_owned())
        .collect()
}

fn pool_leases(run: &RunFile) -> Vec<Value> {
    fast_gate_db::lease::list(&run.cases_dir)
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
            fast_gate_db::wire::literal(name)
        ))
        .unwrap()
        .is_empty()
}
