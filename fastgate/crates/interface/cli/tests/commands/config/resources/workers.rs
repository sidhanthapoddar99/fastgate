//! Worker launches with real queue admission and private scratch.
use super::*;
use std::fs;
use std::path::Path;

fn project(service: &str, log: &Path) -> Project {
    let run = format!(
        "runner='command'\ncommand=['sh','client.sh']\ncache-inputs='declared'\nreads=['client.sh']\nenv={{LOG='{}'}}",
        log.display()
    );
    let targets =
        format!("paths=['client.sh']\nresources=['web']\n[target.a]\n{run}\n[target.b]\n{run}");
    let p = Project::new(&[
        ("fastgate.toml", ""),
        (
            "client.sh",
            r#"set -eu
test -f "$PRIVATE_FILE"
test -z "${FASTGATE_ID-}${ONLY_SETUP-}"
printf '%s\n' "$PRIVATE_FILE" >> "$LOG"
echo "$PRIVATE_TOKEN"
"#,
        ),
        (".fastgate/resources/team/web.yaml", service),
        (".fastgate/boundaries/api.toml", &targets),
    ]);
    common::commit(p.dir.path(), "resource");
    p
}

const PRIVATE: &str = r#"inputs: []
identity:
  run: [printf, 'version-1']
start:
  - run: [sh, -c, 'test "$VERSION" = "version-1" && touch "$FASTGATE_DIR/data"']
    env:
      VERSION: "{identity}"
      ONLY_SETUP: hello
ready:
  - run: [sh, -c, 'printf "PRIVATE_FILE=%s/data\nPRIVATE_TOKEN=secret-resource-test\n" "$FASTGATE_DIR" > "$FASTGATE_ENV"']
stop: []
"#;

fn with_fixture(service: &str, check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let tools = tempfile::tempdir().unwrap();
    let log = tools.path().join("log");
    let p = project(service, &log);
    container_memory(&p, LIGHT_SERVICE);
    let runtime = common::fixture::runtime();
    let scratch = common::scratch_runtime(runtime.path());
    let env = [
        ("MISE_OFFLINE", "1"),
        ("FASTGATE_PRIVATE_QUEUE", runtime.path().to_str().unwrap()),
        ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
    ];
    check(&p, &log, &env);
}

#[test]
fn workers_get_private_files_and_a_hit_starts_nothing() {
    // The words of its stop say nothing of a kill, so they change nothing.
    let stop = "stop:\n  - run: [sh, -c, 'echo done']\n";
    let recipe = format!("memory: 64MiB\n{}", PRIVATE.replace("stop: []\n", stop));
    with_fixture(&recipe, |p, log, env| {
        let both = ["run", "a", "b", "--json"];
        let (first, out) = p.json(&both, env);
        assert!(out.status.success(), "{first:#} {}", stderr(&out));
        assert!(!first.to_string().contains("secret-resource-test"));
        let paths = fs::read_to_string(log).unwrap();
        let files: Vec<_> = paths.lines().collect();
        assert_eq!(files.len(), 2);
        assert_ne!(files[0], files[1]);
        assert!(files.iter().all(|f| !Path::new(f).exists()));
        let (second, out) = p.json(&both, env);
        assert!(out.status.success(), "{second:#}");
        common::assert_reused(&second, &["a", "b"]);
        assert_eq!(fs::read_to_string(log).unwrap(), paths);
    });
}

#[test]
fn invalid_exports_and_failed_readiness_never_start_the_consumer() {
    for text in [
        PRIVATE.replace("PRIVATE_TOKEN=secret-resource-test", "PATH=override"),
        PRIVATE.replace("printf \"PRIVATE_FILE", "false && printf \"PRIVATE_FILE"),
    ] {
        with_fixture(&text, |p, log, env| {
            let (doc, out) = p.json(&["run", "a", "--json"], env);
            assert!(!out.status.success() && !log.exists(), "{doc}");
            assert!(!doc.to_string().contains("secret-resource-test"), "{doc}");
        });
    }
}

#[test]
fn dynamic_placeholders_never_enter_shell_source() {
    let text = PRIVATE.replace("test \"$VERSION\"", "test \"{identity}\"");
    with_fixture(&text, |p, log, env| {
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(!out.status.success() && !log.exists(), "{doc}");
    });
}

const SERVER: &str = r#"inputs: []
start:
  - run: [mkfifo, "{dir}/startup"]
  - run: [sh, -c, 'touch "$FASTGATE_DIR/data" && echo "$$" > "$FASTGATE_DIR/startup" && exec python3 -c "import signal; signal.pause()"']
    background: true
ready:
  - run: [sh, -c, 'read pid < "$FASTGATE_DIR/startup" && printf "SERVICE_PID=%s\nPRIVATE_FILE=%s/data\nPRIVATE_TOKEN=token\n" "$pid" "$FASTGATE_DIR" > "$FASTGATE_ENV"']
stop: []
"#;

#[test]
fn supervised_worker_stays_live_only_until_its_borrower_exits() {
    with_fixture(SERVER, |p, log, env| {
        fs::write(
            p.dir.path().join("client.sh"),
            r#"set -eu
kill -0 "$SERVICE_PID"
echo "$SERVICE_PID" >> "$LOG"
"#,
        )
        .unwrap();
        common::commit(p.dir.path(), "observe owner");
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let pid = fs::read_to_string(log).unwrap();
        assert!(!Path::new("/proc").join(pid.trim()).exists());
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        common::assert_reused(&doc, &["a"]);
        assert_eq!(fs::read_to_string(log).unwrap(), pid);
    });
}

mod cancellation;
mod native;
mod review;

#[cfg(target_os = "linux")]
mod shared;

#[cfg(target_os = "linux")]
mod copies;

#[cfg(target_os = "linux")]
mod warm;

#[cfg(target_os = "linux")]
mod killed;

#[cfg(target_os = "linux")]
mod said;

#[cfg(target_os = "linux")]
mod service;

#[cfg(target_os = "linux")]
mod full_disk;
