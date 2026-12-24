//! Every runner reuses a pass, with the steps and the wrapper around its target in the key.

use super::*;
use crate::common::interrupt::interrupt_when;
use crate::common::manager::Manager;
use crate::common::{assert_json_exit, target};

/// A project whose commands each add a line to a file of their own name in `.git`, which no
/// snapshot lists.
struct Project(Fixture);

impl Project {
    fn new(config: &str) -> Self {
        let project = Self(Fixture::new());
        project.configure(config);
        project.0.write("note", "echo run >> .git/ran-$1\n");
        for file in ["files/a.txt", "files/b.txt", "made.in"] {
            project.0.write(file, "one");
        }
        project
    }

    fn configure(&self, config: &str) {
        let text = config.replace("DECLARED", "cache-inputs = 'declared'\nreads = ['note']");
        self.0.configure(&text);
    }

    fn run(&self, exit: i32) -> Value {
        let out = self.0.invoke(&["run", "--cache", "--json", "t"], "one");
        assert_json_exit(&out, exit)
    }

    /// How often the command `name` ran.
    fn ran(&self, name: &str) -> usize {
        fs::read_to_string(self.0.root().join(".git").join(format!("ran-{name}")))
            .unwrap_or_default()
            .lines()
            .count()
    }

    /// Runs the target until its pass is stored, and checks that the next run reuses it.
    fn prime(&self) {
        self.run(0);
        let report = self.run(0);
        assert_reused(&report, &["t"]);
    }
}

const COMMAND: &str = "[target.t]\nrunner = 'command'\ncommand = ['sh', 'note', 't']\nDECLARED\n";

const STEP: &str = "needs = ['s']\n[step.s]\ncommand = ['sh', 'note', 's']\ninputs = ['made.in']\n";

const PER_FILE: &str = "[target.t]\nrunner = 'command'\n\
    per-file = { files = ['files/*.txt'], command = ['sh', 'note', 't', '{file}'] }\nDECLARED\n";

const PARTS: &str = "[boundary.scripts]\npaths = ['note', 'made.in']\n[target.t]\nboundary = 'scripts'\nrunner = 'parts'\nparts = ['a', 'b']\nneeds = ['s']\n\
    [step.s]\ncommand = ['sh', 'note', 's']\ninputs = ['made.in']\n\
    [target.a]\nboundary = 'scripts'\nrunner = 'command'\nselection = 'opt-in'\ncommand = ['sh', 'note', 'a', 'files/a.txt']\n\
    cache-inputs = 'declared'\nreads = ['note', 'files/a.txt']\n\
    [target.b]\nboundary = 'scripts'\nrunner = 'command'\nselection = 'opt-in'\ncommand = ['sh', 'note', 'b', 'files/b.txt']\n\
    cache-inputs = 'declared'\nreads = ['note', 'files/b.txt']\n";

#[test]
fn a_command_without_a_report_is_proved_by_its_exit_alone() {
    let project = Project::new(COMMAND);
    project.prime();
    assert_eq!(project.ran("t"), 1);
    project.0.write("note", "echo run >> .git/ran-$1\nexit 1\n");
    for _ in 0..2 {
        let report = project.run(1);
        assert!(report["targets"][0]["reused"].is_null(), "{report}");
    }
    assert_eq!(project.ran("t"), 3);
}

#[test]
fn every_runner_reuses_unless_the_project_or_the_target_says_no() {
    let cache = |reuse: &str| format!("{COMMAND}[cache]\nreuse = {reuse}\n");
    let inputs = |word: &str| {
        COMMAND.replace(
            "DECLARED",
            &format!("cache-inputs = '{word}'\nreads = ['note']"),
        )
    };
    let mut wrong = Vec::new();
    for (written, runs) in [
        (COMMAND.to_owned(), 1),
        (cache("true"), 1),
        (cache("'whole'"), 1),
        (cache("false"), 2),
        (inputs("auto"), 1),
        (inputs("never"), 2),
    ] {
        let project = Project::new(&written);
        for _ in 0..2 {
            let out = project.0.invoke(&["run", "--json", "t"], "one");
            assert_json_exit(&out, 0);
        }
        let ran = project.ran("t");
        if ran != runs {
            wrong.push(format!("ran {ran} times: {written:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}

#[test]
fn a_per_file_target_reuses_its_pass_until_one_of_its_files_changes() {
    let project = Project::new(PER_FILE);
    // The runner starts a command for each file that Git tracks.
    project.0.git(&["add", "."]);
    project.prime();
    assert_eq!(project.ran("t"), 2);
    project.0.write("files/b.txt", "two");
    project.run(0);
    assert_eq!(project.ran("t"), 4);
    project.0.write("files/c.txt", "new");
    project.0.git(&["add", "."]);
    project.run(0);
    assert_eq!(project.ran("t"), 7);
}

#[test]
fn a_hit_does_not_start_the_step_and_a_changed_step_misses() {
    let config = format!("{COMMAND}{STEP}");
    let project = Project::new(&config);
    project.prime();
    assert_eq!((project.ran("s"), project.ran("t")), (1, 1));
    project.0.write("made.in", "two");
    project.run(0);
    assert_eq!((project.ran("s"), project.ran("t")), (2, 2));
    project.configure(&config.replace("'note', 's'", "'note', 's', 'again'"));
    assert_moved(&project.run(0), "t", "action");
    assert_eq!((project.ran("s"), project.ran("t")), (3, 3));
    project.prime();
}

#[test]
fn a_step_that_does_not_say_what_it_reads_runs_every_time_with_its_reason() {
    let config = format!("{COMMAND}{STEP}").replace("inputs = ['made.in']\n", "");
    let project = Project::new(&config);
    project.run(0);
    let report = project.run(0);
    assert_eq!(project.ran("t"), 2);
    let why = report["targets"][0]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("the step `s` names no `inputs`"), "{report}");
}

#[test]
fn a_changed_wrapper_misses() {
    let project = Project::new(&format!("{COMMAND}wrap = ['env']\n"));
    project.prime();
    project.configure(&format!("{COMMAND}wrap = ['env', 'WRAPPED=1']\n"));
    assert_moved(&project.run(0), "t", "action");
    assert_eq!(project.ran("t"), 2);
}

#[test]
fn each_part_keeps_its_own_pass_and_the_shared_step_waits_for_a_miss() {
    let project = Project::new(PARTS);
    project.run(0);
    assert_eq!(project.ran("s"), 1);
    let report = project.run(0);
    let counts = |project: &Project| ["s", "a", "b"].map(|name| project.ran(name));
    assert_eq!(counts(&project), [1, 1, 1], "{report}");
    let all = target(&report, "t");
    assert_eq!(all["reused"]["passed"], 2, "{report}");
    for part in all["parts"].as_array().unwrap() {
        assert_eq!(part["reused"]["passed"], 1, "{report}");
        assert_eq!(part["cases"]["passed"], 1, "{report}");
    }

    project.0.write("files/b.txt", "two");
    let report = project.run(0);
    assert_eq!(counts(&project), [2, 1, 2], "{report}");
    let mixed = target(&report, "t");
    assert!(mixed["reused"].is_null(), "{report}");
    assert_eq!(mixed["cases"]["passed"], 2, "{report}");
    assert_eq!(mixed["parts"][0]["reused"]["passed"], 1, "{report}");
    assert!(mixed["parts"][1]["reused"].is_null(), "{report}");
    assert_eq!(mixed["parts"][1]["cache"]["state"], "fresh", "{report}");

    // What the shared step reads decides every part.
    project.0.write("made.in", "two");
    project.run(0);
    assert_eq!(counts(&project), [3, 2, 3]);
}

#[test]
fn parts_that_run_side_by_side_reuse_their_passes_too() {
    let config = PARTS.replace("needs = ['s']\n", "");
    let project = Project::new(&config);
    let first = project.run(0);
    let report = project.run(0);
    assert_eq!(target(&report, "t")["reused"]["passed"], 2, "{report}");
    project.0.write("files/b.txt", "two");
    let report = project.run(0);
    assert_eq!([project.ran("a"), project.ran("b")], [1, 2], "{report}");
    let mixed = target(&report, "t");
    assert!(mixed["reused"].is_null(), "{report}");
    assert_eq!(mixed["cases"]["passed"], 2, "{report}");
    assert_eq!(mixed["parts"][0]["reused"]["passed"], 1, "{report}");
    if target(&first, "t")["cpu_ms"].is_number() {
        assert!(mixed["cpu_ms"].is_number(), "{report}");
        assert!(mixed["effective_width"].is_number(), "{report}");
        assert!(report["effective_width"].is_number(), "{report}");
    }
    let cache = &mixed["parts"][1]["cache"];
    assert_eq!(cache["changed"], serde_json::json!(["files"]), "{report}");
}

#[test]
fn a_target_that_one_run_starts_in_two_targets_stores_no_pass() {
    let both = "[target.u]\nboundary = 'scripts'\nrunner = 'parts'\nparts = ['a']\n";
    let project = Project::new(&format!("{PARTS}{both}"));
    let invoke = |names: &[&str]| {
        let args = [&["run", "--cache", "--json"][..], names].concat();
        assert_json_exit(&project.0.invoke(&args, "one"), 0)
    };
    let report = invoke(&["t", "u"]);
    assert_eq!(project.ran("a"), 2);
    assert_eq!(report["cases"]["overlap"], 1, "{report}");
    let report = invoke(&["a"]);
    assert_eq!(project.ran("a"), 3, "{report}");
    let report = invoke(&["a"]);
    assert_eq!(project.ran("a"), 3, "{report}");
}

#[test]
fn a_target_named_beside_the_one_it_is_a_part_of_runs_once_and_keeps_its_pass() {
    let project = Project::new(PARTS);
    for _ in 0..2 {
        let args = ["run", "--cache", "--json", "t", "a"];
        let report = assert_json_exit(&project.0.invoke(&args, "one"), 0);
        assert_eq!(project.ran("a"), 1, "{report}");
    }
}

#[test]
fn a_target_bound_to_its_checkout_reuses_its_pass_there_and_nowhere_else() {
    let project = Project::new(&format!("{COMMAND}path-independent = false\n"));
    project.0.commit_inputs();
    project.prime();
    let sibling = tempfile::tempdir().unwrap();
    let tree = sibling.path().join("linked");
    (project.0).git(&[
        "worktree",
        "add",
        "--detach",
        tree.to_str().unwrap(),
        "HEAD",
    ]);
    // A worktree's `.git` is a file, so a command that does start fails there.
    let mut command = project.0.command("one");
    command
        .current_dir(&tree)
        .args(["run", "--cache", "--json", "t"]);
    let out = command.output().unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["targets"][0]["reused"].is_null(), "{report}");
    assert_moved(&report, "t", "action");
}

#[test]
fn another_interpreter_first_on_the_search_path_misses() {
    let mut project = Project::new(&COMMAND.replace("'sh', 'note'", "'./tool'"));
    write_script(
        &project.0.root().join("tool"),
        "#!/usr/bin/env fixture-sh\necho run >> .git/ran-$1\n",
    );
    let folders = ["first", "second"].map(|name| project.0.root().join(".git").join(name));
    for folder in &folders {
        fs::create_dir(folder).unwrap();
    }
    let interpreter = |folder: &Path, note: &str| {
        let text = format!("#!/bin/sh\n# {note}\nexec /bin/sh \"$@\"\n");
        write_script(&folder.join("fixture-sh"), &text);
    };
    interpreter(&folders[1], "old");
    let search = folders.iter().cloned();
    let search = search.chain(std::env::split_paths(FIXTURE_PATH));
    project.0.search = std::env::join_paths(search).unwrap();
    project.prime();
    interpreter(&folders[0], "new");
    project.run(0);
    assert_eq!(project.ran("t"), 2);
    project.prime();
    interpreter(&folders[0], "newer");
    project.run(0);
    assert_eq!(project.ran("t"), 3);
}

#[test]
fn a_no_cache_comparison_leaves_no_pass_for_the_next_run() {
    let project = Project::new(COMMAND);
    let out = project
        .0
        .invoke(&["run", "--no-cache", "--json", "t"], "one");
    assert_json_exit(&out, 0);
    project.run(0);
    assert_eq!(project.ran("t"), 2);
    let reused = project.run(0);
    assert_reused(&reused, &["t"]);
    assert!(reused["admission"].is_null(), "{reused}");
}

/// The command, a command for each file, and a step before a target: each starts under a `wrap`
/// whose settings no key can see.
#[test]
fn another_value_that_a_wrap_sets_misses() {
    let manager = Manager::new("FLAVOUR=one");
    let wrap = manager.wrap();
    let step = STEP.replace("inputs", &format!("{wrap}\ninputs"));
    let configs = [
        (format!("{COMMAND}{wrap}\n"), "t"),
        (format!("{PER_FILE}{wrap}\n"), "t"),
        (format!("{COMMAND}{step}"), "s"),
    ];
    for (config, ran) in configs {
        manager.sets("FLAVOUR=one");
        let project = Project::new(&config);
        project.0.git(&["add", "."]);
        project.prime();
        let before = project.ran(ran);
        manager.sets("FLAVOUR=two");
        let report = project.run(0);
        assert_eq!(project.ran(ran), 2 * before, "{config}\n{report}");
    }
}

/// The program that starts is the one that the `wrap` finds, not one of the same name on the search
/// path outside it.
#[test]
fn another_program_first_on_the_search_path_of_the_wrap_misses() {
    let manager = Manager::new("");
    let [first, second] = ["first", "second"].map(|name| manager.dir().join(name));
    let tool = |folder: &Path, note: &str| {
        let text = format!("#!/bin/sh\n# {note}\necho run >> .git/ran-$1\n");
        write_script(&folder.join("fixture-tool"), &text);
    };
    for folder in [&first, &second] {
        fs::create_dir(folder).unwrap();
    }
    tool(&second, "old");
    let path = format!("PATH={}:{}:$PATH", first.display(), second.display());
    manager.sets(&path);
    let command = COMMAND.replace("'sh', 'note'", "'fixture-tool'");
    let project = Project::new(&format!("{command}{}\n", manager.wrap()));
    project.run(0);
    assert_reused(&project.run(0), &["t"]);
    tool(&first, "new");
    project.run(0);
    assert_eq!(project.ran("t"), 2);
}

/// A `wrap` that sets another value at each start keeps its passes, because such a value counts by
/// its name. An unchanged run starts it twice: to look, and to look again before it says so.
#[test]
fn a_value_that_moves_at_each_start_of_the_wrap_keeps_the_pass() {
    let manager = Manager::new("MOVES=$$\nPATH=$PATH:/opt/other");
    let project = Project::new(&format!("{COMMAND}{}\n", manager.wrap()));
    project.run(0);
    manager.starts();
    assert_reused(&project.run(0), &["t"]);
    assert_eq!(manager.starts(), 3, "one more tells that the value moves");
    manager.sets("PATH=$PATH:/opt/other");
    project.run(0);
    assert_eq!(project.ran("t"), 2, "a variable less");
    manager.starts();
    assert_reused(&project.run(0), &["t"]);
    assert_eq!(manager.starts(), 2);
}

/// A `wrap` that sets the umask or adds an argument keeps its passes until it does another thing.
#[test]
fn another_umask_or_argument_of_a_wrap_misses() {
    let manager = Manager::new("umask 077");
    let config = format!("{COMMAND}{}\n", manager.wrap());
    let second = config
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    let run = || {
        let args = ["run", "--cache", "--json", "t", "u"];
        assert_json_exit(&project.0.invoke(&args, "one"), 0)
    };
    run();
    assert_reused(&run(), &["t", "u"]);
    for (at, vars) in ["umask 027", "set -- \"$@\" one", "set -- \"$@\" two"]
        .iter()
        .enumerate()
    {
        manager.sets(vars);
        let report = run();
        let ran = ["t", "u"].map(|name| project.ran(name));
        assert_eq!(ran, [at + 2; 2], "{vars}\n{report}");
        assert_reused(&run(), &["t", "u"]);
    }
}

/// The question under a `wrap` that hangs ends with the run, together with all that it started.
#[test]
fn a_stop_ends_all_that_a_wrap_started_for_its_question() {
    let hangs = "test \"$1\" = sh || { sleep 300 & echo $! > \"$dir/pid\"; wait; }";
    let manager = Manager::new(hangs);
    let config = format!("{COMMAND}{}\n", manager.wrap());
    let second = config
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    let pid = manager.dir().join("pid");
    for names in [&["t"][..], &["t", "u"]] {
        let mut command = project.0.command("one");
        command.args(["run", "--cache", "--json"]).args(names);
        let told = || fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'));
        let out = interrupt_when(&mut command, told);
        assert_eq!(out.status.code(), Some(130), "{names:?}");
        let sleeps = fs::read_to_string(&pid).unwrap();
        let stat = fs::read_to_string(format!("/proc/{}/stat", sleeps.trim()));
        assert!(stat.is_err(), "{names:?}: {stat:?}");
        fs::remove_file(&pid).unwrap();
    }
}

/// The `wrap` leads to a place whose files the key does not read. Both targets run and are judged,
/// neither keeps a pass, and one warning says what to do.
#[test]
fn a_wrap_that_leads_to_another_folder_keeps_no_pass_and_is_named_once() {
    let config = format!("{COMMAND}wrap = ['env', '-C', 'files']\n")
        .replace("['sh', 'note', 't']", "['true', 't']");
    let second = config
        .replace("[target.t]", "[target.u]")
        .replace("'t'", "'u'");
    let project = Project::new(&format!("{config}{second}"));
    for _ in 0..2 {
        let args = ["run", "--cache", "--json", "t", "u"];
        let report = assert_json_exit(&project.0.invoke(&args, "one"), 0);
        let told = report["diagnostics"].as_array().expect("diagnostics");
        let told: Vec<_> = told.iter().filter(|it| it["code"] == "FG4026").collect();
        assert_eq!(told.len(), 1, "{report}");
        let cause = told[0]["cause"].as_str().expect("a cause");
        assert!(cause.contains("in another folder"), "{cause}");
        assert!(cause.contains("name that folder with `cwd`"), "{cause}");
        for name in ["t", "u"] {
            assert!(target(&report, name)["reused"].is_null(), "{report}");
        }
    }
}

/// What a `wrap` sets can be a credential. No file of fastgate and no word of it holds one: not the
/// report, the store, the log or the terminal, also when the `wrap` fails after it.
#[test]
fn no_value_that_a_wrap_sets_is_written_anywhere() {
    const SECRETS: [&str; 2] = ["made-up-pa55word-1", "made-up-value-2"];
    let [token, plain] = SECRETS;
    let vars = format!("API_TOKEN={token}\nPLAIN={plain}");
    let manager = Manager::new(&vars);
    let project = Project::new(&format!("{COMMAND}{}\n", manager.wrap()));
    let hold = |out: &[u8]| {
        let text = String::from_utf8_lossy(out).into_owned();
        let shown = SECRETS.iter().any(|secret| text.contains(secret));
        assert!(!shown, "{text}");
    };
    let says = |args: &[&str]| {
        let out = project.0.invoke(args, "one");
        hold(&out.stdout);
        hold(&out.stderr);
        String::from_utf8_lossy(&out.stdout).contains("FG4026")
    };
    let run = |args: &[&str]| says(&[&["run", "--cache", "t"], args].concat());
    run(&[]);
    run(&["--json"]);
    manager.sets(&format!("{vars}\nOTHER={token}"));
    run(&["--why"]);
    says(&["why", "t"]);
    says(&["last", "--json"]);
    // It prints each value and starts nothing, first loudly and then as an answer.
    let loud = "echo \"+ PLAIN=$PLAIN\" >&2; echo \"for $API_TOKEN\" >&2; exit 1";
    let garbled = "echo \"fastgate-inside:$PLAIN\"";
    for ends in [loud, garbled] {
        manager.sets(&format!(
            "{vars}\ntest \"$1\" = sh || {{ {ends}; exit 0; }}"
        ));
        run(&[]);
        assert!(run(&["--json"]), "the question failed: {ends}");
    }
    let mut folders = vec![project.0.sample.home.path().to_owned()];
    let mut read = 0;
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).expect("a folder").flatten() {
            let kind = entry.file_type().expect("a kind");
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                read += 1;
                hold(&fs::read(entry.path()).expect("a file"));
            }
        }
    }
    assert!(read > 5, "{read} files");
}
