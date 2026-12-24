//! How many workers a tool gets whose config names no number.

use super::{Project, case};
use crate::common::{FIXED_QUEUE, code};

/// Jest reads its width once. Beside a command that could take three of the four threads it is
/// never started on the one that is left. Once a run has counted its tests, it takes no more
/// threads than those, and the command gets the others.
#[test]
fn a_suite_without_a_number_waits_for_half_and_then_takes_what_its_tests_can_use() {
    let project = Project::new(
        "runner = 'jest'\n[target.peer]\nrunner = 'command'\nparallel = true\n\
         command = ['sh', '-c', 'echo $FASTGATE_LEASE_THREADS > peer.width']\n[machine]\ncpu = '4'",
    );
    project.sample.write(
        ".gitignore",
        "node_modules\n.git-fixture-home/\n/logs/\npeer.width\n",
    );
    project.reports(&[&case("a", "passed", 1)]);
    let widths = || {
        let args = ["run", "peer", "web", "--no-cache"];
        let (doc, out) = project.sample.json_env(&args, &[FIXED_QUEUE]);
        assert_eq!(code(&out), 0, "{doc:#}");
        let peer = std::fs::read_to_string(project.sample.dir.path().join("peer.width"));
        let told = project.told("args");
        let web = told
            .lines()
            .find_map(|arg| arg.strip_prefix("--maxWorkers="));
        (
            peer.expect("the command ran").trim().to_owned(),
            web.expect("a width").to_owned(),
        )
    };
    assert_eq!(widths(), ("2".into(), "2".into()), "nobody knows its tests");
    assert_eq!(widths(), ("3".into(), "1".into()), "it has one test");
}
