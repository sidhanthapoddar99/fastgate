//! A Go target in a project with a reads table keeps its pass after an edit that none of its test
//! programs is built from or reads: a document outside every package. An edit that one of them
//! reads runs it again: a file the table names, tracked or ignored, a file of a package, the
//! module's `go.mod`, a file that Git ignores and a package embeds, and the programs Go starts. A
//! target built from C, SWIG or assembly code, whose headers Go's build cache does not see, keeps
//! no pass.

use crate::common::{Sample, assert_reused, commit, document, target, write};
use serde_json::Value;
use std::path::Path;

const CONFIG: &str = "[target.go]\nrunner = 'go'\nthreads = 2\n\
[target.go.env]\nGOENV = 'off'\nGOFLAGS = ''\nGOTOOLCHAIN = 'local'\nCGO_ENABLED = '1'\n";

/// Package `a` fails unless the data file outside its folder says `ok`.
const A_TEST: &str = r#"package a
import ("os"; "strings"; "testing")
func TestData(t *testing.T) {
    for _, path := range []string{READS} {
        said, err := os.ReadFile(path)
        if err != nil || strings.TrimSpace(string(said)) != "ok" { t.Fatal(path, string(said), err) }
    }
}
"#;

const B_TEST: &str = "package b\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n";

const TABLE: &str = "[go]\n\"example.test/m/a\" = [\"data/**\"]\n";

/// Package `a`'s test, reading each of `paths`, relative to its folder.
fn a_test(paths: &[&str]) -> String {
    let quoted: Vec<String> = paths.iter().map(|path| format!("{path:?}")).collect();
    A_TEST.replace("READS", &quoted.join(", "))
}

/// A module with packages `a` and `b` and nothing at its root, and the table when given, shaped
/// further by `shape` before its first commit.
fn project(table: Option<&str>, shape: impl FnOnce(&Path)) -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write(dir, "fastgate.toml", CONFIG);
    write(dir, "go.mod", "module example.test/m\n\ngo 1.24\n");
    write(dir, "a/a_test.go", &a_test(&["../data/input.txt"]));
    write(dir, "b/b_test.go", B_TEST);
    write(dir, "data/input.txt", "ok\n");
    write(dir, "docs/notes.md", "notes\n");
    if let Some(table) = table {
        write(dir, ".fastgate/reads.toml", table);
    }
    shape(dir);
    commit(dir, "Go reads table fixture");
    sample
}

fn ignore(dir: &Path, line: &str) {
    let path = dir.join(".gitignore");
    let text = std::fs::read_to_string(&path).unwrap();
    write(dir, ".gitignore", &format!("{text}{line}\n"));
}

/// The exit code and report of a run of the target, and whether it reused its pass.
fn run(sample: &Sample) -> (i32, Value, bool) {
    let mut command = sample.kept_command();
    for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    let out = command.args(["run", "go", "--json"]).output();
    let (doc, exit) = document(&out.expect("run fastgate"));
    let reused = !target(&doc, "go")["reused"].is_null();
    (exit, doc, reused)
}

#[track_caller]
fn ran(sample: &Sample) {
    let (exit, doc, reused) = run(sample);
    assert_eq!(exit, 0, "{doc}");
    assert!(!reused, "the edit kept the pass: {doc}");
}

#[track_caller]
fn kept(sample: &Sample) {
    let (exit, doc, _) = run(sample);
    assert_eq!(exit, 0, "{doc}");
    assert_reused(&doc, &["go"]);
}

/// After an edit that breaks a test, a run starts the tests and fails.
#[track_caller]
fn broke(sample: &Sample) {
    let (exit, doc, reused) = run(sample);
    assert!(!reused, "a pass was kept after an edit a test reads: {doc}");
    assert_ne!(exit, 0, "{doc}");
}

#[test]
fn an_edit_no_go_test_reads_keeps_the_pass_and_any_other_runs_the_target() {
    let sample = project(Some(TABLE), |_| {});
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);

    sample.write("b/extra.txt", "a new file in a package\n");
    ran(&sample);
    kept(&sample);
    sample.write("docs/new.md", "a new document\n");
    ran(&sample);
    kept(&sample);
    // The module's file sets the language version its code builds with.
    sample.write("go.mod", "module example.test/m\n\ngo 1.25\n");
    ran(&sample);
}

#[test]
fn a_file_a_go_test_reads_outside_its_package_counts_when_the_table_names_it() {
    let table = "[go]\n\"example.test/m/a\" = [\"data/**\", \"fixtures/**\"]\n";
    let sample = project(Some(table), |dir| {
        ignore(dir, "/fixtures/");
        write(dir, "fixtures/gen.txt", "ok\n");
        let reads = a_test(&["../data/input.txt", "../fixtures/gen.txt"]);
        write(dir, "a/a_test.go", &reads);
    });
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);
    sample.write("data/input.txt", "broken\n");
    broke(&sample);
    // Undone, the edit leaves the checkout as a pass proved it.
    sample.write("data/input.txt", "ok\n");
    kept(&sample);
    sample.write("fixtures/gen.txt", "broken\n");
    broke(&sample);
}

#[test]
fn without_a_table_that_narrows_every_edit_runs_the_go_target() {
    let tables = [
        None,
        Some("[go]\n\"example.test/m/a\" = [\"**\"]\n"),
        Some("[rust]\n\"a\" = [\"data/**\"]\n"),
    ];
    for table in tables {
        let sample = project(table, |_| {});
        ran(&sample);
        kept(&sample);
        sample.write("docs/notes.md", "other notes\n");
        ran(&sample);
    }
}

/// Package `c` takes `V` from a header outside its folder, through a cgo flag that no tool names.
fn with_cgo(dir: &Path) {
    write(dir, "include/v.h", "#define V 1\n");
    let code = "package c\n// #cgo CFLAGS: -I${SRCDIR}/../include\n// #include \"v.h\"\n\
                import \"C\"\nfunc V() int { return int(C.V) }\n";
    write(dir, "c/c.go", code);
    let test = "package c\nimport \"testing\"\nfunc TestV(t *testing.T) { if V() != 1 { t.Fatal(V()) } }\n";
    write(dir, "c/c_test.go", test);
}

#[test]
fn a_cgo_package_keeps_no_pass_even_with_its_own_entry() {
    // Go's build cache does not see a header outside the package's folder, so neither Go nor a
    // table can say when the package's build is fresh.
    let promise = format!("{TABLE}\"example.test/m/c\" = [\"include/**\"]\n");
    let sample = project(Some(&promise), with_cgo);
    ran(&sample);
    ran(&sample);
}

#[test]
fn an_ignored_file_a_package_embeds_counts_by_content() {
    let sample = project(Some(TABLE), |dir| {
        ignore(dir, "/e/dist/");
        write(dir, "e/dist/app.txt", "good\n");
        let code = "package e\nimport _ \"embed\"\n//go:embed dist/app.txt\nvar App string\n";
        write(dir, "e/e.go", code);
        let test = "package e\nimport (\"strings\"; \"testing\")\n\
                    func TestApp(t *testing.T) { if strings.TrimSpace(App) != \"good\" { t.Fatal(App) } }\n";
        write(dir, "e/e_test.go", test);
    });
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);
    sample.write("e/dist/app.txt", "bad\n");
    broke(&sample);
    sample.write("e/dist/app.txt", "good\n");
    kept(&sample);
}

#[test]
fn the_check_names_an_entry_that_is_no_package_and_a_package_that_builds_c_code() {
    let table = format!("{TABLE}\"example.test/m/gone\" = []\n\"b\" = []\n");
    let sample = project(Some(&table), with_cgo);
    let out = sample.kept_command().args(["check", "--json"]).output();
    let (found, exit) = document(&out.expect("the binary runs"));
    assert_eq!(exit, 2, "{found}");
    let found: Vec<&Value> = found["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|it| it["code"] == "FG4016")
        .collect();
    let says = |severity: &str, key: Option<&str>, said: &str| {
        found.iter().any(|it| {
            it["severity"] == severity
                && key.is_none_or(|key| it["location"]["key"] == key)
                && it["cause"].as_str().unwrap().contains(said)
        })
    };
    assert_eq!(found.len(), 3, "{found:?}");
    let gone = "go.\"example.test/m/gone\"";
    assert!(
        says("error", Some(gone), "no package `example.test/m/gone`"),
        "{found:?}"
    );
    let folder = "its import path `example.test/m/b`";
    assert!(says("error", Some("go.\"b\""), folder), "{found:?}");
    let native = "`example.test/m/c` builds C code with cgo";
    assert!(says("warning", None, native), "{found:?}");
}

/// The target's settings with `goflags` and the further settings `more` of its environment.
fn config(goflags: &str, more: &str) -> String {
    let config = CONFIG.replace("GOFLAGS = ''", &format!("GOFLAGS = '{goflags}'"));
    format!("{config}{more}")
}

#[test]
fn a_profile_that_goflags_names_counts_by_content() {
    let sample = project(Some(TABLE), |dir| {
        write(dir, "fastgate.toml", &config("-pgo=profiles/cpu.pprof", ""));
        // Go reads an empty file as a profile with no samples.
        write(dir, "profiles/cpu.pprof", "");
    });
    ran(&sample);
    kept(&sample);
    sample.write("docs/notes.md", "other notes\n");
    kept(&sample);
    sample.write("profiles/cpu.pprof", "not a profile\n");
    broke(&sample);
}

/// Package `a` fails unless Go stamped its program with a checkout that has no edits.
const CLEAN_TEST: &str = r#"package a
import ("runtime/debug"; "testing")
func TestClean(t *testing.T) {
    info, ok := debug.ReadBuildInfo()
    if !ok { t.Fatal("no build info") }
    stamped := false
    for _, setting := range info.Settings {
        if setting.Key == "vcs.modified" {
            stamped = true
            if setting.Value != "false" { t.Fatal(setting) }
        }
    }
    if !stamped { t.Fatal("no Git stamp") }
}
"#;

#[test]
fn a_go_target_whose_programs_hold_the_git_state_never_keeps_its_pass() {
    let sample = project(Some(TABLE), |dir| {
        write(dir, "fastgate.toml", &config("-buildvcs=true", ""));
        write(dir, "a/a_test.go", CLEAN_TEST);
    });
    ran(&sample);
    sample.write("docs/notes.md", "other notes\n");
    broke(&sample);
}

#[test]
fn a_released_cgo_package_keeps_no_pass() {
    let sample = project(Some(TABLE), |dir| {
        let include = dir.join("include");
        let flags = format!("CGO_CFLAGS = '-I{}'\n", include.display());
        write(dir, "fastgate.toml", &config("", &flags));
        write(dir, "include/project_value.h", "#define PROJECT_VALUE 1\n");
        let module = "module example.test/m\n\ngo 1.24\n\nrequire example.test/dep v1.0.0\n";
        write(dir, "go.mod", module);
        let list = "# example.test/dep v1.0.0\n## explicit; go 1.24\nexample.test/dep\n";
        write(dir, "vendor/modules.txt", list);
        let dep = "package dep\n// #include <project_value.h>\nimport \"C\"\n\
                   func Value() int { return int(C.PROJECT_VALUE) }\n";
        write(dir, "vendor/example.test/dep/dep.go", dep);
        let test = "package b\nimport (\"testing\"; \"example.test/dep\")\n\
                    func TestValue(t *testing.T) { if dep.Value() != 1 { t.Fatal(dep.Value()) } }\n";
        write(dir, "b/b_test.go", test);
    });
    ran(&sample);
    ran(&sample);
    sample.write("include/project_value.h", "#error changed\n");
    let (_, doc, reused) = run(&sample);
    assert!(
        !reused,
        "a pass was kept after an edit to the header: {doc}"
    );
}

/// Package `a` reads `seeds/value.txt`, which Git ignores, through a link to its folder: a link
/// inside a folder of the package that Git ignores, or one that Git tracks.
#[cfg(unix)]
#[test]
fn an_ignored_file_a_test_reads_through_a_link_to_its_folder_counts_by_content() {
    for (link, to, read) in [
        ("a/in", "../seeds", "in/value.txt"),
        ("a/gen/in", "../../seeds", "gen/in/value.txt"),
    ] {
        let sample = project(Some(TABLE), |dir| {
            ignore(dir, "/seeds/");
            ignore(dir, "/a/gen/");
            write(dir, "seeds/value.txt", "ok\n");
            std::fs::create_dir_all(dir.join(link).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, dir.join(link)).unwrap();
            write(dir, "a/a_test.go", &a_test(&["../data/input.txt", read]));
        });
        ran(&sample);
        kept(&sample);
        sample.write("seeds/value.txt", "broken\n");
        broke(&sample);
    }
}

/// Package `a` reads the tracked `seeds/value.txt` through a link to its folder, named like a log
/// file, in a folder of the package that Git ignores.
#[cfg(unix)]
#[test]
fn a_link_to_a_folder_named_like_a_log_file_counts_what_it_leads_to() {
    let sample = project(Some(TABLE), |dir| {
        ignore(dir, "/a/gen/");
        write(dir, "seeds/value.txt", "ok\n");
        std::fs::create_dir_all(dir.join("a/gen")).unwrap();
        std::os::unix::fs::symlink("../../seeds", dir.join("a/gen/in.log")).unwrap();
        write(
            dir,
            "a/a_test.go",
            &a_test(&["../data/input.txt", "gen/in.log/value.txt"]),
        );
    });
    ran(&sample);
    kept(&sample);
    sample.write("seeds/value.txt", "broken\n");
    broke(&sample);
}

#[cfg(target_os = "linux")]
#[test]
fn a_c_compiler_of_the_checkout_keeps_no_pass_where_go_s_own_c_code_builds_with_it() {
    // A script of the checkout can pass the compiler any include path.
    let sample = project(Some(TABLE), |dir| {
        let path = std::env::var("PATH").unwrap();
        let more = format!(
            "CC = 'mycc'\nPATH = '{}:{path}'\n",
            dir.join("tools").display()
        );
        write(dir, "fastgate.toml", &config("", &more));
        executable(dir, "tools/mycc", "#!/bin/sh\nexec cc \"$@\"\n");
        write(dir, "b/b_test.go", USER_TEST);
    });
    ran(&sample);
    ran(&sample);
}

#[test]
fn a_command_whose_import_path_ends_in_test_counts_by_content() {
    let sample = project(Some(TABLE), |dir| {
        write(
            dir,
            "cmd/demo.test/main.go",
            "package main\nfunc main() {}\n",
        );
    });
    ran(&sample);
    kept(&sample);
    let wrong = "package main\nvar _ int = \"wrong\"\nfunc main() {}\n";
    sample.write("cmd/demo.test/main.go", wrong);
    broke(&sample);
}

#[test]
fn an_ignored_file_the_table_names_counts_while_the_table_narrows_nothing() {
    // The module lies below the project's folder, and the data outside it.
    let table = "[go]\n\"example.test/m/a\" = [\"fixtures/**\"]\n";
    let sample = Sample::new();
    let dir = sample.dir.path();
    let config = config("-ldflags=-s", "").replace("runner = 'go'", "runner = 'go'\ncwd = 'mod'");
    write(dir, "fastgate.toml", &config);
    write(dir, "mod/go.mod", "module example.test/m\n\ngo 1.24\n");
    write(dir, "mod/a/a_test.go", &a_test(&["../../fixtures/gen.txt"]));
    write(dir, "fixtures/anchor.txt", "tracked\n");
    write(dir, "fixtures/gen.txt", "ok\n");
    write(dir, ".fastgate/reads.toml", table);
    ignore(dir, "/fixtures/gen.txt");
    commit(dir, "Go module below the project");
    ran(&sample);
    kept(&sample);
    sample.write("fixtures/gen.txt", "broken\n");
    broke(&sample);
}

/// Package `b`'s test, which `os/user` builds with Go's own C code on Linux.
const USER_TEST: &str = "package b\nimport (\"os/user\"; \"testing\")\n\
    func TestUser(t *testing.T) { if _, err := user.Current(); err != nil { t.Fatal(err) } }\n";

#[cfg(unix)]
fn executable(dir: &Path, path: &str, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    write(dir, path, text);
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(dir.join(path), mode).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn the_c_compiler_go_finds_counts_and_not_a_file_before_it_that_is_no_program() {
    // Two folders outside the checkout come first on the path: a `gcc` that is no program, then
    // one that is, which Go starts for its own C code. `-a` builds that code on each run.
    let real = std::process::Command::new("sh")
        .args(["-c", "command -v gcc"])
        .output();
    let real = String::from_utf8(real.expect("sh runs").stdout).unwrap();
    let tools = tempfile::tempdir().unwrap();
    let wrapper = |builds: &str| {
        format!(
            "#!/bin/sh\ncase \" $* \" in *\" --version \"*) exec '{}' \"$@\";; esac\n{builds}\n",
            real.trim()
        )
    };
    let (first, second) = (tools.path().join("first"), tools.path().join("second"));
    let sample = project(Some(TABLE), |dir| {
        let path = std::env::var("PATH").unwrap();
        let more = format!("PATH = '{}:{}:{path}'\n", first.display(), second.display());
        write(dir, "fastgate.toml", &config("-a", &more));
        write(dir, "b/b_test.go", USER_TEST);
    });
    write(tools.path(), "first/gcc", "not a program\n");
    executable(
        tools.path(),
        "second/gcc",
        &wrapper(&format!("exec '{}' \"$@\"", real.trim())),
    );
    ran(&sample);
    kept(&sample);
    executable(tools.path(), "second/gcc", &wrapper("exit 1"));
    broke(&sample);
}

#[cfg(unix)]
#[test]
fn the_go_program_on_the_path_counts_by_content() {
    let out = std::process::Command::new("go")
        .args(["env", "GOROOT"])
        .output();
    let root = String::from_utf8(out.expect("go runs").stdout).unwrap();
    let go = Path::new(root.trim()).join("bin/go");
    let shim = |tests: &str| format!("#!/bin/sh\n{tests}exec '{}' \"$@\"\n", go.display());
    let sample = project(Some(TABLE), |dir| {
        let path = std::env::var("PATH").unwrap();
        let more = format!("PATH = '{}:{path}'\n", dir.join("tools").display());
        write(dir, "fastgate.toml", &config("", &more));
        executable(dir, "tools/go", &shim(""));
    });
    ran(&sample);
    kept(&sample);
    sample.write("tools/go", &shim("[ \"$1\" = test ] && exit 3\n"));
    broke(&sample);
}

#[cfg(target_os = "linux")]
#[test]
fn go_s_own_c_code_under_a_compiler_setting_with_arguments_keeps_no_pass() {
    // `-I` in `CC` leads `os/user`'s C code to a header of the checkout.
    let sample = project(Some(TABLE), |dir| {
        let more = format!("CC = 'cc -I{}'\n", dir.join("include").display());
        write(dir, "fastgate.toml", &config("", &more));
        write(dir, "include/pwd.h", "#include_next <pwd.h>\n");
        write(dir, "b/b_test.go", USER_TEST);
    });
    ran(&sample);
    ran(&sample);
    sample.write("include/pwd.h", "#error changed\n");
    let (_, doc, reused) = run(&sample);
    assert!(
        !reused,
        "a pass was kept after an edit to the header: {doc}"
    );
}
