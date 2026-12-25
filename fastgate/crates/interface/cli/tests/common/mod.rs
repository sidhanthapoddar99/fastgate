//! Runs the built binary in a sample project with two commits on `main` and a small
//! fastgate.toml. The fixture gives it its own HOME, FASTGATE_HOME, queue runtime, and
//! runner scratch directory.

#![allow(dead_code)]

mod boundaries;
pub(crate) use boundaries::{bounded, machine_of, project_text, write_project, write_test_project};
pub(crate) mod build_notes;
pub(crate) mod busy;
pub(crate) mod cargo;
mod examples;
pub(crate) mod fixture;
pub(crate) mod go_seed;
mod history;
pub(crate) mod interrupt;
pub(crate) mod io_host;
pub(crate) mod looks;
pub(crate) mod manager;
pub(crate) mod recorder;
mod run_graph;
pub(crate) mod sample_repo;
mod scripts;
mod step_logs;
pub(crate) mod terminal;
pub(crate) mod tools;

use serde_json::Value;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// The files of the passes stored in the fastgate home `home`.
pub(crate) fn passes(home: &Path) -> Vec<PathBuf> {
    let mut folders = vec![home.join("cache")];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if entry.file_type().unwrap().is_dir() {
                // The marks have the names of passes.
                folders.extend((name != "marks").then(|| entry.path()));
            } else if name.to_string_lossy().starts_with("pass-") {
                found.push(entry.path());
            }
        }
    }
    found
}

pub(crate) fn product_version() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../VERSION"))
        .expect("the checkout product version")
        .trim_end()
        .to_owned()
}

/// Writes the file `name` below `root`, and the folders above it.
#[track_caller]
pub(crate) fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("fixture folder");
    match path.ends_with("fastgate.toml") {
        true => write_test_project(path, text).expect("fixture project"),
        false => std::fs::write(path, text).expect("fixture file"),
    }
}

/// Writes the executable file `path`. A shell of its own writes it, because a child that another
/// test thread forks holds every file this process has open for writing until it starts its
/// program, and the kernel refuses to run a file open for writing ("Text file busy"). Renaming the
/// file would not help, because the child holds the same file under its new name.
#[track_caller]
pub(crate) fn write_script(path: &Path, text: &str) {
    use std::io::Write;
    let mut shell = std::process::Command::new("sh")
        .args(["-c", "umask 077 && cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("a shell writes the fixture script");
    let mut input = shell.stdin.take().expect("the shell's input");
    input.write_all(text.as_bytes()).expect("fixture script");
    drop(input);
    let wrote = shell.wait().expect("the shell ends");
    assert!(
        wrote.success(),
        "fixture script {}: {wrote}",
        path.display()
    );
}

/// Checks `doc` against the schema `fastgate schema <path>` prints.
#[track_caller]
pub(crate) fn conforms(s: &Sample, path: &[&str], doc: &Value) {
    let (schema, out) = s.json(&[&["schema"], path].concat());
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let v = jsonschema::validator_for(&schema["schema"]).expect("a valid schema");
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{path:?}: {errors:?}\n{doc:#}");
}

/// Plan the fixture's shares against 16 threads, regardless of the CI worker's CPU count.
pub(crate) const FIXED_QUEUE: (&str, &str) = ("FG_TEST_FIXED_QUEUE_CAPACITY", "1");

/// Gives a process that is left running half a second in place of ten, for a test that does not look
/// at the length of the wait.
#[cfg(unix)]
pub(crate) const SHORT_RETIREMENT: (&str, &str) = ("FG_TEST_SHORT_RETIREMENT", "1");

#[cfg(target_os = "linux")]
pub(crate) use crate::limits::RUN_MEMORY;
pub(crate) use crate::limits::{ADMISSION_TIMEOUT, LIGHT_JOBS, NATIVE_MEMORY, fixture_admission};
/// Takes the portable worker link: the report in a temporary file and each worker's events in an
/// append-only file, as on every platform but Linux.
pub(crate) const PORTABLE_LINK: (&str, &str) = ("FG_TEST_LINK", "portable");

/// Headroom for the launcher and a small payload in tests of unrelated behavior.
pub(crate) const EXEC_FIXTURE_MEMORY: &str = "32MiB";

pub(crate) struct Sample {
    pub dir: tempfile::TempDir,
    pub home: tempfile::TempDir,
    pub views: tempfile::TempDir,
    runtime: tempfile::TempDir,
}

impl Drop for Sample {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let text = step_logs::captured(self.home.path());
            if !text.is_empty() {
                eprint!("{text}");
            }
        }
        let queue_root = self.runtime.path().join("fastgate/queue");
        if queue_root.is_dir()
            && let Ok(store) = fastgate_queue::store::Store::at(&queue_root)
            && let Ok(scan) = store.scan()
        {
            for live in scan.leases {
                if let Ok(Some(record)) = store.launch_record(live.lease.run()) {
                    record.stop_verified_slice();
                }
            }
        }
    }
}

impl Sample {
    pub(crate) fn new() -> Self {
        Self::with_home(Self::tmp_home())
    }

    /// A private project folder and home for commands that do not use Git.
    pub(crate) fn without_repo(config: &str) -> Self {
        let dir = tempfile::tempdir_in("/dev/shm").expect("project without Git");
        let home = Self::tmp_home();
        let views = Self::tmp_home();
        let sample = Self::private_paths(dir, home, views);
        fixture::configure_home(&sample.home.path().join("fastgate"));
        crate::common::write_test_project(
            sample.dir.path().join("fastgate.toml"),
            format!("[project]\nid = \"fixture\"\n{}", bounded(config)),
        )
        .expect("a project with an explicit identity");
        sample
    }

    pub(crate) fn command_without_repo() -> Self {
        Self::without_repo(sample_repo::CONFIG)
    }

    pub(crate) fn without_home() -> Self {
        Self::at(tempfile::tempdir().expect("temp"), Self::tmp_home())
    }

    /// A sample on the disk that holds the build, never among the sources: a check that reads the
    /// tree beside the tests would meet its files.
    pub(crate) fn on_disk() -> Self {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(base).expect("fixture parent");
        Self::on_disk_at(base)
    }

    pub(crate) fn on_disk_at(parent: &std::path::Path) -> Self {
        let dir = tempfile::tempdir_in(parent).unwrap();
        let sample = Self::at(dir, Self::tmp_home());
        fixture::configure_home(&sample.home.path().join("fastgate"));
        sample
    }

    pub(crate) fn with_home(home: tempfile::TempDir) -> Self {
        Self::with_home_and_checkout_in(home, &std::env::temp_dir())
    }

    pub(crate) fn with_home_and_checkout_in(home: tempfile::TempDir, parent: &Path) -> Self {
        let sample = Self::at(tempfile::tempdir_in(parent).expect("temp"), home);
        fixture::configure_home(&sample.home.path().join("fastgate"));
        sample
    }

    pub(crate) fn in_target_dir() -> Self {
        Self::in_target_folder(Path::new(env!("CARGO_TARGET_TMPDIR")))
    }

    /// A slot-local sample whose checkout sits in `parent`. Its other folders stay in the shared
    /// fixture folder, so `parent` changes only when the caller adds to it.
    pub(crate) fn in_target_folder(parent: &Path) -> Self {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(base).expect("fixture parent");
        let temporary = |dir| tempfile::tempdir_in(dir).expect("slot-local fixture directory");
        let sample = Self::initialize(temporary(parent), Self::tmp_home(), temporary(base));
        fixture::configure_home(&sample.home.path().join("fastgate"));
        sample
    }

    fn tmp_home() -> tempfile::TempDir {
        tempfile::tempdir_in("/dev/shm").expect("tmpfs fixture home")
    }

    fn at(dir: tempfile::TempDir, home: tempfile::TempDir) -> Self {
        let views = tempfile::tempdir_in("/tmp").expect("fixture source mounts");
        Self::initialize(dir, home, views)
    }

    fn initialize(
        dir: tempfile::TempDir,
        home: tempfile::TempDir,
        views: tempfile::TempDir,
    ) -> Self {
        let sample = Self::private_paths(dir, home, views);
        sample_repo::populate(sample.dir.path());
        let config = sample.dir.path().join("fastgate.toml");
        boundaries::written_from(&config, sample_repo::CONFIG);
        sample
    }

    fn private_paths(
        dir: tempfile::TempDir,
        home: tempfile::TempDir,
        views: tempfile::TempDir,
    ) -> Self {
        // The checkout and cache home may need a real disk. The private
        // queue and its scratch must stay on tmpfs across all invocations.
        Self {
            dir,
            home,
            views,
            runtime: fixture::runtime(),
        }
    }

    /// The sample's own `XDG_RUNTIME_DIR`, where its machine queue lives.
    pub(crate) fn runtime(&self) -> std::path::PathBuf {
        self.runtime.path().to_owned()
    }

    pub(crate) fn scratch(&self) -> PathBuf {
        scratch_runtime(self.runtime.path()).join("fastgate/scratch")
    }

    pub(crate) fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    pub(crate) fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.run_in(self.dir.path(), args, env)
    }

    pub(crate) fn command(&self) -> Command {
        self.command_of(Path::new(env!("CARGO_BIN_EXE_fastgate")))
    }

    /// `program` with the environment that the sample gives fastgate.
    pub(crate) fn command_of(&self, program: &Path) -> Command {
        let mut cmd = command(program, self.home.path(), self.runtime.path());
        cmd.current_dir(self.dir.path())
            .env("FASTGATE_HOME", self.home.path().join("fastgate"))
            .env("FG_TEST_VIEW_RUNTIME", self.views.path())
            .envs(boundaries::machine_of(self.dir.path()));
        cmd
    }

    /// Writes the file `name` of the project, and the folders above it.
    #[track_caller]
    pub(crate) fn write(&self, name: &str, text: &str) {
        write(self.dir.path(), name, text);
    }

    /// fastgate with this process's environment and tools, and with the sample's one queue and
    /// scratch folder, so a run can match the passes that an earlier one stored.
    pub(crate) fn kept_command(&self) -> Command {
        let home = self.home.path().join("fastgate");
        fixture::command_in(self.dir.path(), &home, &self.runtime())
    }

    pub(crate) fn queue_entries(&self, folder: &str) -> impl Iterator<Item = std::fs::DirEntry> {
        std::fs::read_dir(self.runtime().join("fastgate/queue/v5").join(folder))
            .into_iter()
            .flatten()
            .flatten()
    }

    /// The ID of the one run that holds a lease. The claims of its workers lie beside the lease, and
    /// keep nothing free.
    pub(crate) fn running_lease(&self) -> String {
        let lease = self.queue_entries("leases").find_map(|entry| {
            let lease: Value = serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            let run = lease["run"].as_str().filter(|_| lease["kept"].is_object());
            run.map(str::to_owned)
        });
        lease.expect("the run's lease")
    }

    /// Sets one limit that `run` keeps free on the sample's machine, such as `floor`, and gives the
    /// one before. A limit over all memory makes the machine short until it is set back.
    pub(crate) fn keep_free(&self, run: &str, limit: &str, bytes: u64) -> u64 {
        let mut before = Value::Null;
        self.change_lease(run, |lease| {
            before = std::mem::replace(&mut lease["kept"][limit], Value::from(bytes));
        });
        before.as_u64().expect("a limit in bytes")
    }

    /// Changes what the lease of `run` says, while the run holds it.
    pub(crate) fn change_lease(&self, run: &str, change: impl FnOnce(&mut Value)) {
        let root = self.runtime().join("fastgate/queue/v5");
        let store = fastgate_queue::Store::at(root.parent().expect("queue")).expect("store");
        let admission = store.admission().expect("admission lock");
        let path = root.join(format!("leases/{run}.json"));
        let mut lease: Value =
            serde_json::from_slice(&std::fs::read(&path).expect("lease")).expect("JSON");
        change(&mut lease);
        // The run reads its lease all the time, so the file is replaced and never cut short.
        let text = serde_json::to_vec(&lease).expect("encoded lease");
        let _ = fastgate_base::fs::atomic::write(&path, &text).expect("change fixture limit");
        admission.release().expect("release admission");
    }

    /// Observe the fixture's private lease before starting a producer deadline.
    pub(crate) fn await_admission(&self, child: &mut Child) -> Instant {
        let suffix = format!("-{}.json", child.id());
        loop {
            if self
                .queue_entries("leases")
                .any(|entry| entry.file_name().to_string_lossy().ends_with(&suffix))
            {
                return Instant::now();
            }
            if let Some(status) = child.try_wait().expect("fixture status") {
                panic!("fixture exited with {status} before admission");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn timed_run(&self, args: &[&str], env: &[(&str, &str)]) -> (Output, Duration) {
        let mut child = self
            .command()
            .args(args)
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("fixture starts");
        let admitted = self.await_admission(&mut child);
        (
            child.wait_with_output().expect("fixture ends"),
            admitted.elapsed(),
        )
    }

    /// Runs in `dir`, which may be a folder below the project, with this sample's homes.
    pub(crate) fn run_in(&self, dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command()
            .current_dir(dir)
            .args(args)
            .envs(env.iter().copied())
            .output()
            .expect("the binary runs")
    }

    /// Runs with `--json` added and parses stdout as one document.
    pub(crate) fn json(&self, args: &[&str]) -> (Value, Output) {
        self.json_env(args, &[])
    }

    pub(crate) fn json_env(&self, args: &[&str], env: &[(&str, &str)]) -> (Value, Output) {
        let mut all: Vec<&str> = args.to_vec();
        all.push("--json");
        let out = self.run_env(&all, env);
        let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{all:?} printed no JSON document ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        (doc, out)
    }

    /// Keep the test runner's own inherited descriptors in the runner, not in the sample.
    pub(crate) fn json_with_closed_inheritance(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> (Value, Output) {
        self.json_with_umask(args, env, -1)
    }

    pub(crate) fn json_with_umask(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        umask: i32,
    ) -> (Value, Output) {
        let fixture = self.command();
        let output = Command::new("/usr/bin/python3")
            .current_dir(self.dir.path())
            .env_clear()
            .envs(
                fixture
                    .get_envs()
                    .filter_map(|(name, value)| Some((name, value?))),
            )
            .envs(env.iter().copied())
            .args([
                "-c",
                "import subprocess, sys; sys.exit(subprocess.call(sys.argv[2:], close_fds=True, umask=int(sys.argv[1])))",
            ])
            .arg(umask.to_string())
            .arg(fixture.get_program())
            .args(args)
            .arg("--json")
            .output()
            .expect("run the sample with its own descriptors");
        let doc = serde_json::from_slice(&output.stdout).unwrap_or_else(|why| {
            panic!(
                "{args:?} printed no JSON document ({why}): {}",
                stdout(&output)
            )
        });
        (doc, output)
    }
}

/// The built binary in `dir` with the fixture home and runtime, and the supplied variables.
pub(crate) fn fastgate(dir: &Path, home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    fastgate_at(
        Path::new(env!("CARGO_BIN_EXE_fastgate")),
        (dir, home),
        args,
        env,
    )
}

/// As [`fastgate`], with a copy of the binary at `program`, for a command that replaces it.
pub(crate) fn fastgate_at(
    program: &Path,
    (dir, home): (&Path, &Path),
    args: &[&str],
    env: &[(&str, &str)],
) -> Output {
    let runtime = fixture::runtime();
    command(program, home, runtime.path())
        .args(args)
        .current_dir(dir)
        .envs(boundaries::machine_of(dir))
        .envs(env.iter().copied())
        .output()
        .expect("the binary runs")
}

fn command(program: &Path, home: &Path, runtime: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("FASTGATE_PRIVATE_QUEUE", runtime)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("FG_TEST_RUNTIME", scratch_runtime(runtime))
        .envs(guard_env())
        .envs(NO_NETWORK);
    fixture_admission(&mut cmd);
    cmd
}

/// Where the toolchains of this machine are. A sample has a home of its own, so a test that builds
/// with the real Cargo passes this on as `RUSTUP_HOME`.
pub(crate) fn host_rustup_home() -> String {
    std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".rustup")))
        .expect("host RUSTUP_HOME or HOME")
        .to_string_lossy()
        .into_owned()
}

/// Scratch survives a change of login within one fixture and is private to that fixture.
pub(crate) fn scratch_runtime(base: &Path) -> PathBuf {
    let runtime = base.join("runtime");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&runtime)
        .expect("fixture runtime");
    runtime
}

/// A proxy that nothing serves, so no test ever fetches a tool from the network.
pub(crate) const NO_NETWORK: [(&str, &str); 2] = [
    ("https_proxy", "http://127.0.0.1:9"),
    ("ALL_PROXY", "http://127.0.0.1:9"),
];

/// What the memory guard needs from the caller's environment: the variables that reach the user
/// systemd manager, and `FASTGATE_GUARD`, which a machine with no user systemd sets to `off`.
fn guard_env() -> Vec<(&'static str, std::ffi::OsString)> {
    [
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "FASTGATE_GUARD",
    ]
    .into_iter()
    .filter_map(|k| std::env::var_os(k).map(|v| (k, v)))
    .collect()
}

/// Whether this machine's tests run with the guard turned off.
pub(crate) fn guard_off() -> bool {
    std::env::var("FASTGATE_GUARD").is_ok_and(|v| v == "off")
}

/// Runs git in `dir` with a cleared environment: no inherited `GIT_DIR`, `GIT_WORK_TREE`,
/// `GIT_INDEX_FILE` or any other variable, as a git hook would pass, no system or global config, and
/// a home of its own. So a fixture can never write into the repository the tests run from.
pub(crate) fn git(dir: &Path, args: &[&str]) {
    let ok = git_command(dir, args).status().expect("git runs").success();
    assert!(ok, "git {args:?} failed");
}

/// Commits every change below `root`.
pub(crate) fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", message]);
}

pub(crate) fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut command = fastgate_base::test_git::command(dir);
    command.args(args);
    command
}

pub(crate) fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("utf-8 stdout")
}

/// The one JSON document that a finished command printed, and its exit code.
#[track_caller]
pub(crate) fn document(out: &Output) -> (Value, i32) {
    let doc = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|why| panic!("{why}\n{}\n{}", stdout(out), stderr(out)));
    (doc, code(out))
}

/// A timed-out case counts as a failure unless the run could not judge
/// it under machine pressure. Return whether this one case was unjudged.
#[track_caller]
pub(crate) fn assert_timeout(doc: &Value, exit: i32, name: &str) -> bool {
    let case = doc["failures"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["case"] == name)
        .unwrap_or_else(|| panic!("missing timeout for {name}: {doc}"));
    assert_eq!(case["why"], "timed_out", "{doc}");
    let (expected, diagnostic) = match case["status"].as_str() {
        Some("failed") => (1, "FG6010"),
        Some("unjudged") => {
            assert_eq!(doc["machine"]["over_full"], true, "{doc}");
            (3, "FG6023")
        }
        _ => panic!("the stopped case has no timeout verdict: {doc}"),
    };
    let unjudged = expected == 3;
    assert_eq!(exit, expected, "{doc}");
    assert_eq!(doc["cases"]["unjudged"], u64::from(unjudged), "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["code"] == diagnostic && row["severity"] == "error"),
        "{doc}"
    );
    unjudged
}

/// The row of the target `name` in a run's report.
#[track_caller]
pub(crate) fn target<'a>(doc: &'a Value, name: &str) -> &'a Value {
    doc["targets"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == name))
        .unwrap_or_else(|| panic!("no row for {name}: {doc}"))
}

/// Checks that the run `out` started the step `step`, that the step failed and blocked the target
/// `target` (FG6025), and that no stored pass answered for it.
#[track_caller]
pub(crate) fn assert_step_blocked(out: &Output, step: &str, target_name: &str) -> Value {
    let doc = assert_json_exit(out, 3);
    let steps = doc["steps"].as_array().cloned().unwrap_or_default();
    let ran = steps
        .iter()
        .any(|s| s["name"] == step && s["passed"] == false);
    assert!(ran, "the step `{step}` ran and failed: {doc}");
    assert!(doc["diagnostics"].to_string().contains("FG6025"), "{doc}");
    let row = target(&doc, target_name);
    assert_eq!(row["status"], "not_run", "{doc}");
    assert!(row["reused"].is_null(), "no stored pass answered: {doc}");
    doc
}

/// Checks that each of the targets `names` reused a stored pass in the run that `doc` reports.
#[track_caller]
pub(crate) fn assert_reused(doc: &Value, names: &[&str]) {
    for name in names {
        let row = target(doc, name);
        assert_eq!(row["cache"]["state"], "reused", "{name}: {doc}");
        assert!(row["reused"]["origin"].is_string(), "{name}: {doc}");
    }
}

/// The target `name` ran again because `part` of its key changed. Another part often holds the same
/// change, and would hide that this one no longer does.
#[track_caller]
pub(crate) fn assert_moved(doc: &Value, name: &str, part: &str) {
    let changed = target(doc, name)["cache"]["changed"].as_array();
    let moved = changed.is_some_and(|parts| parts.iter().any(|it| it == part));
    assert!(moved, "{name}: `{part}` of the key is as it was: {doc}");
}

#[track_caller]
pub(crate) fn assert_json_exit(out: &Output, expected: i32) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(expected), "{stdout}\n{stderr}");
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|error| panic!("expected one JSON document ({error})\n{stdout}\n{stderr}"))
}

pub(crate) fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("utf-8 stderr")
}

pub(crate) fn code(out: &Output) -> i32 {
    out.status.code().expect("an exit code, not a signal")
}

/// The catalog `fastgate help --json` prints.
pub(crate) fn catalog() -> Value {
    let (doc, out) = Sample::without_repo("").json(&["help"]);
    assert_eq!(code(&out), 0);
    doc["catalog"].clone()
}

/// Splits `NAME=value … fastgate <args>` into the variables and the arguments after `fastgate`.
pub(crate) fn split(line: &str) -> (Vec<(&str, &str)>, Vec<&str>) {
    let mut words = line.split(' ');
    let mut env = Vec::new();
    for w in words.by_ref() {
        if w == "fastgate" {
            break;
        }
        let (name, value) = w
            .split_once('=')
            .unwrap_or_else(|| panic!("`{line}`: `{w}` is neither NAME=value nor fastgate"));
        env.push((name, value));
    }
    (env, words.collect())
}

impl Sample {
    /// Runs a documented command line, such as `FASTGATE_HOME= fastgate home status`.
    pub(crate) fn run_line(&self, line: &str) -> Output {
        let (env, args) = split(line);
        self.run_env(&args, &env)
    }

    /// Checks that `line`, a next step or a related command, holds no placeholder and, when it is a
    /// fastgate command, runs in this sample without a usage error or a crash. Running it is the
    /// only way to know the real parser and the command accept it.
    pub(crate) fn assert_runs(&self, line: &str, what: &str) {
        assert!(
            !line.contains(['<', '>', '|', ';', '&']),
            "{what}: `{line}` is not a command line a shell runs as it stands"
        );
        if !line.starts_with("fastgate ") && !line.contains(" fastgate ") {
            return;
        }
        let out = self.run_line(line);
        let c = code(&out);
        assert!(
            c != 2 && c != 70,
            "{what}: `{line}` exits {c}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// The file that a command by this name runs, as the system names a process's program: `dash` for
/// `sh` on some systems.
pub(crate) fn program(name: &str) -> String {
    let path = std::env::var_os("PATH").expect("PATH");
    let found = std::env::split_paths(&path).find_map(|dir| dir.join(name).canonicalize().ok());
    let file = found.as_deref().and_then(Path::file_name).expect(name);
    file.to_str().expect("UTF-8").to_owned()
}

/// The files below `root` that hold `text`.
pub(crate) fn files_with(root: &Path, text: &str) -> Vec<PathBuf> {
    let files = std::fs::read_dir(root).into_iter().flatten().flatten();
    let holds = |path: &Path| {
        let bytes = std::fs::read(path).unwrap_or_default();
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    };
    let below = |path: PathBuf| match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => files_with(&path, text),
        Ok(meta) if meta.is_file() && holds(&path) => vec![path],
        _ => Vec::new(),
    };
    files.flat_map(|entry| below(entry.path())).collect()
}

pub(crate) fn alive(pid: i32) -> bool {
    use fastgate_base::proc::{Stat, stat_path};
    std::fs::read_to_string(stat_path(pid))
        .is_ok_and(|s| Stat::parse(&s).is_none_or(|stat| stat.state() != Some("Z")))
}

/// Kills a process the test started, whatever the run did with it.
pub(crate) fn tidy(pid: i32) {
    let _ = Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status();
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    fastgate_base::hex::encode(Sha256::digest(bytes))
}
