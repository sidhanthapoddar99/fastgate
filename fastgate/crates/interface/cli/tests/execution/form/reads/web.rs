//! Every file of the boundary counts for Bun, Vitest and Jest, whether a test imports it or not. A
//! file outside counts only when `reads` names it.

use super::super::wrong_green::{ALL, each_edit_is_seen};
use super::super::wrong_green_settings::roomy_in;
use super::Project;
use crate::common::Sample;

const QUIET: &str = "language: typescript\nlint: false\nformat: false\ntypecheck: false\n";
const BUN: &str = "test: { unit: { tool: bun } }\n";
const TEST: &str = "import { expect, test } from 'bun:test';\nimport { value } from './api';\n\
                    test('value', () => expect(value).toBe(1));\n";

/// The file of a boundary with the further lines `more`.
fn boundary(more: &str) -> String {
    format!("{QUIET}{more}")
}

#[track_caller]
fn state(project: &Project, what: &str, state: &str) {
    let (report, exit) = project.ask(&["run", "web.unit"]);
    assert_eq!(exit, 0, "{what}: {report:#}");
    assert_eq!(
        report["targets"][0]["cache"]["state"], state,
        "{what}: {report:#}"
    );
}

/// The files around and below a boundary that holds `web/` alone.
const AROUND: [(&str, &str); 9] = [
    ("web/package.json", "{ \"private\": true }"),
    ("web/value.test.ts", TEST),
    ("web/api.ts", "export { value } from './value';"),
    ("web/value.ts", "export const value = 1;"),
    ("web/unused.ts", "export const unused = true;"),
    ("web/notes.md", "notes"),
    ("data/extra.txt", "old"),
    ("shared.txt", "one"),
    ("beside.dat", "one"),
];

/// The boundary leaves `data/` and `shared.txt` out: the group names the first and the boundary the
/// second.
#[test]
#[ignore = "requires bun"]
fn reads_adds_files_from_outside_and_every_file_of_the_boundary_counts() {
    let web = boundary(
        "paths: [web/**]\nreads: [shared.txt]\n\
         test: { unit: { tool: bun, reads: [data/**] } }\n",
    );
    let config = [
        (".fastgate/fastgate.yaml", ALL),
        (".fastgate/boundaries/web.yaml", web.as_str()),
    ];
    let project = roomy_in(Sample::new(), &[&config, &AROUND[..]].concat());
    state(&project, "a first run", "fresh");
    state(&project, "nothing changed", "reused");
    for (file, text, want) in [
        ("web/notes.md", "other notes", "reused"),
        ("beside.dat", "two", "reused"),
        ("web/unused.ts", "export const unused = false;", "fresh"),
        // Git does not track this one yet.
        ("web/new.ts", "export const fresh = 1;", "fresh"),
        ("web/package.json", "{}", "fresh"),
        ("data/extra.txt", "new", "fresh"),
        ("shared.txt", "two", "fresh"),
    ] {
        project.write(file, text);
        state(&project, file, want);
        state(&project, "nothing changed since", "reused");
    }
    let red: &[&str] = &["web.unit"];
    let failing =
        "import { expect, test } from 'bun:test';\ntest('new', () => expect(1).toBe(2));\n";
    let two = "export const value = 2;";
    each_edit_is_seen(
        &project,
        &[
            ("a new test", "web/new.test.ts", failing, red),
            ("an imported file", "web/value.ts", two, red),
        ],
    );
}

/// No import shows any of these files: a name that is made as the test runs, a file that is opened,
/// and one that Bun loads before the tests.
#[test]
#[ignore = "requires bun"]
fn an_edit_of_a_file_that_no_import_names_brings_the_tests_back() {
    let web = boundary(&format!("paths: ['**']\n{BUN}"));
    let test = "import { expect, test } from 'bun:test';\nconst made = './made';\nconst asked = './asked';\n\
                test('made', async () => expect((await import(made)).value).toBe(1));\n\
                test('asked', () => expect(require(asked).value).toBe(1));\n\
                test('opened', async () => expect(await Bun.file('value.txt').text()).toBe('1'));\n\
                test('loaded', () => expect(globalThis.loaded).toBe(1));\n";
    let project = roomy_in(
        Sample::new(),
        &[
            (".fastgate/fastgate.yaml", ALL),
            (".fastgate/boundaries/web.yaml", &web),
            ("package.json", "{ \"private\": true }"),
            ("bunfig.toml", "[test]\npreload = ['./loaded.ts']\n"),
            ("a.test.ts", test),
            ("made.ts", "export const value = 1;"),
            ("asked.ts", "export const value = 1;"),
            ("value.txt", "1"),
            ("loaded.ts", "globalThis.loaded = 1;"),
        ],
    );
    let red: &[&str] = &["web.unit"];
    let two = "export const value = 2;";
    each_edit_is_seen(
        &project,
        &[
            ("a made name", "made.ts", two, red),
            ("a made name for require", "asked.ts", two, red),
            ("an opened file", "value.txt", "2", red),
            ("a loaded file", "loaded.ts", "globalThis.loaded = 2;", red),
        ],
    );
}

/// `tool` with the packages that the variable `modules` names. Its test takes one file by a plain name
/// and one by a name that is made as it runs.
fn node(tool: &str, modules: &str, test: &str) {
    let web = boundary(&format!(
        "paths: ['**']\ntest: {{ unit: {{ tool: {tool} }} }}\n"
    ));
    let packages = std::env::var(modules).expect("the packages of the tool");
    let manifest = format!("{{ \"devDependencies\": {{ \"{tool}\": \"*\" }} }}\n");
    let project = roomy_in(
        Sample::new(),
        &[
            (".fastgate/fastgate.yaml", ALL),
            (".fastgate/boundaries/web.yaml", &web),
            (".gitignore", "node_modules\n"),
            ("package.json", &manifest),
            ("a.test.js", test),
            ("value.js", "module.exports = 1;"),
            ("made.js", "exports.ok = () => true;"),
            ("notes.md", "old"),
        ],
    );
    let link = project.root().join("node_modules");
    std::os::unix::fs::symlink(packages, link).expect("a link");
    let red: &[&str] = &["web.unit"];
    each_edit_is_seen(
        &project,
        &[
            ("a named file", "value.js", "module.exports = 2;", red),
            ("a made name", "made.js", "exports.no = () => true;", red),
        ],
    );
    project.write("notes.md", "new");
    state(&project, "a document", "reused");
}

#[test]
#[ignore = "requires node and FG_WEB_JEST"]
fn an_edit_of_a_file_that_jest_loads_by_a_made_name_brings_the_tests_back() {
    let test = "const load = name => jest.createMockFromModule('./' + name);\n\
                test('plain', () => expect(require('./value')).toBe(1));\n\
                test('made', () => expect(typeof load('made').ok).toBe('function'));\n";
    node("jest", "FG_WEB_JEST", test);
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST"]
fn an_edit_of_a_file_that_vitest_loads_by_a_made_name_brings_the_tests_back() {
    let test = "import { expect, test } from 'vitest';\nconst load = name => require('./' + name);\n\
                test('plain', () => expect(require('./value')).toBe(1));\n\
                test('made', () => expect(typeof load('made').ok).toBe('function'));\n";
    node("vitest", "FG_WEB_VITEST", test);
}

/// The settings of a web tool in the folder around the project stop no pass.
#[test]
#[ignore = "requires bun"]
fn settings_around_the_project_leave_its_pass() {
    let web = boundary(&format!("paths: ['**']\n{BUN}"));
    for name in [
        "package.json",
        "tsconfig.json",
        "bunfig.toml",
        "vitest.config.ts",
        ".babelrc",
    ] {
        let around = tempfile::tempdir().expect("a folder");
        let text = if name.ends_with("json") { "{}" } else { "" };
        std::fs::write(around.path().join(name), text).expect("written");
        let project = roomy_in(
            Sample::on_disk_at(around.path()),
            &[
                (".fastgate/fastgate.yaml", ALL),
                (".fastgate/boundaries/web.yaml", &web),
                (
                    "x.test.ts",
                    "import { test } from 'bun:test';\ntest('ok', () => {});",
                ),
                ("beside.dat", "one"),
            ],
        );
        state(&project, name, "fresh");
        state(&project, name, "reused");
        project.write("beside.dat", "two");
        state(&project, name, "fresh");
    }
}

fn outside(tool: &str, modules: &str, test: &str) {
    let web = boundary(&format!(
        "paths: [web/**]\ntest: {{ unit: {{ tool: {tool} }} }}\n"
    ));
    let manifest = format!("{{ \"devDependencies\": {{ \"{tool}\": \"*\" }} }}\n");
    let other = test.replace("value", "second");
    // Jest starts a process for each thread it gets, and the sample's memory holds only a few.
    let sample = Sample::new();
    sample.machine("cpu=4");
    let project = Project::of(
        sample,
        &[
            (".fastgate/fastgate.yaml", ALL),
            (".fastgate/boundaries/web.yaml", &web),
            (".gitignore", "node_modules\n"),
            ("package.json", &manifest),
            ("web/a.test.js", test),
            ("web/b.test.js", &other),
            ("shared/second.js", "module.exports = 1;"),
            ("shared/value.js", "module.exports = 1;"),
            ("shared/unused.js", "module.exports = 1;"),
        ],
    );
    let packages = std::env::var(modules).expect("the packages of the tool");
    std::os::unix::fs::symlink(packages, project.root().join("node_modules")).expect("a link");
    state(&project, "before", "fresh");
    project.write("shared/unused.js", "module.exports = 33;");
    state(&project, "unrelated module", "reused");
    for file in ["shared/value.js", "shared/second.js"] {
        super::loaded_edit(&project, "web.unit", file, "module.exports = 33;");
    }
}

#[test]
#[ignore = "requires node and FG_WEB_JEST"]
fn jest_counts_loaded_modules_outside_the_boundary() {
    outside(
        "jest",
        "FG_WEB_JEST",
        "test('value', () => expect(require('../shared/value')).toBe(1));",
    );
}

#[test]
#[ignore = "requires node and FG_WEB_VITEST"]
fn vitest_counts_loaded_modules_outside_the_boundary() {
    let test = "import { expect, test } from 'vitest';\nimport value from '../shared/value.js';\n\
                test('value', () => expect(value).toBe(1));";
    outside("vitest", "FG_WEB_VITEST", test);
}
