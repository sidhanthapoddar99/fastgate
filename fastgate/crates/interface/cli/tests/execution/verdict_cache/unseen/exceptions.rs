//! A `!` line in `.fastignore` keeps a path out of the rules that would leave it out. Only a kept
//! file that Git ignores is one Git never shows, and only a target whose reach can hold it must be
//! looked up on every change set.

use super::super::whole::Project;
use crate::common::{commit, document};
use serde_json::Value;

/// Two lanes: `scripts` with the target `s`, and `app` with the target `t`.
const LANES: &str = "[boundary.scripts]\npaths = ['scripts/**']\n\
                     [target.s]\nboundary = 'scripts'\nrunner = 'command'\ncommand = ['sh', 'note']\n\
                     [boundary.app]\npaths = ['note', 'app/**']\n\
                     [target.t]\nboundary = 'app'\nrunner = 'command'\ncommand = ['sh', 'note']\n";

fn lanes(gitignore: &str, fastignore: &str, files: &[&str]) -> Project {
    let project = Project::command(LANES);
    project.write(".gitignore", &format!("/target\n{gitignore}"));
    project.write(".fastignore", fastignore);
    for path in ["scripts/versions.ts", "app/main.ts"].iter().chain(files) {
        project.write(path, "one\n");
    }
    commit(project.root(), "two lanes");
    project
}

/// The plan of what changed since `HEAD`: each target it runs, with the reasons it gives.
fn planned(project: &Project) -> Vec<(String, Vec<Value>)> {
    let out = project
        .sample
        .kept_command()
        .args(["plan", "--json", "--changed", "HEAD"])
        .output();
    let (plan, _) = document(&out.expect("the binary runs"));
    let targets = plan["targets"].as_array().into_iter().flatten();
    targets
        .map(|target| {
            let name = target["name"].as_str().unwrap_or_default().to_owned();
            let reasons = target["reasons"].as_array().cloned().unwrap_or_default();
            (name, reasons)
        })
        .collect()
}

/// Lines that keep a tracked file in a folder Git ignores the rest of, as `config migrate` writes
/// them when an exclusion kept a tracked file, keep nothing Git cannot show.
#[test]
fn keeping_a_tracked_file_in_an_ignored_folder_widens_no_selection() {
    let project = lanes(
        "/logs/*\n!/logs/.gitignore\n",
        "!/logs/\n/logs/*\n!/logs/.gitignore\n",
        &["logs/.gitignore", "logs/run.log"],
    );
    project.write("scripts/versions.ts", "two\n");
    let plan = planned(&project);
    let names: Vec<&str> = plan.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["s"], "{plan:?}");
    let kinds = plan[0].1.iter().map(|reason| reason["kind"].as_str());
    assert!(
        kinds.flatten().all(|kind| kind != "ignored-declared"),
        "{plan:?}"
    );
}

/// A line that keeps an ignored folder in one lane looks up the target of that lane alone, and
/// the plan names the line.
#[test]
fn keeping_an_ignored_folder_looks_up_only_the_target_that_owns_it() {
    let project = lanes(
        "node_modules/\n",
        "# packages the tests load\n!/app/node_modules/\n",
        &[
            "app/node_modules/pkg/index.js",
            "scripts/node_modules/pkg/index.js",
        ],
    );
    let plan = planned(&project);
    let names: Vec<&str> = plan.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["t"], "{plan:?}");
    let reason = &plan[0].1[0];
    assert_eq!(reason["kind"], "ignored-declared", "{plan:?}");
    let line = &reason["pattern"];
    assert_eq!(line["glob"], "!/app/node_modules/", "{plan:?}");
    assert_eq!(line["file"], ".fastignore", "{plan:?}");
    assert_eq!(line["line"], 2, "{plan:?}");
    let out = project
        .sample
        .kept_command()
        .args(["plan", "--changed", "HEAD"])
        .output()
        .expect("the binary runs");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains(".fastignore:2"), "{text}");
}
