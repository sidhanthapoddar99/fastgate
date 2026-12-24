//! Targets that share one build behind a step that names its `outputs`. What the step makes costs
//! none of them its pass, also not the one that the step runs for. A later edit of it costs all,
//! and so does a save of what the step had read by then.

use super::{Checkout, ONE_THREAD, assert_no_stale_warning};
use crate::common::{document, target, write};
use serde_json::Value;
use std::process::Stdio;
use std::time::{Duration, Instant};

const NAMES: [&str; 4] = ["t1", "t2", "t3", "t4"];
/// The step waits after its read while `.git/hold` is there. No look lists what lies in `.git`.
const CONFIG: &str = "[step.make]\ncommand = ['sh', '-c', 'mkdir -p gen; cat seed > gen/made; \
                      if [ -e .git/hold ]; then : > .git/ready; \
                      until [ -e .git/release ]; do sleep 0.02; done; fi']\n\
                      inputs = ['seed']\noutputs = ['gen/made']\n\
                      [boundary.crates]\npaths = ['t*/**', 'seed', 'Cargo.toml', 'Cargo.lock']\n";
const READS: &str =
    "#[test]\nfn reads() { assert!(include_str!(\"../../gen/made\").starts_with(\"good\")); }\n";
/// Stands for a person who edits the file after the step and the build.
const EDITS: &str = "#[test]\nfn edits() {\n    \
                     assert!(include_str!(\"../../gen/made\").starts_with(\"good\"));\n    \
                     std::fs::write(\"../gen/made\", \"good, by hand\").unwrap();\n}\n";

/// The four targets behind the step, with `first` the library of the first one. With `parts` they
/// are the parts of the target `all`, which needs the step.
fn checkout(first: &str, parts: bool) -> Checkout {
    // Without `lib`, fastgate finds the file that the sources include before the first build.
    let target = |name| {
        let says = match parts {
            true => "selection = 'opt-in'",
            false => "needs = ['make']",
        };
        format!(
            "[target.{name}]\nboundary = 'crates'\nrunner = 'rust'\npackages = ['{name}']\n{says}\n"
        )
    };
    let targets = NAMES.map(target).concat();
    let all = match parts {
        true => {
            "[target.all]\nrunner = 'parts'\nparts = ['t1', 't2', 't3', 't4']\nneeds = ['make']\n"
        }
        false => "",
    };
    let crates = NAMES.map(|name| (name, "", if name == "t1" { first } else { READS }));
    let config = format!("{ONE_THREAD}{CONFIG}{targets}{all}");
    Checkout::new(&config, &crates, |root| {
        write(root, ".gitignore", "/target\n/gen/\n");
        write(root, "seed", "good");
    })
}

/// The names that a run of the four selects.
fn selection(parts: bool) -> &'static [&'static str] {
    if parts { &["all"] } else { &NAMES }
}

/// How many of the four reused a pass in the run of `report`, and how many stored one.
#[track_caller]
fn kept(report: &Value, parts: bool) -> (usize, usize) {
    let rows: Vec<Value> = match parts {
        true => target(report, "all")["parts"].as_array().unwrap().clone(),
        false => NAMES.map(|name| target(report, name).clone()).to_vec(),
    };
    assert_eq!(rows.len(), NAMES.len(), "{report}");
    let count = |is: &dyn Fn(&Value) -> bool| rows.iter().filter(|row| is(row)).count();
    let why = |row: &Value| row["cache"]["why"].to_string();
    (
        count(&|row| !row["reused"].is_null()),
        count(&|row| why(row).contains("a verified pass was stored")),
    )
}

/// One green run of the four, and what [`kept`] says of it.
#[track_caller]
fn run(checkout: &Checkout, parts: bool) -> (Value, (usize, usize)) {
    let (report, exit) = checkout.run(selection(parts));
    assert_eq!(exit, 0, "{report}");
    let kept = kept(&report, parts);
    (report, kept)
}

#[test]
fn an_edit_of_what_the_step_reads_costs_one_run() {
    for parts in [false, true] {
        let checkout = checkout(READS, parts);
        for seed in ["good", "good, and edited", "good, and edited again"] {
            write(&checkout.dir, "seed", seed);
            let built = checkout.builds().len();
            let (report, kept) = run(&checkout, parts);
            assert_eq!(checkout.builds().len(), built + 1, "one build: {report}");
            assert_eq!(kept, (0, 4), "{seed}: {report}");
            assert_no_stale_warning(&report);
            let (report, kept) = run(&checkout, parts);
            assert_eq!(kept, (4, 0), "{seed}: {report}");
        }
    }
}

#[test]
fn an_edit_of_the_steps_output_after_the_build_costs_every_pass() {
    for parts in [false, true] {
        let checkout = checkout(EDITS, parts);
        for _ in 0..2 {
            let (report, kept) = run(&checkout, parts);
            assert_eq!(kept, (0, 0), "{report}");
        }
    }
}

/// The tests ran on what the step made of the old file. A pass under the files as they are now would
/// answer for code that nobody made of them.
#[test]
fn a_save_of_what_the_step_had_read_costs_every_pass() {
    for parts in [false, true] {
        let checkout = checkout(READS, parts);
        let git = checkout.dir.join(".git");
        write(&git, "hold", "");
        let mut run = checkout.command(selection(parts));
        let run = run
            .arg("--json")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut run = run.spawn().expect("run fastgate");
        let until = Instant::now() + Duration::from_secs(60);
        while !git.join("ready").is_file() {
            let running = run.try_wait().expect("its state").is_none();
            assert!(running && Instant::now() < until, "the step never ran");
            std::thread::sleep(Duration::from_millis(10));
        }
        write(&checkout.dir, "seed", "bad");
        write(&git, "release", "");
        let (report, exit) = document(&run.wait_with_output().expect("its end"));
        assert_eq!(exit, 0, "the tests read what the step had made: {report}");
        assert_eq!(kept(&report, parts), (0, 0), "{report}");
        std::fs::remove_file(git.join("hold")).expect("removed");
        let (report, exit) = checkout.run(selection(parts));
        assert_ne!(exit, 0, "the step makes a bad file now: {report}");
        assert_eq!(kept(&report, parts), (0, 0), "{report}");
    }
}
