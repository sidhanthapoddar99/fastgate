//! The watch on the ignored files a boundary's key leaves out. A pass rests on the two looks at
//! the files it counts; what the kernel saw on the rest can only add a stamp, or keep the pass of
//! one run from being stored. A file Git lists is never watched, because any program on the
//! machine may read one during a run.

use super::whole::{Project, why};
use crate::common::{commit, document, target};
use fastgate_base::test_wait::until;
use serde_json::Value;
use std::fs;

/// A lane of the note and `data`, beside the lane `other`.
const LANE: &str = "[boundary.fixture]\npaths = ['note', 'data/**']\n\
                    [boundary.other]\npaths = ['other/**']\n\
                    [target.t]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['sh', 'note']\n";

/// Marks the run, then holds once at `ready` until `release` while `hold` is there.
const HOLD: &str = "echo run >> 'GIT/ran'\n\
                    hold() { if [ -e 'GIT/hold' ]; then : > \"GIT/$1\"; \
                    while [ ! -e \"GIT/$2\" ]; do sleep 0.05; done; fi; }\n";

/// A project of [`LANE`] whose test runs `script` after [`HOLD`]. Git ignores the folder
/// `data/dist` and the single file `data/fixture.log`, which a lane's key leaves out by their
/// names; a doc of the lane and a file of another lane are listed.
fn lane(script: &str) -> Project {
    let project = Project::command(LANE);
    project.write(".gitignore", "/target\n/data/dist/\n/data/fixture.log\n");
    for (path, text) in [
        ("data/dist/fixture.json", "A"),
        ("data/fixture.log", "A"),
        ("data/README.md", "doc"),
        ("other/code.txt", "code"),
    ] {
        project.write(path, text);
    }
    project.write("note", &format!("{HOLD}{script}"));
    commit(project.root(), "a lane with ignored files");
    project
}

/// The causes of the diagnostics with `code`.
fn said<'a>(report: &'a Value, code: &str) -> Vec<&'a str> {
    let all = report["diagnostics"].as_array().into_iter().flatten();
    let found = all.filter(|item| item["code"] == code);
    found.filter_map(|item| item["cause"].as_str()).collect()
}

/// Waits until the test made the mark `name`, a state, while the run holds.
fn mark(project: &Project, name: &str) {
    until(&format!("the test makes `{name}`"), || {
        project.git.join(name).is_file()
    });
}

fn clear(project: &Project, marks: &[&str]) {
    for name in marks {
        fs::remove_file(project.git.join(name)).expect("removed");
    }
}

/// A test reads an ignored file of its lane while another program puts other bytes there and the
/// first ones back. The run stores no pass and says which lines settle it; the pass of before
/// stays, and the next run starts the test again.
#[test]
fn an_ignored_lane_file_swapped_and_put_back_during_the_run_stores_no_pass() {
    let twice = "cat data/dist/fixture.json\nhold ready release\n\
                 cat data/dist/fixture.json\nhold read restored\n";
    let once = "hold ready release\ncat data/fixture.log\nhold read restored\n";
    for (script, file) in [
        (twice, "data/dist/fixture.json"),
        (once, "data/fixture.log"),
    ] {
        let project = lane(script);
        project.fresh_once("the first run");
        project.write("data/input.txt", "two");
        let before = project.ran();
        let report = project.run_held(|project| {
            project.write(file, "B");
            project.write(".git/release", "");
            mark(project, "read");
            project.write(file, "A");
            project.write(".git/restored", "");
        });
        clear(&project, &["read", "restored"]);
        assert_eq!(project.ran(), before + 1, "{report}");
        assert!(why(&report).contains(file), "{file}: {report}");
        assert!(!why(&report).contains("was stored"), "{file}: {report}");
        let warned = said(&report, "FG6038");
        assert_eq!(warned.len(), 1, "{file}: {report}");
        let rewrites = format!("[target.t]\nrewrites = [\"{file}\"]");
        assert!(warned[0].contains(&rewrites), "{rewrites}: {}", warned[0]);
        super::whole::assert_hint(warned[0], file);
        project.write("data/input.txt", "one");
        project.reused("the pass of before stays");
        project.write("data/input.txt", "two");
        project.fresh_once("no pass was stored for the swapped bytes");
    }
}

/// The recipe makes the file that the test reads anew after each edit, so the run looks at it when
/// the recipe is done. A write that comes later, while the test runs, still costs the pass.
#[test]
fn a_file_that_the_step_makes_anew_and_the_test_reads_keeps_the_pass() {
    let project = Project::yaml(
        &[
            (
                ".fastgate/recipes/make.yaml",
                "run: [sh, -c, 'mkdir -p data/dist && cat data/input.txt > data/dist/made']\n\
                 reads: [data/input.txt]\nwrites: ['data/dist/made']\n",
            ),
            (
                ".fastgate/boundaries/fixture.yaml",
                "paths: [note, 'data/**']\ncustom:\n  t:\n    type: test\n    run: [sh, note]\n    \
                 reads: [note]\n    recipes: [make]\n",
            ),
            (".fastgate/boundaries/other.yaml", "paths: ['other/**']\n"),
        ],
        "fixture.t",
    );
    project.write(".gitignore", "/target\n/data/dist/\n");
    project.write("data/dist/kept", "the folder is there before the first run");
    let script = format!("{HOLD}cat data/dist/made\nhold ready release\n");
    project.write("note", &script);
    commit(project.root(), "a recipe before the test");
    project.fresh_once("the first run");
    for text in ["two", "three"] {
        project.write("data/input.txt", text);
        let report = project.fresh_once(text);
        assert!(said(&report, "FG6038").is_empty(), "{text}: {report}");
    }
    project.write("data/input.txt", "four");
    let report = project.run_held(|project| project.write("data/dist/made", "another program's"));
    assert!(!why(&report).contains("was stored"), "{report}");
    assert_eq!(said(&report, "FG6038").len(), 1, "{report}");
    project.fresh_once("nothing was stored for the changed file");
}

/// The report names what a result rests on beside the files of the key by one number. A file that a
/// test opened is read for a pass alone, so after a red run nobody knows that number.
#[test]
fn an_opened_ignored_file_is_in_the_evidence_of_a_pass_and_unknown_after_a_red_run() {
    let project = lane("cat data/dist/fixture.json\ntest ! -e 'GIT/fail'\n");
    let proof = |report: &Value| target(report, "t")["proof"].clone();
    project.write(".git/fail", "");
    let red = project
        .sample
        .kept_command()
        .args(["run", "--json", "t"])
        .output();
    let (red, exit) = document(&red.expect("the binary runs"));
    assert_eq!(exit, 1, "{red}");
    clear(&project, &["fail"]);
    let green = proof(&project.fresh("the first green run"));
    assert_eq!(proof(&red)["work"], green["work"], "{red}");
    assert!(proof(&red)["evidence"].is_null(), "{red}");
    assert!(green["evidence"].is_string(), "{green}");
    let reused = proof(&project.reused("nothing changed"));
    assert_eq!(reused["evidence"], green["evidence"]);
    project.write("data/dist/fixture.json", "B");
    let edited = proof(&project.fresh("the file of the pass changed"));
    assert_eq!(edited["work"], green["work"], "the key does not hold it");
    assert!(edited["evidence"].is_string() && edited["evidence"] != green["evidence"]);
}

/// A suite that builds its fixtures again, in folders whose names keep them out of the key, and that
/// puts a listed file back. One message names all of it, and the line it prints settles all of it.
#[test]
fn every_file_a_run_reads_and_writes_is_named_in_the_first_message() {
    let files = [
        "a/dist/x.js",
        "b/dist/x.js",
        "c/dist/x.js",
        "c/dist/deep/x.js",
        "d/dist/x.js",
        "e/dist/x.js",
        "f/dist/x.js",
        "g/dist/x.js",
    ];
    let names = files.map(|file| format!("data/{file}"));
    let script = format!(
        "for f in {}; do cat $f > /dev/null; printf seed > $f; done\n\
         kept=$(cat data/seed.txt); printf '%s' \"$kept\" > data/seed.txt\n",
        names.join(" ")
    );
    let project = lane(&script);
    project.write(".gitignore", "/target\ndist/\n/data/fixture.log\n");
    for name in names.iter().map(String::as_str).chain(["data/seed.txt"]) {
        project.write(name, "seed");
    }
    commit(project.root(), "a suite that builds its fixtures");
    for run in ["the first run", "the second run"] {
        let report = project.fresh(run);
        let warned = said(&report, "FG6038");
        assert_eq!(warned.len(), 1, "{report}");
        let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
        let line = format!(
            "[target.t]\nrewrites = [\"data/seed.txt\", {}]\n",
            quoted.join(", ")
        );
        assert!(warned[0].contains(&line), "{line}: {}", warned[0]);
        assert!(!why(&report).contains("was stored"), "{report}");
        if run == "the second run" {
            let rewrites = line.lines().nth(1).expect("a line");
            project.configure(&format!("{LANE}{rewrites}\n"));
        }
    }
    let report = project.fresh("the line as it was printed");
    assert!(said(&report, "FG6038").is_empty(), "{report}");
    assert!(why(&report).contains("was stored"), "{report}");
}

/// One file that the key counts and one that it leaves out, each in its own ignored folder.
#[test]
fn a_counted_file_that_changed_is_named_in_the_same_run_as_one_only_read() {
    let script = "echo run >> data/state/log\ncat data/dist/fixture.json > /dev/null\n\
                  echo B > data/dist/fixture.json\n";
    let project = lane(script);
    project.write(".gitignore", "/target\n/data/dist/\n/data/state/\n");
    project.write("data/state/log", "seed\n");
    commit(project.root(), "a suite with a log");
    let report = project.fresh("the first run");
    let warned = said(&report, "FG6038");
    assert_eq!(warned.len(), 2, "{report}");
    assert!(
        warned[0].contains("`data/dist/fixture.json` changed"),
        "{report}"
    );
    assert!(warned[1].contains("`data/state/log` changed"), "{report}");
}

/// A file a test read once is an input from then on. A later run whose test does not read it, while
/// another program puts other bytes there and the first ones back, stores no pass.
#[test]
fn a_learned_file_swapped_and_put_back_during_a_later_run_stores_no_pass() {
    let project =
        lane("if [ -e 'GIT/read-it' ]; then cat data/dist/fixture.json; fi\nhold ready release\n");
    project.write(".git/read-it", "");
    let first = project.fresh_once("the first run learns the file");
    assert_eq!(said(&first, "FG2048").len(), 1, "{first}");
    clear(&project, &["read-it"]);
    project.write("data/input.txt", "two");
    let report = project.run_held(|project| {
        project.write("data/dist/fixture.json", "B");
        project.write("data/dist/fixture.json", "A");
    });
    assert!(!why(&report).contains("was stored"), "{report}");
    let warned = said(&report, "FG6038");
    assert_eq!(warned.len(), 1, "{report}");
    assert!(
        warned[0].contains("data/dist/fixture.json"),
        "{}",
        warned[0]
    );
    project.fresh_once("no pass was stored over the swap");
}

/// A file opened for reading and writing and read through a mapping makes no read event. The
/// open alone adds its stamp, so an edit to it starts the test again.
#[test]
fn an_ignored_file_read_through_a_mapping_gets_a_stamp() {
    let script = "/usr/bin/python3 -c \"import mmap, os\n\
                  fd = os.open('data/dist/fixture.json', os.O_RDWR)\n\
                  view = mmap.mmap(fd, 0)\nassert view[:1] == b'A'\n\
                  view.close(); os.close(fd)\"\n";
    let project = lane(script);
    let report = project.fresh_once("the first run");
    assert!(why(&report).contains("was stored"), "{report}");
    let noted = said(&report, "FG2048");
    assert_eq!(noted.len(), 1, "{report}");
    super::whole::assert_hint(noted[0], "data/dist/fixture.json");
    project.write("data/dist/fixture.json", "A2");
    project.fresh_once("the mapped file changed");
}

/// Another program reads a listed file of another lane, a doc of this lane and an ignored file of
/// this lane while the test runs. Only the ignored file joins the pass; nothing is refused and no
/// earlier pass goes. It also edits the file of the other lane and saves the doc through a temporary
/// file and a rename. Neither is an input, so no warning says so.
#[test]
fn reads_and_edits_by_another_program_beside_the_run_keep_the_pass() {
    let project = lane("hold ready release\n");
    project.fresh_once("the first run");
    project.write("data/input.txt", "two");
    let report = project.run_held(|project| {
        for path in ["other/code.txt", "data/README.md", "data/dist/fixture.json"] {
            fs::read(project.root().join(path)).expect("read");
        }
        project.write("other/code.txt", "edited");
        project.write("data/README.md.tmp", "saved");
        let root = project.root();
        fs::rename(root.join("data/README.md.tmp"), root.join("data/README.md")).expect("saved");
    });
    assert!(why(&report).contains("was stored"), "{report}");
    for code in ["FG2051", "FG6038"] {
        assert!(said(&report, code).is_empty(), "{code}: {report}");
    }
    let noted = said(&report, "FG2048");
    assert_eq!(noted.len(), 1, "{report}");
    assert!(
        noted[0].contains("now checks ignored file `data/dist/fixture.json`"),
        "{}",
        noted[0]
    );
    assert!(
        !noted[0].contains("README") && !noted[0].contains("other/"),
        "{}",
        noted[0]
    );
    project.write("data/input.txt", "one");
    project.reused("the pass of before stays");
    project.write("data/input.txt", "two");
    project.reused("the pass of the held run");
    project.write("data/dist/fixture.json", "changed");
    project.fresh_once("the stamped ignored file changed");
}

/// Scratch the test makes and removes, and a report it writes again without reading it, are
/// what a run makes: they cost no pass.
#[test]
fn what_a_test_writes_without_reading_what_was_there_keeps_the_pass() {
    let scratch = "echo x > data/dist/scratch\ncat data/dist/scratch\nrm data/dist/scratch\n";
    lane(scratch).fresh_once("scratch made, read and removed");
    let project = lane("date +%s%N > data/dist/report.xml\n");
    project.fresh_once("the report is new");
    project.write("data/input.txt", "two");
    let report = project.fresh_once("the report of the run before is written again");
    assert!(why(&report).contains("was stored"), "{report}");
    assert!(said(&report, "FG6038").is_empty(), "{report}");
}

/// A hard link, a link to a folder nobody declared and a path that is not there at the start, all
/// below an ignored folder of the lane, refuse nothing.
#[test]
fn links_and_missing_paths_below_an_ignored_folder_refuse_nothing() {
    let beside = tempfile::tempdir().expect("a folder");
    fs::write(beside.path().join("far"), "far").expect("written");
    let script =
        "cat data/dist/hard data/dist/linked/far\ncat data/dist/missing 2>/dev/null || true\n";
    let project = lane(script);
    let root = project.root();
    fs::hard_link(root.join("data/input.txt"), root.join("data/dist/hard")).expect("a hard link");
    std::os::unix::fs::symlink(beside.path(), root.join("data/dist/linked")).expect("a link");
    let report = project.fresh_once("the first run");
    assert!(why(&report).contains("was stored"), "{report}");
}

/// A hit starts no test, so it watches nothing and walks no ignored folder.
#[test]
fn a_hit_watches_nothing() {
    let project = lane("cat data/dist/fixture.json\n");
    let fresh = project.fresh("the first run");
    let watched = |report: &Value| {
        let stages = report["stages"].as_array().into_iter().flatten();
        stages
            .clone()
            .any(|stage| stage["name"] == "cache_input_watch")
    };
    assert!(watched(&fresh), "a fresh run watches: {fresh}");
    let hit = project.reused("nothing changed");
    assert!(!watched(&hit), "{hit}");
    assert!(target(&hit, "t")["cache"]["state"] == "reused", "{hit}");
}

/// A folder that holds a `CACHEDIR.TAG` beginning with the tag's signature is an output, whatever
/// tool the target runs: what a test reads there while another program swaps it keeps the pass,
/// unwarned. A tag without the signature marks nothing, so the same swap stores no pass.
#[test]
fn a_cache_folder_marked_by_its_tag_is_never_watched() {
    let twice = "cat data/dist/fixture.json\nhold ready release\n\
                 cat data/dist/fixture.json\nhold read restored\n";
    let signed = "Signature: 8a477f597d28d172789f06886806bc55\n# a cache\n";
    for (tag, keeps) in [(signed, true), ("Signature: another tool's\n", false)] {
        let project = lane(twice);
        project.write("data/dist/CACHEDIR.TAG", tag);
        project.fresh_once("the first run");
        project.write("data/input.txt", "two");
        let report = project.run_held(|project| {
            project.write("data/dist/fixture.json", "B");
            project.write(".git/release", "");
            mark(project, "read");
            project.write("data/dist/fixture.json", "A");
            project.write(".git/restored", "");
        });
        clear(&project, &["read", "restored"]);
        assert_eq!(
            why(&report).contains("was stored"),
            keeps,
            "{tag}: {report}"
        );
        assert_eq!(said(&report, "FG6038").is_empty(), keeps, "{tag}: {report}");
        if keeps {
            for code in ["FG2048", "FG2051"] {
                assert!(said(&report, code).is_empty(), "{code}: {report}");
            }
        }
    }
}

/// Another Cargo of the run writes its mark into the build folder of a used boundary after the look
/// at the ignored files and before the target starts, here in a step, so the watch covers the
/// folder. Until then only fastgate's own guard is there. What Cargo keeps there for itself decides
/// no test, and a change of it costs no pass. A program there can decide one, so the same change of
/// a program stores no pass. The step names what it reads, so the watch alone answers for the folder.
#[test]
fn only_what_cargo_keeps_for_itself_may_change_in_a_build_folder() {
    let build = "if [ \"$1\" = build ]; then mkdir -p kit/target/debug; \
                 echo A > kit/target/.rustc_info.json; echo A > kit/target/debug/app; exit; fi\n";
    for (file, keeps) in [(".rustc_info.json", true), ("debug/app", false)] {
        let file = format!("kit/target/{file}");
        let project = Project::yaml(
            &[
                (
                    ".fastgate/resources/s.yaml",
                    "services:\n  main:\n    run: [sh, note, build]\n    reads: [note]\n    \
                     cleanup: ['true']\n",
                ),
                (".fastgate/boundaries/kit.yaml", "paths: ['kit/**']\n"),
                (
                    ".fastgate/boundaries/fixture.yaml",
                    "paths: [note, 'data/**']\nuses: [kit]\ncustom:\n  t:\n    type: test\n    \
                     run: [sh, note]\n    reads: [note]\n    resources: [s.main]\n",
                ),
            ],
            "fixture.t",
        );
        project.write(".gitignore", "/target\n/kit/target/\n");
        project.write("kit/code.txt", "code");
        project.write("kit/target/.fastgate-build-guard/u-1.rec", "{}");
        project.write(
            "note",
            &format!(
                "{build}{HOLD}cat {file}\nhold ready release\ncat {file}\nhold read restored\n"
            ),
        );
        commit(project.root(), "a used boundary with its own build folder");
        let report = project.run_held(|project| {
            project.write(&file, "B");
            project.write(".git/release", "");
            mark(project, "read");
            project.write(&file, "A");
            project.write(".git/restored", "");
        });
        clear(&project, &["read", "restored"]);
        assert_eq!(
            why(&report).contains("was stored"),
            keeps,
            "{file}: {report}"
        );
        assert_eq!(
            said(&report, "FG6038").is_empty(),
            keeps,
            "{file}: {report}"
        );
    }
}

#[test]
fn protected_ignored_reads_and_writes_have_no_path_or_config_suggestion() {
    let token = "private-watch-7642";
    for (action, code) in [("", "FG2048"), ("echo edit >> \"$item\"", "FG6038")] {
        let project = lane(&format!(
            "for item in data/dist/*.bin; do cat \"$item\" >/dev/null; {action}\ndone\n"
        ));
        project.write(&format!("data/dist/{token}.bin"), "ordinary bytes");
        let out = project
            .sample
            .kept_command()
            .env("GITHUB_TOKEN", token)
            .args(["run", "--json", "t"])
            .output()
            .unwrap();
        let (report, exit) = crate::common::document(&out);
        assert_eq!(exit, 0);
        let messages = said(&report, code);
        assert_eq!(messages.len(), 1, "{report}");
        assert!(!report.to_string().contains(token));
        assert!(messages[0].contains("protected"), "{messages:?}");
        for hint in [".fastignore", "include =", "rewrites ="] {
            assert!(!messages[0].contains(hint), "{messages:?}");
        }
    }
}

#[test]
fn protected_ignored_learned_input_selects_without_disclosing_its_path() {
    let token = "private-learned-75";
    let project = lane("cat data/dist/*.bin > /dev/null\n");
    let path = format!("data/dist/{token}.bin");
    project.write(&path, "one");
    let run = |args: &[&str]| {
        let out = project
            .sample
            .kept_command()
            .env("GITHUB_TOKEN", token)
            .args(args)
            .output()
            .unwrap();
        let (report, exit) = crate::common::document(&out);
        assert_eq!(exit, 0);
        assert!(!report.to_string().contains(token));
        report
    };
    run(&["run", "t", "--json"]);
    project.write(&path, "two");
    let plan = run(&["plan", "--changed", "HEAD", "--json"]);
    assert!(plan.to_string().contains("ignored-moved"));
    run(&["run", "--changed", "HEAD", "--json"]);
    assert_eq!(project.ran(), 2);
}

#[test]
fn protected_ignored_name_from_an_earlier_read_cannot_reappear_after_removal() {
    let project = lane(
        "if [ -e 'GIT/read-it' ]; then cat data/dist/*.bin >/dev/null; fi\nhold ready release\n",
    );
    let path = "data/dist/old-name.bin";
    project.write(path, "one");
    project.write(".git/read-it", "");
    let first = project.fresh_once("learn the file");
    assert!(said(&first, "FG2048")[0].contains(path));
    clear(&project, &["read-it"]);
    project.write("data/input.txt", "two");
    let report = project.run_held(|p| fs::remove_file(p.root().join(path)).unwrap());
    assert_eq!(said(&report, "FG6038").len(), 1, "{report}");
    assert!(!report.to_string().contains("old-name.bin"), "{report}");
    assert!(!why(&report).contains("was stored"));
}

#[test]
fn a_watched_program_in_a_declared_target_dir_is_never_suggested_as_scratch() {
    let config = format!(
        "{LANE}\n[target.builder]\nboundary='other'\nrunner='rust'\nselection='opt-in'\ntarget-dir='data/dist'\n"
    );
    for learned in [false, true] {
        let p = Project::command(&config);
        p.write(".gitignore", "/target\n/data/dist/\n");
        p.write("data/dist/tool.wasm", "a");
        p.write("note", &format!("{HOLD}cat data/dist/tool.wasm\nif test -e 'GIT/edit'; then echo new >> data/dist/tool.wasm; fi\n"));
        commit(p.root(), "another target's program");
        if learned {
            let first = p.fresh_once("learned the ignored program");
            assert_eq!(said(&first, "FG2048").len(), 1, "{first}");
            p.write("data/input.txt", "edited");
        }
        p.write(".git/edit", "");
        let report = p.fresh("program changed after a read");
        let messages = said(&report, "FG6038");
        assert_eq!(messages.len(), 1, "{report}");
        for text in [messages[0], why(&report)] {
            assert!(
                text.contains("that `builder` names as `target-dir`"),
                "{text}"
            );
            assert!(
                text.contains("data/dist/tool.wasm") && text.contains("needs"),
                "{text}"
            );
            assert!(
                !text.contains(".fastignore") && !text.contains("rewrites ="),
                "{text}"
            );
        }
    }
}

/// `fastgate <args> --json` in `project`, which must exit 0.
fn quiet_run(project: &Project, args: &[&str]) -> Value {
    let out = project.sample.kept_command().args(args).output().unwrap();
    let (report, exit) = crate::common::document(&out);
    assert_eq!(exit, 0, "{report}");
    report
}

fn picks(project: &Project) -> bool {
    let plan = quiet_run(project, &["plan", "--changed", "HEAD", "--json"]);
    plan.to_string().contains("ignored-moved")
}

/// A package manager that links one stored file into several checkouts moves only that file's
/// change time when it links it once more. The next plan does not pick the target that read it.
/// An edit that keeps the size and the modification time still does.
#[test]
fn a_learned_file_linked_elsewhere_leaves_the_plan_alone_and_an_edit_still_picks() {
    let project = lane("cat data/dist/*.bin > /dev/null\n");
    let path = "data/dist/package.bin";
    project.write(path, "one");
    quiet_run(&project, &["run", "t", "--json"]);
    assert!(!picks(&project));
    let file = project.root().join(path);
    fs::hard_link(&file, project.git.join("linked-package.bin")).unwrap();
    assert!(!picks(&project), "a new link alone picked the target");
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, "two").unwrap();
    let handle = fs::File::options().write(true).open(&file).unwrap();
    handle.set_modified(modified).unwrap();
    assert!(
        picks(&project),
        "an edit behind the same size and time was missed"
    );
}

/// A recorded file that moved with the same content, as a reinstall that rewrites it leaves it,
/// picks the target in a plan, which only reads. The next run over the change reads the file,
/// settles it without running the target, and keeps its revision, so the plan after that does
/// not pick it again.
#[test]
fn a_run_settles_a_file_that_moved_with_its_content_so_the_next_plan_does_not_pick_it() {
    let project = lane("cat data/dist/*.bin > /dev/null\n");
    let path = "data/dist/package.bin";
    project.write(path, "one");
    // A plan reads a file again that was written right before the pass.
    std::thread::sleep(fastgate_base::fs::file::QUIET * 11 / 10);
    quiet_run(&project, &["run", "t", "--json"]);
    assert_eq!(project.ran(), 1);
    project.write(path, "one");
    assert!(picks(&project));
    assert!(
        picks(&project),
        "a plan, which only reads, settled the file"
    );
    let args = ["run", "--changed", "HEAD", "--json"];
    let out = project.sample.kept_command().args(args).output().unwrap();
    let (settled, _) = crate::common::document(&out);
    // Nothing else changed, so the run selects nothing and says so.
    assert_eq!(said(&settled, "FG6026").len(), 1, "{settled}");
    assert_eq!(project.ran(), 1, "{settled}");
    assert!(
        !picks(&project),
        "the plan picked a target whose file the run settled"
    );
}
