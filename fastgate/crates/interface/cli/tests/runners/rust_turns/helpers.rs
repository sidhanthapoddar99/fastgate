//! Cargo integration tests keep their own helper even when build groups change.

use super::super::rust_group::run_with;
use super::*;

/// Cargo compiles the helper's absolute path into each integration test. Both
/// cases start it only after the second build has installed its own helper.
#[test]
fn two_builds_of_a_binary_keep_their_own_helper_until_the_last_case() {
    let groups = "\
first: { packages: [app], programs: [tests], case-limit: 30s }
second: { packages: [app], programs: [tests], features: [x], case-limit: 30s }";
    let sample = workspace(groups.lines().last().unwrap(), &[("app", "")]);
    sample.machine("cpu=4");
    featured(&sample, "app");
    sample.write(
        "app/src/main.rs",
        r#"fn main() { println!("{}", cfg!(feature = "x")); }"#,
    );
    sample.write(
        "app/tests/client.rs",
        r#"
#[test]
fn client() {
    use std::path::Path;
    let mode = if cfg!(feature = "x") { "second" } else { "first" };
    let bin = env!("CARGO_BIN_EXE_app");
    if Path::new("../.git/warm").exists() {
        assert!(Path::new(bin).is_file());
        return;
    }
    marks::mark_and_wait(mode, 2);
    assert_eq!(std::env::var("CARGO_BIN_EXE_app").unwrap(), bin);
    let output = std::process::Command::new(bin).output().unwrap();
    std::fs::write(format!("../.git/{mode}.out"), &output.stdout).unwrap();
    assert_eq!(output.stdout, b"true\n");
}
"#,
    );
    crate::common::commit(sample.dir.path(), "one build of a helper");
    let env = [crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY];
    sample.write(".git/warm", "");
    let (doc, exit) = run_with(&sample, &["rust.second", "--no-cache"], &env);
    assert_eq!(exit, 0, "{doc}");
    fs::remove_file(sample.dir.path().join(".git/warm")).unwrap();
    sample.config(&[("boundaries/rust.yaml", &boundary(groups))]);
    crate::common::commit(sample.dir.path(), "two builds of the helper");
    let (doc, exit) = run_with(&sample, &["rust.first", "rust.second"], &env);
    assert_eq!(exit, 1, "{doc}");
    let answer = |group| fs::read(sample.dir.path().join(format!(".git/{group}.out"))).unwrap();
    assert_eq!(answer("first"), b"false\n");
    assert_eq!(answer("second"), b"true\n");
    assert_eq!(target(&doc, "rust.first")["cases"]["failed"], 1, "{doc}");
    assert_eq!(target(&doc, "rust.second")["cases"]["passed"], 1, "{doc}");
}

const GROUPS: &str = "\
first: { packages: [app], programs: [tests] }
second: { packages: [app], programs: [tests], features: [x] }
peer: { packages: [peer], programs: [tests] }";

fn project() -> Sample {
    let sample = workspace(
        GROUPS,
        &[
            ("app", ""),
            ("peer", "#[test] fn peer() {}"),
            ("extra", "#[test] fn extra() {}"),
        ],
    );
    featured(&sample, "app");
    sample.machine("cpu=4");
    sample.write(
        "app/src/main.rs",
        r#"fn main() { println!("{}", cfg!(feature = "x")); }"#,
    );
    sample.write(
        "app/tests/client.rs",
        r#"
#[test]
fn client() {
    let bin = env!("CARGO_BIN_EXE_app");
    let x = cfg!(feature = "x");
    std::fs::write(format!("../.git/{x}.path"), bin).unwrap();
    let output = std::process::Command::new(bin).output().unwrap();
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), x.to_string());
}
"#,
    );
    crate::common::commit(sample.dir.path(), "a helper with two feature sets");
    sample
}

#[test]
fn sharing_a_build_keeps_the_same_helper_folder() {
    let sample = project();
    let env = [crate::common::FIXED_QUEUE, crate::common::RUN_MEMORY];
    let check = |args: &[&str]| {
        let (doc, exit) = run_with(&sample, args, &env);
        assert_eq!(exit, 0, "{doc}");
        fs::read_to_string(sample.dir.path().join(".git/false.path")).unwrap()
    };
    let first = check(&["rust.first"]);
    assert_eq!(check(&[]), first);
    assert_eq!(check(&["rust.first", "--no-cache"]), first);
    let more = format!("{GROUPS}\nextra: {{ packages: [extra], programs: [tests] }}");
    sample.config(&[("boundaries/rust.yaml", &boundary(&more))]);
    assert_eq!(check(&["--no-cache"]), first);
}

#[test]
fn cargo_without_a_separate_build_folder_can_repeat_both_variants() {
    let sample = project();
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = metadata ]; then
    "$real" "$@" | python3 -c 'import json,sys; m=json.load(sys.stdin); m.pop("build_directory", None); print(json.dumps(m))'
    exit $?
fi
if [ "$1" = test ]; then
    exec python3 -c 'import os,sys
a=sys.argv[1:]
for i in range(len(a)-1,0,-1):
    if a[i].startswith("build.build-dir="): del a[i-1:i+1]
os.execv(a[0],a)' "$real" "$@"
fi
"#,
    );
    for _ in 0..2 {
        let (doc, exit) = run(&sample, &["--no-cache"], &path);
        assert_eq!(exit, 0, "{doc}");
    }
}

#[test]
fn cargo_restores_a_helper_moved_aside_after_its_marker_was_touched() {
    let sample = project();
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        r#"
if [ "$1" = test ] && [ -f .git/withdraw ]; then
    previous=
    for arg do
        if [ "$previous" = --target-dir ]; then
            test -f "$arg/.fastgate-helper" || exit 61
            mv "$arg" .git/old || exit 62
            rm .git/withdraw
            break
        fi
        previous="$arg"
    done
fi
"#,
    );
    for moved in [false, true] {
        if moved {
            sample.write(".git/withdraw", "");
        }
        let (doc, exit) = run(&sample, &["rust.first", "--no-cache"], &path);
        assert_eq!(exit, 0, "{doc}");
    }
    assert!(
        sample
            .dir
            .path()
            .join(".git/old/.fastgate-helper")
            .is_file()
    );
}
