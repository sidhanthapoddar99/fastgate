//! A target's `wrap` starts once for each slot, and its cases inherit what it set. A wrap that
//! cannot carry a supervisor starts for each case.

use super::{project, run};
use crate::common::{Sample, commit, write_project, write_script};
use std::fs;

const CASES: usize = 24;
const SLOTS: usize = 2;

/// Cases that hold only under the wrap: its variable, its umask, its folder and an empty standard
/// input.
fn cases(more: &str) -> String {
    let mut text = String::from(
        r#"
#[cfg(test)]
fn wrapped() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::env::var("WRAPPED").as_deref(), Ok("yes"));
    let name = std::thread::current().name().unwrap().replace(':', "_");
    let file = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    std::fs::write(&file, "x").unwrap();
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(mode & 0o777, 0o600);
    assert!(std::path::Path::new("wrap.sh").exists());
    let mut said = String::new();
    std::io::stdin().read_to_string(&mut said).unwrap();
    assert_eq!(said, "");
}
"#,
    );
    for case in 0..CASES {
        text += &format!("#[test] fn case_{case}() {{ wrapped(); }}\n");
    }
    text + more
}

/// A project whose wrap notes each start, but those for Cargo and for the list of tests, and then
/// goes on with `last`.
fn wrapped(more: &str, last: &str) -> Sample {
    let sample = project(&cases(more));
    let root = sample.dir.path();
    fs::write(root.join(".git/info/exclude"), "/starts*\n").unwrap();
    let text = format!(
        "#!/bin/sh\nexport WRAPPED=yes\numask 077\n\
         case \" $* \" in *' --exact '*|*'__fastgate-native-cases'*) echo start >> starts ;; \
         *) exec \"$@\" ;; esac\n{last}\n"
    );
    write_script(&root.join("wrap.sh"), &text);
    write_project(
        root.join("fastgate.toml"),
        format!(
            "[target.rust]\nrunner = 'rust'\nlib = true\nbudget = '60s'\nthreads = {SLOTS}\n\
             wrap = ['./wrap.sh']\n"
        ),
    )
    .unwrap();
    commit(root, "a wrapped target");
    sample
}

fn starts(sample: &Sample) -> usize {
    let starts = fs::read_to_string(sample.dir.path().join("starts")).unwrap();
    starts.lines().count()
}

#[test]
fn a_wrap_starts_once_for_each_slot_and_every_case_inherits_what_it_set() {
    let sample = wrapped("", "exec \"$@\"");
    let result = run(&sample, 0);
    assert_eq!(result["cases"]["passed"], CASES, "{result}");
    let starts = starts(&sample);
    assert!((1..=SLOTS).contains(&starts), "{starts} starts: {result}");
}

/// What the wrap does would be lost for the cases, or would be missing from their logs.
#[test]
fn a_wrap_that_cannot_carry_a_supervisor_starts_for_each_case() {
    let loader = ["/lib64/ld-linux-x86-64.so.2", "/lib/ld-linux-aarch64.so.1"];
    let loader = loader.iter().find(|path| fs::exists(path).unwrap());
    let inside = loader.map(|loader| format!("exec {loader} \"$@\""));
    let wraps = [
        ("a child of the wrap", Some("\"$@\"".to_owned())),
        ("a word in the log", Some("echo hello\nexec \"$@\"".into())),
        ("a program that runs it inside itself", inside),
        (
            "a library in every process",
            Some("export LD_PRELOAD=libm.so.6\nexec \"$@\"".into()),
        ),
        (
            "it starts no other program",
            Some("case \" $* \" in *' --exact '*) exec \"$@\" ;; esac\nexit 9".into()),
        ),
    ];
    for (why, last) in wraps {
        let Some(last) = last else { continue };
        let sample = wrapped("", &last);
        let result = run(&sample, 0);
        assert_eq!(result["cases"]["passed"], CASES, "{why}: {result}");
        let starts = starts(&sample);
        // Each slot may have tried once before the first refusal was known.
        let tried = CASES..=CASES + SLOTS;
        assert!(tried.contains(&starts), "{why}: {starts} starts");
    }
}

/// The supervisor under the wrap ends what a case leaves behind, as one without a wrap does.
#[test]
fn what_a_case_leaves_running_is_ended_under_a_wrap_too() {
    let more = r#"
#[test] fn leaves() {
    let child = std::process::Command::new("sleep").arg("300").spawn().unwrap();
    std::fs::write("starts.pid", child.id().to_string()).unwrap();
}
"#;
    let sample = wrapped(more, "exec \"$@\"");
    let doc = run(&sample, 1);
    let pid = fs::read_to_string(sample.dir.path().join("starts.pid")).unwrap();
    let stat = fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    assert!(!stat.contains("sleep"), "{pid} still runs: {doc}");
    assert!((1..=SLOTS + 1).contains(&starts(&sample)), "{doc}");
}
