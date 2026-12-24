//! Targets that build in one folder take turns, because the runner keeps the folder until its last
//! test has ended. The one that waits holds no thread. Targets with a folder each run side by side.

use super::project::{Project, passes};
use crate::common::FIXED_QUEUE;
use crate::queue::GLOBAL;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;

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

/// Runs `targets` on `cpu` threads. `{meet}` in them is a folder outside the checkout.
fn run(cpu: u32, targets: &str) -> Option<(Project, Value)> {
    let files = [
        ("CMakeLists.txt", LISTS),
        ("plain.c", "int main(void) { return 0; }\n"),
        ("meets.sh", MEETS),
    ];
    let project = Project::new(&files)?;
    let home = project.sample.home.path().join("fastgate/fastgate.toml");
    fs::write(home, GLOBAL).expect("a config of the machine");
    let targets = targets.replace("{meet}", project.tools.path().to_str().expect("UTF-8"));
    let config = format!("[machine]\ncpu = '{cpu}'\n{targets}");
    project.write("fastgate.toml", &crate::common::bounded(config));
    let result = project.run_env(&[], &[FIXED_QUEUE]);
    passes(&result);
    Some((project, result.0))
}

/// What each target waited for in the run before it started, by the target's name.
fn reasons(doc: &Value) -> BTreeMap<&str, &str> {
    let targets = doc["targets"].as_array().expect("targets");
    let words = targets.iter().map(|target| {
        let [name, why] = ["name", "in_run_queue_reason"].map(|word| target[word].as_str());
        (name.expect("a name"), why.expect("a reason"))
    });
    words.collect()
}

/// The first test ends only once the command has run, and two threads are all there are. So the
/// command must get the thread that the second target of the folder has no use for yet.
#[test]
fn a_target_that_waits_for_its_folder_leaves_its_threads_to_the_others() {
    let targets = "
[target.a]
runner = 'cmake'
args = ['-R', 'meets']
env = { MEET = '{meet}', WHO = 'a', OTHERS = 'command' }
[target.b]
runner = 'cmake'
args = ['-R', 'plain']
[target.command]
runner = 'command'
command = ['touch', '{meet}/command']
";
    let Some((project, doc)) = run(2, targets) else {
        return;
    };
    let told = [("a", "setup"), ("b", "builds"), ("command", "setup")];
    assert_eq!(reasons(&doc), told.into(), "{doc:#}");
    assert_eq!(project.folders().len(), 1);
}

/// The test of each target ends only once that of the other one runs too.
#[test]
fn targets_whose_options_or_wrap_differ_build_side_by_side() {
    for other in ["configure = ['-DOTHER=1']", "wrap = ['env', 'OTHER=1']"] {
        let targets = format!(
            "
[target.a]
runner = 'cmake'
env = {{ MEET = '{{meet}}', WHO = 'a', OTHERS = 'b' }}
[target.b]
runner = 'cmake'
{other}
env = {{ MEET = '{{meet}}', WHO = 'b', OTHERS = 'a' }}
"
        );
        let Some((project, doc)) = run(4, &targets) else {
            return;
        };
        let told = [("a", "setup"), ("b", "setup")];
        assert_eq!(reasons(&doc), told.into(), "{other}: {doc:#}");
        assert_eq!(project.folders().len(), 2, "{other}");
    }
}
