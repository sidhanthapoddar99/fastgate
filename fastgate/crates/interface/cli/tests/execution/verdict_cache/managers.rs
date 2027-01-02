//! How often one run asks the version managers for the programs that a command may start, and what
//! it does when mise's own answer is not the one that its folders give.

use super::whole::{CHECK, Project, why};
use crate::common::tools::{TOOL, Tools};
use crate::common::{code, guard_off, stdout, target, write_script};
use serde_json::Value;

/// A project whose check `app.unit` starts one program.
pub(super) fn project() -> Project {
    project_of(&[("unit", "run: ['true']")])
}

/// A project with these commands of the boundary `app`, each with its name and its other lines.
pub(super) fn project_of(commands: &[(&str, &str)]) -> Project {
    let mut app = "paths: ['**']\ncustom:\n".to_owned();
    for (name, lines) in commands {
        app += &format!("  {name}:\n    type: test\n    reads: []\n");
        app.extend(lines.lines().map(|line| format!("    {line}\n")));
    }
    Project::custom(&app)
}

/// One green run, which must end in `state`.
#[track_caller]
pub(super) fn runs(project: &Project, tools: &Tools, state: &str) -> Value {
    runs_all(project, tools, &[CHECK], state)
}

/// One green run of `targets`, each of which must end in `state`.
#[track_caller]
pub(super) fn runs_all(project: &Project, tools: &Tools, targets: &[&str], state: &str) -> Value {
    tools.start_count();
    let mut command = project.sample.kept_command();
    command.env("PATH", &tools.path);
    let out = command
        .args(["run", "--only", "tests", "--json"])
        .args(targets)
        .output();
    let out = out.unwrap();
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    for name in targets {
        let cache = &target(&report, name)["cache"];
        assert_eq!(cache["state"], state, "{name}: {cache:#}");
    }
    report
}

/// Three questions tell a run that reuses its pass what it needs: one for mise's folders, one at the
/// same time for its config files, and one for rustup's `rustc`, which has `cargo` beside it. The first run that stores a pass asks mise for each
/// program once, after its command, and a later one takes that for its answer while mise has the same
/// folders and tools.
#[test]
fn an_unchanged_run_asks_each_question_once_and_mise_only_for_its_folders() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new().with_rustup());
    for name in ["node", "npm"] {
        tools.stand_in(name);
    }
    let asked = |tool: &str, words: &str| tools.count(tool, words);

    let whiches = |each: usize| {
        let mise = tools.read("mise");
        for name in ["node", "npm", TOOL] {
            assert_eq!(asked("mise", &format!("which {name}")), each, "{mise}");
        }
        assert_eq!(asked("mise", "ls --current --json"), 1, "{mise}");
    };
    runs(&project, &tools, "fresh");
    whiches(1);
    project.write("data/input.txt", "two");
    runs(&project, &tools, "fresh");
    whiches(0);
    let mise = tools.read("mise");
    // Once for the look before the run, once for the worker's own before it starts, and once beside
    // mise's own answers after the command.
    assert_eq!(asked("mise", "bin-paths"), 3, "{mise}");
    assert_eq!(tools.read("rustup"), "rustup which rustc\n".repeat(3));

    runs(&project, &tools, "reused");
    let mise = tools.read("mise");
    let mut mise: Vec<_> = mise.lines().collect();
    mise.sort_unstable();
    assert_eq!(mise, ["bin-paths", "config ls --json"]);
    assert_eq!(tools.read("rustup"), "rustup which rustc\n");
}

/// A mise that finds one program in another way than through its folders gets no pass, because the
/// next run could not tell when that program changes.
#[test]
fn a_mise_that_disagrees_with_its_folders_for_one_program_stores_no_pass() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    let other = tools.dir().join("two").join(TOOL).display().to_string();
    let says = format!("says-{TOOL}");
    tools.write(&says, &format!("{other}\n"));
    for _ in 0..2 {
        let report = runs(&project, &tools, "fresh");
        let why = why(&report);
        for part in [format!("mise which {TOOL}"), other.clone()] {
            assert!(why.contains(&part), "{part}: {why}");
        }
    }

    std::fs::remove_file(tools.dir().join(says)).unwrap();
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
}

/// A tool can have a program in a folder that mise's list leaves out, and mise names it all the same.
/// The list of tools shows that the tool came, so mise is asked again.
#[test]
fn a_new_tool_that_adds_no_folder_has_mise_asked_again() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    runs(&project, &tools, "fresh");
    project.write("data/input.txt", "two");
    runs(&project, &tools, "fresh");
    assert_eq!(tools.count("mise", "which"), 0);

    let other = tools.dir().join("two").join(TOOL).display().to_string();
    tools.write("tools", "{\"other\": []}\n");
    tools.write(&format!("says-{TOOL}"), &format!("{other}\n"));
    project.write("data/input.txt", "three");
    let report = runs(&project, &tools, "fresh");
    let why = why(&report);
    assert!(why.contains(&other), "{why}");
}

/// The program that mise names lies behind its stand-in on the search path too, so the look before
/// the run and the one after it find the same file. Only mise's answer tells that its folders do not
/// hold it, also in the environment that a `wrap` makes, where a worker asks nothing before the run.
#[test]
fn a_disagreement_behind_a_wrap_stores_no_pass_when_both_looks_find_one_file() {
    if guard_off() {
        return;
    }
    // The worker of each of two targets takes the look of the run's coordinator.
    let both = [CHECK, "app.other"];
    for wrap in ["", "wrap: [env, FLAVOUR=one]"] {
        let lines = format!("run: [./tool]\n{wrap}");
        let project = project_of(&[("unit", &lines), ("other", &lines)]);
        let tool = project.root().join("tool");
        write_script(&tool, "#!/usr/bin/env lang\n");
        crate::common::commit(project.root(), "a script of a language that mise manages");
        let tools = Tools::new();
        tools.stand_in("lang");
        runs_all(&project, &tools, &both, "fresh");
        runs_all(&project, &tools, &both, "reused");

        let behind = tools.dir().join("bin/lang");
        std::fs::rename(tools.dir().join("one/lang"), &behind).unwrap();
        tools.write("says-lang", &format!("{}\n", behind.display()));
        for text in ["two", "three"] {
            project.write("data/input.txt", text);
            let report = runs_all(&project, &tools, &both, "fresh");
            for name in both {
                let why = crate::common::target(&report, name)["cache"]["why"].to_string();
                assert!(why.contains("mise which lang"), "{name}, {wrap}: {why}");
            }
        }
    }
}

/// Another release of mise could find programs in another way, so it is part of the key, also when
/// only its stand-ins are on the search path.
#[test]
fn another_mise_program_makes_a_stored_pass_miss() {
    if guard_off() {
        return;
    }
    let project = project_of(&[("unit", "run: [sh, -c, 'true']")]);
    for hidden in [false, true] {
        let mut tools = Tools::new();
        if hidden {
            let dir = tools.dir().display().to_string();
            tools.path = tools.path.replace(&format!("{dir}/bin:"), "");
        }
        runs(&project, &tools, "fresh");
        runs(&project, &tools, "reused");
        let mise = tools.dir().join("bin/mise");
        let newer = std::fs::read_to_string(&mise).unwrap() + "# a newer release\n";
        write_script(&mise, &newer);
        runs(&project, &tools, "fresh");
        runs(&project, &tools, "reused");
    }
}

/// The mark of the first run says that mise was asked for the same facts, and it still holds after the
/// edit. It speaks for the program that mise names, and never for the wrapper before it.
#[test]
fn another_wrapper_above_the_checkout_misses_while_the_mark_of_mise_holds() {
    if guard_off() {
        return;
    }
    let (project, tools) = (project(), Tools::new());
    tools.wraps(TOOL, "/opt/one");
    runs(&project, &tools, "fresh");
    assert_eq!(tools.count("mise", &format!("which {TOOL}")), 1);
    runs(&project, &tools, "reused");

    tools.wraps(TOOL, "/opt/two");
    let report = runs(&project, &tools, "fresh");
    assert_eq!(tools.count("mise", "which"), 0, "the mark holds");
    let changed = &target(&report, CHECK)["cache"]["changed"];
    assert_eq!(*changed, serde_json::json!(["tools"]));
    runs(&project, &tools, "reused");

    // A wrapper that comes later has its stand-in already where another project wraps the command.
    tools.wraps("another", "/opt/two");
    runs(&project, &tools, "fresh");
    runs(&project, &tools, "reused");
    tools.wraps(TOOL, "/opt/two");
    project.write("data/input.txt", "two");
    runs(&project, &tools, "fresh");

    // Another setting of a file that mise reads can change what the wrapper starts.
    tools.write(".tool-versions", "node 100\n");
    runs(&project, &tools, "fresh");
}

/// Each run says once what it does not see, a run that starts nothing too, because its answer is what
/// can be too old. A project that wraps no command of its own hears nothing of another one's wrapper.
#[test]
fn a_run_names_the_wrapper_that_it_does_not_follow_once_in_its_text() {
    if guard_off() {
        return;
    }
    let project = project_of(&[("unit", "run: ['true']"), ("other", "run: ['true']")]);
    let both = [CHECK, "app.other"];
    let tools = Tools::new();
    tools.wraps(TOOL, "/opt/one");
    let said = |names: &[&str]| {
        let mut command = project.sample.kept_command();
        let out = command
            .env("PATH", &tools.path)
            .arg("run")
            .args(names)
            .output();
        let out = out.unwrap();
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        stdout(&out)
    };
    // Nothing is reused, then one of two targets, then both.
    for (names, reused) in [(&both[..1], false), (&both, false), (&both, true)] {
        let text = said(names);
        assert_eq!(text.contains("nothing ran"), reused, "{text}");
        assert_eq!(text.matches("warning FG4027  ").count(), 1, "{text}");
        let file = tools.dir().join("mise.toml");
        let says = format!(
            "mise starts `{TOOL}` through a wrapper, by the `[wrappers]` in `{}`.",
            file.display()
        );
        assert!(
            text.contains(&says) && text.contains("`--no-cache`"),
            "{text}"
        );
    }
    tools.wraps("another", "/opt/one");
    for _ in 0..2 {
        let text = said(&both);
        assert!(!text.contains("warning["), "{text}");
    }
}
