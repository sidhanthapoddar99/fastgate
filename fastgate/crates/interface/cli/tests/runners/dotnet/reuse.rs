//! When a .NET check reuses its pass, so `dotnet` does not start at all.

use super::*;
use crate::common::manager::Manager;
use crate::common::{commit, document, git, target};
use std::path::Path;

fn passing() -> Project {
    let project = Project::new("");
    project.reports("one", A, &[("Adds", "Passed")]);
    // The sample's own folder, which no other worktree has.
    let settings = project.sample.dir.path().join(".fastgate-settings");
    std::fs::remove_dir_all(settings).expect("removed");
    commit(project.sample.dir.path(), "the solution");
    project
}

/// Whether the run in `dir` reused the pass, and started nothing then.
#[track_caller]
fn reused(project: &Project, dir: &Path) -> bool {
    let before = project.calls().len();
    let mut command = project.sample.kept_command();
    let out = command.current_dir(dir).args(["run", "net.unit", "--json"]);
    let (doc, code) = document(&out.output().expect("run fastgate"));
    assert_eq!(code, 0, "{doc:#}");
    let reused = !target(&doc, "net.unit")["reused"].is_null();
    assert_eq!(reused, project.calls().len() == before, "{doc:#}");
    reused
}

#[test]
fn a_run_that_writes_its_build_folders_keeps_its_pass_for_every_worktree() {
    let project = passing();
    let dir = project.sample.dir.path();
    assert!(!reused(&project, dir));
    assert!(dir.join("A/obj/made").is_file());
    assert!(reused(&project, dir));
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    git(
        dir,
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
    assert!(reused(&project, &tree));
}

/// Git then names each ignored file of the folder, and the build writes other ones every time.
#[test]
fn a_build_folder_that_holds_a_tracked_file_keeps_the_pass_too() {
    let project = passing();
    let dir = project.sample.dir.path();
    project.sample.write("A/bin/tool.txt", "one");
    project.sample.write(".fastignore", "!A/bin/tool.txt\n");
    git(dir, &["add", ".fastignore"]);
    git(dir, &["add", "-f", "A/bin/tool.txt"]);
    git(dir, &["commit", "-qm", "a tool"]);
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    std::fs::remove_file(dir.join("A/bin/made")).unwrap();
    assert!(reused(&project, dir), "what the build made does not count");
    project.sample.write("A/bin/tool.txt", "two");
    assert!(!reused(&project, dir), "the tracked file does");
}

/// A .NET build's folders are outputs only where Git ignores them: a file Git tracks or would add
/// in a folder so named is an input like any other. The folders lie where a boundary keeps them,
/// because a boundary leaves out `bin` outside `src` and every `obj` by itself.
#[test]
fn a_build_folders_name_takes_out_only_what_git_ignores() {
    let project = passing();
    let dir = project.sample.dir.path();
    project.sample.write("src/bin/run.sh", "one");
    project.sample.write(
        ".gitignore",
        "bin\nobj\n!/src/App/Obj/\n.git-fixture-home/\n/logs/\n",
    );
    git(dir, &["add", ".gitignore"]);
    git(dir, &["add", "-f", "src/bin/run.sh"]);
    git(
        dir,
        &["commit", "-qm", "a tracked tool in a folder named bin"],
    );
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    project.sample.write("src/App/bin/Debug/x.dll", "built");
    assert!(
        reused(&project, dir),
        "an ignored file in bin counts for nothing"
    );
    project.sample.write("src/bin/run.sh", "two");
    assert!(!reused(&project, dir), "a tracked file in bin is an input");
    assert!(reused(&project, dir));
    project
        .sample
        .write("src/App/Obj/new.txt", "a file Git would add");
    assert!(
        !reused(&project, dir),
        "an untracked file in Obj that Git does not ignore"
    );
}

/// Git tracking says a file is source, so a tracked file in a folder named `bin` outside `src`, or
/// named `obj`, is an input like any other, while what Git ignores there still counts for nothing.
#[test]
fn a_tracked_file_in_a_build_folders_name_is_an_input() {
    let project = passing();
    let dir = project.sample.dir.path();
    for file in ["tools/bin/run.sh", "A/obj/keep.props"] {
        project.sample.write(file, "one");
        git(dir, &["add", "-f", file]);
    }
    git(
        dir,
        &["commit", "-qm", "tracked files in build folders' names"],
    );
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    project.sample.write("tools/bin/Debug/x.dll", "built");
    assert!(
        reused(&project, dir),
        "an ignored file in bin counts for nothing"
    );
    for file in ["tools/bin/run.sh", "A/obj/keep.props"] {
        project.sample.write(file, "two");
        assert!(!reused(&project, dir), "{file} is an input");
        assert!(reused(&project, dir));
    }
}

#[test]
fn a_change_the_build_could_see_runs_the_tests_again() {
    let project = passing();
    let dir = project.sample.dir.path();
    assert!(!reused(&project, dir));
    let changes: [(&str, &dyn Fn()); 3] = [
        ("a source file", &|| {
            project.sample.write("A/T.cs", "class T;")
        }),
        ("an SDK", &|| project.tool("sdk/8.0.200/x", "")),
        ("a runtime", &|| project.tool("shared/App/8.0.2/x", "")),
    ];
    for (what, change) in changes {
        assert!(reused(&project, dir), "before {what}");
        change();
        assert!(!reused(&project, dir), "after {what}");
    }
}

#[test]
fn a_floating_version_runs_fresh_and_says_why() {
    let project = passing();
    let dir = project.sample.dir.path();
    project.sample.write(
        "A/A.csproj",
        "<PackageReference Include='X' Version='1.*' />",
    );
    for _ in 0..2 {
        assert!(!reused(&project, dir));
    }
    let (doc, _) = project.run(&[]);
    let why = target(&doc, "net.unit")["cache"]["why"].to_string();
    assert!(
        why.contains("1.*") && why.contains("packages.lock.json"),
        "{doc:#}"
    );
    project.sample.write("A/packages.lock.json", "{}");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
}

/// The build reads each file the variable names, so their content holds the pass, and a file that
/// is not there yet holds it too.
#[test]
fn the_files_a_check_adds_after_the_sdk_hold_its_pass() {
    let project = passing();
    let dir = project.sample.dir.path();
    let beside = tempfile::tempdir().expect("a folder");
    let theirs = beside.path().join("their.targets");
    let named = format!("env: {{ {AFTER_SDK}: '{}', ", theirs.display());
    project.configure("env: { ", &named);
    commit(dir, "the check names its additional SDK input");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    std::fs::write(&theirs, "<Project/>").expect("a file");
    assert!(!reused(&project, dir), "the file came");
    assert!(reused(&project, dir));
    std::fs::write(&theirs, "<Project><Target Name='X' /></Project>").expect("a file");
    assert!(!reused(&project, dir), "the file changed");
}

/// The key looks for `dotnet` from the folder the check starts in, as the check does, so a
/// relative entry of `PATH` leads both to the same program.
#[cfg(unix)]
#[test]
fn a_relative_search_path_keys_the_dotnet_the_check_starts() {
    let project = Project::new("root: sub");
    project.reports("one", A, &[("Adds", "Passed")]);
    let root = project.sample.dir.path();
    let search = format!("{}:/usr/bin:/bin", project.bin.path().display());
    project.configure(&search, "bin:/usr/bin:/bin");
    let solution = "<Solution><Project Path=\"A/A.csproj\" /></Solution>";
    project.sample.write("sub/All.slnx", solution);
    project.sample.write("sub/A/A.csproj", "<Project/>");
    std::os::unix::fs::symlink(project.bin.path(), root.join("sub/bin")).expect("a link");
    // Another `dotnet`, where the same entry leads from the project's root.
    std::fs::create_dir_all(root.join("bin/sdk/8.0.100")).expect("a folder");
    write_script(&root.join("bin/dotnet"), "#!/bin/sh\nexit 1\n");
    std::fs::remove_dir_all(root.join(".fastgate-settings")).expect("removed");
    commit(root, "the solution");
    assert!(!reused(&project, root));
    assert!(reused(&project, root));
    let program = project.bin.path().join("dotnet");
    let text = std::fs::read_to_string(&program).expect("the stand-in");
    std::fs::write(&program, format!("{text}# edited\n")).expect("written");
    assert!(!reused(&project, root), "the dotnet that runs changed");
}

/// The program and the SDK stay the same, and only the settings of the `wrap` say another value.
#[test]
fn another_value_that_the_wrap_sets_runs_the_check_again() {
    let project = passing();
    let dir = project.sample.dir.path();
    let manager = Manager::new("FLAVOUR=one");
    let wrap = format!(
        "wrap: ['{}']\ntest: ",
        manager.dir().join("manager").display()
    );
    project.configure("test: ", &wrap);
    commit(dir, "a wrap");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    manager.sets("FLAVOUR=two");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
}

/// MSBuild looks for them in each folder above a project, so they count where the boundary holds
/// the project alone.
#[test]
fn a_pass_rests_on_the_settings_above_the_boundary() {
    let project = passing();
    let dir = project.sample.dir.path();
    project.configure("['**']", "['A/**']");
    project.sample.write("Directory.Build.props", "<Project/>");
    commit(dir, "settings of every project");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    for (file, text) in [
        ("Directory.Build.props", "<Project></Project>"),
        ("Directory.Build.targets", "<Project/>"),
        ("Directory.Packages.props", "<Project/>"),
        ("nuget.config", "<configuration/>"),
        ("global.json", "{}"),
    ] {
        project.sample.write(file, text);
        assert!(!reused(&project, dir), "{file}");
        assert!(reused(&project, dir), "{file}");
    }
    project.sample.write("notes.md", "elsewhere");
    assert!(reused(&project, dir));
}

/// NuGet's settings can hold a password, so nobody looks inside: another time of the same content
/// counts as an edit.
#[test]
fn a_pass_rests_on_nugets_settings_by_their_time_alone() {
    let project = passing();
    let dir = project.sample.dir.path();
    project.configure("['**']", "['A/**']");
    project.sample.write("nuget.config", "<configuration/>");
    commit(dir, "the project alone");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
    let file = std::fs::File::options()
        .write(true)
        .open(dir.join("nuget.config"));
    let file = file.expect("the settings");
    file.set_modified(std::time::UNIX_EPOCH)
        .expect("an old time");
    assert!(!reused(&project, dir));
    assert!(reused(&project, dir));
}
