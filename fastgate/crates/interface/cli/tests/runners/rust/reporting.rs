//! A test program with a harness of its own, which writes its report to the log file it is given.

use super::{project, run};
use crate::common::commit;
use std::fs;

/// Takes the arguments and writes the text that `libtest-mimic` does. Its cases are `a.md` to
/// `c.md`, and what each does is in `CASES`.
const HARNESS: &str = r##"
use std::io::Write;
const CASES: &[(&str, &str)] = &[("read::a.md", "ok"), ("read::b.md", "FAILED"), ("read::c.md", "DIES")];
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--list") {
        if args.iter().any(|arg| arg == "--ignored") { return; }
        for (name, _) in CASES { println!("{name}: test"); }
        println!("read::speed: bench");
        return;
    }
    let at = args.iter().position(|arg| arg == "--logfile").unwrap();
    let mut log = std::fs::File::create(&args[at + 1]).unwrap();
    let (name, does) = CASES.iter().find(|(name, _)| Some(*name) == args.last().map(String::as_str)).unwrap();
    println!("printed by {name}");
    write!(log, "\nrunning 1 test\ntest {name} ... ").unwrap();
    if *does == "DIES" { std::process::exit(0); }
    writeln!(log, "{does}").unwrap();
    let failed = usize::from(*does == "FAILED");
    if failed == 1 {
        write!(log, "\nfailures:\n\n---- {name} ----\nthe page has no title\n\n\nfailures:\n    {name}\n").unwrap();
    }
    write!(log, "\ntest result: {does}. {} passed; {failed} failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s\n\n", 1 - failed).unwrap();
    std::process::exit(if failed == 1 { 101 } else { 0 });
}
"##;

#[test]
fn a_harness_that_reports_to_its_log_file_is_judged_by_that_report() {
    let sample = project("");
    let root = sample.dir.path();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(root.join("tests/pages.rs"), HARNESS).unwrap();
    let mut manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    manifest.push_str("[[test]]\nname = 'pages'\nharness = false\n");
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    crate::common::write_project(
        root.join("fastgate.toml"),
        "[target.rust]\nrunner = 'rust'\ntests = true\nbudget = '30s'\n",
    )
    .unwrap();
    commit(root, "a harness of its own");

    let report = run(&sample, 3);
    let cases = &report["targets"][0]["cases"];
    assert_eq!(cases["passed"], 1, "{report}");
    assert_eq!(cases["failed"], 1, "{report}");
    let failure = &report["failures"][0];
    assert_eq!(failure["case"], "fork-fixture::pages read::b.md");
    let output = fs::read_to_string(report["log"]["path"].as_str().unwrap()).unwrap();
    assert!(output.contains("printed by read::b.md"), "{output}");
    assert!(output.contains("the page has no title"), "{output}");
    let causes = report["diagnostics"].to_string();
    assert!(causes.contains("read::c.md"), "{causes}");
    assert!(
        causes.contains("did not complete its report"),
        "a case that ended early has no result: {causes}"
    );
}
