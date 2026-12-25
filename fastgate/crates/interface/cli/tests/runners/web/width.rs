//! How many workers a tool gets whose config names no number.

use super::{ALL, Project, case};
use crate::common::{FIXED_QUEUE, code};

/// A group with Jest beside these commands, each of which may use more than one of the four threads.
fn beside(commands: &[(&str, &str)]) -> Project {
    let project = Project::new("tool: jest");
    let command = |(name, script): &(&str, &str)| {
        format!("  {name}: {{ type: test, run: [sh, -c, '{script}'], parallel: true }}\n")
    };
    let commands: String = commands.iter().map(command).collect();
    let rest = project.group("web", "tool: jest") + "custom:\n" + &commands;
    project.config(ALL, &rest);
    project.sample.machine("cpu=4");
    project
}

/// Jest reads its width once. Beside a command that could take three of the four threads it is
/// never started on the one that is left. Once a run has counted its tests, it takes no more
/// threads than those, and the command gets the others.
#[test]
fn a_suite_without_a_number_gets_its_part_and_then_what_its_tests_can_use() {
    let project = beside(&[("peer", "echo $FASTGATE_LEASE_THREADS > peer.width")]);
    project.sample.write(
        ".gitignore",
        "node_modules\n.git-fixture-home/\n/logs/\npeer.width\n",
    );
    project.reports(&[&case("a", "passed", 1)]);
    let widths = || {
        let args = ["run", "app.peer", "app.web", "--no-cache"];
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

/// Two short commands beside a long one. Nobody knows that in the first run, so the first of them
/// gets half of the threads. The next run knows it, and each short one gets the one it needs.
#[test]
fn checks_get_their_part_of_the_threads_by_what_an_earlier_run_took() {
    let project = beside(&[
        ("long", "echo $FASTGATE_LEASE_THREADS > long.width; sleep 1"),
        ("a", "echo $FASTGATE_LEASE_THREADS > a.width"),
        ("b", "echo $FASTGATE_LEASE_THREADS > b.width"),
    ]);
    project.sample.write(
        ".gitignore",
        "node_modules\n.git-fixture-home/\n/logs/\n*.width\n",
    );
    let short = || {
        let args = ["run", "app.long", "app.a", "app.b", "--no-cache"];
        let (doc, out) = project.sample.json_env(&args, &[FIXED_QUEUE]);
        assert_eq!(code(&out), 0, "{doc:#}");
        ["a", "b"].map(|name| {
            let file = project.sample.dir.path().join(format!("{name}.width"));
            let told = std::fs::read_to_string(file).expect("the command ran");
            told.trim().parse::<u32>().expect("a number")
        })
    };
    assert!(short().contains(&2), "nobody knows which one is long");
    assert_eq!(short(), [1, 1]);
}
