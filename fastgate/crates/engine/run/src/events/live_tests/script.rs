use super::*;
use crate::Reported::Failed;
use crate::events::tests::samples::{JEST, VITEST, loaded, script_sample};

/// One run of Vitest or Jest over these files.
fn node(modules: &str, script: &str, files: &[(&str, &str)], args: &[&str]) -> Ran {
    let modules = tool(modules);
    let project = Project::beside(&modules, files);
    let events = project.0.path().join("events");
    let mut command = Command::new("node");
    command
        .arg(modules.join(script))
        .args(args)
        .env(ROOT_ENV, project.root());
    ended((project.start(command, &events), events))
}

fn vitest(files: &[(&str, &str)], args: &[&str]) -> Ran {
    let config = [
        ("vitest.config.js", "export default { cacheDir: './cache' }"),
        ("package.json", "{ \"type\": \"module\" }"),
    ];
    let reporter = format!("--reporter={REPORTERS}/vitest.mjs");
    // Vitest 3 refuses the setting, which 5.1 is the first to use.
    let record: &[&str] = match vitest_is_3() {
        true => &[],
        false => &["--experimental.recordDependencies"],
    };
    let args = [&["run", &reporter], record, args].concat();
    node(
        "FG_EVENTS_VITEST",
        "vitest/vitest.mjs",
        &[&config, files].concat(),
        &args,
    )
}

fn vitest_is_3() -> bool {
    let package = tool("FG_EVENTS_VITEST").join("vitest/package.json");
    let text = std::fs::read_to_string(package).expect("the installed Vitest");
    let package: Value = serde_json::from_str(&text).expect("JSON");
    package["version"]
        .as_str()
        .expect("a version")
        .starts_with("3.")
}

fn jest(files: &[(&str, &str)], args: &[&str]) -> Ran {
    let reporter = format!("--reporters={REPORTERS}/jest.cjs");
    let args = [&[reporter.as_str(), "--cacheDirectory=../cache"], args].concat();
    node(
        "FG_EVENTS_JEST",
        "jest/bin/jest.js",
        &[&[("package.json", "{}")], files].concat(),
        &args,
    )
}

#[test]
#[ignore = "requires node and FG_EVENTS_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_reports_each_case() {
    let files = [
        ("cases.test.js", include_str!("../samples/vitest_cases.js")),
        ("dep.js", "export const x = 1;"),
        ("lost.test.js", "import './lost.js';"),
    ];
    let ran = vitest(&files, &[]);
    assert_eq!((ran.end, ran.success), (Ok(ran_end(&ran.events)), false));
    script_sample(&ran.events, &VITEST);
    // Vitest keeps a record of loaded modules since 5.1.
    let found = loaded(&ran.events);
    assert!(
        found.is_empty() || found == ["cases.test.js", "dep.js", "lost.test.js"],
        "{found:?}"
    );
}

#[test]
#[ignore = "requires node and FG_EVENTS_VITEST, a node_modules folder with Vitest 3 or newer"]
fn an_error_that_belongs_to_no_vitest_case_is_a_fault() {
    let import = "import { expect, test } from 'vitest';\n";
    let with = |test: &str| format!("{import}{test}");
    let late = with("test('a', () => { Promise.reject(new Error('nobody waits')); });");
    vitest(&[("a.test.js", &late)], &[]).faulty("nobody waits");
    // The whole tool dies while a case runs.
    let dies = with(
        "test('a', async () => { await new Promise((go) => setTimeout(go, 900)); process.kill(process.ppid, 'SIGKILL'); await new Promise(() => {}); });",
    );
    let ran = vitest(&[("a.test.js", &dies)], &["--pool=forks"]);
    assert_eq!(ran.end, Err(Fault::NoEnd));
    // Vitest 3 and 4 can hold back the news of a started case until the next one ends.
    let late = |version: &str| ["3.", "4."].iter().any(|old| version.starts_with(old));
    let held = matches!(&ran.events[0], Event::Start(start) if late(&start.version));
    assert!(ran.running == ["a.test.js a"] || held && ran.running.is_empty());
}

/// Vitest tells the starts in batches that can come after the ends they belong to.
#[test]
#[ignore = "requires node"]
fn a_vitest_case_whose_start_is_told_after_its_end_has_ended() {
    let script = format!(
        r#"import Reporter from "{REPORTERS}/vitest.mjs";
const vitest = {{ version: "5.1.2", viteConfig: {{ cacheDir: "." }}, config: {{ snapshotOptions: {{}} }} }};
const module = {{ moduleId: process.env.{ROOT_ENV} + "/a.test.js", project: {{ name: "" }}, diagnostic: () => ({{}}), errors: () => [] }};
const test = {{ id: "1", fullName: "late", module, options: {{}}, result: () => ({{ state: "passed" }}), diagnostic: () => ({{ duration: 1 }}) }};
module.children = {{ allTests: () => [test], allSuites: () => [] }};
const reporter = new Reporter();
reporter.onInit(vitest);
reporter.onTestRunStart([module]);
reporter.onTestModuleEnd(module);
reporter.onTestCaseReady(test);
reporter.onTestRunEnd([module], [], "passed");
"#
    );
    let project = Project::new(&[("late.mjs", &script)]);
    let events = project.0.path().join("events");
    let mut command = Command::new("node");
    command.arg("late.mjs").env(ROOT_ENV, project.root());
    let ran = ended((project.start(command, &events), events));
    assert_eq!((ran.end, ran.success), (Ok(ran_end(&ran.events)), true));
}

#[test]
#[ignore = "requires node and FG_EVENTS_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_projects_keep_the_cases_of_one_file_apart() {
    let config =
        "export default { test: { projects: [{ test: { name: 'x' } }, { test: { name: 'y' } }] } }";
    let test = "import { test } from 'vitest';\ntest('a', () => {});";
    let ran = vitest(
        &[("a.test.js", test), ("both.config.js", config)],
        &["--config=both.config.js"],
    );
    assert!(ran.end.is_ok());
    let mut ids: Vec<_> = results(&ran.events)
        .into_iter()
        .map(|case| case.0)
        .collect();
    ids.sort();
    assert_eq!(ids, ["a.test.js |x| a", "a.test.js |y| a"]);
}

#[test]
#[ignore = "requires node and FG_EVENTS_VITEST, a node_modules folder with Vitest 3 or newer"]
fn a_vitest_run_that_is_cancelled_is_a_fault() {
    let cancels = "export default class {\n  onInit(vitest) { this.vitest = vitest; }\n\
        onTestModuleEnd() { this.vitest.cancelCurrentRun('keyboard-input'); }\n}";
    let test = "import { test } from 'vitest';\ntest('a', () => new Promise((go) => setTimeout(go, 300)));";
    let files = [
        ("stop.js", cancels),
        ("a.test.js", test),
        ("b.test.js", test),
        ("c.test.js", test),
    ];
    let ran = vitest(&files, &["--reporter=./stop.js", "--no-file-parallelism"]);
    assert!(results(&ran.events).iter().all(|case| case.1 != Failed));
    ran.faulty("stopped early");
}

#[test]
#[ignore = "requires node and FG_EVENTS_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_reports_each_case() {
    let files = [
        ("cases.test.js", include_str!("../samples/jest_cases.js")),
        ("retry.test.js", include_str!("../samples/jest_retry.js")),
        ("lost.test.js", "require('./lost.js');"),
    ];
    let ran = jest(&files, &[]);
    assert_eq!((ran.end, ran.success), (Ok(ran_end(&ran.events)), false));
    script_sample(&ran.events, &JEST);
}

#[test]
#[ignore = "requires node and FG_EVENTS_JEST, a node_modules folder with Jest 29 or 30"]
fn a_jest_that_stops_early_is_a_fault_or_a_failure() {
    let ok = "test('a', () => {});";
    // The whole tool dies with its first test file.
    let ran = jest(
        &[(
            "a.test.js",
            "test('a', () => process.kill(process.pid, 'SIGKILL'));",
        )],
        &["-i"],
    );
    assert_eq!(ran.end, Err(Fault::NoEnd));
    let failing = ("a.test.js", "test('a', () => { throw new Error(); });");
    let ran = jest(
        &[failing, ("b.test.js", ok), ("c.test.js", ok)],
        &["-i", "--bail"],
    );
    assert!(!ran.success && results(&ran.events).iter().any(|case| case.1 == Failed));
}

/// Jest says which case runs, in its own process and in its workers. Only a case of its own process
/// is the one to blame when that process dies.
#[test]
#[ignore = "requires node and FG_EVENTS_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_says_what_runs_also_in_its_workers() {
    let files = [
        ("a.test.js", "test('one', () => {}); test('two', () => {});"),
        ("b.test.js", "test('three', () => {});"),
    ];
    for (args, own) in [(["-i"], true), (["--maxWorkers=2"], false)] {
        let ran = jest(&files, &args);
        let now = ran.events.iter().filter_map(|event| match event {
            Event::Now(now) => Some((now.key.id().0, now.own)),
            _ => None,
        });
        let mut now: Vec<_> = now.collect();
        now.sort();
        let cases = ["a.test.js", "a.test.js one", "a.test.js two"];
        let cases = cases.into_iter().chain(["b.test.js", "b.test.js three"]);
        let expected: Vec<_> = cases.map(|case| (case.to_owned(), own)).collect();
        assert_eq!(now, expected, "{args:?}");
    }
}

/// A test of 60 ms whose file takes 200 ms to load, and what the tool says of that.
#[track_caller]
fn setup_apart(ran: &Ran) {
    let files = ran.events.iter().filter_map(|event| match event {
        Event::File(file) => Some((file.ms, file.setup_ms.expect("its setup"))),
        _ => None,
    });
    let [(ms, setup)] = files.collect::<Vec<_>>()[..] else {
        panic!("one file");
    };
    assert!(setup >= 200.0 && ms - setup >= 55.0, "{ms} {setup}");
}

#[test]
#[ignore = "requires node and FG_EVENTS_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_tells_the_setup_of_a_file_from_its_tests() {
    let test = "import { beforeAll, test } from 'vitest';\nconst wait = (ms) => new Promise((go) => setTimeout(go, ms));\n\
        await wait(200);\nbeforeAll(() => wait(50));\ntest('a', () => wait(60));";
    let ran = vitest(&[("a.test.js", test)], &[]);
    setup_apart(&ran);
    let part = |wanted: &str| {
        ran.events.iter().find_map(|event| match event {
            Event::Setup { name, ms, times: 1 } if name == wanted => Some(*ms),
            _ => None,
        })
    };
    assert!(part("the imports of the test files").is_some_and(|ms| ms >= 200.0));
    assert!(part("the hooks of the test files").is_some_and(|ms| (45.0..150.0).contains(&ms)));
}

#[test]
#[ignore = "requires node and FG_EVENTS_JEST, a node_modules folder with Jest 29 or newer"]
fn jest_tells_the_setup_of_a_file_from_its_tests() {
    let test = "const end = Date.now() + 200;\nwhile (Date.now() < end);\n\
        test('a', () => new Promise((go) => setTimeout(go, 60)));";
    setup_apart(&jest(&[("a.test.js", test)], &[]));
}
