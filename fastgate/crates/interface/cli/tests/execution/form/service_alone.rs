//! What several users of one computer get from a service: values of their own, and data that nobody
//! else changes at the same time.

use super::Project;
use crate::common::{FIXED_QUEUE, document, git};
use fastgate_queue::TEST_MACHINE_ENV;
use std::collections::BTreeSet;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MAIN: &str = "gate: { without: [lint, typecheck] }\n";

fn project(service: &str, scripts: &[(&str, &str)], uses: &str) -> Project {
    let boundary = format!(
        "paths: [api/**]\ncase-limit: 2m\ncustom:\n  \
         t: {{ type: test, run: {uses}, reads: [], parallel: false, resources: [db] }}\n"
    );
    let mut files = vec![
        (".fastgate/fastgate.yaml", MAIN),
        (".fastgate/resources/db.yaml", service),
        (".fastgate/boundaries/api.yaml", &boundary),
        ("api/code", "1"),
    ];
    files.extend(scripts);
    Project::new(&files)
}

const START: &str = "echo \"start $PORT\" >> NOTES/log\n\
                     until [ -e \"NOTES/seen.$PORT\" ]; do sleep 0.02; done\n\
                     [ ! -e \"NOTES/bad.$PORT\" ]\n";
const END: &str = "echo \"end $PORT\" >> NOTES/log\n";
const ASKS: &str = "services:\n  s:\n    request: { PORT: port }\n    run: [sh, start]\n    \
                    ready: ['true']\n    cleanup: [sh, end]\n    \
                    reads: []\n    export: [PORT]\n";

/// Lets the first `bad` starts fail, and takes the port of the first `taken` of them before.
fn disturbs(project: &Project, (bad, taken): (usize, usize), ended: &AtomicBool) {
    let mut held = Vec::new();
    let mut seen = 0;
    while !ended.load(Ordering::Relaxed) {
        let log = std::fs::read_to_string(project.notes.join("log")).unwrap_or_default();
        let whole = log.rfind('\n').map_or("", |end| &log[..end]);
        let ports = whole.lines().filter_map(|line| line.strip_prefix("start "));
        for port in ports.skip(seen) {
            if seen < taken {
                held.push(TcpListener::bind(format!("127.0.0.1:{port}")).expect("a free port"));
            }
            if seen < bad {
                project.write(&format!(".git/notes/bad.{port}"), "");
            }
            seen += 1;
            project.write(&format!(".git/notes/seen.{port}"), "");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Only a port that somebody took is a reason to try again, and only once.
#[test]
fn a_service_whose_port_was_taken_gets_one_more_try_with_another() {
    for (bad, taken, starts, exit) in [(1, 0, 1, 3), (1, 1, 2, 0), (2, 2, 2, 3)] {
        let project = project(ASKS, &[("start", START), ("end", END)], "['true']");
        let ended = AtomicBool::new(false);
        let (report, code) = std::thread::scope(|scope| {
            scope.spawn(|| disturbs(&project, (bad, taken), &ended));
            let out = project
                .sample
                .kept_command()
                .args(["run", "api.t", "--json"])
                .output();
            ended.store(true, Ordering::Relaxed);
            document(&out.expect("the binary runs"))
        });
        let noted = project.noted();
        let what = format!("{bad} bad starts, {taken} ports taken: {noted:?}, {report:#}");
        assert_eq!(code, exit, "{what}");
        let ports: Vec<_> = noted
            .iter()
            .filter_map(|line| line.strip_prefix("start "))
            .collect();
        assert_eq!(ports.len(), starts, "{what}");
        assert_eq!(
            ports.iter().collect::<BTreeSet<_>>().len(),
            starts,
            "{what}"
        );
        // Each failed start was cleaned up, the first one before the second began.
        let failed: Vec<_> = ports
            .iter()
            .take(bad)
            .map(|port| format!("end {port}"))
            .collect();
        let ends = noted.iter().filter(|line| line.starts_with("end "));
        assert_eq!(
            ends.collect::<Vec<_>>(),
            failed.iter().collect::<Vec<_>>(),
            "{what}"
        );
        assert_eq!(noted.get(1), Some(&failed[0]), "{what}");
    }
}

/// Ends only once two groups are inside at the same time.
const MEET: &str = "echo \"in $PLACE\" >> NOTES/log\nn=0\n\
                    until [ \"$(grep -c '^in ' NOTES/log)\" -ge 2 ]; do\n  \
                    n=$((n + 1)); [ $n -lt 1200 ] || exit 1; sleep 0.05\ndone\n";
const NOTE: &str = "echo \"$1 $PLACE\" >> NOTES/log\n";
const FOLDER: &str = "services:\n  s:\n    request: { PLACE: folder }\n    \
                      run: [sh, note, start]\n    refresh: [sh, note, fresh]\n    \
                      cleanup: ['true']\n    reads: []\n    export: [PLACE]\n";

/// Two worktrees want the same service at once and take its data as it is, so each has one that the
/// other does not change. Later they take these two again.
#[test]
fn two_worktrees_that_change_the_data_of_a_service_have_one_each() {
    let project = project(FOLDER, &[("meet", MEET), ("note", NOTE)], "[sh, meet]");
    let place = tempfile::tempdir().expect("a folder");
    let peer = place.path().join("peer");
    let words = ["worktree", "add", "-q", "--detach"];
    git(
        project.root(),
        &[&words[..], &[peer.to_str().expect("text")]].concat(),
    );
    let ask = |root: &std::path::Path| {
        let mut command = project.sample.kept_command();
        // Room for both runs at once.
        let machine = (TEST_MACHINE_ENV, "cpu=4 memory=16GiB");
        command.envs([FIXED_QUEUE, machine]).current_dir(root);
        let command = command.args(["run", "api.t", "--no-cache", "--json"]);
        let (report, exit) = document(&command.output().expect("the binary runs"));
        assert_eq!(exit, 0, "{report:#}");
    };
    for starts in [2, 0] {
        std::thread::scope(|scope| {
            scope.spawn(|| ask(&peer));
            ask(project.root());
        });
        let noted = project.noted();
        let of = |what: &str| -> BTreeSet<_> {
            let lines = noted.iter().filter_map(|line| line.strip_prefix(what));
            lines.map(str::to_owned).collect()
        };
        assert_eq!(of("start ").len(), starts, "{noted:?}");
        assert_eq!(of("in ").len(), 2, "{noted:?}");
        assert_eq!(
            of("fresh "),
            of("in "),
            "each run makes its data new: {noted:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn core_time_warns_only_for_a_container_service_that_was_used() {
    use crate::common::stdout;

    let service = "services:\n  s:\n    run: [sh, start]\n    reads: []\n";
    let note = "excludes containers outside the run";
    for (start, expected) in [("true\n", false), ("./docker run db\n", true)] {
        let project = project(service, &[("start", start)], "['true']");
        std::os::unix::fs::symlink("/bin/true", project.root().join("docker")).unwrap();
        project.commit("fake engine");
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 0, "{report}");
        let analyze = || stdout(&project.sample.run(&["analyze"]));
        let text = analyze();
        assert_eq!(text.contains(note), expected, "{text}");
    }
}
