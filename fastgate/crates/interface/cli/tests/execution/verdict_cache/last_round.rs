//! A target whose stored pass answered before another target of the same run wrote what it reads. The
//! run starts it once at the end, unless something else kept the run from ending green.

use super::whole::{CHECK, CUSTOM, Project};
use crate::common::{document, target};
use serde_json::Value;
use std::fs;

const WRITER: &str = "script.writer";

/// `app.unit` reads `out/made`, which `script.writer` makes from `text`. `beside` is a third check
/// or nothing: with it a coordinator runs the two that are left, and without it one process does.
fn project(beside: &str) -> Project {
    let app = CUSTOM
        .replace("paths: ['**']", "paths: ['**', '!write', '!text']")
        .replace("reads: []", "reads: [out/made]");
    let script = format!(
        "paths: [write, text]\ncustom:\n  \
         writer: {{ type: test, run: [sh, write], reads: [] }}\n{beside}"
    );
    let project = Project::custom_with(&[
        ("boundaries/app.yaml", &app),
        ("boundaries/script.yaml", &script),
    ]);
    project.write(".gitignore", "out/\n");
    project.write("out/made", "one");
    project.write("text", "one");
    project.write(
        "write",
        "echo run >> 'GIT/written'\ncat text > out/new\nmv out/new out/made\n[ ! -e 'GIT/red' ]\n",
    );
    project
}

const BESIDE: &str = "  beside: { type: test, run: [cat, text], reads: [] }\n";

fn run(project: &Project, exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    let out = command.args(["run", "--json", "--no-fail-fast"]).output();
    let (report, ended) = document(&out.expect("the binary runs"));
    assert_eq!(ended, exit, "{report}");
    report
}

/// Runs until both have a pass, and gives how often each of them ran for it. The first run starts
/// them together, so `app.unit` sees its input change there and keeps no pass.
fn settled(project: &Project) -> (usize, usize) {
    run(project, 0);
    run(project, 0);
    let ran = (project.ran(), written(project));
    run(project, 0);
    assert_eq!((project.ran(), written(project)), ran, "all reused");
    ran
}

fn written(project: &Project) -> usize {
    let notes = fs::read_to_string(project.git.join("written"));
    notes.unwrap_or_default().lines().count()
}

fn said<'r>(report: &'r Value, code: &str) -> Option<&'r Value> {
    let said = report["diagnostics"].as_array().expect("diagnostics");
    said.iter().find(|said| said["code"] == code)
}

#[test]
fn a_target_whose_answer_was_taken_back_runs_once_at_the_end() {
    for beside in ["", BESIDE] {
        let project = project(beside);
        let (t, writer) = settled(&project);
        project.write("text", "two");
        let report = run(&project, 0);
        let ran = (project.ran(), written(&project));
        assert_eq!(ran, (t + 1, writer + 1), "{report}");
        for name in [CHECK, WRITER] {
            let row = target(&report, name);
            assert_eq!(row["status"], "passed", "{report}");
            assert!(row["reused"].is_null(), "{name} ran in this run: {report}");
        }
        let told = said(&report, "FG6036").expect("a word of it");
        assert_eq!(told["severity"], "warning", "{report}");
        run(&project, 0);
        assert_eq!((project.ran(), written(&project)), ran, "all reused");
    }
}

/// The last round is answered by the passes that this very run stored.
#[test]
fn the_text_calls_nothing_reused_that_ran_before_the_last_round() {
    for beside in ["", BESIDE] {
        let project = project(beside);
        let (t, writer) = settled(&project);
        project.write("text", "two");
        let mut command = project.sample.kept_command();
        let out = command.args(["run", "--agent", "--no-fail-fast"]).output();
        let out = out.expect("the binary runs");
        let said = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{said}");
        assert_eq!((project.ran(), written(&project)), (t + 1, writer + 1));
        assert!(said.contains("green"), "{said}");
        assert!(!said.contains("reused"), "{said}");
    }
}

/// A flaky target would be green in a second round.
#[test]
fn a_red_target_of_the_run_never_runs_again_for_the_sake_of_another() {
    for beside in ["", BESIDE] {
        let project = project(beside);
        let (t, writer) = settled(&project);
        project.write("text", "two");
        project.write(".git/red", "");
        let report = run(&project, 3);
        let ran = (project.ran(), written(&project));
        assert_eq!(ran, (t, writer + 1), "{report}");
        assert_eq!(target(&report, WRITER)["status"], "failed", "{report}");
        assert_eq!(target(&report, CHECK)["status"], "not_run", "{report}");
        let told = said(&report, "FG6036").expect("a word of it");
        assert_eq!(told["severity"], "error", "{report}");
    }
}

#[test]
fn a_target_that_is_red_at_the_end_makes_the_run_red() {
    let project = project("");
    let reads = "echo run >> 'GIT/ran'\ngrep -q one out/made\n";
    project.write("note", reads);
    let (t, writer) = settled(&project);
    project.write("text", "two");
    let report = run(&project, 1);
    let ran = (project.ran(), written(&project));
    assert_eq!(ran, (t + 1, writer + 1), "{report}");
    assert_eq!(target(&report, CHECK)["status"], "failed", "{report}");
}

fn run_in_mode(project: &Project, mode: &str, exit: i32) -> Value {
    let mut command = project.sample.kept_command();
    let out = command
        .env("FG_TEST_RUN_GRAPH", mode)
        .args(["run", "--json", "--no-fail-fast"])
        .output();
    let (report, ended) = document(&out.expect("the binary runs"));
    assert_eq!(ended, exit, "{mode}: {report}");
    report
}

fn count_lines(project: &Project, name: &str) -> usize {
    let notes = fs::read_to_string(project.git.join(name));
    notes.unwrap_or_default().lines().count()
}

/// A green cacheable group that kept no pass in the first round (because a file that an earlier
/// pass had read changed while it ran) joins the last round beside the groups whose reused passes
/// were taken back, instead of turning the run into exit 3.
#[cfg(target_os = "linux")]
#[test]
fn a_green_target_that_kept_no_pass_joins_the_last_round() {
    const GREEN: &str = "other.green";
    let app = CUSTOM
        .replace(
            "paths: ['**']",
            "paths: ['**', '!write', '!text', '!other_in', '!other_script', '!shared/**']",
        )
        .replace("reads: []", "reads: [out/made]");
    let script = "paths: [write, text]\ncustom:\n  \
                  writer: { type: test, run: [sh, write], reads: [] }\n";
    let other = "paths: [other_in, other_script, 'shared/**']\ncustom:\n  \
                 green: { type: test, run: [sh, other_script], reads: [] }\n";
    let green_script = "\
echo run >> 'GIT/green_ran'
if [ -e 'GIT/learn' ]; then
    cat shared/dist/learned > /dev/null
fi
if [ -e 'GIT/once' ]; then
    : > 'GIT/green_started'
    n=0
    while [ ! -e 'GIT/writer_done' ] && [ \"$n\" -lt 400 ]; do
        sleep 0.02
        n=$((n + 1))
    done
fi
";
    let writer_script = "\
echo run >> 'GIT/written'
if [ -e 'GIT/once' ]; then
    n=0
    while [ ! -e 'GIT/green_started' ] && [ \"$n\" -lt 400 ]; do
        sleep 0.02
        n=$((n + 1))
    done
    echo edited > shared/dist/learned
    rm -f 'GIT/once'
    : > 'GIT/writer_done'
fi
cat text > out/new
mv out/new out/made
";
    for mode in ["beside", "decide"] {
        let project = Project::custom_with(&[
            ("boundaries/app.yaml", &app),
            ("boundaries/script.yaml", script),
            ("boundaries/other.yaml", other),
        ]);
        project.sample.machine("cpu=4");
        project.sample.run_graph(mode);
        project.write(".gitignore", "out/\nshared/\n");
        project.write("out/made", "one");
        project.write("text", "one");
        project.write("other_in", "one");
        project.write("shared/dist/learned", "seed\n");
        project.write("write", writer_script);
        project.write("other_script", green_script);
        project.write(".git/learn", "");

        run_in_mode(&project, mode, 0);
        run_in_mode(&project, mode, 0);
        let ran = (
            project.ran(),
            written(&project),
            count_lines(&project, "green_ran"),
        );
        run_in_mode(&project, mode, 0);
        assert_eq!(
            (
                project.ran(),
                written(&project),
                count_lines(&project, "green_ran")
            ),
            ran,
            "{mode}: all reused before trigger"
        );

        fs::remove_file(project.git.join("learn")).expect("remove learn");
        project.write("text", "two");
        project.write("other_in", "two");
        project.write(".git/once", "");

        let report = run_in_mode(&project, mode, 0);
        assert_eq!(project.ran(), ran.0 + 1, "{mode}: {report}");
        assert_eq!(written(&project), ran.1 + 1, "{mode}: {report}");
        assert_eq!(
            count_lines(&project, "green_ran"),
            ran.2 + 2,
            "{mode}: green target must run in round 1 and join the last round: {report}"
        );
        for name in [CHECK, WRITER, GREEN] {
            let row = target(&report, name);
            assert_eq!(row["status"], "passed", "{mode} {name}: {report}");
            assert!(
                row["reused"].is_null(),
                "{mode} {name} ran in this command: {report}"
            );
        }
        let told = said(&report, "FG6036").expect("a warning of the last round");
        assert_eq!(told["severity"], "warning", "{mode}: {report}");

        // Every target stored a verified pass over the quiet last round, so the next run reuses all.
        let after = (
            project.ran(),
            written(&project),
            count_lines(&project, "green_ran"),
        );
        run_in_mode(&project, mode, 0);
        assert_eq!(
            (
                project.ran(),
                written(&project),
                count_lines(&project, "green_ran")
            ),
            after,
            "{mode}: all reused after last round"
        );
    }
}

/// When a file keeps changing during the last round as well, the run must still end in exit 3 and
/// never turn green over a moving tree.
#[test]
fn a_file_edited_all_the_time_still_ends_in_exit_3() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let app = CUSTOM
        .replace(
            "paths: ['**']",
            "paths: ['**', '!other_in', '!other_script']",
        )
        .replace("reads: []", "reads: [out/made]");
    let other = "paths: [other_in, other_script]\ncustom:\n  \
                 green: { type: test, run: [sh, other_script], reads: [out/made] }\n";
    let wait_change = "\
if [ -e 'GIT/editing' ]; then
    : > 'GIT/started'
    before=$(cat out/made)
    n=0
    while [ \"$(cat out/made)\" = \"$before\" ] && [ \"$n\" -lt 300 ]; do
        sleep 0.02
        n=$((n + 1))
    done
fi
";
    for mode in ["beside", "decide"] {
        let project = Project::custom_with(&[
            ("boundaries/app.yaml", &app),
            ("boundaries/other.yaml", other),
        ]);
        project.sample.machine("cpu=4");
        project.sample.run_graph(mode);
        project.write(".gitignore", "out/\n");
        project.write("out/made", "0\n");
        project.write("other_in", "one");
        project.write("note", &format!("echo run >> 'GIT/ran'\n{wait_change}"));
        project.write(
            "other_script",
            &format!("echo run >> 'GIT/green_ran'\n{wait_change}"),
        );

        run_in_mode(&project, mode, 0);
        let ran = (project.ran(), count_lines(&project, "green_ran"));
        run_in_mode(&project, mode, 0);
        assert_eq!(
            (project.ran(), count_lines(&project, "green_ran")),
            ran,
            "{mode}: all reused"
        );

        project.write("other_in", "two");
        project.write(".git/editing", "");

        let keep = AtomicBool::new(true);
        let root = project.root().to_path_buf();
        let started = project.git.join("started");
        let report = std::thread::scope(|scope| {
            let editor = scope.spawn(|| {
                let mut tick = 1u64;
                while keep.load(Ordering::Relaxed) && !started.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                while keep.load(Ordering::Relaxed) {
                    let tmp = root.join("out/tmp");
                    let _ = fs::write(&tmp, format!("{tick}\n"));
                    let _ = fs::rename(&tmp, root.join("out/made"));
                    tick += 1;
                    std::thread::sleep(Duration::from_millis(15));
                }
            });
            let report = run_in_mode(&project, mode, 3);
            keep.store(false, Ordering::Relaxed);
            editor.join().expect("editor stopped");
            report
        });

        let told = said(&report, "FG6036").expect("FG6036 error");
        assert_eq!(told["severity"], "error", "{mode}: {report}");

        // Once the file stands still, the next run finishes green.
        fs::remove_file(project.git.join("editing")).expect("remove editing");
        let _ = fs::remove_file(&started);
        run_in_mode(&project, mode, 0);
    }
}
