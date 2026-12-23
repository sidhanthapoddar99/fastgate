use super::whole::{COMMAND, NOTE, Project};
use super::*;

/// The variables name the checkout in a plain path and in the middle of a word, where nothing but
/// the config's own text shows that the path is the checkout's.
fn fixture() -> Fixture {
    let f = Fixture::new();
    let env =
        "VARIANT = 'fixture', DATA = '{root}/fixture.in', FLAGS = '-I{root}/x {word} {{root}}'";
    let config = CONFIG
        .replace("VARIANT = 'fixture'", env)
        .replace("junit = true\n", "junit = true\nneeds = [\"made\"]\n");
    let step = r#"
[step.made]
command = ["sh", "-c", 'printf %s "$HERE" > "$(git rev-parse --absolute-git-dir)/step"']
inputs = ["fixture.in"]
env = { HERE = "-I{root}" }
"#;
    f.configure(&format!("{config}{step}"));
    let note = "printf '%s|%s' \"$DATA\" \"$FLAGS\" > \"$git_dir/rooted\"\ncat fixture.in";
    f.write("reporter", &REPORTER.replacen("cat fixture.in", note, 1));
    f
}

#[test]
fn a_child_gets_the_checkouts_path_and_two_worktrees_share_the_pass() {
    let f = fixture();
    f.commit_inputs();
    f.prime();
    let root = fastgate_base::path::canonical(f.root()).unwrap();
    let root = root.display().to_string();
    let noted = |git: &Path, name: &str| fs::read_to_string(git.join(name)).unwrap();
    let told = |root: &str| format!("{root}/fixture.in|-I{root}/x {{word}} {{{root}}}");
    let git = f.root().join(".git");
    assert_eq!(noted(&git, "rooted"), told(&root));
    assert_eq!(noted(&git, "step"), format!("-I{root}"));

    let sibling = tempfile::tempdir().unwrap();
    let tree = sibling.path().join("linked");
    let path = tree.to_str().unwrap();
    f.git(&["worktree", "add", "--detach", path, "HEAD"]);
    let run = |args: &[&str]| {
        let mut command = f.command("one");
        command.current_dir(&tree).args(["run", "--json", "t"]);
        passed(command.args(args).output().unwrap())
    };
    assert_reused(&run(&["--cache"]), &["t"]);
    // Fresh there, both children get that checkout's own path.
    run(&["--no-cache"]);
    let git = git.join("worktrees/linked");
    let tree = fastgate_base::path::canonical(&tree).unwrap();
    let tree = tree.display().to_string();
    assert_eq!(noted(&git, "rooted"), told(&tree));
    assert_eq!(noted(&git, "step"), format!("-I{tree}"));
}

#[test]
fn another_text_that_gives_the_same_value_is_another_key() {
    let f = fixture();
    f.prime();
    let config = crate::common::project_text(f.root().join("fastgate.toml")).unwrap();
    let root = fastgate_base::path::canonical(f.root()).unwrap();
    let before = f.count();
    f.configure(&config.replace("-I{root}/x", &format!("-I{}/y", root.display())));
    let report = f.run("one");
    assert_eq!(f.count(), before + 1);
    assert_moved(&report, "t", "environment");
}

/// A config that spells the checkout's path out names the same script as one that starts at its
/// top, so what the script starts counts, outside the target's boundary too.
#[test]
fn what_a_script_named_by_its_whole_path_starts_counts() {
    let project = Project::command(COMMAND);
    project.write("note", &format!("{NOTE}sh data/helper.sh\n"));
    project.write("data/helper.sh", "true\n");
    let root = fastgate_base::path::canonical(project.root()).unwrap();
    project.configure(&format!(
        "[boundary.script]\npaths = ['note']\n[target.t]\nboundary = 'script'\n\
         runner = 'command'\ncommand = ['sh', '{}/note']\n",
        root.display()
    ));
    project.fresh_once("the first run");
    project.write("data/helper.sh", "false || true\n");
    let report = project.fresh_once("the script that the command starts changed");
    assert_moved(&report, "t", "files");
}
