//! The tools themselves over small projects.

mod reads;

use super::*;
use std::collections::BTreeMap;
use std::path::Path;

/// Writes the config, whose one check `app.web` runs all tests with `tool` and has these other keys.
pub(super) fn configure(sample: &Sample, tool: &str, keys: &str) {
    let app = boundary(ALL, &format!("  web: {{ tool: {tool}, {keys} }}\n"));
    sample.config(&[("boundaries/app.yaml", &app)]);
}

/// A project with the packages of `modules`, a `node_modules` folder that is copied by links.
pub(super) fn project(runner: &str, modules: &str, files: &[(&str, &str)]) -> Sample {
    let sample = Sample::new();
    // A tool starts a process for each thread it gets, and the sample's memory holds only a few.
    sample.machine("cpu=4");
    configure(&sample, runner, "parallel: true");
    sample.write(".gitignore", "node_modules\n.git-fixture-home/\n/logs/\n");
    sample.write("package.json", "{\"private\":true}");
    if !modules.is_empty() {
        let modules = std::env::var_os(modules).expect("the node_modules folder of the tool");
        let to = sample.dir.path().join("node_modules");
        let copied = std::process::Command::new("cp")
            .arg("-a")
            .arg(modules)
            .arg(to)
            .status();
        assert!(copied.expect("cp").success());
    }
    for (name, text) in files {
        sample.write(name, text);
    }
    git_command(sample.dir.path(), &["add", "-A"])
        .status()
        .expect("git add");
    git_command(sample.dir.path(), &["commit", "-qm", "web"])
        .status()
        .expect("git commit");
    sample
}

fn status(dir: &Path) -> String {
    let out = git_command(dir, &["status", "--porcelain"]).output();
    String::from_utf8(out.expect("git status").stdout).expect("text")
}

/// Each case that did not pass with its reason, and how many passed and were skipped.
pub(super) fn run(
    sample: &Sample,
    args: &[&str],
) -> (i32, u64, u64, BTreeMap<String, String>, Value) {
    let args = [&["run", "app.web", "--no-fail-fast"], args].concat();
    let (doc, out) = sample.json_env(&args, &[LIGHT_JOBS]);
    let failures = doc["failures"].as_array().into_iter().flatten();
    let failures = failures
        .map(|row| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
            (text("case"), text("why"))
        })
        .collect();
    let count = |key: &str| doc["cases"][key].as_u64();
    let (Some(passed), Some(skipped)) = (count("passed"), count("skipped")) else {
        panic!("a report without counts: {doc:#}");
    };
    (code(&out), passed, skipped, failures, doc)
}

/// The tool's own pass, then a missing snapshot, which is red and stays unwritten.
fn passes_and_writes_nothing(runner: &str, modules: &str, import: &str) {
    let name = format!(
        "{import}describe('math', () => {{ test('adds', () => {{ expect(1).toBe(1); }}); }});\n"
    );
    let snap =
        format!("{import}test('snap', () => {{ expect({{ a: 1 }}).toMatchSnapshot(); }});\n");
    let sample = project(
        runner,
        modules,
        &[("a.test.js", &name), ("b/b.test.js", &name)],
    );
    let (exit, passed, skipped, _, doc) = run(&sample, &[]);
    assert_eq!((exit, passed, skipped), (0, 2, 0), "{doc:#}");
    let (exit, passed, ..) = run(&sample, &["--case", "b/b.test.js math > adds"]);
    assert_eq!((exit, passed), (0, 1));
    let (exit, passed, ..) = run(&sample, &["--filter", "h > ad"]);
    assert_eq!((exit, passed), (0, 2));
    let (exit, .., doc) = run(&sample, &["--filter", "nothing"]);
    assert_eq!(exit, 2, "{doc:#}");
    assert_eq!(status(sample.dir.path()), "");
    // Bun writes an empty snapshot file where there is none, so its project has one.
    let bun = runner == "bun";
    if bun {
        sample.write(
            "__snapshots__/a.test.js.snap",
            "exports[`other 1`] = `1`;
",
        );
    }
    sample.write("a.test.js", &snap);
    let before = status(sample.dir.path());
    let (exit, _, _, failures, doc) = run(&sample, &[]);
    assert_eq!((exit, failures.len()), (1, 1), "{doc:#}");
    assert_eq!(status(sample.dir.path()), before);
    let kept = std::fs::read_to_string(sample.dir.path().join("__snapshots__/a.test.js.snap"));
    assert_eq!(
        kept.ok(),
        bun.then(|| "exports[`other 1`] = `1`;
"
        .to_owned())
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_passes_and_writes_nothing_into_the_checkout() {
    let import = "import { describe, expect, test } from 'vitest';\n";
    passes_and_writes_nothing("vitest", "FG_WEB_VITEST", import);
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_passes_and_writes_nothing_into_the_checkout() {
    passes_and_writes_nothing("jest", "FG_WEB_JEST", "");
}

/// A broken discovery rule must not turn a project with tests green.
fn hidden_file(tool: &str, modules: &str, config: &str, settings: &[&str]) {
    let file = "src/a.test.ts";
    let import = if tool == "vitest" {
        "import { test } from 'vitest';"
    } else {
        ""
    };
    let case = format!("{import}test('present', () => {{}});");
    let sample = project(tool, modules, &[(file, &case)]);
    let mut wrong = Vec::new();
    for text in settings {
        sample.write(config, text);
        let (exit, .., doc) = run(&sample, &[]);
        if exit == 0 || !doc["diagnostics"].to_string().contains(file) {
            wrong.push((text, exit, doc["diagnostics"].clone()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST"]
fn vitest_names_the_file_hidden_by_discovery_settings() {
    hidden_file(
        "vitest",
        "FG_WEB_VITEST",
        "vitest.config.ts",
        &[
            "export default { test: { include: ['missing/**/*.ts'] } }",
            "export default { test: { exclude: ['src/**', '**/node_modules/**'] } }",
            "export default { test: { projects: [{ test: { name: 'unit', include: ['missing/**/*.ts'] } }] } }",
        ],
    );
}

#[test]
#[ignore = "requires node and FG_WEB_JEST"]
fn jest_names_the_file_hidden_by_discovery_settings() {
    hidden_file(
        "jest",
        "FG_WEB_JEST",
        "jest.config.js",
        &[
            "module.exports = { testMatch: ['**/missing/**/*.ts'] };",
            "module.exports = { testPathIgnorePatterns: ['a.test.ts'] };",
            "module.exports = { projects: [{ testMatch: ['**/missing/**/*.ts'] }] };",
        ],
    );
}

/// Jest itself says that there is none, so the run is green and names it. The first test then counts.
/// Without `--passWithNoTests` Jest would end before it opens a reporter.
#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_without_a_test_is_green_and_says_so_until_the_first_one() {
    let sample = project("jest", "FG_WEB_JEST", &[]);
    let mut command = sample.kept_command();
    let out = command
        .args(["run", "--only", "tests"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .output();
    let out = out.expect("a run");
    let text = crate::common::stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    assert!(text.contains("no test here yet"), "{text}");
    sample.write("b.test.js", "test('first', () => expect(1).toBe(2));");
    let (exit, _, _, failures, doc) = run(&sample, &[]);
    assert_eq!((exit, failures.len()), (1, 1), "{doc:#}");
}

#[test]
#[ignore = "requires bun"]
fn bun_passes_and_writes_nothing_into_the_checkout() {
    let import = "import { describe, expect, test } from 'bun:test';\n";
    passes_and_writes_nothing("bun", "", import);
}

/// Bun's own report says nothing of a second try, so its printed lines must prove that each case ran
/// once, also where a name holds a tab or a line break.
#[test]
#[ignore = "requires bun"]
fn bun_reuses_its_pass_unless_a_case_ran_again() {
    let file = |first: &str| {
        format!(
            "import {{ expect, test }} from 'bun:test';\nlet n = 0;\n\
             test('two\\nlines', {first});\ntest('a tab\\there ', () => {{}});\n\
             test.each([{{ a: 1 }}])('value %p', () => {{}});\n\
             test.skip('later', () => {{}});\n"
        )
    };
    let sample = project("bun", "", &[("a.test.js", &file("() => { n++; }"))]);
    for state in ["fresh", "reused"] {
        let (exit, .., doc) = run(&sample, &[]);
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc:#}");
    }
    let again = file("() => { expect(++n).toBe(2); }, { retry: 3 }");
    sample.write("a.test.js", &again);
    let (exit, _, _, failures, doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(failures["a.test.js two\nlines"], "flaky", "{doc:#}");
}

/// A failure, a second try, a skip, a pass, and a file that does not load.
fn gives_each_kind_of_result(runner: &str, modules: &str, import: &str, flaky: &str) {
    let text = format!(
        "{import}let n = 0;\n{flaky}\ntest('fails', () => {{ expect(1).toBe(2); }});\n\
         test.skip('later', () => {{}});\ntest('passes', () => {{}});\n"
    );
    let files = [
        ("cases.test.js", text.as_str()),
        ("lost.test.js", "import './lost.js';"),
    ];
    let sample = project(runner, modules, &files);
    let (exit, passed, skipped, mut failures, doc) = run(&sample, &[]);
    assert_eq!((exit, passed, skipped), (1, 1, 1), "{doc:#}");
    // Bun tells such a file as an error, and since 1.5 as a case with a name of its own too.
    if runner == "bun" {
        failures.remove("lost.test.js (unhandled error)");
        says(&doc, "FG6012", "lost.js");
    } else {
        let lost = failures.remove("lost.test.js");
        assert_eq!(lost.as_deref(), Some("failed"), "{doc:#}");
    }
    let want = [
        ("cases.test.js fails", "failed"),
        ("cases.test.js flaky", "flaky"),
    ];
    let want = want.map(|(case, why)| (case.to_owned(), why.to_owned()));
    assert_eq!(failures, want.into(), "{doc:#}");
}

const AGAIN: &str = "() => { if (n++ < 2) throw new Error('again'); }";

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_gives_each_kind() {
    let import = "import { expect, test } from 'vitest';\n";
    let flaky = format!("test('flaky', {{ retry: 3 }}, {AGAIN});");
    gives_each_kind_of_result("vitest", "FG_WEB_VITEST", import, &flaky);
}

/// Jest has no such switch, so there the count of the skipped cases is all that tells.
#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_refuses_a_forgotten_only() {
    let text = "import { test } from 'vitest';\ntest.only('a', () => {});\ntest('b', () => {});\n";
    let sample = project("vitest", "FG_WEB_VITEST", &[("a.test.js", text)]);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert!(doc.to_string().contains(".only"), "{doc:#}");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_gives_each_kind() {
    let flaky = format!("jest.retryTimes(3);\ntest('flaky', {AGAIN});");
    gives_each_kind_of_result("jest", "FG_WEB_JEST", "", &flaky);
}

#[test]
#[ignore = "requires bun"]
fn bun_gives_each_kind() {
    let import = "import { expect, test } from 'bun:test';\n";
    let flaky = format!("test('flaky', {AGAIN}, {{ retry: 3 }});");
    gives_each_kind_of_result("bun", "", import, &flaky);
}

/// A source file that does not parse, as the failure that its test file gives. `import` loads it.
fn names_the_file_that_does_not_parse(runner: &str, modules: &str, import: &str) {
    let test = format!("{import}\ntest('x', () => {{ x; }});\n");
    let files = [
        ("price.test.js", test.as_str()),
        ("src/price.js", "const y = 1;\nconst x = );\n"),
    ];
    let sample = project(runner, modules, &files);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 1, "{doc:#}");
    let place = match doc["failures"][0]["location"].as_str() {
        Some(place) => place.to_owned(),
        None => place_of_the_fault(&doc),
    };
    assert!(place.starts_with("src/price.js:2"), "{place}: {doc:#}");
}

fn place_of_the_fault(doc: &Value) -> String {
    let at = &doc["diagnostics"][0]["location"];
    format!("{}:{}", at["file"].as_str().unwrap_or_default(), at["line"])
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_names_a_broken_file_and_a_broken_config() {
    let import = "import { test } from 'vitest';\nimport { x } from './src/price.js';";
    names_the_file_that_does_not_parse("vitest", "FG_WEB_VITEST", import);
    let files = [
        ("a.test.js", ""),
        ("vitest.config.ts", "export default {\n"),
    ];
    let sample = project("vitest", "FG_WEB_VITEST", &files);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 3, "{doc:#}");
    // Vitest 3 reads its config with esbuild, which says the line after the last one.
    let place = place_of_the_fault(&doc);
    assert!(place.starts_with("vitest.config.ts:"), "{place}: {doc:#}");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_names_a_broken_file_and_a_broken_config() {
    let import = "const { x } = require('./src/price.js');";
    names_the_file_that_does_not_parse("jest", "FG_WEB_JEST", import);
    let files = [
        ("a.test.js", ""),
        ("jest.config.js", "module.exports = {\n"),
    ];
    let sample = project("jest", "FG_WEB_JEST", &files);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "FG6021", "SyntaxError");
    assert_eq!(place_of_the_fault(&doc), "jest.config.js:2", "{doc:#}");
}

#[test]
#[ignore = "requires bun"]
fn bun_names_a_broken_file_and_says_why_it_found_no_test() {
    let import = "import { test } from 'bun:test';\nimport { x } from './src/price.js';";
    names_the_file_that_does_not_parse("bun", "", import);
    // Bun looks below `src` alone, where no file is a test.
    let files = [
        ("a.test.js", ""),
        ("src/a.js", ""),
        ("bunfig.toml", "[test]\nroot = 'src'\n"),
    ];
    let sample = project("bun", "", &files);
    let (exit, .., doc) = run(&sample, &[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "FG6021", "a.test.js");
}

/// The tool reads a filter against the names of suites and cases alone. A case's ID holds more:
/// its file, its project and the number that tells two cases of one name apart. So a text that is
/// only in those answers the same with a pass of the whole check as without one.
fn a_filter_ends_as_it_does_without_a_pass(runner: &str, modules: &str, more: &[(&str, &str)]) {
    let import = |text: &str| match runner {
        "jest" => text.to_owned(),
        "bun" => format!("import {{ test }} from 'bun:test';\n{text}"),
        _ => format!("import {{ test }} from 'vitest';\n{text}"),
    };
    // Bun does not say whether the second of two cases of one name is a second try.
    let twice = runner != "bun";
    let a = import(&"test('adds', () => {});\n".repeat(1 + usize::from(twice)));
    let spaced = import("test('holds', () => {});\n");
    // Bun has no projects, and keeps no pass of a file whose name holds a space.
    let (other, case) = match runner {
        "bun" => ("space.test.js", "space.test.js holds"),
        _ => ("with space.test.js", "with space.test.js |orchid| holds"),
    };
    let files = [("a.test.js", &*a), (other, &*spaced)];
    let sample = project(runner, modules, &[&files, more].concat());
    let (exit, passed, .., doc) = run(&sample, &[]);
    assert_eq!((exit, passed), (0, 2 + u64::from(twice)), "{doc:#}");
    for (words, reused) in [
        (["--filter", "orchid"], false),
        (["--filter", "space"], false),
        (["--filter", "2"], false),
        (["--filter", "add"], true),
        (["--filter", "adds#2"], twice),
        (["--filter", "holds"], true),
        (["--filter", other], true),
        (["--case", case], true),
    ] {
        let (exit, passed, .., doc) = run(&sample, &words);
        let fresh = run(&sample, &[&words[..], &["--no-cache"]].concat());
        assert_eq!((exit, passed), (fresh.0, fresh.1), "{words:?}: {doc:#}");
        let row = &doc["targets"][0];
        assert_eq!(!row["reused"].is_null(), reused, "{words:?}: {doc:#}");
    }
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn a_vitest_filter_ends_as_it_does_without_a_pass() {
    let named = (
        "vitest.config.mjs",
        "export default { test: { name: 'orchid' } };\n",
    );
    a_filter_ends_as_it_does_without_a_pass("vitest", "FG_WEB_VITEST", &[named]);
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn a_jest_filter_ends_as_it_does_without_a_pass() {
    let named = (
        "jest.config.js",
        "module.exports = { displayName: 'orchid' };\n",
    );
    a_filter_ends_as_it_does_without_a_pass("jest", "FG_WEB_JEST", &[named]);
}

#[test]
#[ignore = "requires bun"]
fn a_bun_filter_ends_as_it_does_without_a_pass() {
    a_filter_ends_as_it_does_without_a_pass("bun", "", &[]);
}

/// Naming a file or a folder runs only that file or folder, never a copy in another folder,
/// a sibling whose name starts with it, or a regex-special sibling.
fn runs_only_the_chosen_files(runner: &str, modules: &str) {
    let import = match runner {
        "jest" => "",
        "bun" => "import { expect, test } from 'bun:test';\n",
        _ => "import { expect, test } from 'vitest';\n",
    };
    let ok = |name: &str| format!("{import}test('{name}', () => {{ expect(1).toBe(1); }});\n");
    let bad = |name: &str| format!("{import}test('{name}', () => {{ expect(1).toBe(2); }});\n");
    let files = [
        ("a/x.test.js", ok("x")),
        ("a/x+1.test.js", ok("plus")),
        ("a/x.test.js.more.test.js", ok("more")),
        ("copy/a/x.test.js", bad("copy-x")),
        ("copy/a/x+1.test.js", bad("copy-plus")),
        ("a-extra/z.test.js", bad("extra")),
    ];
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (*p, s.as_str())).collect();
    let sample = project(runner, modules, &refs);

    // 1. Exact file list (including `+`, a regex metacharacter): runs only those two files.
    configure(
        &sample,
        runner,
        "parallel: false, files: ['a/x.test.js', 'a/x+1.test.js']",
    );
    let (exit, passed, skipped, failures, doc) = run(&sample, &["--no-cache"]);
    assert_eq!(
        (exit, passed, skipped, failures.len()),
        (0, 2, 0, 0),
        "{doc:#}"
    );

    // 2. Single case filter on a/x.test.js must not run copy/a/x.test.js or a/x.test.js.more.test.js.
    let (exit, passed, skipped, failures, doc) =
        run(&sample, &["--no-cache", "--case", "a/x.test.js x"]);
    assert_eq!(
        (exit, passed, skipped, failures.len()),
        (0, 1, 0, 0),
        "{doc:#}"
    );

    // 3. Exact folder: runs only the 3 files inside `a/`, never `copy/a/` or `a-extra/`.
    configure(&sample, runner, "parallel: false, files: ['a']");
    let (exit, passed, skipped, failures, doc) = run(&sample, &["--no-cache"]);
    assert_eq!(
        (exit, passed, skipped, failures.len()),
        (0, 3, 0, 0),
        "{doc:#}"
    );
}

#[test]
#[ignore = "requires bun"]
fn bun_runs_only_the_chosen_files() {
    runs_only_the_chosen_files("bun", "");
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_runs_only_the_chosen_files() {
    runs_only_the_chosen_files("vitest", "FG_WEB_VITEST");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_runs_only_the_chosen_files() {
    runs_only_the_chosen_files("jest", "FG_WEB_JEST");
}

fn web_case(runner: &str, name: &str, pass: bool) -> String {
    let head = match runner {
        "jest" => "",
        "bun" => "import { expect, test } from 'bun:test';\n",
        _ => "import { expect, test } from 'vitest';\n",
    };
    let rhs = if pass { 1 } else { 2 };
    format!("{head}test('{name}', () => {{ expect(1).toBe({rhs}); }});\n")
}

fn folder_filter_catches_computed_pattern(runner: &str, modules: &str, config: (&str, &str)) {
    let ok = web_case(runner, "a", true);
    let hidden = web_case(runner, "hidden", false);
    let other = web_case(runner, "sibling", false);
    let files = [
        ("tests/api/a.test.js", ok.as_str()),
        ("packages/y/tests/api/b.check.js", hidden.as_str()),
        ("tests/api-old/c.test.js", other.as_str()),
        config,
    ];
    let sample = project(runner, modules, &files);
    let (exit, passed, _, failures, doc) = run(&sample, &["--filter", "tests/api", "--no-cache"]);
    assert_eq!((exit, passed, failures.len()), (1, 1, 1), "{doc:#}");
    assert!(
        failures.contains_key("packages/y/tests/api/b.check.js hidden"),
        "{failures:?}"
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_folder_filter_runs_computed_patterns_and_linked_folders() {
    let cfg = (
        "vitest.config.mjs",
        "const ends = ['test', 'check'];\n\
         export default { test: { include: ends.map((e) => `**/tests/**/*.${e}.js`) } };\n",
    );
    folder_filter_catches_computed_pattern("vitest", "FG_WEB_VITEST", cfg);
    #[cfg(unix)]
    {
        let ok = web_case("vitest", "a", true);
        let hidden = web_case("vitest", "hidden", false);
        let sample = project(
            "vitest",
            "FG_WEB_VITEST",
            &[
                ("tests/api/a.test.js", &ok),
                ("elsewhere/b.test.js", &hidden),
            ],
        );
        std::os::unix::fs::symlink(
            "../../elsewhere",
            sample.dir.path().join("tests/api/linked"),
        )
        .expect("symlink");
        let (exit, passed, _, failures, doc) =
            run(&sample, &["--filter", "tests/api", "--no-cache"]);
        assert_eq!((exit, passed, failures.len()), (1, 1, 1), "{doc:#}");
    }
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_folder_filter_runs_computed_patterns_in_every_matching_folder() {
    let cfg = (
        "jest.config.js",
        "const ends = ['test', 'check'];\n\
         module.exports = { testMatch: ends.map((e) => `**/tests/**/*.${e}.js`) };\n",
    );
    folder_filter_catches_computed_pattern("jest", "FG_WEB_JEST", cfg);
}

#[cfg(unix)]
#[test]
#[ignore = "requires bun"]
fn bun_folder_filter_is_never_green_on_a_failing_linked_folder() {
    let ok = web_case("bun", "a", true);
    let hidden = web_case("bun", "hidden", false);
    let sample = project(
        "bun",
        "",
        &[
            ("tests/api/a.test.js", &ok),
            ("elsewhere/b.test.js", &hidden),
        ],
    );
    std::os::unix::fs::symlink(
        "../../elsewhere",
        sample.dir.path().join("tests/api/linked"),
    )
    .expect("symlink");
    let (exit, _, _, _, doc) = run(&sample, &["--filter", "tests/api", "--no-cache"]);
    // Bun reports the linked file by its real path, so the judge refuses with exit 3 (never green).
    assert_eq!(exit, 3, "{doc:#}");
}

fn folder_filter_stays_within_the_groups_paths(runner: &str, modules: &str) {
    let ok = web_case(runner, "a", true);
    let outside = web_case(runner, "outside", false);
    let sample = project(
        runner,
        modules,
        &[
            ("tests/api/a.test.js", &ok),
            ("tests/other/o.test.js", &outside),
        ],
    );
    configure(&sample, runner, "files: ['tests/api']");
    let (exit, passed, skipped, failures, doc) =
        run(&sample, &["--filter", "./tests", "--no-cache"]);
    assert_eq!(
        (exit, passed, skipped, failures.len()),
        (0, 1, 0, 0),
        "{doc:#}"
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST, a node_modules folder with Vitest 3 or newer"]
fn vitest_folder_filter_stays_within_the_groups_paths() {
    folder_filter_stays_within_the_groups_paths("vitest", "FG_WEB_VITEST");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST, a node_modules folder with Jest 29 or 30"]
fn jest_folder_filter_stays_within_the_groups_paths() {
    folder_filter_stays_within_the_groups_paths("jest", "FG_WEB_JEST");
}

#[test]
#[ignore = "requires bun"]
fn bun_folder_filter_stays_within_the_groups_paths() {
    folder_filter_stays_within_the_groups_paths("bun", "");
}
