//! Packages that Go does not key by all they are built from.

use super::{GO, config, project, run_with_cache};
use crate::common::{fixture, go_seed};
use std::fs;

/// Go keys a package by the files of its own folder, and its assembly can read a header elsewhere.
#[test]
fn only_a_run_that_reuses_nothing_asks_for_such_a_package_and_compiles_it_again() {
    let test = "package limit\nimport \"testing\"\nfunc TestLimit(t *testing.T) { if Limit() != 10 { t.Fatal(Limit()) } }\n";
    let sample = project("package fixture\nimport \"testing\"\nfunc TestPlain(t *testing.T) {}\n");
    let dir = sample.dir.path();
    for folder in ["limit", "include"] {
        fs::create_dir(dir.join(folder)).unwrap();
    }
    let assembly = |load: &str| {
        format!(
            "#include \"textflag.h\"\n#include \"../include/limit.h\"\nTEXT ·Limit(SB), NOSPLIT, $0-8\n{load}\n\tRET\n"
        )
    };
    for (file, text) in [
        ("include/limit.h", "#define LIMIT 10\n"),
        ("limit/limit.go", "package limit\n\nfunc Limit() int64\n"),
        ("limit/limit_amd64.s", &assembly("\tMOVQ $LIMIT, ret+0(FP)")),
        (
            "limit/limit_arm64.s",
            &assembly("\tMOVD $LIMIT, R0\n\tMOVD R0, ret+0(FP)"),
        ),
        ("limit/limit_test.go", test),
    ] {
        fs::write(dir.join(file), text).unwrap();
    }
    // A `go` that notes each call and then runs the real one. Once `idle` is there, it compiles no
    // package again, which costs the most here: the call says enough.
    let tools = tempfile::tempdir().unwrap();
    let calls = tools.path().join("calls");
    let idle = tools.path().join("idle");
    let notes = format!(
        "echo \"$*\" >> '{}'\ncase \" $* \" in *' -a '*) [ ! -e '{}' ] || exit 1;; esac",
        calls.display(),
        idle.display()
    );
    let path = fixture::shim(tools.path(), "go", &notes);
    go_seed::fill_project(&sample);
    let go = |args: &[&str]| {
        let _ = fs::remove_file(&calls);
        // The forced build recompiles the standard library as well. The
        // small fixture allowance can stop Go before the test even runs.
        let env = [("PATH", path.as_str()), ("FG_TEST_COLD_MEMORY_MIB", "2048")];
        let (doc, exit) = run_with_cache(&sample, dir, args, &env, None);
        let calls = fs::read_to_string(&calls).unwrap();
        (
            exit,
            // The stored pass asks `go` too, for its version, its settings and its packages.
            calls
                .lines()
                .filter(|call| !call.starts_with("env ") && *call != "version")
                .filter(|call| !call.contains(",Imports,"))
                .map(str::to_owned)
                .collect::<Vec<_>>(),
            doc,
        )
    };
    let (exit, mut asked, doc) = go(&[]);
    assert_eq!(exit, 0, "{doc}");
    // Both start at once, so either can be the first.
    asked.sort();
    asked.dedup();
    assert!(asked[0].starts_with("list -deps -test "), "{asked:?}");
    // The first run has no content record, so it starts a fresh set of saved answers.
    assert_eq!(asked.len(), 2, "{asked:?}");
    let test =
        regex::Regex::new(r"^test -json -trimpath -skip=\^fastgate:[0-9a-f]{16}\$ \./\.\.\.$")
            .unwrap();
    assert!(test.is_match(&asked[1]), "{asked:?}");
    fs::write(dir.join("include/limit.h"), "#define LIMIT 99\n").unwrap();
    let (exit, asked, doc) = go(&["--no-cache"]);
    assert_eq!(exit, 1, "{doc}");
    assert!(asked[0].starts_with("list -deps -test "), "{asked:?}");
    let again = "test -json -count=1 -a -trimpath ./...";
    // The last question is for the stored pass that a failure deletes.
    let alone = |asked: &[String]| asked[1] == again && asked.len() == 3;
    assert!(
        alone(&asked) && asked[2].starts_with("list -deps "),
        "{asked:?}"
    );
    // A project can say the same for every run.
    let off = ("fastgate.yaml", "checks: { reuse: false }\n");
    sample.config(&[off, ("boundaries/go.yaml", GO)]);
    fs::write(&idle, "").unwrap();
    let (exit, asked, doc) = go(&[]);
    assert_eq!(exit, 3, "the tests did not start: {doc}");
    assert!(alone(&asked), "{asked:?}");
    config(&sample, GO);
    // Without such a package the build cache is right, so nothing is compiled again.
    fs::remove_dir_all(dir.join("limit")).unwrap();
    let (exit, asked, doc) = go(&["--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(
        asked[1..].iter().all(|call| !call.contains(" -a ")),
        "{asked:?}"
    );
}
