//! A part runs by name alone, and the target it is a part of runs it. So what a part's pass counts
//! that Git never lists selects that target, and never the part beside it.

use super::super::whole::Project;
use crate::common::{commit, document};
use serde_json::Value;

const OPENED: &str = "data/dist/opened.json";

/// The target `whole` runs the part `t`, whose test opens an ignored file that nothing names. The
/// lint unit `fmt` follows the part, and `other` runs it too, beside a part of its own.
const PARTS: &str = "[boundary.lane]\npaths = ['note', 'data/**']\nignore = ['**/*.rs']\n\
     [boundary.quiet]\npaths = ['idle/**']\n\
     [target.t]\nboundary = 'lane'\nrunner = 'command'\ncommand = ['sh', 'note']\nselection = 'opt-in'\n\
     [target.u]\nboundary = 'quiet'\nrunner = 'command'\ncommand = ['true']\nselection = 'opt-in'\n\
     [target.whole]\nrunner = 'parts'\nparts = ['t']\n\
     [target.other]\nrunner = 'parts'\nparts = ['t', 'u']\n\
     [target.idle]\nboundary = 'quiet'\nrunner = 'command'\ncommand = ['true']\n\
     [target.fmt]\nrung = 'format'\nrunner = 'rustfmt'\nversion = '1.11.0-stable'\nfollows = ['t']\n";

fn parts(config: &str) -> Project {
    let project = Project::rust(config);
    project.write(".gitignore", "/target\n/data/dist/\n");
    project.write(OPENED, "A");
    project.write("note", &format!("echo run >> 'GIT/ran'\ncat {OPENED}\n"));
    commit(project.root(), "a part whose test opens an ignored file");
    let (report, exit) = ask(&project, &["run", "--json", "whole"]);
    assert_eq!((exit, project.ran()), (0, 1), "the first run: {report}");
    project
}

fn ask(project: &Project, args: &[&str]) -> (Value, i32) {
    let out = project.sample.kept_command().args(args).output();
    document(&out.expect("the binary runs"))
}

/// The targets that `plan` runs for what changed, each with the kinds of its reasons.
fn planned(project: &Project, more: &[&str]) -> Vec<(String, Vec<String>)> {
    let args = [&["plan", "--json", "--changed", "HEAD"], more].concat();
    let (plan, _) = ask(project, &args);
    let targets = plan["targets"].as_array().into_iter().flatten();
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    targets
        .map(|target| {
            let reasons = target["reasons"].as_array().into_iter().flatten();
            let kinds = reasons.map(|reason| word(&reason["kind"])).collect();
            (word(&target["name"]), kinds)
        })
        .collect()
}

/// Each of `names`, selected for `kind` once.
fn each(names: &[&str], kind: &str) -> Vec<(String, Vec<String>)> {
    let one = |name: &&str| ((*name).to_owned(), vec![kind.to_owned()]);
    names.iter().map(one).collect()
}

/// The targets that a `run` report lists.
fn ran(report: &Value) -> Vec<&str> {
    let targets = report["targets"].as_array().into_iter().flatten();
    let names = targets.filter_map(|target| target["name"].as_str());
    names.collect()
}

#[test]
fn a_parts_moved_file_selects_each_target_that_runs_the_part() {
    let project = parts(PARTS);
    assert!(planned(&project, &[]).is_empty(), "nothing changed");
    project.write(OPENED, "B");
    let wholes = each(&["other", "whole"], "ignored-moved");
    assert_eq!(planned(&project, &[]), wholes);
    let (report, exit) = ask(&project, &["run", "--json", "--changed", "HEAD"]);
    assert_eq!(
        (exit, ran(&report)),
        (0, vec!["other", "whole"]),
        "{report}"
    );
    // A part that two of the selected targets run keeps no pass, so one of them runs alone.
    let (report, _) = ask(&project, &["run", "--json", "whole"]);
    assert!(planned(&project, &[]).is_empty(), "counted now: {report}");
}

#[test]
fn a_parts_declared_ignored_file_selects_each_target_that_runs_the_part() {
    let reads = "command = ['sh', 'note']\nreads = ['data/dist/**']\n";
    let project = parts(&PARTS.replacen("command = ['sh', 'note']\n", reads, 1));
    let wholes = each(&["other", "whole"], "ignored-declared");
    assert_eq!(planned(&project, &[]), wholes);
}

/// A unit that follows the part, and one that follows the whole, see what the part counts.
#[test]
fn a_unit_that_follows_a_part_or_its_whole_checks_for_the_parts_file() {
    for followed in ["t", "whole"] {
        let follows = format!("follows = ['{followed}']");
        let project = parts(&PARTS.replace("follows = ['t']", &follows));
        let (report, _) = ask(&project, &["lint", "--json", "--changed", "HEAD"]);
        assert!(checked(&report).is_empty(), "nothing changed: {report}");
        project.write(OPENED, "B");
        let rung = planned(&project, &["--rung", "format"]);
        assert_eq!(rung, each(&["fmt"], "ignored-moved"), "{followed}");
        let (report, _) = ask(&project, &["lint", "--json", "--changed", "HEAD"]);
        assert_eq!(checked(&report), ["fmt"], "{followed}: {report}");
    }
}

/// The units a `lint` report lists.
fn checked(report: &Value) -> Vec<&str> {
    let units = report["units"].as_array().into_iter().flatten();
    units.filter_map(|unit| unit["name"].as_str()).collect()
}

/// A change set narrows the targets a command names. A name takes in what its parts count, and a
/// part that is named itself is asked for.
#[test]
fn a_named_target_is_selected_for_what_its_part_counts() {
    for name in ["whole", "t"] {
        let project = parts(PARTS);
        let args = ["run", "--json", name, "--changed", "HEAD"];
        let (report, exit) = ask(&project, &args);
        assert_eq!((exit, project.ran()), (3, 1), "nothing changed: {report}");
        project.write(OPENED, "B");
        let (report, exit) = ask(&project, &args);
        assert_eq!((exit, project.ran()), (0, 2), "{name}: {report}");
        assert_eq!(ran(&report), [name], "{report}");
    }
    let project = parts(PARTS);
    project.write(OPENED, "B");
    let args = ["run", "--json", "idle", "--changed", "HEAD"];
    let (report, exit) = ask(&project, &args);
    assert_eq!((exit, project.ran()), (3, 1), "not asked for: {report}");
}
