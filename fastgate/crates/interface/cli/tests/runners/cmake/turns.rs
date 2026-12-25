//! Checks that build in one folder take turns, because the runner keeps the folder until its last
//! test has ended. The one that waits holds no thread. Checks with a folder each run side by side.

use super::project::{Project, SHARED, passes};
use crate::common::{FIXED_QUEUE, write};
use serde_json::Value;
use std::collections::BTreeMap;

/// `meets` ends once every name of its line has come, and says its own first.
const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_executable(plain plain.c)
add_test(NAME plain COMMAND plain)
add_test(NAME meets COMMAND sh ${CMAKE_SOURCE_DIR}/meets.sh)
set_tests_properties(meets PROPERTIES TIMEOUT 15)
";
const MEETS: &str = "touch \"$MEET/$WHO\"
for other in $OTHERS; do until [ -e \"$MEET/$other\" ]; do sleep 0.02; done; done
";

/// The settings of a machine that keeps nothing back for others.
const HOME: &str = "reserve: { cpu: '0', memory: 0%, memory-floor: 1MiB, disk-floor: 0KiB }\n";

/// Runs the C boundary `c` that has these `checks` on `cpu` threads. `{meet}` in them is a folder
/// outside the checkout.
fn run(cpu: u32, checks: &str) -> Option<(Project, Value)> {
    let files = [
        ("CMakeLists.txt", LISTS),
        ("plain.c", "int main(void) { return 0; }\n"),
        ("meets.sh", MEETS),
    ];
    let project = Project::new(&files)?;
    let checks = checks.replace("{meet}", project.tools.path().to_str().expect("UTF-8"));
    let boundary = format!("language: c\npaths: ['**']\n{checks}");
    project.config(&boundary, SHARED);
    write(project.sample.home.path(), "fastgate/fastgate.yaml", HOME);
    project.sample.machine(&format!("cpu={cpu}"));
    let result = project.run_env(&[], &[FIXED_QUEUE]);
    passes(&result);
    Some((project, result.0))
}

/// What each check waited for in the run before it started, by its name.
fn reasons(doc: &Value) -> BTreeMap<&str, &str> {
    let targets = doc["targets"].as_array().expect("targets");
    let words = targets.iter().map(|target| {
        let [name, why] = ["name", "in_run_queue_reason"].map(|word| target[word].as_str());
        (name.expect("a name"), why.expect("a reason"))
    });
    words.collect()
}

/// The first test ends only once the command has run, and two threads are all there are. So the
/// command must get the thread that the second check of the folder has no use for yet.
#[test]
fn a_check_that_waits_for_its_folder_leaves_its_threads_to_the_others() {
    let checks = "
test:
  a:
    flags: ['-R', meets]
    env: { MEET: '{meet}', WHO: a, OTHERS: command }
  b:
    flags: ['-R', plain]
custom:
  command: { type: test, run: [touch, '{meet}/command'], reads: [] }
";
    let Some((project, doc)) = run(2, checks) else {
        return;
    };
    let told = [("c.a", "setup"), ("c.b", "builds"), ("c.command", "setup")];
    assert_eq!(reasons(&doc), told.into(), "{doc:#}");
    assert_eq!(project.folders().len(), 1);
}

/// The test of each check ends only once that of the other one runs too.
#[test]
fn checks_whose_build_type_or_wrap_differ_build_side_by_side() {
    for other in ["build-type: Debug", "wrap: [env, OTHER=1]"] {
        let checks = format!(
            "
test:
  a:
    env: {{ MEET: '{{meet}}', WHO: a, OTHERS: b }}
  b:
    {other}
    env: {{ MEET: '{{meet}}', WHO: b, OTHERS: a }}
"
        );
        let Some((project, doc)) = run(4, &checks) else {
            return;
        };
        let told = [("c.a", "setup"), ("c.b", "setup")];
        assert_eq!(reasons(&doc), told.into(), "{other}: {doc:#}");
        assert_eq!(project.folders().len(), 2, "{other}");
    }
}
