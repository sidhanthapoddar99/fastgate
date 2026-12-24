//! How many workers a tool gets whose config names no number.

use super::{Project, case};
use crate::common::{FIXED_QUEUE, code};

/// Jest reads its width once. Beside a command that could take three of the four threads it is
/// never started on the one that is left. Once a run has counted its tests, it takes no more
/// threads than those, and the command gets the others.
#[test]
fn a_suite_without_a_number_gets_its_part_and_then_what_its_tests_can_use() {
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

/// Two short commands beside a long one. Nobody knows that in the first run, so the first of them
/// gets half of the threads. The next run knows it, and each short one gets the one it needs.
#[test]
fn targets_get_their_part_of_the_threads_by_what_an_earlier_run_took() {
    let command = |name: &str, seconds: &str| {
        format!(
            "\n[target.{name}]\nrunner = 'command'\nparallel = true\ncommand = ['sh', '-c', \
             'echo $FASTGATE_LEASE_THREADS > {name}.width; sleep {seconds}']"
        )
    };
    let config = [("long", "1"), ("a", "0"), ("b", "0")].map(|(name, time)| command(name, time));
    let project = Project::new(&format!(
        "runner = 'jest'{}\n[machine]\ncpu = '4'",
        config.concat()
    ));
    project.sample.write(
        ".gitignore",
        "node_modules\n.git-fixture-home/\n/logs/\n*.width\n",
    );
    let short = || {
        let args = ["run", "long", "a", "b", "--no-cache"];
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

/// The parts of a target are short beside `long`, as the first run says, so they leave it all the
/// threads that they do not need.
#[test]
fn a_part_counts_with_its_own_time_and_not_with_a_guess() {
    let command =
        |of: &str| format!("runner = 'command'\nparallel = true\ncommand = ['sh', '-c', '{of}']\n");
    let part = |name| format!("[target.{name}]\nselection = 'opt-in'\n{}", command("true"));
    let project = Project::new(&format!(
        "runner = 'jest'\n[target.long]\n{}[target.split]\nrunner = 'parts'\nparts = ['a', 'b', 'c']\n\
         {}[machine]\ncpu = '8'",
        command("echo $FASTGATE_LEASE_THREADS > long.width; sleep 2"),
        ["a", "b", "c"].map(part).concat()
    ));
    let ignored = "node_modules\n.git-fixture-home/\n/logs/\n*.width\n";
    project.sample.write(".gitignore", ignored);
    let told = || {
        let args = ["run", "long", "split", "--no-cache"];
        let (doc, out) = project.sample.json_env(&args, &[FIXED_QUEUE]);
        assert_eq!(code(&out), 0, "{doc:#}");
        let file = project.sample.dir.path().join("long.width");
        let told = std::fs::read_to_string(file).expect("the command ran");
        told.trim().parse::<u32>().expect("a number")
    };
    told();
    let told = told();
    assert!(told > 2, "an equal part for each of the four: {told}");
}
