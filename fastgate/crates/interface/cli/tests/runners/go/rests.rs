//! A run over a change that holds only Go source lets a package that starts programs rest, when Go
//! has its result. It proves less than a run of every package, so it stores no pass of the check.

use super::{GO, project};
use crate::common::{Sample, commit, document, target, write};
use serde_json::Value;
use std::fs;
use std::process::Command;

/// Starts its own program, which alone reads the files, so Go sees none of them.
const SERVER: &str = r#"package server
import ("os"; "os/exec"; "strings"; "testing")
func TestMain(m *testing.M) {
    if os.Getenv("SERVER_CHILD") != "1" { os.Exit(m.Run()) }
    for _, file := range []string{"data.txt", "testdata/sample.go"} {
        text, err := os.ReadFile(file)
        if err != nil || strings.Contains(string(text), "evil") { os.Exit(7) }
    }
    os.Exit(0)
}
func TestServes(t *testing.T) {
    child := exec.Command(os.Args[0])
    child.Env = append(os.Environ(), "SERVER_CHILD=1")
    if err := child.Run(); err != nil { t.Fatal(err) }
}
"#;
const CHANGED: &[&str] = &["--changed", "HEAD"];

/// The test beside the package `server`.
const QUIET: &str = "package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n";

struct Server {
    sample: Sample,
    /// The name of the check that runs the module.
    check: &'static str,
    edits: usize,
}

impl Server {
    /// A module with the package `server`, whose test is `test`, and one that it is not built
    /// from. The tests passed once, and their files are committed.
    fn new(test: &str) -> Self {
        Self::of(project(QUIET), "go.unit", test)
    }

    /// The same packages in the module of `sample`, whose tests are the check `check`.
    fn of(sample: Sample, check: &'static str, test: &str) -> Self {
        let dir = sample.dir.path();
        fs::remove_dir_all(dir.join(".fastgate-settings")).expect("removed");
        for (path, text) in [
            ("server/server_test.go", test),
            ("server/data.txt", "good"),
            ("server/testdata/sample.go", "good"),
            ("_built/built.go", "package built\nconst Good int = 1\n"),
        ] {
            write(dir, path, text);
        }
        let mut server = Self {
            sample,
            check,
            edits: 0,
        };
        server.edit_other();
        commit(server.sample.dir.path(), "a package that starts programs");
        server.rested(&[], 0);
        server
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.sample.kept_command();
        for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
            command.env_remove(name);
        }
        let cache = crate::common::go_seed::cache(self.sample.home.path());
        let args = ["run", "--json"].iter().chain(args);
        command.env("GOCACHE", cache).args(args);
        command
    }

    fn run(&self, args: &[&str], exit: i32) -> Value {
        let mut command = self.command(args);
        let out = command.output();
        let (doc, code) = document(&out.expect("run fastgate"));
        assert_eq!(code, exit, "{args:?} {doc}", args = command.get_args());
        doc
    }

    /// Runs the check and gives whether the package rested.
    #[track_caller]
    fn rested(&self, args: &[&str], exit: i32) -> bool {
        let doc = self.run(args, exit);
        let go = target(&doc, self.check);
        assert!(go["reused"].is_null(), "{doc}");
        let why = go["cache"]["why"].as_str().unwrap_or_default();
        let rested = why.contains("1 of its packages that can start programs rested");
        assert!(!(rested && why.contains("was stored")), "{why}");
        rested
    }

    /// What fastgate itself writes is known, so the change still holds only Go source.
    fn rests_beside_its_own_output(&self) {
        let path = self.sample.dir.path().join("out.json");
        let mut command = self.command(CHANGED);
        let status = command
            .stdout(fs::File::create(&path).expect("a file"))
            .status();
        assert!(status.expect("run fastgate").success());
        let doc: Value = serde_json::from_slice(&fs::read(&path).expect("read")).expect("a report");
        let why = target(&doc, self.check)["cache"]["why"]
            .as_str()
            .expect("a note");
        assert!(why.contains("can start programs rested"), "{why}");
        fs::remove_file(path).expect("removed");
    }

    /// Changes a package that nothing else is built from.
    fn edit_other(&mut self) {
        self.edits += 1;
        let test = format!("func Test{}(t *testing.T) {{}}", self.edits);
        self.other(&test);
    }

    fn other(&self, test: &str) {
        let text = format!("package other\nimport \"testing\"\n{test}\n");
        self.write("other/other_test.go", &text);
    }

    fn write(&self, path: &str, text: &str) {
        write(self.sample.dir.path(), path, text);
    }
}

#[test]
fn source_that_the_package_is_not_built_from_lets_it_rest_only_over_a_change() {
    let mut server = Server::new(SERVER);
    server.edit_other();
    assert!(server.rested(CHANGED, 0));
    let checked = server.run(CHANGED, 0);
    let go = target(&checked, server.check);
    assert_eq!(go["cached_by_go"]["packages"], 2, "{go}");
    assert!(go["cache"]["why"].as_str().unwrap().contains("was stored"));
    for args in [CHANGED, &[][..]] {
        let doc = server.run(args, 0);
        assert!(!target(&doc, server.check)["reused"].is_null(), "{doc}");
    }
    let named = ["--changed", "HEAD", "--filter", "TestServes"];
    for _ in 0..2 {
        server.edit_other();
        assert!(!server.rested(&named, 0), "a run of named cases");
    }
    server.edit_other();
    server.rests_beside_its_own_output();
    server.other("func TestBad(t *testing.T) { t.Fatal() }");
    assert!(server.rested(CHANGED, 1), "the edited package ran");

    // The quiet package can replay from Go's own cache. The server must run, and then the pass of
    // the whole check answers a run over a change too.
    server.edit_other();
    let fresh = server.run(&[], 0);
    let why = target(&fresh, "go.unit")["cache"]["why"].as_str().unwrap();
    assert!(why.contains("pass was stored"), "{fresh}");
    for args in [&[][..], CHANGED] {
        let doc = server.run(args, 0);
        assert!(!target(&doc, "go.unit")["reused"].is_null(), "{doc}");
    }
    server.edit_other();
    assert!(!server.rested(&["--changed", "HEAD", "--no-cache"], 0));
    // Its own source changed, so Go has no result.
    server.write(
        "server/server_test.go",
        &format!("{SERVER}func TestMore(t *testing.T) {{}}\n"),
    );
    assert!(!server.rested(CHANGED, 0));
}

/// Go sees none of the script's reads. The script can even read the edited Go file as data.
#[test]
fn a_repeat_checks_the_program_its_files_and_its_environment() {
    let test = SERVER.replace(
        "os.Exit(0)",
        r#"if exec.Command("../probe").Run() != nil { os.Exit(1) }; os.Exit(0)"#,
    );
    let sample = project(QUIET);
    let probe = sample.dir.path().join("probe");
    let good = "#!/bin/sh\n[ -z \"$PROBE_FAIL\" ] && grep -q good data.txt && ! grep -q evil ../other/other_test.go\n";
    crate::common::write_script(&probe, good);
    let mut server = Server::of(sample, "go.unit", &test);
    server.edit_other();
    assert!(server.rested(CHANGED, 0));
    let mut check = server.command(CHANGED);
    let out = check.env("PROBE_FAIL", "1").output().unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 1, "{doc}");

    server.edit_other();
    assert!(server.rested(CHANGED, 0));
    server.write("server/data.txt", "bad");
    server.run(CHANGED, 1);
    server.write("server/data.txt", "good");
    server.edit_other();
    assert!(server.rested(CHANGED, 0));
    crate::common::write_script(&probe, "#!/bin/sh\nexit 1\n");
    server.run(CHANGED, 1);
    crate::common::write_script(&probe, good);
    server.other("func TestOther(t *testing.T) {} // evil");
    assert!(server.rested(CHANGED, 0));
    server.run(CHANGED, 1);
}

/// Git does not show the file, and the pass of another check does. So the change holds more than
/// Go source, whichever check the run names.
#[test]
fn an_ignored_file_that_another_check_opened_runs_the_package() {
    let go = GO.replace("['**']", "[go.mod, '**/*.go', 'server/**']");
    let notes = "paths: ['notes/**']\ncustom:\n  note:\n    type: test\n    \
                 run: [sh, -c, 'cat notes/dist/a.txt || true']\n    reads: []\n";
    let sample = project(QUIET);
    sample.config(&[
        ("boundaries/go.yaml", &go),
        ("boundaries/notes.yaml", notes),
    ]);
    let mut server = Server::of(sample, "go.unit", SERVER);
    server.write(".gitignore", "/notes/dist/\n");
    server.write("notes/dist/a.txt", "one");
    commit(server.sample.dir.path(), "an ignored folder");
    let first = server.run(&["notes.note"], 0);
    let why = target(&first, "notes.note")["cache"]["why"].as_str();
    assert!(why.unwrap_or_default().contains("was stored"), "{why:?}");
    // The named run comes first: side by side, the file would count for both checks.
    for args in [&["go.unit", "--changed", "HEAD"][..], CHANGED] {
        server.edit_other();
        assert!(server.rested(args, 0), "{args:?}: nothing else moved");
        server.edit_other();
        server.write("notes/dist/a.txt", &format!("{} edits", server.edits));
        assert!(!server.rested(args, 0), "{args:?}: the ignored file moved");
        server.run(&["notes.note"], 0);
    }
}

#[test]
fn a_file_that_go_does_not_see_runs_the_package_while_the_change_holds_it() {
    let mut server = Server::new(SERVER);
    server.write("server/testdata/sample.go", "evil");
    server.edit_other();
    assert!(
        !server.rested(CHANGED, 1),
        "test data that looks like source"
    );
    server.write("server/testdata/sample.go", "good");
    let data = server.sample.dir.path().join("server/data.txt");
    fs::remove_file(data).expect("removed");
    server.edit_other();
    assert!(!server.rested(CHANGED, 1), "a deleted file");

    // One that broke before the base is red in the next whole run.
    server.write("server/data.txt", "evil");
    commit(
        server.sample.dir.path(),
        "break what only the program reads",
    );
    server.edit_other();
    assert!(
        server.rested(CHANGED, 0),
        "the change does not hold the file"
    );
    assert!(!server.rested(&[], 1));
}

#[test]
fn a_package_that_names_the_go_tool_never_rests() {
    let builds = r#"package server
import ("os/exec"; "testing")
func TestBuilds(t *testing.T) {
    if out, err := exec.Command("go", "build", "../_built").CombinedOutput(); err != nil { t.Fatal(string(out)) }
}
"#;
    let server = Server::new(builds);
    server.write(
        "_built/built.go",
        "package built\nconst Good int = \"evil\"\n",
    );
    assert!(!server.rested(CHANGED, 1));
}

/// Go says of such a package that it passed, and no case can show that it rested.
#[test]
fn a_package_without_a_case_never_rests() {
    let empty = SERVER.replace("func TestServes", "func serves");
    let empty = empty.replace("os.Exit(m.Run())", "serves(nil); os.Exit(m.Run())");
    let mut server = Server::new(&empty);
    server.write("server/data.txt", "evil");
    commit(
        server.sample.dir.path(),
        "break what only the program reads",
    );
    server.edit_other();
    assert!(
        !server.rested(CHANGED, 3),
        "it failed without a failed case"
    );
}
