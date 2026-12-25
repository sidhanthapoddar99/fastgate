//! The run engine on each fake isolation profile: a run makes its unit through the backend the
//! test build selected, each target starts its producers in a home inside that unit, and the
//! faults the fake shows reach the targets' verdicts. Each scenario runs in a fresh process of
//! this test binary, because the backend is picked once per process and an unknown retirement
//! blocks every later start.

use super::*;
use crate::language::Languages;
use crate::verdict::TargetStatus;
use fastgate_exec::capabilities::Measure;
use fastgate_exec::isolation::fake::{Driver, Profile, SELECT_ENV};
use fastgate_exec::producer::FAKE_PEAK;
use fastgate_workspace::config::{Find, LoadOptions, test_project};
use std::sync::Mutex;

/// Marks a child process of this test binary that runs one scenario.
const CHILD_ENV: &str = "FG_TEST_RUN_SCENARIO";

const PROFILES: [&str; 4] = [
    "fake:linux-systemd",
    "fake:linux-group",
    "fake:windows",
    "fake:macos",
];

/// Runs scenario `name` once for each selection, each in a fresh process of this binary.
/// Each child gets its own fixture runtime on RAM-backed tmpfs, because a run's scratch is refused
/// anywhere else and the checkout's fixture runtime is on disk.
fn each(name: &str, selections: &[&str]) {
    for selection in selections {
        let runtime = tempfile::Builder::new()
            .prefix("fg-fake-runtime-")
            .tempdir_in("/dev/shm")
            .expect("a private fixture runtime on /dev/shm, which these scenarios need");
        let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
        command
            .args(["--exact", name, "--nocapture", "--test-threads", "1"])
            .env("FG_TEST_RUNTIME", runtime.path())
            .env(CHILD_ENV, "1")
            .env("PROCESS_TOKEN", "sealed-by-process")
            .env(SELECT_ENV, selection)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = fastgate_base::reaper::spawn(&mut command)
            .expect("the child test starts")
            .wait_with_output()
            .expect("the child test ends");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{name} under {selection}: {}\n{stdout}{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The fake this child runs against, or `None` in the parent.
fn selected() -> Option<Driver> {
    std::env::var_os(CHILD_ENV)?;
    let selection = std::env::var(SELECT_ENV).expect("a selection");
    Some(Driver::parse(&selection).expect("a valid selection"))
}

/// A share of one slot with no queue around it.
struct Alone;

impl Machine for Alone {
    fn reserve(&self) -> fastgate_diag::Result<Box<dyn Share>> {
        Ok(Box::new(Alone))
    }
}

impl Share for Alone {
    fn width(&self) -> u32 {
        1
    }
    fn staging_logs(&self) -> std::io::Result<Option<PathBuf>> {
        Ok(None)
    }
}

/// What the run of this process marked and told, in its order.
static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn say(what: String) {
    SAID.lock().expect("no test panics here").push(what);
}

/// Writes the config of the project at `root`, whose boundary `suite` has these `checks`, each a
/// line of its `custom`.
fn configure(root: &Path, checks: &str) {
    let suite = format!("paths: ['**']\ncustom:\n{checks}");
    test_project::write(root, &[("boundaries/suite.yaml", &suite)]);
}

/// Writes a config with words that only the old one has.
fn configure_old(root: &Path, config: &str) {
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .expect("the config");
}

/// Runs `targets` of a project with these `checks` under `driver`'s fake, with the guard the
/// imitated platform holds: required, except where a process group cannot turn swap off.
fn run_project(driver: &Driver, checks: &str, targets: &[&str]) -> Report {
    let root = tempfile::tempdir().expect("a project");
    configure(root.path(), checks);
    run_in(driver, root.path(), targets, None)
}

/// Runs `targets` of the project at `root`, with `file_cases` as the verified inventory of each one
/// that runs once for each file.
fn run_in(
    driver: &Driver,
    root: &Path,
    targets: &[&str],
    file_cases: Option<&BTreeMap<String, crate::command::per_file::Plan>>,
) -> Report {
    let alone = (&Languages::new(), &Alone as &dyn Machine);
    run_with(driver, root, targets, file_cases, alone).0
}

/// [`run_in`] with these languages on this machine, and the folder that holds the run's logs.
fn run_with(
    driver: &Driver,
    root: &Path,
    targets: &[&str],
    file_cases: Option<&BTreeMap<String, crate::command::per_file::Plan>>,
    (languages, machine): (&Languages<'_>, &dyn Machine),
) -> (Report, tempfile::TempDir) {
    let config =
        fastgate_workspace::config::load(&LoadOptions::files_only(Find::Upward(root.into())))
            .expect("the fixture config is valid")
            .config;
    let runs = tempfile::tempdir().expect("a run folder");
    let dir = Folder::claim(&runs.path().join("run")).expect("the run's folder");
    // Scratch is named by run, and scenarios run side by side, each in its own process.
    let run_id = format!("scenario-{}", std::process::id());
    let mut warnings = Vec::new();
    let scratch = fastgate_exec::scratch::Scratch::start(root, &run_id, &mut warnings)
        .expect("the run's scratch");
    let targets: Vec<String> = targets.iter().map(|name| (*name).to_owned()).collect();
    let guard = match driver.profile() {
        Profile::LinuxGroup => Guard::Off,
        Profile::LinuxSystemd | Profile::Windows | Profile::Macos => Guard::Required,
    };
    let req = Request {
        root,
        config: &config,
        targets: &targets,
        part: None,
        file_cases,
        scoped: &BTreeMap::new(),
        languages,
        dir: &dir,
        invocation_folder: &dir,
        run_id: &run_id,
        invocation: &run_id,
        filter: None,
        redactor: run_redactor(&config, None),
        priorities: &BTreeMap::new(),
        changed: &[],
        machine,
        case_key: &|_| None,
        scratch: &scratch,
        build_cache: &crate::placement::Placement::Disk("a scenario keeps no build cache".into()),
        guard,
        fail_fast: false,
        close_on_failure: None,
        mark: &|names, mark| say(format!("{mark:?} {names:?}")),
        queue_job: false,
        prepared: None,
        shares_passes: false,
        hears: &|_| {},
        recipes: None,
    };
    let mut told = |event: Event<'_>| {
        if let Event::Step(name, Some(passed)) = event {
            say(format!("{name} {passed}"));
        }
    };
    let report = run(&req, &mut told, None).expect("the run reports");
    (report, runs)
}

/// A line of `custom` with the shell command `name`.
fn custom(name: &str, script: &str) -> String {
    format!("  {name}: {{ type: test, run: [/bin/sh, -c, '{script}'] }}\n")
}

fn one_target(script: &str) -> String {
    custom("one", script)
}

fn says(target: &TargetReport, words: &str) -> bool {
    target.diagnostics.iter().any(|d| d.cause.contains(words))
}

#[test]
fn one_target_passes_and_reports_what_its_platform_measures() {
    let name = "session::fake_tests::one_target_passes_and_reports_what_its_platform_measures";
    let Some(driver) = selected() else {
        return each(name, &PROFILES);
    };
    let report = run_project(&driver, &one_target("echo ok"), &["suite.one"]);
    let [target] = &report.targets[..] else {
        panic!("one target ran");
    };
    assert_eq!(
        target.status,
        TargetStatus::Passed,
        "{:?}",
        target.diagnostics
    );
    let measured = driver.declared().peak.0 != Measure::Absent;
    assert_eq!(target.peak_bytes, measured.then_some(FAKE_PEAK));
    assert!(!owned::launches_blocked());
}

/// Whoever is told of the failure may look for a pass at once.
#[test]
fn a_failed_step_ends_the_older_passes_before_anyone_is_told() {
    let name = "session::fake_tests::a_failed_step_ends_the_older_passes_before_anyone_is_told";
    let Some(driver) = selected() else {
        return each(name, &PROFILES);
    };
    let root = tempfile::tempdir().expect("a project");
    let config = "[boundary.suite]\npaths = ['**']\n[target.one]\nboundary = 'suite'\n\
                  runner = 'command'\ncommand = ['true']\nneeds = ['s']\n\
                  [step.s]\ncommand = ['/bin/sh', '-c', 'exit 1']\n";
    configure_old(root.path(), config);
    run_in(&driver, root.path(), &["one"], None);
    let said = SAID.lock().expect("no test panics here");
    let red = "Red { since: None } [\"one\"]";
    assert_eq!(said[..2], [red, "s false"], "{said:?}");
}

#[test]
fn a_target_killed_at_its_cap_does_not_pass() {
    let name = "session::fake_tests::a_target_killed_at_its_cap_does_not_pass";
    let Some(driver) = selected() else {
        return each(
            name,
            &["fake:linux-systemd,cap-kill", "fake:macos,policed-over"],
        );
    };
    let report = run_project(&driver, &one_target("sleep 5; echo late"), &["suite.one"]);
    let [target] = &report.targets[..] else {
        panic!("one target ran");
    };
    assert_ne!(target.status, TargetStatus::Passed);
}

#[test]
fn leftovers_after_a_target_are_retired_and_the_target_does_not_pass() {
    let name =
        "session::fake_tests::leftovers_after_a_target_are_retired_and_the_target_does_not_pass";
    let Some(driver) = selected() else {
        return each(name, &PROFILES);
    };
    let report = run_project(
        &driver,
        &one_target("sleep 30 >/dev/null 2>&1 & echo ok"),
        &["suite.one"],
    );
    let [target] = &report.targets[..] else {
        panic!("one target ran");
    };
    assert_ne!(target.status, TargetStatus::Passed);
    assert!(!owned::launches_blocked(), "{:?}", target.diagnostics);
}

#[test]
fn an_unknown_retirement_blocks_every_later_launch() {
    let name = "session::fake_tests::an_unknown_retirement_blocks_every_later_launch";
    let Some(driver) = selected() else {
        return each(
            name,
            &[
                "fake:linux-systemd,retire-unknown",
                "fake:linux-group,retire-unknown",
                "fake:windows,retire-unknown",
                "fake:macos,retire-unknown",
            ],
        );
    };
    let config = one_target("echo ok") + &custom("two", "echo ok");
    let report = run_project(&driver, &config, &["suite.one", "suite.two"]);
    assert!(owned::launches_blocked());
    assert!(
        report
            .targets
            .iter()
            .all(|target| target.status != TargetStatus::Passed),
        "{:?}",
        report
            .targets
            .iter()
            .map(|target| (&target.name, target.status))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_process_that_leaves_its_session_is_flagged() {
    let name = "session::fake_tests::a_process_that_leaves_its_session_is_flagged";
    let Some(driver) = selected() else {
        return each(name, &["fake:macos,escape-one"]);
    };
    let report = run_project(&driver, &one_target("echo ok"), &["suite.one"]);
    let [target] = &report.targets[..] else {
        panic!("one target ran");
    };
    assert!(says(target, "left its session"), "{:?}", target.diagnostics);
    assert_ne!(target.status, TargetStatus::Passed);
}

#[test]
fn each_file_of_a_check_runs_in_a_case_unit_nested_in_the_unit_of_the_check() {
    let name = "session::fake_tests::each_file_of_a_check_runs_in_a_case_unit_nested_in_the_unit_of_the_check";
    let Some(driver) = selected() else {
        return each(name, &["fake:windows", "fake:macos"]);
    };
    let root = tempfile::tempdir().expect("a project");
    let seen = tempfile::tempdir().expect("a folder for the units the cases ran in");
    let tags = seen.path().join("tags");
    std::fs::create_dir(root.path().join("specs")).expect("the specs folder");
    let files = ["specs/a.spec", "specs/b.spec"];
    for file in files {
        std::fs::write(root.path().join(file), "pass\n").expect("a spec");
    }
    let files_check = format!(
        "  files: {{ type: test, each: ['specs/*.spec'], \
         run: [/bin/sh, -c, 'printf \"%s\\n\" \"${}\" >> {}', case, '{{file}}'] }}\n",
        fastgate_exec::isolation::fake::scan::TAG,
        tags.display()
    );
    configure(root.path(), &files_check);
    let plan = crate::command::per_file::Plan {
        files: files.map(str::to_owned).to_vec(),
    };
    let file_cases = BTreeMap::from([("suite.files".to_owned(), plan)]);
    run_in(&driver, root.path(), &["suite.files"], Some(&file_cases));
    let chains: Vec<Vec<u64>> = std::fs::read_to_string(&tags)
        .expect("each case wrote the units it ran in")
        .lines()
        .map(|line| {
            line.split('/')
                .filter(|id| !id.is_empty())
                .map(|id| id.parse().expect("a unit number"))
                .collect()
        })
        .collect();
    assert_eq!(chains.len(), files.len(), "{chains:?}");
    // Each case's unit nests in the target's unit, which nests in the run's, so the target's unit
    // counts the CPU and memory of every case.
    for chain in &chains {
        assert_eq!(chain.len(), 3, "run, target and case units: {chains:?}");
        assert_eq!(chain[..2], chains[0][..2], "one target unit: {chains:?}");
    }
    assert_ne!(chains[0][2], chains[1][2], "a unit per case: {chains:?}");
}

/// A share whose lease, and a language whose two hooks, each add a secret to a launch.
struct Adds([(String, String); 1]);

impl Machine for Adds {
    fn reserve(&self) -> fastgate_diag::Result<Box<dyn Share>> {
        Ok(Box::new(Adds(self.0.clone())))
    }
}

impl Share for Adds {
    fn width(&self) -> u32 {
        1
    }
    fn lease_env(&self) -> &[(String, String)] {
        &self.0
    }
    fn staging_logs(&self) -> std::io::Result<Option<PathBuf>> {
        Ok(None)
    }
}

impl crate::language::Language for Adds {
    fn runs(&self, _: &fastgate_workspace::config::Run) -> bool {
        true
    }
    fn runner<'a>(
        &'a self,
        _: &'a fastgate_workspace::config::Run,
        _: crate::contract::Schedule<'a>,
    ) -> Option<Box<dyn crate::contract::Runner + 'a>> {
        None
    }
    fn limit_env(&self, _: &dyn Share, _: bool, env: &mut BTreeMap<String, String>) {
        env.insert("LIMIT_TOKEN".into(), "sealed-by-limit".into());
    }
    fn prepare_env(
        &self,
        _: &fastgate_workspace::config::Run,
        env: &mut BTreeMap<String, String>,
    ) -> fastgate_diag::Result<()> {
        env.insert("PREPARE_TOKEN".into(), "sealed-by-prepare".into());
        Ok(())
    }
}

const SHOW: &str = r#"cat known; echo "lease: $LEASE_TOKEN"; echo "limit: $LIMIT_TOKEN"; echo "prepare: $PREPARE_TOKEN""#;

/// The logs of a run whose children each print a file, which says every secret in `known`, and
/// what only their own launch was given.
struct Hidden {
    known: &'static [&'static str],
    runs: tempfile::TempDir,
}

impl Hidden {
    /// Runs `targets` of the project that `configure` writes. `files` is the one of them that runs
    /// once for each file.
    fn run(
        driver: &Driver,
        known: &'static [&'static str],
        configure: impl FnOnce(&Path),
        (targets, files): (&[&str], Option<&str>),
    ) -> Self {
        let root = tempfile::tempdir().expect("a project");
        configure(root.path());
        let text: String = known
            .iter()
            .map(|by| format!("{by}: sealed-by-{by}\n"))
            .collect();
        for (file, text) in [("known", text.as_str()), ("a.spec", "")] {
            std::fs::write(root.path().join(file), text).expect("a file");
        }
        let plan = crate::command::per_file::Plan {
            files: vec!["a.spec".into()],
        };
        let file_cases = files.map(|files| BTreeMap::from([(files.to_owned(), plan)]));
        let adds = Adds([("LEASE_TOKEN".into(), "sealed-by-lease".into())]);
        let languages = Languages::new().with(&adds);
        let on = (&languages, &adds as &dyn Machine);
        let (_, runs) = run_with(driver, root.path(), targets, file_cases.as_ref(), on);
        Self { known, runs }
    }

    fn log(&self, name: &str) -> String {
        let text = std::fs::read_to_string(self.runs.path().join("run").join(name)).expect(name);
        assert!(!text.contains("sealed-by-"), "{name}: {text}");
        text
    }

    /// Asserts that the log `name` hides each secret of the run and those `of_launch`.
    fn holds(&self, name: &str, of_launch: &[&str]) {
        let text = self.log(name);
        for by in self.known.iter().chain(of_launch) {
            let line = format!("{by}: [redacted]\n");
            assert!(text.contains(&line), "{line} is not in {name}: {text}");
        }
    }
}

/// The run knows the secrets of the process, of a recipe, of its own check and of another one, also
/// in an argument.
#[test]
fn every_log_hides_the_secrets_of_the_run_and_those_added_to_its_own_launch() {
    let name = "session::fake_tests::every_log_hides_the_secrets_of_the_run_and_those_added_to_its_own_launch";
    let Some(driver) = selected() else {
        return each(name, &["fake:linux-systemd"]);
    };
    let suite = format!(
        "paths: ['**']\ncustom:\n  \
         one: {{ type: test, run: [/bin/sh, -c, '{SHOW}'], env: {{ ONE_TOKEN: sealed-by-target }} }}\n  \
         other: {{ type: test, when: asked, run: [echo, 'https://u:sealed-by-url@h.invalid'], \
         env: {{ OTHER_TOKEN: sealed-by-other }} }}\n  \
         files: {{ type: test, each: ['*.spec'], run: [/bin/sh, -c, '{SHOW}', case, '{{file}}'] }}\n"
    );
    let recipe = "run: ['true']\nwrites: [made]\nenv: { RECIPE_TOKEN: sealed-by-recipe }\n";
    let config = [
        ("boundaries/suite.yaml", &*suite),
        ("recipes/make.yaml", recipe),
    ];
    let hidden = Hidden::run(
        &driver,
        &["process", "recipe", "target", "other", "url"],
        |root| test_project::write(root, &config),
        (&["suite.one", "suite.files"], Some("suite.files")),
    );
    hidden.holds("suite.files.log", &["lease", "limit"]);
    hidden.holds("suite.one.log", &["lease", "limit", "prepare"]);
}

/// The parts are named as two of the secrets, because the log of their parent holds their names.
#[test]
fn the_logs_of_a_step_and_of_the_parts_of_a_target_hide_the_secrets_too() {
    let name =
        "session::fake_tests::the_logs_of_a_step_and_of_the_parts_of_a_target_hide_the_secrets_too";
    let Some(driver) = selected() else {
        return each(name, &["fake:linux-systemd"]);
    };
    let config = r#"
        [boundary.suite]
        paths = ['**']
        [step.make]
        command = ['/bin/sh', '-c', 'SHOW']
        env = { STEP_TOKEN = 'sealed-by-step' }
        [target.one]
        boundary = 'suite'
        needs = ['make']
        runner = 'command'
        command = ['true']
        env = { ONE_TOKEN = 'sealed-by-target' }
        [target.sealed-by-process]
        selection = 'opt-in'
        boundary = 'suite'
        runner = 'command'
        command = ['/bin/sh', '-c', 'SHOW']
        [target.sealed-by-target]
        selection = 'opt-in'
        boundary = 'suite'
        runner = 'command'
        command = ['/bin/sh', '-c', 'SHOW']
        [target.parent]
        boundary = 'suite'
        runner = 'parts'
        parts = ['sealed-by-process', 'sealed-by-target']
    "#
    .replace("SHOW", SHOW);
    let hidden = Hidden::run(
        &driver,
        &["process", "step", "target"],
        |root| configure_old(root, &config),
        (&["one", "parent"], None),
    );
    hidden.holds("step.make.log", &["lease"]);
    for part in ["sealed-by-process", "sealed-by-target"] {
        let log = format!("parent/{part}.log");
        hidden.holds(&log, &["lease", "limit", "prepare"]);
    }
    let parts = "part [redacted]: passed\n".repeat(2);
    assert_eq!(hidden.log("parent.log"), parts);
}
