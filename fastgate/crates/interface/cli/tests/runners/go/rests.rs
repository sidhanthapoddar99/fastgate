//! A run over a change that holds only Go source lets a package that starts programs rest, when Go
//! has its result. It proves less than a run of every package, so it stores no pass of the target.

use super::{CONFIG, project};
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

struct Server {
    sample: Sample,
    edits: usize,
}

impl Server {
    /// A module with the package `server`, whose test is `test`, and one that it is not built
    /// from. The tests passed once, and their files are committed.
    fn new(config: &str, test: &str) -> Self {
        let sample =
            project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
        let dir = sample.dir.path();
        fs::remove_dir_all(dir.join(".fastgate-settings")).expect("removed");
        crate::common::write_project(dir.join("fastgate.toml"), config).expect("config");
        for (path, text) in [
            ("server/server_test.go", test),
            ("server/data.txt", "good"),
            ("server/testdata/sample.go", "good"),
            ("_built/built.go", "package built\nconst Good int = 1\n"),
        ] {
            write(dir, path, text);
        }
        let mut server = Self { sample, edits: 0 };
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

    /// Runs the target and gives whether the package rested.
    #[track_caller]
    fn rested(&self, args: &[&str], exit: i32) -> bool {
        let doc = self.run(args, exit);
        let go = target(&doc, "go");
        assert!(go["reused"].is_null(), "{doc}");
        let why = go["cache"]["why"].as_str().unwrap_or_default();
        let rested = why.contains("1 of its packages that can start programs rested");
        assert!(!(rested && why.contains("was stored")), "{why}");
        rested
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
    let mut server = Server::new(CONFIG, SERVER);
    server.edit_other();
    assert!(server.rested(CHANGED, 0));
    assert!(server.rested(CHANGED, 0), "the first run stored no pass");
    server.other("func TestBad(t *testing.T) { t.Fatal() }");
    assert!(server.rested(CHANGED, 1), "the edited package ran");
    server.edit_other();
    assert!(!server.rested(&[], 0));
    server.edit_other();
    assert!(!server.rested(&["--changed", "HEAD", "--no-cache"], 0));
    // Its own source changed, so Go has no result.
    server.write(
        "server/server_test.go",
        &format!("{SERVER}func TestMore(t *testing.T) {{}}\n"),
    );
    assert!(!server.rested(CHANGED, 0));
}

#[test]
fn a_run_over_a_change_still_answers_from_a_pass_of_the_whole_target() {
    let mut server = Server::new(CONFIG, SERVER);
    server.edit_other();
    // The quiet package can replay from Go's own cache. The server
    // must run and the entire target must supply a reusable pass.
    let fresh = server.run(&[], 0);
    let why = target(&fresh, "go")["cache"]["why"].as_str().unwrap();
    assert!(why.contains("pass was stored"), "{fresh}");
    for args in [&[][..], CHANGED] {
        let doc = server.run(args, 0);
        assert!(!target(&doc, "go")["reused"].is_null(), "{doc}");
    }
}

#[test]
fn another_file_in_the_change_runs_the_package() {
    let mut server = Server::new(CONFIG, SERVER);
    for path in ["server/data.txt", "server/testdata/sample.go"] {
        server.write(path, "evil");
        assert!(!server.rested(CHANGED, 1), "{path}");
        server.edit_other();
        assert!(!server.rested(CHANGED, 1), "{path} and source");
        server.write(path, "good");
    }
    fs::remove_file(server.sample.dir.path().join("server/data.txt")).expect("removed");
    assert!(!server.rested(CHANGED, 1), "a deleted file");
}

#[test]
fn a_change_that_is_not_known_in_full_runs_the_package() {
    let config = format!("[selection]\nignore-untracked = ['scratch/**']\n{CONFIG}");
    let mut server = Server::new(&config, SERVER);
    server.edit_other();
    server.write("scratch/x.txt", "left out of the change");
    assert!(!server.rested(CHANGED, 0));
    fs::remove_dir_all(server.sample.dir.path().join("scratch")).expect("removed");
    server.edit_other();
    assert!(server.rested(CHANGED, 0));
}

/// Git does not show the file, and the pass of another target does. So the change holds more than
/// Go source, whichever target the run names.
#[test]
fn an_ignored_file_that_another_target_opened_runs_the_package() {
    let go = "[boundary.module]\npaths = ['go.mod', '**/*.go', 'server/**']\n\
              [target.go]\nboundary = 'module'\n";
    let note = "[boundary.notes]\npaths = ['notes/**']\n[target.note]\nboundary = 'notes'\n\
                runner = 'command'\ncommand = ['sh', '-c', 'cat notes/dist/a.txt || true']\n";
    let config = CONFIG.replace("[target.go]\n", go) + note;
    let mut server = Server::new(&config, SERVER);
    server.write(".gitignore", "/notes/dist/\n");
    server.write("notes/dist/a.txt", "one");
    commit(server.sample.dir.path(), "an ignored folder");
    let first = server.run(&["note"], 0);
    let why = target(&first, "note")["cache"]["why"].as_str();
    assert!(why.unwrap_or_default().contains("was stored"), "{why:?}");
    // The named run comes first: side by side, the file would count for both targets.
    for args in [&["go", "--changed", "HEAD"][..], CHANGED] {
        server.edit_other();
        assert!(server.rested(args, 0), "{args:?}: nothing else moved");
        server.edit_other();
        server.write("notes/dist/a.txt", &format!("{} edits", server.edits));
        assert!(!server.rested(args, 0), "{args:?}: the ignored file moved");
        server.run(&["note"], 0);
    }
}

#[test]
fn a_run_of_named_cases_runs_the_package() {
    let mut server = Server::new(CONFIG, SERVER);
    let named = ["--changed", "HEAD", "--filter", "TestServes"];
    for _ in 0..2 {
        server.edit_other();
        assert!(!server.rested(&named, 0));
    }
}

#[test]
fn a_file_that_broke_before_the_base_is_red_in_the_next_whole_run() {
    let mut server = Server::new(CONFIG, SERVER);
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
    let server = Server::new(CONFIG, builds);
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
    let mut server = Server::new(CONFIG, &empty);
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

/// What fastgate itself writes is known, so the change still holds only Go source.
#[test]
fn the_run_s_own_output_in_the_checkout_lets_the_package_rest() {
    let mut server = Server::new(CONFIG, SERVER);
    server.edit_other();
    let path = server.sample.dir.path().join("out.json");
    let mut command = server.command(CHANGED);
    let status = command
        .stdout(fs::File::create(&path).expect("a file"))
        .status();
    assert!(status.expect("run fastgate").success());
    let doc: Value = serde_json::from_slice(&fs::read(&path).expect("read")).expect("a report");
    let why = target(&doc, "go")["cache"]["why"].as_str().expect("a note");
    assert!(why.contains("can start programs rested"), "{why}");
}
