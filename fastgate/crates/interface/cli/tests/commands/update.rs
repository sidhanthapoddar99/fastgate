//! `fastgate update` on an installed copy of the program, from releases in a folder, and the runs
//! that never look for a newer release. No test asks the network.

use crate::common::terminal::{pair, read_screen};
use crate::common::{Sample, code, conforms, digest, product_version, stderr, stdout};
use crate::common::{write, write_script};
use fastgate_base::starter::Starter;
use fastgate_diag::{Code, codes::cli as codes};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub(super) const RELEASES: &str = "FASTGATE_RELEASES";

/// The version in use with its last number raised by `by`.
pub(super) fn later(by: u64) -> String {
    let have = product_version();
    let (rest, patch) = have.rsplit_once('.').expect("three numbers");
    let patch: u64 = patch.parse().expect("a number");
    format!("{rest}.{}", patch + by)
}

fn archive() -> String {
    format!(
        "fastgate-{}-unknown-linux-gnu.tar.gz",
        std::env::consts::ARCH
    )
}

/// A folder laid out as GitHub's releases.
pub(super) struct Releases {
    dir: tempfile::TempDir,
    listed: Vec<String>,
}

impl Releases {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        Self {
            dir,
            listed: Vec::new(),
        }
    }

    pub(super) fn with(version: &str) -> Self {
        let mut releases = Self::new();
        releases.add(version, version);
        releases
    }

    pub(super) fn source(&self) -> String {
        format!("file://{}", self.dir.path().display())
    }

    /// The release `version`, whose program says that it is `says`.
    fn add(&mut self, version: &str, says: &str) {
        let work = tempfile::tempdir().expect("a folder");
        let script = format!("#!/bin/sh\necho 'fastgate {says}'\n");
        write_script(&work.path().join("fastgate"), &script);
        let folder = self.dir.path().join(format!("download/v{version}"));
        std::fs::create_dir_all(&folder).expect("the release's folder");
        let packed = folder.join(archive());
        let tar = Command::new("tar")
            .arg("-czf")
            .arg(&packed)
            .arg("-C")
            .arg(work.path())
            .arg("fastgate")
            .status();
        assert!(tar.expect("tar starts").success());
        let sum = digest(&std::fs::read(&packed).expect("the archive"));
        self.names(version, &sum, &archive());
        self.list(version);
    }

    /// A release whose files are all for other systems.
    fn add_for_others(&mut self, version: &str) {
        self.names(version, &"ab".repeat(32), "fastgate-other.tar.gz");
        self.list(version);
    }

    /// Writes the release's SHA256SUMS, which names one file.
    fn names(&self, version: &str, sum: &str, file: &str) {
        let sums = format!("download/v{version}/SHA256SUMS");
        write(self.dir.path(), &sums, &format!("{sum}  {file}\n"));
    }

    fn list(&mut self, version: &str) {
        self.listed.push(version.to_owned());
        let one =
            |v: &String| json!({"tag_name": format!("v{v}"), "draft": false, "prerelease": false});
        let list: Vec<Value> = self.listed.iter().map(one).collect();
        write(self.dir.path(), "list.json", &Value::from(list).to_string());
    }
}

/// The program copied into a folder of its own, as the installer puts it.
pub(super) fn copied() -> (tempfile::TempDir, PathBuf) {
    let bin = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a folder");
    let program = bin.path().join("fastgate");
    // A copy made in this process could stay open for writing in a command that another test
    // starts meanwhile, and the system starts no such file.
    let copied = Command::new("cp")
        .args([Path::new(env!("CARGO_BIN_EXE_fastgate")), &program])
        .status();
    assert!(copied.expect("cp starts").success());
    (bin, program)
}

/// A copy of the program and an account that uses it.
struct Installed {
    sample: Sample,
    bin: tempfile::TempDir,
    program: PathBuf,
}

impl Installed {
    fn new() -> Self {
        Self::of(Sample::new())
    }

    fn of(sample: Sample) -> Self {
        let (bin, program) = copied();
        Self {
            sample,
            bin,
            program,
        }
    }

    fn run(&self, args: &[&str], releases: Option<&Releases>) -> Output {
        let ours = self.sample.command();
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .current_dir(self.sample.dir.path())
            .env_clear()
            .envs(ours.get_envs().filter_map(|(k, v)| Some((k, v?))));
        if let Some(releases) = releases {
            command.env(RELEASES, releases.source());
        }
        command.output().expect("the program starts")
    }

    /// The document of `fastgate update` with `args`, which must match its schema, and its exit.
    #[track_caller]
    fn update(&self, args: &[&str], releases: Option<&Releases>) -> (Value, i32) {
        let out = self.run(&[&["update", "--json"], args].concat(), releases);
        let doc = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}\n{}\n{}", stdout(&out), stderr(&out)));
        conforms(&self.sample, &["update"], &doc);
        (doc, code(&out))
    }

    #[track_caller]
    fn refuses(&self, args: &[&str], releases: Option<&Releases>, why: &Code) {
        let (doc, exit) = self.update(args, releases);
        assert_eq!(exit, 3, "{doc:#}");
        assert_eq!(doc["diagnostics"][0]["code"], why.id, "{doc:#}");
        self.is_as_installed();
    }

    /// The program is the one installed, byte for byte, and nothing lies beside it.
    #[track_caller]
    fn is_as_installed(&self) {
        let read = |path: &Path| std::fs::read(path).expect("a program");
        let same = read(&self.program) == read(Path::new(env!("CARGO_BIN_EXE_fastgate")));
        assert!(same, "the program changed");
        self.is_alone();
    }

    #[track_caller]
    fn is_alone(&self) {
        let names: Vec<_> = std::fs::read_dir(self.bin.path())
            .expect("the folder")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert_eq!(names, ["fastgate"]);
    }

    fn says(&self) -> String {
        stdout(&self.run(&["--version"], None))
    }
}

/// Sets the home up, as a first run does.
#[track_caller]
fn set_up(s: &Sample) {
    let out = s.run(&["run", "all.t"]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
}

fn record(s: &Sample) -> PathBuf {
    s.home.path().join("fastgate/update.json")
}

#[test]
fn check_names_the_newer_release_and_changes_nothing() {
    let (t, new) = (Installed::new(), later(1));
    set_up(&t.sample);
    let releases = Releases::with(&new);
    let (doc, exit) = t.update(&["--check"], Some(&releases));
    assert_eq!(exit, 0, "{doc:#}");
    let program = t.program.canonicalize().expect("the program");
    assert_eq!(
        doc["update"],
        json!({
            "result": "available",
            "have": product_version(),
            "newest": new,
            "installed": null,
            "program": program,
            "replaced": false,
            "passed_over": null,
            "download": null,
        })
    );
    t.is_as_installed();
    let kept = std::fs::read(record(&t.sample)).expect("the look is kept");
    let kept: Value = serde_json::from_slice(&kept).expect("JSON");
    assert_eq!(kept["newest"], *new);
    let out = t.run(&["update", "--check"], Some(&releases));
    assert_eq!(stdout(&out).trim_end(), is_out(&new));
}

#[test]
fn a_look_before_the_first_run_does_not_stop_that_run() {
    let t = Installed::new();
    std::fs::create_dir_all(record(&t.sample).parent().expect("the home")).expect("made");
    let (doc, exit) = t.update(&["--check"], Some(&Releases::with(&later(1))));
    assert_eq!(exit, 0, "{doc:#}");
    assert!(!record(&t.sample).exists(), "the home is not set up yet");
    set_up(&t.sample);
}

#[test]
fn an_update_replaces_the_program_and_leaves_no_work_folder() {
    let (t, new) = (Installed::new(), later(1));
    let (doc, exit) = t.update(&[], Some(&Releases::with(&new)));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["update"]["result"], "installed");
    assert_eq!(doc["update"]["installed"], *new);
    assert_eq!(doc["update"]["have"], *product_version());
    assert_eq!(t.says(), format!("fastgate {new}\n"));
    t.is_alone();
}

#[test]
fn a_download_that_is_not_the_release_leaves_the_old_program() {
    let (t, new) = (Installed::new(), later(1));
    let mut releases = Releases::with(&new);
    releases.names(&new, &"ab".repeat(32), &archive());
    t.refuses(&[], Some(&releases), &codes::UPDATE_MISMATCH);
    releases.add(&new, &later(2));
    t.refuses(&[], Some(&releases), &codes::UPDATE_MISMATCH);
}

#[test]
fn an_older_release_is_installed_only_by_its_version_which_keeps_no_look() {
    let t = Installed::new();
    set_up(&t.sample);
    let releases = Releases::with("0.0.1");
    let (doc, exit) = t.update(&[], Some(&releases));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["update"]["result"], "current");
    assert_eq!(doc["update"]["newest"], "0.0.1");
    t.is_as_installed();
    std::fs::remove_file(record(&t.sample)).expect("the look was kept");
    let (doc, exit) = t.update(&["0.0.1"], Some(&releases));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["update"]["result"], "installed");
    assert_eq!(doc["update"]["installed"], "0.0.1");
    assert!(!record(&t.sample).exists(), "a named version is no look");
    assert_eq!(t.says(), "fastgate 0.0.1\n");
    t.is_alone();
}

#[test]
fn the_same_version_is_current_however_it_is_asked_for() {
    let (t, have) = (Installed::new(), product_version());
    let releases = Releases::with(&have);
    for args in [&[][..], &["--check"], &[&have]] {
        let (doc, exit) = t.update(args, Some(&releases));
        assert_eq!(exit, 0, "{args:?}: {doc:#}");
        assert_eq!(doc["update"]["result"], "current", "{args:?}");
        assert_eq!(doc["update"]["installed"], Value::Null, "{args:?}");
    }
    t.is_as_installed();
}

#[test]
fn a_release_without_this_system_is_passed_over_and_a_missing_one_is_refused() {
    let (t, new, newest) = (Installed::new(), later(1), later(2));
    let mut releases = Releases::with(&new);
    releases.add_for_others(&newest);
    let (doc, exit) = t.update(&["--check"], Some(&releases));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["update"]["newest"], *new);
    assert_eq!(doc["update"]["passed_over"], *newest);
    for version in [newest, later(3)] {
        t.refuses(&[&version], Some(&releases), &codes::UPDATE_NO_RELEASE);
    }
}

#[test]
fn a_mise_installed_program_is_not_replaced_and_names_mise_upgrade() {
    let sample = Sample::new();
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a folder");
    let tool = root
        .path()
        .join("mise/installs/github-sidhanthapoddar99-fastgate");
    let ver_dir = tool.join(product_version());
    std::fs::create_dir_all(&ver_dir).expect("mise layout");
    std::fs::write(tool.join(".mise.backend.toml"), "backend = \"github\"\n").expect("marker");
    let program = ver_dir.join("fastgate");
    let copied = Command::new("cp")
        .args([Path::new(env!("CARGO_BIN_EXE_fastgate")), &program])
        .status();
    assert!(copied.expect("cp starts").success());
    let t = Installed {
        sample,
        bin: root,
        program,
    };
    let new = later(1);
    let releases = Releases::with(&new);

    let (doc, exit) = t.update(&[], Some(&releases));
    assert_eq!(exit, 3, "{doc:#}");
    assert_eq!(
        doc["diagnostics"][0]["code"],
        codes::UPDATE_NOT_PLACED.id,
        "{doc:#}"
    );
    let cause = doc["diagnostics"][0]["cause"].as_str().unwrap_or("");
    assert!(cause.contains("mise"), "{cause}");
    assert!(cause.contains("mise upgrade"), "{cause}");
    let same = std::fs::read(&t.program).expect("a program")
        == std::fs::read(Path::new(env!("CARGO_BIN_EXE_fastgate"))).expect("built");
    assert!(same, "mise-installed program must not be replaced");

    let (doc, exit) = t.update(&["--check"], Some(&releases));
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["update"]["result"], "available");
    let out = t.run(&["update", "--check"], Some(&releases));
    assert!(stdout(&out).contains("mise upgrade"), "{}", stdout(&out));
}

#[test]
fn a_development_build_has_no_release_to_update_from() {
    Installed::new().refuses(&[], None, &codes::UPDATE_NOT_PLACED);
}

#[test]
fn an_active_run_keeps_its_program() {
    let t = Installed::of(crate::queue::sample());
    let releases = Releases::with(&later(1));
    let run = crate::queue::fill(&t.sample);
    t.refuses(&[], Some(&releases), &codes::UPDATE_RUN_ACTIVE);
    drop(run);
}

#[test]
fn a_retiring_entry_that_clears_lets_update_proceed() {
    use fastgate_queue::{Probe, Queue, Store, store::Liveness, store::Stage};
    use fastgate_schedule::{Limits, Machine, Request, Wait};
    let t = Installed::of(crate::queue::sample());
    let releases = Releases::with(&later(1));
    std::fs::create_dir_all(t.sample.runtime().join("fastgate")).expect("runtime");
    let store = Store::at(&t.sample.runtime().join("fastgate/queue")).expect("private queue");
    let mut q = Queue::new(store.clone(), Limits::fixture(0));
    q.probe = Probe::Fixed(Machine::fixed(4, 8 << 30, 8 << 30));
    q.scopes = false;
    let lease = q
        .admit(
            Request::fixture("retiring", 1, 64 << 20),
            Wait::No,
            &mut |_| {},
        )
        .expect("grant");
    let run = lease.run().clone();
    let seq = lease.record().ticket.seq;
    let ack = format!("{run}+retire.ack");
    let mut record = store.launch_record(&run).unwrap().unwrap();
    record.stage = Stage::Launching;
    record.ack = Some(ack.clone());
    std::fs::write(
        store.lease_path(&run).with_extension("run"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    let boot = fastgate_queue::store::boot_id().unwrap();
    let monitor = store.root().join("cleanup").join(format!("{ack}.monitor"));
    let claim = json!({
        "registration": { "run": run.as_str(), "seq": seq },
        "pending": {
            "slice": "app-qretiring00000.slice",
            "dir": "/sys/fs/cgroup/user.slice/app-qretiring00000.slice",
            "boot_id": boot,
            "ownership": { "kind": "submitting", "claim": format!("fast-gate launch {ack}") }
        }
    });
    std::fs::write(&monitor, claim.to_string()).unwrap();
    lease.release().expect("unlock retiring lease");
    assert_eq!(
        store.lease_liveness(&store.lease_path(&run)),
        Liveness::Retiring
    );

    let clear = monitor.clone();
    let clearer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let _ = std::fs::remove_file(clear);
    });
    let (doc, exit) = t.update(&[], Some(&releases));
    clearer.join().expect("clearer thread");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["update"]["result"], "installed");
}

fn is_out(version: &str) -> String {
    let have = product_version();
    format!("fastgate {version} is out; you have {have}. Run `fastgate update`.")
}

/// Keeps a look of just now that found `version`.
fn knows(s: &Sample, version: &str) -> Vec<u8> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the time");
    let at_ms = u64::try_from(now.as_millis()).expect("the time");
    let text = json!({"at_ms": at_ms, "newest": version}).to_string();
    std::fs::write(record(s), &text).expect("the record");
    text.into_bytes()
}

/// How a run is started: the words before fastgate's own, its arguments, the variables, and
/// whether it has a terminal.
struct Way<'a> {
    before: &'a [&'a str],
    args: &'a [&'a str],
    env: &'a [(&'a str, &'a str)],
    terminal: bool,
}

/// fastgate started this way, with its releases at `source`.
fn started(s: &Sample, source: &str, way: &Way<'_>) -> Command {
    let ours = s.command();
    let program = ours.get_program().to_str().expect("a plain path");
    let words = [way.before, &[program], way.args].concat();
    let mut command = Command::new(words[0]);
    command
        .args(&words[1..])
        .current_dir(s.dir.path())
        .env_clear()
        .envs(ours.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env(RELEASES, source)
        // The samples' proxy answers nothing, and a look must reach the test's own server.
        .env("NO_PROXY", "127.0.0.1")
        .envs([("TERM", "xterm"), ("NO_COLOR", "1")])
        .envs(way.env.iter().copied());
    command
}

/// All that a run started this way printed.
#[track_caller]
fn printed(s: &Sample, source: &str, way: &Way<'_>) -> String {
    let mut command = started(s, source, way);
    if !way.terminal {
        let out = command.output().expect("it starts");
        let all = format!("{}{}", stdout(&out), stderr(&out));
        assert_eq!(code(&out), 0, "{all}");
        return all;
    }
    let (master, terminal) = pair(Some((40, 160)));
    let terminal = std::fs::File::from(terminal);
    let end = || Stdio::from(terminal.try_clone().expect("one more handle"));
    command.stdin(end()).stdout(end()).stderr(end());
    let mut child = crate::common::busy::Running::new(command.spawn().expect("it starts"));
    // The child now holds the only handles to the terminal, so the reader ends when it exits.
    drop((command, terminal));
    let reader = read_screen(master);
    let status = child.wait().expect("it ends");
    let shown = reader.join().expect("the terminal's output");
    assert_eq!(status.code(), Some(0), "{shown}");
    shown
}

#[test]
fn only_a_persons_run_looks_for_a_newer_release_or_names_one() {
    let s = Sample::new();
    let agent = s.home.path().join("claude");
    write_script(&agent, "#!/bin/sh\n\"$@\"\nexit $?\n");
    let agent = [agent.to_str().expect("a plain path")];
    // Whoever looks connects here, so a look is seen even when nothing waits for its answer.
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    server.set_nonblocking(true).expect("no waiting");
    let source = format!("http://{}", server.local_addr().expect("its address"));
    let way = |before, args, env, terminal| Way {
        before,
        args,
        env,
        terminal,
    };
    let run: &[&str] = &["run", "all.t"];
    for (what, way) in [
        ("--json", way(&[], &["run", "all.t", "--json"], &[], true)),
        ("a pipe", way(&[], run, &[], false)),
        ("CI", way(&[], run, &[("CI", "true")], true)),
        ("an agent", way(&agent, run, &[], true)),
    ] {
        // With no record a look is due.
        let _ = std::fs::remove_file(record(&s));
        printed(&s, &source, &way);
        assert!(!record(&s).exists(), "{what} writes no record");
        let kept = knows(&s, &later(1));
        let all = printed(&s, &source, &way);
        assert!(!all.contains("is out"), "{what}: {all}");
        let now = std::fs::read(record(&s)).expect("the record");
        assert_eq!(now, kept, "{what} leaves the record");
        let asked = server.accept().map(|_| ()).map_err(|e| e.kind());
        assert_eq!(asked, Err(std::io::ErrorKind::WouldBlock), "{what} looked");
    }
}

/// A command typed at a prompt: a shell with job control leads a session on the terminal and gives
/// the command a job of its own.
#[test]
fn a_persons_run_names_the_release_already_known_once() {
    let expected = match Starter::of_this_process() {
        // The nearest agent decides, and the run has the same processes above it.
        Starter::Agent { .. } => 0,
        Starter::Person | Starter::Script => 1,
        // Not every process above can be read, so whose run it is stays open.
        Starter::Ci | Starter::Unknown => return,
    };
    let (s, new) = (Sample::new(), later(1));
    set_up(&s);
    knows(&s, &new);
    let releases = Releases::with(&new);
    let shell = ["setsid", "--ctty", "--wait", "sh", "-m", "-c"];
    let typed = [&shell[..], &["\"$@\"; exit $?", "sh"]].concat();
    let way = Way {
        before: &typed,
        args: &["run", "all.t"],
        env: &[],
        terminal: true,
    };
    let shown = printed(&s, &releases.source(), &way);
    assert_eq!(shown.matches(&is_out(&new)).count(), expected, "{shown}");

    // It is on this computer already, so the run names that one alone.
    let program = s.home.path().join("newer");
    super::older_version::installs(&s, &program, &new);
    let shown = printed(&s, &releases.source(), &way);
    let said = super::older_version::said(&new, &program);
    assert_eq!(shown.matches(&said).count(), 1, "{shown}");
    assert_eq!(shown.matches(&is_out(&new)).count(), 0, "{shown}");
}
