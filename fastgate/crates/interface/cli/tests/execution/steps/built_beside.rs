//! A target of the run builds while the targets behind a shared step wait for their turn. What its
//! tool writes into its own output folder is no edit of the checkout, so it stops none of them.
//! What a step says that it reads still does.
use super::*;

/// The Rust target `app` and the commands `a` and `b` behind the step `gen`, which count every
/// file. The step ends once the build is on its way, and the build then waits until one of the
/// commands runs. The machine has room for the build and one command, so the other one starts later.
/// `rules` are further lines of the step.
fn beside_a_build(rules: &str) -> Sample {
    let s = Sample::new();
    let mut text = format!(
        "[machine]\ncpu='1'\nmemory='2GiB'\n[boundary.all]\npaths=['**']\n[step.gen]\ncommand=['sh','gen']\n{rules}\n\
         [target.app]\nboundary='all'\nrunner='rust'\nthreads=1\n"
    );
    for name in ["a", "b"] {
        text.push_str(&format!(
            "[target.{name}]\nboundary='all'\nrunner='command'\ncommand=['sh','check','{name}']\n\
             needs=['gen']\nthreads=1\n"
        ));
    }
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    let package = "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n";
    s.write("Cargo.toml", package);
    let lock = "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n";
    s.write("Cargo.lock", lock);
    let pin = "[toolchain]\nchannel = \"1.100.1\"\n";
    s.write("rust-toolchain.toml", pin);
    s.write("src/lib.rs", "#[test]\nfn holds() {}\n");
    s.write(
        "build.rs",
        r#"use std::{fs, path::Path, thread, time::Duration};
fn main() {
    println!("cargo:rerun-if-changed=src");
    fs::write(".git/building", "").unwrap();
    for _ in 0..200 {
        if Path::new(".git/go").exists() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("no command ran");
}
"#,
    );
    s.write(
        "gen",
        "for _ in $(seq 200); do if test -e .git/building; then break; fi; sleep 0.05; done\n",
    );
    s.write("check", "echo \"$1\" >> .git/order\n: > .git/go\n");
    s.write(".gitignore", "/target/\n");
    common::commit(s.dir.path(), "two commands beside a build");
    s
}

/// [`beside_a_build`] of a program. The command that runs first ends once the program is there, so
/// the other one always starts over a checkout that the build changed after the step.
fn beside_a_program(rules: &str) -> Sample {
    let s = beside_a_build(rules);
    s.write("src/main.rs", "fn main() { println!(\"one\"); }\n");
    s.write(
        "tests/it.rs",
        r#"#[test]
fn starts() {
    let mut app = std::process::Command::new(env!("CARGO_BIN_EXE_app"));
    assert!(app.status().unwrap().success());
}
"#,
    );
    s.write("check", &format!("echo \"$1\" >> .git/order\n{BUILDS}"));
    common::commit(s.dir.path(), "a program");
    s
}

/// Lets the build go on until its program is there.
const BUILDS: &str = r#": > .git/go
for _ in $(seq 200); do
    if test -x target/debug/app && ! cmp -s target/debug/app .git/was; then exit 0; fi
    sleep 0.05
done
exit 1
"#;

/// One run that builds, and the command that it started last or not at all.
fn built(s: &Sample, exit: i32) -> (Value, &'static str) {
    let git = s.dir.path().join(".git");
    let _ = std::fs::copy(s.dir.path().join("target/debug/app"), git.join("was"));
    for told in ["go", "building", "order"] {
        let _ = std::fs::remove_file(git.join(told));
    }
    let doc = checked(s, exit);
    let order = std::fs::read_to_string(git.join("order")).unwrap();
    (doc, if order.starts_with('a') { "b" } else { "a" })
}

fn checked(s: &Sample, exit: i32) -> Value {
    let args = ["run", "--cache", "--no-fail-fast"];
    let rustup = common::host_rustup_home();
    let env = [common::FIXED_QUEUE, ("RUSTUP_HOME", rustup.as_str())];
    let (doc, out) = s.json_env(&args, &env);
    assert_eq!(code(&out), exit, "{}", doc["diagnostics"]);
    doc
}

fn all_reused(s: &Sample) {
    let doc = checked(s, 0);
    for name in ["app", "a", "b"] {
        let cache = &common::target(&doc, name)["cache"];
        assert_eq!(cache["state"], "reused", "{name}: {cache}");
    }
}

/// How often the run warned that what a step made may not fit the files any more.
fn warned(doc: &Value) -> usize {
    let said = doc["diagnostics"].as_array().unwrap().iter();
    said.filter(|said| said["code"] == "FG6046").count()
}

/// The run makes Cargo's folder before Cargo does, with the mark that Cargo leaves in it. So the
/// folder counts for nobody from its first moment, whatever is in it by then.
#[test]
fn the_first_build_of_a_checkout_moves_no_input_of_a_command() {
    let s = beside_a_build("");
    let (doc, _) = built(&s, 0);
    assert_eq!(names(&doc, "steps"), ["gen"], "{doc}");
    let tag = std::fs::read_to_string(s.dir.path().join("target/CACHEDIR.TAG"));
    assert_eq!(tag.unwrap(), fastgate_base::ignored::CARGO_TAG);
    all_reused(&s);
}

#[test]
fn the_first_program_of_a_checkout_stops_no_command_behind_a_step() {
    let s = beside_a_program("");
    let (doc, last) = built(&s, 0);
    let cache = &common::target(&doc, last)["cache"];
    let why = cache["why"].as_str().unwrap_or_default();
    assert!(why.contains("`target/debug/app` appeared after"), "{cache}");
    assert_eq!(warned(&doc), 0, "the step could not read it: {doc}");
}

/// The step names nothing, so it may have read the older program.
#[test]
fn a_program_built_again_costs_the_pass_and_not_the_run() {
    let s = beside_a_program("");
    built(&s, 0);
    s.write("src/main.rs", "fn main() { println!(\"two\"); }\n");
    let (doc, last) = built(&s, 0);
    let cache = &common::target(&doc, last)["cache"];
    let why = cache["why"].as_str().unwrap_or_default();
    assert!(why.contains("`target/debug/app` changed after"), "{cache}");
    assert_eq!(warned(&doc), 1, "{}", doc["diagnostics"]);
}

#[test]
fn a_program_built_again_costs_nothing_behind_a_step_that_names_what_it_reads() {
    let s = beside_a_program("inputs=['gen']");
    built(&s, 0);
    s.write("src/main.rs", "fn main() { println!(\"two\"); }\n");
    let (doc, last) = built(&s, 0);
    assert_eq!(warned(&doc), 0, "{}", doc["diagnostics"]);
    let next = checked(&s, 0);
    let cache = &common::target(&next, last)["cache"];
    assert_eq!(cache["state"], "reused", "{cache}");
}

/// The step is slower than the build.
#[test]
fn a_program_built_while_a_step_runs_runs_the_step_once() {
    let s = beside_a_program("inputs=['gen']");
    s.write("gen", BUILDS);
    common::commit(s.dir.path(), "a step that ends after the build");
    for text in ["one", "two"] {
        let main = format!("fn main() {{ println!(\"{text}\"); }}\n");
        s.write("src/main.rs", &main);
        let (doc, _) = built(&s, 0);
        assert_eq!(names(&doc, "steps"), ["gen"], "{text}: {doc}");
        all_reused(&s);
    }
}

#[test]
fn a_program_that_a_step_reads_still_stops_the_command() {
    let s = beside_a_program("inputs=['gen','target/debug/app']");
    s.write("target/debug/app", "not built yet");
    let (doc, last) = built(&s, 3);
    let last = common::target(&doc, last);
    assert_eq!(last["status"], "not_run", "{doc}");
    let note = &last["cache"]["preparation"];
    assert_eq!(note["outcome"], "blocked", "{note}");
    assert_eq!(
        note["paths"],
        serde_json::json!(["target/debug/app"]),
        "{note}"
    );
}
