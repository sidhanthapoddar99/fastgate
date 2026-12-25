//! What a tool reads outside the checkout: it counts, or the check keeps no pass.

use super::{Project, by_sh, languages};
use crate::common::git;
use std::fs;
use std::path::Path;

/// The unit runs each time, and the document says why.
#[track_caller]
pub(super) fn never_kept(project: &Project, unit: &str, part: &str) {
    for _ in 0..2 {
        let doc = project.fresh(unit, part);
        let why = doc["units"][0]["cache"]["why"].as_str().unwrap_or_default();
        assert!(why.contains(part), "{part}: {why}");
    }
}

#[test]
fn a_file_that_the_tool_read_and_the_key_does_not_hold_leaves_no_pass() {
    let (project, with_ty) = (Project::new(), Project::with_ty());
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    fs::write(outside.join("dep.d.ts"), "export {}\n").unwrap();
    fs::write(outside.join("dep.py"), "a = 1\n").unwrap();
    for (project, unit, read) in [
        (&project, "ts", outside.join("dep.d.ts")),
        (&project, "py", outside.join("dep.py")),
        (&with_ty, "ty", outside.clone()),
    ] {
        project.write(".git/read", &format!("{}\n", read.display()));
        never_kept(
            project,
            unit,
            &format!("the tool read `{}`", read.display()),
        );
        fs::remove_file(project.root().join(".git/read")).unwrap();
    }
    let python = outside.join("bin/python").display().to_string();
    project.write(".git/python", &python);
    never_kept(&project, "py", &format!("the tool read `{python}`"));
}

/// The walk of an ignored folder leaves out caches and what the config excludes.
#[test]
fn a_file_that_the_tool_read_where_nothing_counts_leaves_no_pass() {
    let project = Project::new();
    project.write(".git/info/exclude", "target/\n.cache/\n");
    project.exclude_generated();
    project.write("out/app.d.ts", "export {}\n");
    project.write("node_modules/.package-lock.json", "{}\n");
    project.write("target/.rustc_info.json", "{}\n");
    for (file, kept) in [
        ("target/types/a.ts", false),
        (".cache/types/a.ts", false),
        ("out/gen/a.d.ts", false),
        ("out/app.d.ts", true),
        ("node_modules/lib/a.d.ts", true),
    ] {
        project.write(file, "export {}\n");
        let path = project.root().canonicalize().unwrap().join(file);
        project.write(".git/read", &format!("{}\n", path.display()));
        project.write("web/a.ts", &format!("// {file}\n"));
        match kept {
            true => project.settled("ts", file),
            false => never_kept(&project, "ts", &format!("the tool read `{file}`")),
        }
    }
}

#[test]
fn a_setting_that_leads_out_of_the_checkout_leaves_no_pass() {
    let project = Project::new();
    let outside = tempfile::tempdir().unwrap();
    let outside = outside.path().canonicalize().unwrap();
    let says = format!("the tool read `{}", outside.display());
    let names = |project: &Project, paths: &str| {
        let text = format!(r#"{{"compilerOptions":{{"paths":{{"a":["{paths}"]}}}}}}"#);
        project.write("web/tsconfig.json", &text);
    };
    names(&project, &format!("{}/*", outside.display()));
    never_kept(&project, "ts", &says);
    names(&project, "../../beside/*");
    never_kept(&project, "ts", "the tool read `");
    names(&project, "../shared/*");
    project.settled("ts", "a path inside the checkout");
    project.write(
        "app/mypy.ini",
        &format!("[mypy]\nmypy_path = {}\n", outside.display()),
    );
    never_kept(&project, "py", &says);
    project.write("app/mypy.ini", "[mypy]\n");
    project.settled("py", "no path");
    let mut project = Project::with_ty();
    project.env.push(("PYTHONPATH", outside));
    never_kept(&project, "ty", &says);
}

#[test]
fn a_variable_and_a_config_of_the_user_count() {
    counts_of_the_user(Project::new(), &["mypy/config"]);
    counts_of_the_user(Project::with_ty(), &["ty/ty.toml", "git/ignore"]);
}

/// The project's Python check counts each of these files below the user's folder of configs.
fn counts_of_the_user(mut project: Project, files: &[&str]) {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().to_owned();
    project.env.push(("XDG_CONFIG_HOME", place));
    project.all(&project.units(), "the first check");
    for file in files {
        crate::common::write(home.path(), file, "");
        project.all(&[project.python], "a new config of the user");
        crate::common::write(home.path(), file, "# two\n");
        project.all(&[project.python], file);
    }
    project.env.push(("SOME_SETTING", "1".into()));
    project.all(&project.units(), "another variable");
    project.all(&[], "nothing changed");
}

/// A file that Git tracks and one of these files named is a source of ty again once it is not.
#[test]
fn a_file_that_gits_own_config_names_counts_for_ty() {
    let mut project = Project::with_ty();
    let home = tempfile::tempdir().unwrap();
    project
        .env
        .push(("XDG_CONFIG_HOME", home.path().to_owned()));
    let write = |file: &str, text: &str| {
        let path = home.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for name in ["one", "two"] {
        write(name, "*.bak\n");
        let path = home.path().join(name);
        let config = format!("[core]\n\texcludesFile = \"{}\"\n", path.display());
        write("git/config", &config);
        project.settled("ty", "another file is named");
        write(name, "# two\n");
        project.settled("ty", "the named file");
    }
    write("git/config", "[user]\nname = a\n");
    project.settled("ty", "no file is named");
}

/// A linked worktree has no such file of its own.
#[test]
fn the_ignore_rules_that_worktrees_share_count_for_ty() {
    let project = Project::with_ty();
    git(project.root(), &["commit", "-qam", "the change"]);
    let places = tempfile::tempdir().unwrap();
    let place = places.path().join("one");
    project.worktree(&place);
    for text in ["", "*.bak\n", "# two\n"] {
        project.write(".git/info/exclude", text);
        for answered in [false, true] {
            assert_eq!(project.answered_in(&place, "ty"), answered, "{text:?}");
        }
    }
}

/// The file is back before the next check, so only the check that failed can tell that it went.
#[test]
fn a_check_that_fails_while_the_shared_ignore_rules_go_ends_its_pass() {
    let project = Project::with_ty();
    git(project.root(), &["commit", "-qam", "the change"]);
    let places = tempfile::tempdir().unwrap();
    let place = places.path().join("one");
    project.worktree(&place);
    // The tool of the worktree listens to the first checkout, as its own `.git` is a file.
    let shared = project.root().join(".git");
    let tool = place.join("app/ty");
    let text = fs::read_to_string(&tool).unwrap();
    let text = text.replace("../.git/", &format!("{}/", shared.display()));
    let during = format!("sh {}/during 2>/dev/null\n", shared.display());
    assert!(text.contains(&during), "{text}");
    let fails = format!("{during}[ ! -e {}/fail ] || exit 2\n", shared.display());
    fs::write(&tool, text.replace(&during, &fails)).unwrap();
    let rules = "# no rule\n";
    project.write(".git/info/exclude", rules);
    for answered in [false, true] {
        assert_eq!(project.answered_in(&place, "ty"), answered, "before");
    }
    let exclude = shared.join("info/exclude");
    project.write(".git/during", &format!("rm {}\n", exclude.display()));
    project.write(".git/fail", "");
    let mut command = project.sample.kept_command();
    command.args([
        "typecheck",
        "ty",
        "--changed",
        "HEAD~1",
        "--no-cache",
        "--json",
    ]);
    let output = command.current_dir(&place).output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(!exclude.exists(), "the check removed the rules: {output:?}");
    project.write(".git/during", "true\n");
    fs::remove_file(shared.join("fail")).unwrap();
    project.write(".git/info/exclude", rules);
    for answered in [false, true] {
        assert_eq!(project.answered_in(&place, "ty"), answered, "after");
    }
}

/// TypeScript takes in each package of declarations in the folders above, though no file names it.
#[test]
fn declarations_installed_above_the_checkout_count() {
    let project = Project::new();
    git(project.root(), &["commit", "-qam", "the change"]);
    let above = tempfile::tempdir().unwrap();
    let place = above.path().join("checkout");
    project.worktree(&place);
    let settled = |why: &str| {
        for answered in [false, true] {
            assert_eq!(project.answered_in(&place, "ts"), answered, "{why}");
        }
    };
    settled("the first check");
    fs::create_dir_all(above.path().join("node_modules/@types/one")).unwrap();
    settled("a package above the checkout");
    fs::create_dir_all(place.join("node_modules/@types/one")).unwrap();
    fs::write(place.join("node_modules/.package-lock.json"), "{}").unwrap();
    settled("the checkout has its own");
    fs::create_dir_all(above.path().join("node_modules/@types/two")).unwrap();
    settled("another one above, though the checkout has packages");
    fs::remove_dir_all(above.path().join("node_modules/@types/two")).unwrap();
    let manifest = above.path().join("package.json");
    for text in ["{}", r#"{"type":"module"}"#] {
        fs::write(&manifest, text).unwrap();
        settled("the manifest above says how modules are read");
    }
    fs::remove_file(&manifest).unwrap();
    fs::remove_dir_all(above.path().join("node_modules/@types/one")).unwrap();
    assert!(
        project.answered_in(&place, "ts"),
        "the one above said nothing"
    );
}

/// An environment outside the checkout that mypy runs from.
fn environment(home: &Path, version: &str) {
    let packages = home.join("lib/python3.13/site-packages");
    let _ = fs::remove_dir_all(&packages);
    let info = packages.join(format!("a-{version}.dist-info"));
    fs::create_dir_all(&info).unwrap();
    fs::create_dir_all(home.join("bin")).unwrap();
    fs::write(home.join("pyvenv.cfg"), "version = 3.13.0\n").unwrap();
    fs::write(home.join("bin/mypy"), super::MYPY).unwrap();
    fs::write(packages.join("a.py"), "a = 1\n").unwrap();
    let record = format!("a-{version}.dist-info/RECORD,,\na.py,sha256={version},1\n");
    fs::write(info.join("RECORD"), record).unwrap();
}

fn outside_mypy() -> (Project, tempfile::TempDir) {
    let project = Project::new();
    let home = tempfile::tempdir().unwrap();
    environment(home.path(), "1.0");
    let program = home.path().join("bin/mypy");
    let run = |tool: &str| match tool {
        "mypy" => format!("sh, '{}'", program.display()),
        _ => by_sh(tool),
    };
    let [_, (name, python)] = languages("mypy", run);
    project.write(&format!(".fastgate/{name}"), &python);
    (project, home)
}

#[test]
fn the_environment_that_mypy_runs_from_counts() {
    let (project, home) = outside_mypy();
    let python = home.path().canonicalize().unwrap().join("bin/python");
    project.write(".git/read", &python.display().to_string());
    project.settled("py", "the first check");
    environment(home.path(), "2.0");
    project.settled("py", "another package");
}

/// The usual place of an environment. The walk for sources skips it, so nothing in it was seen before
/// the launch.
#[test]
fn mypy_reads_the_environment_of_the_checkout_and_a_change_there_is_no_pass() {
    let project = Project::new();
    environment(&project.root().join(".venv"), "1.0");
    let module = ".venv/lib/python3.13/site-packages/a.py";
    let read = project.root().join(module).canonicalize().unwrap();
    project.write(".git/read", &read.display().to_string());
    project.settled("py", "a module of the environment");
    let edit = format!("echo '# two' >> {}", read.display());
    project.write(".git/during", &edit);
    project.write("app/a.py", "a = 3\n");
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    project.write(".git/during", "true\n");
    project.settled("py", "nothing moves any more");
}

#[test]
fn an_answer_whose_files_another_tool_moved_is_taken_back() {
    let (project, home) = outside_mypy();
    project.settled("py", "the first check");
    project.fresh("ts", "the first check");
    let package = home
        .path()
        .join("lib/python3.13/site-packages/b-1.dist-info");
    let script = format!(
        "mkdir -p {0}; echo b-1.dist-info/RECORD,, > {0}/RECORD",
        package.display()
    );
    project.write(".git/during", &script);
    project.write("web/a.ts", "export const a = 2\n");
    let out = project.run(&["typecheck", "--json"]);
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 3, "{doc}");
    let said = doc["diagnostics"].as_array().expect("diagnostics").iter();
    let mut said = said.filter(|said| said["code"] == "FG6036");
    let cause = said.next().and_then(|said| said["cause"].as_str());
    assert!(
        cause.is_some_and(|cause| cause.contains("runs `py.typecheck` fresh")),
        "{doc}"
    );
    project.write(".git/during", "true\n");
    project.settled("py", "its pass is deleted");
}

/// Another command starts to log at the same moment. A module that mypy reads there counts.
#[test]
fn an_ignored_folder_that_another_command_makes_stops_no_check() {
    let logs = |project: &Project| {
        project.write(".git/info/exclude", "logs/\n");
        project.write(
            ".git/during",
            "mkdir -p ../logs && echo line >> ../logs/run.log\n",
        );
        for unit in project.units() {
            let _ = fs::remove_dir_all(project.root().join("logs"));
            let (doc, exit) = project.check(unit);
            assert_eq!(exit, 0, "{unit}: {doc}");
            assert!(project.root().join("logs/run.log").exists(), "{unit}");
        }
    };
    logs(&Project::with_ty());
    let project = Project::new();
    logs(&project);
    fs::remove_dir_all(project.root().join("logs")).unwrap();
    let read = project.root().canonicalize().unwrap().join("logs/a.py");
    project.write(".git/read", &read.display().to_string());
    project.write(
        ".git/during",
        "mkdir -p ../logs && echo 'a = 1' > ../logs/a.py\n",
    );
    project.write("app/a.py", "a = 4\n");
    let (doc, exit) = project.check("py");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
}

/// A tool that already looked, or that does not say what it read, is green all the same.
#[test]
fn an_ignored_folder_with_something_for_the_tool_still_stops_a_check() {
    for (unit, came) in [
        ("ts", "../gen/types.d.ts"),
        ("ts", "../node_modules/a/readme"),
        ("ts", "../gen/tsconfig.json"),
        ("py", "../gen/a.pyi"),
        ("py", "../gen/pyvenv.cfg"),
        ("ty", "../gen/ty.toml"),
    ] {
        let project = match unit {
            "ty" => Project::with_ty(),
            _ => Project::new(),
        };
        project.write(".git/info/exclude", "gen/\n");
        let during = format!("mkdir -p $(dirname {came}) && echo > {came}\n");
        project.write(".git/during", &during);
        let (doc, exit) = project.check(unit);
        assert_eq!(exit, 3, "{unit} {came}: {doc}");
        let code = &doc["diagnostics"][0]["code"];
        assert!(code == "FG9013" || code == "FG9005", "{unit} {came}: {doc}");
    }
}
