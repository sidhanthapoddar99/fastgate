//! Changes that a stored pass must see although Git never lists them, and targets whose pass no key
//! can hold. Each of these once let an old pass answer for code that had changed.

use super::whole::{COMMAND, NOTE, Project, RUST, why};
use crate::common::{commit, document, git, target};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

/// A command target whose words are `argv`, TOML strings without their brackets.
fn words(argv: &str) -> String {
    COMMAND.replace("'sh', 'note'", argv)
}

/// Runs twice, and both times the test must start, for a reason that names `part`.
#[track_caller]
fn never_kept(project: &Project, part: &str) {
    for _ in 0..2 {
        let report = project.fresh(part);
        assert!(why(&report).contains(part), "{part}: {report}");
    }
}

/// One run in `folder`, which must start the test.
#[track_caller]
fn fresh_in(project: &Project, folder: &Path) {
    let before = project.ran();
    let report = project.run_in(folder);
    assert_eq!(project.ran(), before + 1, "{report}");
}

#[test]
fn a_project_can_include_build_outputs_while_leaving_a_cache_ignored() {
    let project = Project::command(&format!(
        "include = ['bin/**', 'cmake-build-debug/**']\n{COMMAND}"
    ));
    project.write(
        ".gitignore",
        "bin/\n__generated__/\ncmake-build-debug/\n.cache/\n",
    );
    let built = [
        "bin/tool",
        "src/__generated__/a.js",
        "cmake-build-debug/app",
    ];
    for path in built.iter().chain(&[".cache/x"]) {
        project.write(path, "one");
    }
    project.fresh_once("the first run");
    for path in built {
        project.write(path, "two");
        project.fresh_once(path);
    }
    project.write(".cache/x", "two");
    project.reused("a cache");

    commit(project.root(), "the same files");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    fresh_in(&project, &tree);
}

/// A folder that is an environment for Python, whose program is the shell.
fn environment(home: &Path, package: &str) {
    let packages = home.join("lib/python3.12/site-packages/pkg");
    fs::create_dir_all(&packages).expect("folders");
    fs::create_dir_all(home.join("bin")).expect("a folder");
    fs::write(home.join("pyvenv.cfg"), "version = 3.12.1\n").expect("written");
    fs::write(packages.join("__init__.py"), package).expect("written");
    let info = home.join(format!(
        "lib/python3.12/site-packages/pkg-{package}.dist-info"
    ));
    fs::create_dir_all(&info).expect("a folder");
    fs::write(info.join("RECORD"), package).expect("written");
    if !home.join("bin/python").exists() {
        symlink("/bin/sh", home.join("bin/python")).expect("a link");
    }
}

#[test]
fn a_python_environment_counts_wherever_it_lies() {
    let beside = tempfile::tempdir().expect("a folder");
    let home = beside.path().join("tools");
    environment(&home, "1");
    let python = home.join("bin/python");
    let project = Project::command(&words(&format!("'{}', 'note'", python.display())));
    project.fresh_once("the first run");
    environment(&home, "2");
    project.fresh_once("a package was installed in an environment outside the checkout");
    let own = home.join("lib/python3.12/site-packages/own.pth");
    fs::write(own, "/usr/share\n").expect("written");
    never_kept(&project, "own.pth");
}

/// A refusal names an environment's file outside the checkout, but never a protected folder it
/// leads to.
#[test]
fn a_refusal_never_names_a_protected_folder_a_python_environment_leads_to() {
    let beside = tempfile::tempdir().expect("a folder");
    let home = beside.path().join("tools");
    environment(&home, "1");
    let private = beside.path().join(".env.local/lib");
    fs::create_dir_all(&private).expect("a folder");
    let python = home.join("bin/python");
    let project = Project::command(&words(&format!("'{}', 'note'", python.display())));
    project.fresh_once("the first run");
    let own = home.join("lib/python3.12/site-packages/own.pth");
    fs::write(own, format!("{}\n", private.display())).expect("written");
    let report = project.fresh("own.pth");
    let why = why(&report);
    assert!(why.contains("own.pth"), "{report}");
    assert!(!why.contains(".env.local"), "{report}");
    assert!(!report.to_string().contains(".env.local"), "{report}");
}

#[test]
fn a_tool_that_hides_its_python_environment_runs_fresh() {
    let project = Project::command(COMMAND);
    for tool in ["pipenv", "conda"] {
        project.write("note", &format!("{NOTE}false && {tool} run pytest\ntrue\n"));
        never_kept(&project, tool);
    }
}

#[test]
fn a_package_that_is_a_link_out_of_the_checkout_runs_fresh() {
    let beside = tempfile::tempdir().expect("a folder");
    let project = Project::command(COMMAND);
    project.write(".gitignore", "node_modules/\n");
    project.write("node_modules/.package-lock.json", "{}");
    project.write("packages/own/index.js", "one");
    let modules = project.root().join("node_modules");
    symlink("../packages/own", modules.join("own")).expect("a link");
    project.fresh_once("a workspace package");
    fs::create_dir(modules.join("@s")).expect("a folder");
    symlink(beside.path(), modules.join("@s/linked")).expect("a link");
    never_kept(&project, "@s/linked");
}

#[test]
fn packages_above_the_checkout_count() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/node_modules/\n/.worktrees/\n");
    project.write("node_modules/.package-lock.json", "one");
    project.write("node_modules/a/package.json", r#"{"version":"1.0.0"}"#);
    commit(project.root(), "what is ignored");
    let tree = project.root().join(".worktrees/slot");
    let path = tree.to_str().expect("a plain path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    fresh_in(&project, &tree);
    let before = project.ran();
    project.run_in(&tree);
    assert_eq!(project.ran(), before, "nothing changed");
    project.write("node_modules/.package-lock.json", "two");
    fresh_in(&project, &tree);
}

#[test]
fn a_change_that_is_undone_during_the_run_stores_nothing() {
    let project = Project::command(&format!("include = ['dist/**']\n{COMMAND}"));
    project.write(".gitignore", "dist/\n");
    project.write("dist/app.js", "one");
    commit(project.root(), "what is ignored");
    project.fresh_once("the first run");

    project.write("data/input.txt", "two");
    let report = project.run_held(|project| {
        project.write("dist/app.js", "two");
        project.write("dist/app.js", "one");
    });
    assert!(why(&report).contains("`dist/app.js`"), "{report}");
    project.fresh_once("the ignored file was written twice");

    // Another commit that has one file more: going there and back leaves every file as it was.
    commit(project.root(), "the input");
    project.write("data/more.txt", "one");
    commit(project.root(), "one file more");
    git(project.root(), &["checkout", "-q", "--detach", "HEAD~1"]);
    project.write("note", &format!("{NOTE}true\n"));
    let report = project.run_held(|project| {
        git(project.root(), &["checkout", "-q", "-"]);
        assert!(project.root().join("data/more.txt").is_file());
        git(project.root(), &["checkout", "-q", "-"]);
    });
    assert!(!why(&report).contains("was stored"), "{report}");
    project.fresh_once("the checkout moved to another commit and back");
}

#[test]
fn a_run_says_which_ignored_file_keeps_it_from_reusing_a_pass() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "state/\n");
    project.write(
        "note",
        &format!("{NOTE}mkdir -p state/db; echo run >> state/db/log.txt\n"),
    );
    commit(project.root(), "a test that keeps a database");
    let told = |report: &serde_json::Value| {
        let said = report["diagnostics"].as_array().into_iter().flatten();
        let mut said = said.filter(|said| said["code"] == "FG6038");
        said.next().map(|said| said["cause"].to_string())
    };
    assert_eq!(told(&project.fresh("the first run")), None);
    let said = told(&project.fresh("the database grew")).expect("a warning");
    assert!(
        said.contains("`state/db/log.txt` changed while `t` ran"),
        "{said}"
    );
    super::whole::assert_hint(&said, "state/db/log.txt");
    assert!(!said.contains("The same holds"), "{said}");
    // Every other folder is named at once.
    let more = "mkdir -p more/a more/b; echo run >> more/a/x; echo run >> more/b/x\n";
    project.write(
        "note",
        &format!("{NOTE}{more}mkdir -p state/db; echo run >> state/db/log.txt\n"),
    );
    project.write(".gitignore", "state/\nmore/\n");
    project.fresh("two more folders");
    let said = told(&project.fresh("they grew")).expect("a warning");
    assert!(
        said.contains("The same holds for what changed in `more/b` and `state/db`."),
        "{said}"
    );
    project.write(".gitignore", "state/\n");
    std::fs::remove_dir_all(project.root().join("more")).expect("removed");
    project.write(
        "note",
        &format!("{NOTE}mkdir -p state/db; echo run >> state/db/log.txt\n"),
    );
    project.write(".fastignore", "/state/\n");
    commit(project.root(), "exclude the generated state");
    assert_eq!(told(&project.fresh_once("nothing reads it")), None);

    // A folder that every run builds again from the same files says nothing of itself.
    project.write(".gitignore", "state/\ndist/\n");
    let build = "rm -rf dist; mkdir -p dist/js; echo built > dist/js/app.js\n";
    project.write("note", &format!("{NOTE}{build}"));
    assert_eq!(told(&project.fresh("the first build")), None);
    assert_eq!(told(&project.reused("the same build")), None);
}

#[test]
fn a_script_that_picks_its_tests_runs_fresh_and_one_that_asks_git_follows_its_answer() {
    let project = Project::command(&words("'make', 'unit'"));
    project.write("Makefile", "unit:\n\t@sh note\n");
    project.write(
        "note",
        &format!("{NOTE}git diff --name-only HEAD~1 > /dev/null\ntrue\n"),
    );
    never_kept(&project, "git diff");

    project.write(
        "note",
        &format!("{NOTE}git describe --always > /dev/null\n"),
    );
    commit(project.root(), "a script that names its version");
    project.fresh_once("the version is the commit");
    git(
        project.root(),
        &["commit", "-q", "--allow-empty", "-m", "the same files"],
    );
    project.fresh_once("a commit without a change is another version");
    git(project.root(), &["tag", "v9"]);
    project.fresh_once("so is a tag");

    for (path, text) in [
        ("pytest.ini", "[pytest]\naddopts = --lf\n"),
        ("note", "false && pytest\n"),
    ] {
        let own = if path == "note" { NOTE } else { "" };
        project.write(path, &format!("{own}{text}true\n"));
    }
    never_kept(&project, "--lf");
}

#[test]
fn a_file_that_the_config_names_counts_although_git_ignores_it() {
    let reads = "reads = ['samples/**']\n";
    let step = "needs = ['s']\n";
    let inputs = "[step.s]\ncommand = ['true']\ninputs = ['samples/**']\n";
    for (config, steps, linked) in [(reads, "", false), (step, inputs, false), ("", "", true)] {
        let project = Project::rust_in_app(&format!("{RUST}{config}"));
        let config =
            crate::common::project_text(project.root().join("fastgate.toml")).expect("read");
        if !steps.is_empty() {
            project.configure(&format!("{config}{steps}"));
        }
        project.write(".gitignore", "target/\n/samples/\n/other/\n");
        project.write("samples/deep/a.txt", "one");
        project.write("other/a.txt", "one");
        if linked {
            symlink("../samples", project.root().join("app/samples")).expect("a link");
        }
        project.fresh_once("the first run");
        project.write("samples/deep/a.txt", "two");
        project.fresh_once("the named file changed");
        project.write("other/a.txt", "two");
        project.reused("nobody named the folder");
    }
}

#[test]
fn a_command_that_reaches_another_machine_or_a_container_runs_fresh() {
    let project = Project::command(COMMAND);
    for program in ["docker", "podman", "kubectl", "ssh"] {
        project.write("note", &format!("{NOTE}false && {program} ps\ntrue\n"));
        never_kept(&project, program);
    }
}

/// A JUnit report says nothing about retries unless a case was tried again.
#[test]
fn a_junit_report_without_a_retry_is_kept_and_one_with_a_retry_is_not() {
    let project = Project::command(&format!("{COMMAND}junit = true\n"));
    let report = |case: &str| {
        let xml = format!(
            "<testsuite><testcase classname=\"c\" name=\"a\" time=\"0\">{case}</testcase></testsuite>"
        );
        format!("{NOTE}printf '%s' '{xml}' > \"$FASTGATE_JUNIT\"\n")
    };
    project.write("note", &report(""));
    project.fresh_once("a report without a word of retries");
    let property = "<properties><property name=\"fastgate.retries\" value=\"1\"/></properties>";
    project.write("note", &report(property));
    for _ in 0..2 {
        let before = project.ran();
        let mut command = project.sample.kept_command();
        command
            .args(["run", "--json", "t"])
            .output()
            .expect("the binary runs");
        assert_eq!(project.ran(), before + 1, "a retried case");
    }
}

/// A target that fails can write what its failing left behind, so its files moved too. The pass of
/// the files as they were must not come back with them.
#[test]
fn a_check_that_fails_and_writes_a_file_deletes_the_pass_too() {
    let project = Project::command(COMMAND);
    let fails = "if [ -e 'GIT/fail' ]; then echo x > data/input.txt; exit 1; fi\n";
    project.write("note", &format!("{NOTE}{fails}"));
    let draw = project.git.join("draw");
    let run = |exit: i32| {
        let mut command = project.sample.kept_command();
        command.args(["run", "--json", "t"]);
        let out = command.env("FG_TEST_DRAW_SAMPLES", &draw).output();
        let (report, ended) = document(&out.expect("the binary runs"));
        assert_eq!(ended, exit, "{report}");
        report
    };
    run(0);
    assert!(!target(&run(0), "t")["reused"].is_null());
    for mark in ["draw", "fail"] {
        project.write(&format!(".git/{mark}"), "");
    }
    let report = run(1);
    let said = report["diagnostics"].as_array().expect("diagnostics");
    let said = said.iter().find(|said| said["code"] == "FG6037");
    let cause = said.and_then(|said| said["cause"].as_str());
    assert!(
        cause.is_some_and(|why| why.contains("files changed")),
        "{report}"
    );

    for mark in ["draw", "fail"] {
        fs::remove_file(project.git.join(mark)).expect("removed");
    }
    project.write("data/input.txt", "one");
    assert!(target(&run(0), "t")["reused"].is_null());
}

/// A run of `t` with the variables `env`, and whether its test started.
fn run_with(project: &Project, env: &[(&str, &str)]) -> (bool, Value) {
    let before = project.ran();
    let mut command = project.sample.kept_command();
    command
        .args(["run", "--json", "t"])
        .envs(env.iter().copied());
    let (report, exit) = document(&command.output().expect("the binary runs"));
    assert_eq!(exit, 0, "{report}");
    (project.ran() > before, report)
}

/// A test that writes into a folder fails in a worktree that lacks it.
#[test]
fn a_worktree_without_an_empty_folder_runs_fresh() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/scratch/\n__pycache__/\n");
    project.write("gone/__pycache__/a.pyc", "what a cache left");
    commit(project.root(), "what is ignored");
    project.fresh_once("the first run");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    let before = project.ran();
    project.run_in(&tree);
    assert_eq!(project.ran(), before, "a cache is no reason to run");
    for folder in ["scratch", "new"] {
        // Other files, so that the state without the folder has no pass yet.
        project.write("data/input.txt", folder);
        commit(project.root(), folder);
        git(&tree, &["checkout", "-q", "--detach", "main"]);
        fs::create_dir(project.root().join(folder)).expect("a folder");
        project.fresh_once(folder);
        fresh_in(&project, &tree);
        fs::remove_dir(project.root().join(folder)).expect("removed");
        project.reused("neither has the folder now");
    }
}

/// A run that looks for no pass finds out that one is wrong, and nobody else would.
#[test]
fn a_failure_in_a_run_that_reuses_nothing_deletes_that_pass_alone() {
    let fails = "#[test]\nfn other() { assert!(!std::path::Path::new(\"GIT/fail\").exists()); }\n";
    let aborts = "#[test]\nfn other() {\n    if std::path::Path::new(\"GIT/fail\").exists() {\n\
                  std::process::abort();\n    }\n}\n";
    let command = Project::command(&format!(
        "{COMMAND}selection = 'opt-in'\n[target.all]\nrunner = 'parts'\nparts = ['t']\n"
    ));
    command.write("note", &format!("{NOTE}[ ! -e 'GIT/fail' ]\n"));
    // A process that something else kills leaves no result, and says as much against the pass.
    let killed = Project::command(COMMAND);
    killed.write(
        "note",
        &format!("{NOTE}[ ! -e 'GIT/fail' ] || kill -9 $$\n"),
    );
    let [rust, aborted] = [fails, aborts].map(|other| {
        let rust = Project::rust(RUST);
        let case = fs::read_to_string(rust.root().join("src/lib.rs")).expect("read");
        rust.write("src/lib.rs", &format!("{case}{other}"));
        rust
    });
    let whole = ["run", "--json", "--no-cache", "t"];
    let parts = ["run", "--json", "--no-cache", "all"];
    let filtered = ["run", "--json", "--no-cache", "--filter", "other", "t"];
    for (project, args, ended) in [
        (&command, &whole[..], 1),
        (&command, &parts, 1),
        (&rust, &filtered, 1),
        (&killed, &whole, 3),
        (&aborted, &whole, 1),
    ] {
        project.write("data/input.txt", "two");
        project.fresh("another state of the files");
        project.write("data/input.txt", "one");
        project.fresh_once("the state that fails");
        project.write(".git/fail", "");
        let out = project.sample.kept_command().args(args).output();
        let (report, exit) = document(&out.expect("the binary runs"));
        assert_eq!(exit, ended, "{report}");
        fs::remove_file(project.git.join("fail")).expect("removed");
        project.write("data/input.txt", "two");
        project.reused("nothing failed over these files");
        project.write("data/input.txt", "one");
        project.fresh_once(&format!("the pass is gone after {args:?}"));
        // The next round starts without a pass.
        project.write("src/more.txt", args[2]);
        project.write("src/more.txt", args[args.len() - 1]);
    }
}

/// Both found no pass and started. The green one ended first and stored its pass, so the red one is
/// the newer word on the same files.
#[test]
fn a_run_that_ends_red_after_another_one_stored_its_pass_ends_that_pass() {
    // The share holds both runs at once.
    let share = "[share]\ncpu = '4'\nmemory = '2GiB'\n";
    let mut project = Project::command(&format!("{share}{COMMAND}threads = 2\n"));
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.write("note", &format!("{NOTE}[ ! -e 'GIT/fail' ]\n"));
    let (report, exit) = project.held(|project| {
        fs::remove_file(project.git.join("hold")).expect("removed");
        project.fresh_once("the other run");
        project.write(".git/hold", "");
        project.write(".git/fail", "");
    });
    assert_eq!(exit, 1, "{report}");
    fs::remove_file(project.git.join("fail")).expect("removed");
    project.fresh_once("the newer run was red");
}

/// The steps and the wrapper of a Rust or a Go target start scripts as a command does.
#[test]
fn a_step_or_a_wrapper_of_a_rust_target_is_looked_through() {
    let step = "needs = ['s']\n[step.s]\ncommand = ['sh', 'tool']\n";
    for config in [step, "wrap = ['./tool']\n"] {
        let project = Project::rust(&format!("{RUST}{config}"));
        let tool = project.root().join("tool");
        crate::common::write_script(
            &tool,
            "#!/bin/sh\ngit describe --always > /dev/null\n\"$@\"\n",
        );
        commit(project.root(), "a tool that names its version");
        project.fresh_once("the version is the commit");
        let empty = ["commit", "-q", "--allow-empty", "-m", "the same files"];
        git(project.root(), &empty);
        project.fresh_once("a commit without a change is another version");
        project.write("tool", "#!/bin/sh\ndocker ps >&2\n\"$@\"\n");
        let why = {
            let out = project
                .sample
                .kept_command()
                .args(["run", "--json", "t"])
                .output();
            why(&document(&out.expect("the binary runs")).0).to_owned()
        };
        assert!(why.contains("`docker`"), "{config}: {why}");
    }
}

#[test]
fn modules_outside_the_checkout_that_a_variable_names_run_fresh() {
    let project = Project::command(COMMAND);
    let beside = tempfile::tempdir().expect("a folder");
    let beside = beside.path().to_str().expect("a plain path");
    for name in ["PYTHONPATH", "NODE_PATH"] {
        for _ in 0..2 {
            let (ran, report) = run_with(&project, &[(name, beside)]);
            assert!(ran && why(&report).contains(name), "{report}");
        }
        // Neither the checkout's own folders nor the system's are a reason to run.
        let known = format!("data:/usr/lib:{beside}/none");
        run_with(&project, &[(name, &known)]);
        let (ran, report) = run_with(&project, &[(name, &known)]);
        assert!(!ran, "{report}");
    }
}

/// The settings of a program lie in the home, and can hold credentials, so nobody opens them.
#[test]
fn the_settings_of_a_program_that_a_command_reaches_count() {
    let project = Project::command(COMMAND);
    let home = project.sample.home.path().join("fastgate");
    for (program, settings) in [
        ("git", ".gitconfig"),
        ("go", ".config/go/env"),
        ("pnpm", ".npmrc"),
    ] {
        project.write("note", &format!("{NOTE}false && {program} version\ntrue\n"));
        project.fresh_once(program);
        let at = home.join(settings);
        fs::create_dir_all(at.parent().expect("a folder")).expect("folders");
        fs::write(&at, "").expect("written");
        project.fresh_once(settings);
        fs::write(&at, "# more\n").expect("written");
        let sealed = std::os::unix::fs::PermissionsExt::from_mode(0o0);
        fs::set_permissions(&at, sealed).expect("sealed");
        project.fresh_once("a changed file that nobody can open");
    }
    project.write("note", &format!("{NOTE}true\n"));
    project.fresh_once("no program with settings");
    fs::remove_file(home.join(".gitconfig")).expect("removed");
    project.reused("nothing reaches Git");
}

/// A module installed outside Git changes without a package version bump.
fn external_package_edit(project: &Project, home: &Path) {
    let module = home.join("lib/python3.12/site-packages/standalone.py");
    fs::write(&module, "answer = 1").unwrap();
    project.fresh_once("the initial installation");
    fs::write(module, "answer = 2").unwrap();
    project.fresh_once("the installed module changed");
}

#[test]
fn program_resolution_tracks_an_absolute_uv_environment() {
    uv_environment("uv");
}

#[test]
fn program_resolution_tracks_an_uppercase_uv_executable() {
    uv_environment("UV.EXE");
}

fn uv_environment(program: &str) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("venv");
    environment(&home, "1");
    let uv = dir.path().join(program);
    crate::common::write_script(&uv, "#!/bin/sh\nexec sh note\n");
    let command = words(&format!("'{}', 'run', 'note'", uv.display()));
    let project = Project::command(&format!(
        "{command}env.UV_PROJECT_ENVIRONMENT = '{}'\n",
        home.display()
    ));
    external_package_edit(&project, &home);
}

#[test]
fn program_resolution_tracks_a_script_shim_and_a_manager_link() {
    managed_environment("pytest");
}

#[test]
fn program_resolution_asks_for_the_full_dotted_shim_name() {
    for program in ["python3.12", "py.test"] {
        managed_environment(program);
    }
}

fn managed_environment(program: &str) {
    for link in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("venv");
        environment(&home, "1");
        let tool = home.join("bin").join(program);
        crate::common::write_script(&tool, "#!/bin/sh\nexec sh note\n");
        let owner = dir.path().join(if link { ".mise" } else { ".pyenv" });
        let shim = owner.join("shims").join(program);
        let manager = owner.join(if link { "bin/mise" } else { "bin/pyenv" });
        fs::create_dir_all(shim.parent().unwrap()).unwrap();
        fs::create_dir_all(manager.parent().unwrap()).unwrap();
        let run = format!("exec '{}' \"$@\"\n", tool.display());
        let body = format!(
            "#!/bin/sh\nif [ \"$1 $2\" = 'which {program}' ]; then echo '{}'; exit; fi\n\
             if [ \"$1\" = bin-paths ]; then exit 1; fi\n\
             if [ \"$1\" = config ]; then echo '[]'; exit; fi\n\
             if [ \"$1\" = env ]; then echo '{{}}'; exit; fi\n{run}",
            tool.display()
        );
        crate::common::write_script(&manager, &body);
        if link {
            symlink(&manager, &shim).unwrap();
        } else {
            crate::common::write_script(&shim, &format!("#!/bin/sh\n{run}"));
        }
        let project = Project::command(&words(&format!("'{}', 'note'", shim.display())));
        external_package_edit(&project, &home);
    }
}

#[test]
fn a_protected_loose_file_has_no_exclusion_hint() {
    let token = "private-test-4821";
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/*.txt\n");
    project.write(&format!("{token}.txt"), "initial");
    project.write(
        "note",
        &format!("{NOTE}for file in ./*.txt; do echo run >> \"$file\"; done\n"),
    );
    commit(project.root(), "a counted loose file");
    for json in [true, false] {
        let mut command = project.sample.kept_command();
        command.env("GITHUB_TOKEN", token).args(["run", "t"]);
        if json {
            command.arg("--json");
        }
        let out = command.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success() && text.contains("FG6038"));
        assert!(
            !text.contains(token),
            "the warning exposed the protected name"
        );
        assert!(text.contains("1 protected ignored file"), "{text}");
        assert!(!text.contains(".fastignore"), "{text}");
    }
}
