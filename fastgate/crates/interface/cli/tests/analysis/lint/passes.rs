//! Ruff, oxlint and oxfmt answered by their last pass. Nobody lists what each may read, so every
//! file of the checkout counts. Only a check of the whole unit keeps or takes a pass, so each one
//! here is a full gate.

use super::{RUFF, code, commit, fs, git, write};
use crate::common::Sample;
use serde_json::Value;

const OXLINT: &str = r#"
if [ "$1" = --version ]; then echo 'Version: 1.95.0'; exit 0; fi
if [ "$1" = --print-config ]; then echo '{"rules":{}}'; exit 0; fi
case "$*" in *--debug=files*) echo src/a.ts; exit 0 ;; esac
if grep -q bad src/a.ts; then
  echo '{"diagnostics":[{"message":"bad","code":"eslint(bad)","severity":"error","filename":"src/a.ts"}],"number_of_files":1}'
  exit 1
fi
echo '{"diagnostics":[],"number_of_files":1}'
"#;

const CONFIG: &str = r#"[gate]
without = ["typecheck"]
[target.python]
runner = "ruff"
rung = "lint"
version = "0.17.6"
root = "app"
paths = ["a.py", "b.py"]
launcher = ["sh"]
executable = "./ruff"
reads = ["app/*.py"]
[target.script]
runner = "oxlint"
rung = "lint"
version = "1.95.0"
root = "web"
paths = ["src"]
launcher = ["sh"]
executable = "./oxlint"
reads = ["web/src/**"]
[target.format]
runner = "oxfmt"
rung = "format"
version = "0.80.0"
root = "web"
paths = ["src"]
launcher = ["sh"]
executable = "./oxfmt"
reads = ["web/src/**"]
[boundary.lane-tests]
paths = ["notes.md"]
[target.tests]
runner = "command"
command = ["true"]
boundary = "lane-tests"
cache-inputs = "declared"
"#;

struct Project(Sample);

impl Project {
    fn new() -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        crate::common::write_project(root.join("fastgate.toml"), CONFIG).unwrap();
        let oxfmt = include_str!("../../../../../checks/lint/tests/fakes/oxfmt.sh");
        // The log of its calls would be one more file of the checkout that moves.
        let oxfmt = oxfmt.replace(">> calls.log", "> /dev/null");
        for (file, text) in [
            ("app/ruff", RUFF),
            ("app/ruff.toml", ""),
            ("app/a.py", "a = 1\n"),
            ("app/b.py", "b = 1\n"),
            ("web/oxlint", OXLINT),
            ("web/oxfmt", &oxfmt),
            ("web/src/a.ts", "export {}\n"),
            ("notes.md", "one\n"),
            (".gitignore", "node_modules/\ngen/\n"),
        ] {
            write(root, file, text);
        }
        commit(root, "three fast tools");
        Self(sample)
    }

    /// The lint rung's units in a full gate, which ends with `exit`, and whether it had a lease.
    #[track_caller]
    fn gate(&self, exit: i32) -> (Vec<Value>, bool) {
        let (doc, out) = self.0.json(&["gate", "--all"]);
        assert_eq!(code(&out), exit, "{doc:#}");
        let units = doc["rungs"][0]["details"]["units"].as_array();
        let units = units.unwrap_or_else(|| panic!("{doc:#}")).clone();
        (units, doc["lease"].is_string())
    }

    /// A gate that runs all three, and one that the passes of the first answer.
    #[track_caller]
    fn settled(&self, why: &str) {
        for reused in [false, true] {
            let (units, leased) = self.gate(0);
            assert_eq!(units.len(), 3, "{why}: {units:#?}");
            for unit in &units {
                assert_eq!(!unit["reused"].is_null(), reused, "{why}: {unit:#}");
            }
            assert_eq!(leased, !reused, "{why}");
        }
    }
}

#[test]
fn an_unchanged_gate_with_fast_linters_ends_before_the_queue_until_any_file_changes() {
    let project = Project::new();
    let root = project.0.dir.path();
    project.settled("the first gate");
    for (file, text) in [
        ("app/a.py", "a = 2\n"),
        ("web/src/a.ts", "export const a = 1\n"),
        ("app/ruff.toml", "line-length = 90\n"),
        ("web/.oxlintrc.json", "{}\n"),
        ("web/oxlint.config.ts", "export default {}\n"),
        ("web/data.csv", "read by a plugin\n"),
        ("gen/list.json", "ignored, and read by a plugin\n"),
        // They leave out what Git ignores, a listed file too.
        (".git/info/exclude", "b.py\n"),
        (".git/info/exclude", "\n"),
    ] {
        write(root, file, text);
        project.settled(file);
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "the same files"]);
    let (units, _) = project.gate(0);
    let reused = units.iter().all(|unit| !unit["reused"].is_null());
    assert!(reused, "a commit changes no file: {units:#?}");
    // A plugin of oxlint is an installed package. Ruff has none.
    let package = "node_modules/plugin/package.json";
    write(root, package, "{\"version\":\"1.0.0\"}\n");
    let (units, _) = project.gate(0);
    for (name, reused) in [("python", true), ("script", false), ("format", false)] {
        let unit = units.iter().find(|unit| unit["name"] == name).unwrap();
        assert_eq!(!unit["reused"].is_null(), reused, "{unit:#}");
    }
}

/// Ruff also takes a config of the person, which no file of the checkout names.
#[test]
fn a_new_config_of_the_person_ends_the_pass() {
    let project = Project::new();
    fs::remove_file(project.0.dir.path().join("app/ruff.toml")).unwrap();
    project.settled("the first gate");
    let own = project.0.home.path().join(".config/ruff");
    fs::create_dir_all(&own).unwrap();
    for text in ["", "line-length = 90\n"] {
        fs::write(own.join("ruff.toml"), text).unwrap();
        let (units, _) = project.gate(0);
        let ruff = units.iter().find(|unit| unit["name"] == "python").unwrap();
        assert!(ruff["reused"].is_null(), "{text:?}: {ruff:#}");
    }
}

/// Git's ignore files of the person can hide a listed file from each of the tools.
#[test]
fn an_edit_of_the_persons_ignore_files_ends_the_passes() {
    let project = Project::new();
    project.settled("the first gate");
    let home = project.0.home.path();
    fs::create_dir_all(home.join(".config/git")).unwrap();
    for (file, text) in [
        (".config/git/ignore", "b.py\n"),
        (".config/git/ignore", ""),
        (".gitconfig", "[core]\n\texcludesFile = ~/mine\n"),
        ("mine", "b.py\n"),
        ("mine", ""),
    ] {
        fs::write(home.join(file), text).unwrap();
        project.settled(file);
    }
}

/// A config of oxlint can lead out of the checkout, where nothing says that a file changed.
struct Leads {
    project: Project,
    outside: tempfile::TempDir,
}

/// Configs that stay in the checkout. What the first imports and what the second loads counts too.
const IMPORTS: &str = "import rules from './rules.js'\nimport more from './more'\n// it's fine: ['../*', '../../**']\n";
const LOADS: &str = r#"{"$schema":"../node_modules/oxlint/schema.json","jsPlugins":["./own"],"rules":{"no-restricted-imports":["error","../*"]}}"#;

impl Leads {
    fn new() -> Self {
        let outside = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("plugin.js", ""),
            ("base.json", "{}"),
            ("shared.ts", ""),
            ("folder/index.js", ""),
        ] {
            write(outside.path(), file, text);
        }
        let project = Project::new();
        let root = project.0.dir.path();
        write(root, "web/rules.ts", "export default {}\n");
        write(root, "web/more/index.ts", "export default {}\n");
        write(root, "web/own.js", "module.exports = {}\n");
        Self { project, outside }
    }

    /// `file` leaves a pass with the text `inside`, and none while it holds `leading_out`, where
    /// `{out}` is the folder outside.
    fn no_pass_while(&self, file: &str, inside: &str, leading_out: &str) {
        let out = self.outside.path().display().to_string();
        let leading_out = leading_out.replace("{out}", &out);
        // The second gate says whether the first kept a pass.
        for (text, kept) in [(inside, true), (&leading_out, false), (inside, true)] {
            write(self.project.0.dir.path(), file, text);
            self.project.gate(0);
            let (units, _) = self.project.gate(0);
            let script = units.iter().find(|unit| unit["name"] == "script").unwrap();
            assert_eq!(!script["reused"].is_null(), kept, "{text}: {script:#}");
        }
    }
}

#[test]
fn a_config_that_leads_out_of_the_checkout_leaves_no_pass() {
    let leads = Leads::new();
    leads.no_pass_while(
        "web/oxlint.config.ts",
        IMPORTS,
        "import rules from \"{out}/plugin.js\"\n",
    );
    leads.no_pass_while(
        "web/tsconfig.json",
        r#"{"include":["src"]}"#,
        r#"{"extends":"{out}/base.json"}"#,
    );
}

/// The config names a folder, whose file names one without its ending and a folder.
#[test]
fn an_imported_folder_that_leads_out_of_the_checkout_leaves_no_pass() {
    let leads = Leads::new();
    write(leads.project.0.dir.path(), "web/oxlint.config.ts", IMPORTS);
    for to in ["shared", "folder"] {
        let leading_out = format!("export * from '{{out}}/{to}'\n");
        leads.no_pass_while("web/more/index.ts", "export default {}\n", &leading_out);
    }
}

/// `.js` can stand for a file in TypeScript, in the config and in what it imports.
#[test]
fn an_import_by_another_ending_that_leads_out_of_the_checkout_leaves_no_pass() {
    let leads = Leads::new();
    write(leads.project.0.dir.path(), "web/oxlint.config.ts", IMPORTS);
    for (file, to) in [
        ("web/more/index.ts", "shared.js"),
        ("web/rules.ts", "plugin.js"),
    ] {
        let leading_out = format!("export * from '{{out}}/{to}'\n");
        leads.no_pass_while(file, "export default {}\n", &leading_out);
    }
}

#[test]
fn a_plugin_that_leads_out_of_the_checkout_leaves_no_pass() {
    let leads = Leads::new();
    leads.no_pass_while(
        "web/.oxlintrc.json",
        LOADS,
        r#"{"jsPlugins":[{"name":"own","specifier":"{out}/plugin.js"}]}"#,
    );
    leads.no_pass_while(
        "web/own.js",
        "module.exports = {}\n",
        "module.exports = require('{out}/shared')\n",
    );
}

#[test]
fn a_finding_leaves_no_pass_and_takes_the_one_of_the_whole_unit() {
    let project = Project::new();
    let root = project.0.dir.path();
    project.settled("the first gate");
    write(root, "web/src/a.ts", "bad and ugly\n");
    write(root, "app/b.py", "bad\n");
    for _ in 0..2 {
        let (units, _) = project.gate(1);
        for unit in &units {
            assert_eq!(unit["status"], "failed", "{unit:#}");
        }
    }
    write(root, "web/src/a.ts", "export {}\n");
    write(root, "app/b.py", "b = 1\n");
    let (units, _) = project.gate(0);
    assert!(units.iter().all(|unit| unit["status"] == "passed"));
}

/// A `git` in front of the real one, which logs each call to `log`.
fn logged_git(log: &std::path::Path, bin: &std::path::Path) -> String {
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .expect("a real Git");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        log.display(),
        real.display()
    );
    crate::common::write_script(&bin.join("git"), &body);
    format!("{}:{path}", bin.display())
}

/// The linters' look before the queue starts from the looks at the tests, so it lists nothing. An
/// edit that the linters must read ends it there, and their worker looks once before the tools run
/// and once after.
#[test]
fn a_gate_after_an_edit_shares_one_listing_between_the_looks_before_the_queue() {
    let project = Project::new();
    let outside = tempfile::tempdir().unwrap();
    let log = outside.path().join("calls");
    let path = logged_git(&log, outside.path());
    let calls = |text: &str| {
        write(project.0.dir.path(), "web/src/a.ts", text);
        fs::write(&log, "").unwrap();
        let (doc, out) = project.0.json_env(&["gate", "--all"], &[("PATH", &path)]);
        assert_eq!(code(&out), 0, "{doc:#}");
        (doc, fs::read_to_string(&log).unwrap())
    };
    calls("export {}\n");
    calls("export {}\n");
    let (doc, calls) = calls("export const a = 1\n");
    let tests = &doc["rungs"][2]["details"]["targets"][0];
    assert!(!tests["reused"].is_null(), "{doc:#}");
    let ignored = |call: &&str| call.contains("--directory --ignored");
    // The first look at the tests and the one that confirms it, then in the worker the linters'
    // look before and after they ran and the two at the tests.
    let listed = calls.lines().filter(ignored).count();
    assert!(listed <= 6, "{listed} times:\n{calls}");
}
