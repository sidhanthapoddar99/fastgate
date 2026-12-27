//! How a recipe can end, or fail to: one run for all that wait, an edit under it, a kill, its
//! limit, cleanup, a process left behind, no place for its log, a panic of what drives it.

use super::Project;
use serde_json::Value;
use std::path::Path;

/// A project with one check behind the block `made`, whose command is `script`.
fn project(script: &str, options: &str) -> Project {
    let recipe = format!(
        "request: {{ PLACE: folder }}\nrun: [sh, seed/make]\ncleanup: [sh, seed/clean]\n\
         reads: [seed/**]\nwrites: [made]\n{options}"
    );
    Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "gate: { without: [lint, typecheck] }\n",
        ),
        (".fastgate/recipes/made.yaml", &recipe),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             t: { type: test, run: [test, -f, made], reads: [made], recipes: [made] }\n",
        ),
        ("api/code", "1"),
        (
            "seed/make",
            &format!("echo \"begin $PLACE\" >> NOTES/log\necho x > made\n{script}\n"),
        ),
        ("seed/clean", "echo \"clean $PLACE\" >> NOTES/log\n"),
    ])
}

/// Each time the block began, its cleanup came after it with the same folder.
fn cleaned_up(project: &Project, times: usize, report: &Value) {
    let noted = project.noted();
    assert_eq!(noted.len(), 2 * times, "{noted:?}: {report:#}");
    for lines in noted.chunks(2) {
        let place = lines[0].strip_prefix("begin ").expect("a start");
        assert_eq!(lines[1], format!("clean {place}"), "{noted:?}");
        assert!(!Path::new(place).exists(), "{place} is still there");
    }
}

#[test]
fn a_block_past_its_limit_is_stopped_and_cleaned_up() {
    let project = project("sleep 120", "limit: 1s\n");
    let (report, exit) = project.ask(&["run", "api.t"]);
    assert_eq!(exit, 3, "{report:#}");
    let said = report["diagnostics"].to_string();
    assert!(said.contains("it ran past its limit of 1s"), "{report:#}");
    cleaned_up(&project, 1, &report);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{cleaned_up, project};
    use crate::common::busy::until_beside;
    use rustix::process::{Pid, Signal, kill_process};
    use std::process::Stdio;

    /// The interrupted run cleans up before returning to its caller.
    #[test]
    fn ctrl_c_cleans_up_the_block_before_the_next_run() {
        let project = project("[ -e NOTES/again ] || sleep 120", "");
        let mut command = project.sample.kept_command();
        let command = command.args(["run", "api.t"]).stdin(Stdio::null());
        let mut run = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        let run = run.as_mut().expect("the binary runs");
        until_beside(run, "the block", || project.notes.join("log").exists());
        kill_process(Pid::from_child(run), Signal::INT).expect("Ctrl-C");
        assert!(!run.wait().expect("its end").success());
        cleaned_up(&project, 1, &serde_json::Value::Null);
        project.write(".git/notes/again", "");
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 0, "{report:#}");
        cleaned_up(&project, 1, &report);
    }

    #[test]
    fn a_program_that_a_block_left_behind_is_a_fault() {
        let project = project("sleep 120 &", "");
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 3, "{report:#}");
        let said = report["diagnostics"].to_string();
        let why = "`sh` ended and left something behind (FG6027)";
        assert!(said.contains(why), "{report:#}");
        cleaned_up(&project, 1, &report);
    }
}

#[cfg(target_os = "linux")]
mod ends {
    use super::super::Project;
    use crate::common::busy::{piped, until_beside};
    use crate::common::interrupt::{kill_every_fastgate, output_within};
    use crate::common::{SHORT_RETIREMENT, document};
    use fastgate_base::test_wait::{HUNG, until};
    use serde_json::Value;
    use std::os::unix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};

    /// Makes `gen/data` of the seed, in two steps. Between them it waits while `NOTES/hold` is
    /// there, and ends once `NOTES/gone` says that nobody waits for it any more.
    const MAKE: &str = r#"
echo "make" >> NOTES/log
[ ! -e NOTES/broken ] || exit 1
mkdir "NOTES/$PLACE"
word=$(cat tools/seed)
echo half > gen/data
echo $$ > NOTES/pid
: > NOTES/half
while [ -e NOTES/hold ]; do
    [ ! -e NOTES/gone ] || exit 1
    sleep 0.05
done
echo "$word" > gen/data
"#;
    const RECIPE: &str = "run: [sh, tools/make]\nreads: [tools/seed]\nwrites: [gen/data]\n\
                          request: { PLACE: name }\n\
                          cleanup: [sh, -c, 'rm -rf \"NOTES/$PLACE\"']\n";
    /// Says what it found.
    const CHECK: &str = "echo \"$1 $(cat gen/data)\" >> NOTES/log\n";

    /// Two checks that need one recipe, and one that needs none.
    fn project() -> Project {
        let check = |name: &str, more: &str| {
            format!(
                "paths: [data/{name}]\ncustom:\n  \
                 run: {{ type: test, run: [sh, tools/{more}, {name}], reads: [tools/{more}]"
            )
        };
        let needs = |name: &str| check(name, "check") + ", recipes: [data] }\n";
        let files = [
            ("tools/make", MAKE.to_owned()),
            ("tools/check", CHECK.to_owned()),
            ("tools/alone", "true\n".to_owned()),
            ("tools/seed", "one\n".to_owned()),
            (".gitignore", "/gen/*\n!/gen/keep\n".to_owned()),
            ("gen/keep", String::new()),
            (".fastgate/fastgate.yaml", String::new()),
            (".fastgate/recipes/data.yaml", RECIPE.to_owned()),
            (".fastgate/boundaries/first.yaml", needs("first")),
            (".fastgate/boundaries/second.yaml", needs("second")),
            (
                ".fastgate/boundaries/alone.yaml",
                check("alone", "alone") + " }\n",
            ),
            ("data/first", String::new()),
            ("data/second", String::new()),
            ("data/alone", String::new()),
        ];
        let files = files.iter().map(|(path, text)| (*path, &**text));
        Project::new(&files.collect::<Vec<_>>())
    }

    impl Project {
        fn mark(&self, name: &str) -> PathBuf {
            self.notes.join(name)
        }

        fn set(&self, name: &str) {
            std::fs::write(self.mark(name), "").expect("a mark");
        }

        fn unset(&self, name: &str) {
            std::fs::remove_file(self.mark(name)).expect("the mark was there");
        }

        /// Runs `first.run` and calls `during` while its recipe has written half.
        fn halfway(&self, during: impl FnOnce()) -> std::process::Output {
            self.set("hold");
            // A run before can have left it.
            let _ = std::fs::remove_file(self.mark("half"));
            let mut command = self.sample.kept_command();
            let mut run = piped(command.args(["run", "first.run", "--json"]));
            until_beside(&mut run, "the recipe has written half", || {
                self.mark("half").exists()
            });
            during();
            run.wait_with_output().expect("its end")
        }

        /// The folders that recipes made and nobody cleaned up.
        fn places(&self) -> usize {
            let all = std::fs::read_dir(&self.notes).expect("the notes");
            let folder =
                |entry: std::io::Result<std::fs::DirEntry>| entry.expect("an entry").path();
            all.map(folder).filter(|path| path.is_dir()).count()
        }
    }

    /// The checks of `names`, each with its state.
    fn states<'a>(report: &'a Value, names: &[&str]) -> Vec<(&'a str, bool)> {
        let row = |name: &&str| crate::common::target(report, name);
        let state = |row: &'a Value| {
            let status = row["status"].as_str().expect("a status");
            (status, !row["reused"].is_null())
        };
        names.iter().map(row).map(state).collect()
    }

    const BOTH: [&str; 2] = ["first.run", "second.run"];

    #[test]
    fn two_checks_that_wait_for_one_recipe_have_it_made_once() {
        let project = project();
        let ask = || project.ask(&["run", "--no-fail-fast", "first.run", "second.run"]);
        project.set("broken");
        let (report, exit) = ask();
        assert_eq!(exit, 3, "{report:#}");
        assert_eq!(project.noted(), ["make"], "it failed once for both");
        let not_run = [("not_run", false); 2];
        assert_eq!(states(&report, &BOTH), not_run, "{report:#}");

        project.unset("broken");
        let (report, exit) = ask();
        assert_eq!(exit, 0, "{report:#}");
        let mut noted = project.noted();
        noted[1..].sort();
        assert_eq!(noted, ["make", "first one", "second one"]);
        let (report, exit) = ask();
        assert_eq!((project.noted(), exit), (Vec::new(), 0), "{report:#}");
        assert_eq!(states(&report, &BOTH), [("passed", true); 2], "{report:#}");
    }

    /// The recipe read the first text, so what it made says nothing of the second one. An editor
    /// can also put the first text back before the recipe ends, and nobody knows which of the two
    /// it read.
    #[test]
    fn a_recipe_under_which_a_file_was_edited_is_made_again() {
        for (after, found) in [
            ("two\n", &["make", "first two"][..]),
            ("one\n", &["make"][..]),
        ] {
            let project = project();
            let out = project.halfway(|| {
                project.write("tools/seed", "two\n");
                if after == "one\n" {
                    project.write("tools/seed", after);
                }
                project.unset("hold");
            });
            assert!(out.status.success(), "{out:?}");
            assert_eq!(project.noted(), ["make", "first one"]);
            let (report, exit) = project.ask(&["run", "first.run"]);
            assert_eq!(exit, 0, "{report:#}");
            assert_eq!(project.noted(), found, "{after}: {report:#}");
            let (report, exit) = project.ask(&["run", "first.run"]);
            assert_eq!((project.noted(), exit), (Vec::new(), 0), "{report:#}");
        }
    }

    /// Half a file is left, and a folder that only the values of the killed run name.
    #[test]
    fn a_recipe_that_was_killed_is_made_whole_by_the_next_run() {
        let project = project();
        let (report, exit) = project.ask(&["run", "first.run"]);
        assert_eq!(exit, 0, "{report:#}");
        assert_eq!(project.noted(), ["make", "first one"]);
        project.write("tools/seed", "two\n");
        let out = project.halfway(|| {
            kill_every_fastgate(&project.sample);
            // Nobody is left to stop its script.
            project.set("gone");
            let pid = std::fs::read_to_string(project.mark("pid")).expect("its pid");
            let script = Path::new("/proc").join(pid.trim());
            until("the recipe's script ended", || !script.exists());
        });
        assert_eq!(out.status.signal(), Some(9), "{out:?}");
        assert_eq!(
            (project.noted(), project.places()),
            (vec!["make".to_owned()], 1)
        );
        let half = std::fs::read_to_string(project.root().join("gen/data"));
        assert_eq!(half.expect("half a file"), "half\n");

        project.unset("hold");
        project.unset("gone");
        // Back at the text of the run that ended well.
        project.write("tools/seed", "one\n");
        let (report, exit) = project.ask(&["run", "first.run"]);
        assert_eq!(exit, 0, "{report:#}");
        let noted = project.noted();
        assert_eq!(noted[0], "make", "{report:#}");
        assert!(
            noted[1..].iter().all(|line| line == "first one"),
            "{noted:?}"
        );
        let whole = std::fs::read_to_string(project.root().join("gen/data"));
        assert_eq!(whole.expect("the file"), "one\n");
        assert_eq!(project.places(), 0, "the killed run's folder is gone too");
    }

    #[test]
    fn a_recipe_over_its_limit_says_so_for_each_check_and_holds_back_no_other() {
        let project = project();
        let limited = format!("limit: 1s\n{RECIPE}");
        project.write(".fastgate/recipes/data.yaml", &limited);
        project.set("hold");
        let (report, exit) = project.ask(&["run", "--no-fail-fast"]);
        assert_eq!(exit, 3, "{report:#}");
        assert_eq!(project.noted(), ["make"], "{report:#}");
        let all = ["alone.run", "first.run", "second.run"];
        let not_run = ("not_run", false);
        let want = [("passed", false), not_run, not_run];
        assert_eq!(states(&report, &all), want, "{report:#}");
        let told = report["diagnostics"].as_array().expect("a list");
        assert!(told.iter().all(|row| row["code"] != "FG1999"), "{report:#}");
        for name in BOTH {
            let own = told.iter().find(|row| row["target"] == name);
            let cause = own.and_then(|row| row["cause"].as_str());
            let why = "recipe `data` failed: it ran past its limit of 1s; see ";
            assert!(cause.is_some_and(|cause| cause.contains(why)), "{report:#}");
        }
        assert_eq!(project.places(), 0, "its cleanup ran all the same");

        project.unset("hold");
        let (report, exit) = project.ask(&["run", "first.run"]);
        assert_eq!(exit, 0, "{report:#}");
        assert_eq!(project.noted(), ["make", "first one"], "{report:#}");
    }

    /// What it left running could still write, so what it made proves nothing.
    #[test]
    fn a_recipe_that_leaves_a_process_running_fails() {
        let mut project = project();
        project.env.push(SHORT_RETIREMENT);
        let make = "echo one > gen/data\nsleep 300 </dev/null >/dev/null 2>&1 &\n";
        project.write("tools/make", make);
        let (report, exit) = project.ask(&["run", "first.run"]);
        assert_eq!(exit, 3, "{report:#}");
        let got = states(&report, &["first.run"]);
        assert_eq!(got, [("not_run", false)], "{report:#}");
        assert!(project.noted().is_empty(), "{report:#}");
        let why = "recipe `data` failed: `sh` ended and left something behind";
        assert!(
            report["diagnostics"].to_string().contains(why),
            "{report:#}"
        );
    }

    /// The first recipe puts a folder where the log of the second one goes.
    #[test]
    fn a_recipe_whose_log_cannot_be_made_says_why() {
        let project = project();
        let logs = project.sample.home.path().join("fastgate/logs");
        let block = format!(
            "own=$(ls -td '{}'/*/*/ | head -1)\nmkdir \"${{own}}recipe.data.log\"\necho 1 > gen/block\n",
            logs.display()
        );
        project.write("tools/block", &block);
        let first = "run: [sh, tools/block]\nreads: []\nwrites: [gen/block]\n";
        project.write(".fastgate/recipes/block.yaml", first);
        let behind = format!("recipes: [block]\n{RECIPE}");
        project.write(".fastgate/recipes/data.yaml", &behind);
        let (report, exit) = project.ask(&["run", "--no-fail-fast"]);
        assert_eq!(exit, 3, "{report:#}");
        assert!(project.noted().is_empty(), "{report:#}");
        assert_eq!(
            states(&report, &BOTH),
            [("not_run", false); 2],
            "{report:#}"
        );
        assert_eq!(
            states(&report, &["alone.run"]),
            [("passed", false)],
            "{report:#}"
        );
        let why = "recipe `data` failed: its log could not be made: ";
        assert!(
            report["diagnostics"].to_string().contains(why),
            "{report:#}"
        );
    }

    /// The run ends as one that could not run, also while a check goes on that never ends by itself.
    #[test]
    fn a_panic_of_what_drives_the_recipes_ends_the_run() {
        for alone in ["true\n", "while :; do sleep 1; done\n"] {
            let project = project();
            project.write("tools/alone", alone);
            let mut command = project.sample.kept_command();
            command.args(["run", "--json"]);
            let run = piped(command.env("FG_TEST_PANIC_IN_RECIPES", "1"));
            let out = output_within(run, HUNG, "the run waited on after the panic");
            let (report, exit) = document(&out);
            assert_eq!(exit, 3, "{alone}: {report:#}");
            assert_eq!(report["ok"], false, "{alone}: {report:#}");
        }
    }
}
