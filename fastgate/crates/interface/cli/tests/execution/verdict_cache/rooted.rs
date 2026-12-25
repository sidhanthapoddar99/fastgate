use super::whole::{CUSTOM, NOTE, Project};
use super::*;

/// Notes the path that it gets.
const MADE: &str = r#"
run:
  - [sh, -c, 'printf %s "$HERE" > "$(git rev-parse --absolute-git-dir)/recipe"; echo made > made.txt']
reads: [fixture.in]
writes: [made.txt]
env: { HERE: '-I{project}' }
"#;

/// The variables name the checkout in a plain path and in the middle of a word, where nothing but
/// the config's own text shows that the path is the checkout's.
fn fixture() -> Fixture {
    let f = Fixture::new();
    let env = "VARIANT: fixture, DATA: '{project}/fixture.in', FLAGS: '-I{project}/x {{word}}'";
    let config = CONFIG.replace("VARIANT: fixture", env);
    f.configure(&format!("{config}    recipes: [made]\n"));
    f.write(".fastgate/recipes/made.yaml", MADE);
    f.git(&["add", "-f", "--", ".fastgate"]);
    f.git(&["commit", "-qm", "a recipe", "--", ".fastgate"]);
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
    let told = |root: &str| format!("{root}/fixture.in|-I{root}/x {{word}}");
    let git = f.root().join(".git");
    assert_eq!(noted(&git, "rooted"), told(&root));
    assert_eq!(noted(&git, "recipe"), format!("-I{root}"));

    let sibling = tempfile::tempdir().unwrap();
    let tree = sibling.path().join("linked");
    let path = tree.to_str().unwrap();
    f.git(&["worktree", "add", "--detach", path, "HEAD"]);
    let run = |args: &[&str]| {
        let mut command = f.command("one");
        command.current_dir(&tree).args(["run", "--json", CHECK]);
        passed(command.args(args).output().unwrap())
    };
    assert_reused(&run(&["--cache"]), &[CHECK]);
    // Fresh there, both children get that checkout's own path.
    run(&["--no-cache"]);
    let git = git.join("worktrees/linked");
    let tree = fastgate_base::path::canonical(&tree).unwrap();
    let tree = tree.display().to_string();
    assert_eq!(noted(&git, "rooted"), told(&tree));
    assert_eq!(noted(&git, "recipe"), format!("-I{tree}"));
}

#[test]
fn another_text_that_gives_the_same_value_is_another_key() {
    let f = fixture();
    f.prime();
    let file = f.root().join(".fastgate/boundaries/suite.yaml");
    let config = fs::read_to_string(&file).unwrap();
    let root = fastgate_base::path::canonical(f.root()).unwrap();
    let before = f.count();
    let config = config.replace("-I{project}/x", &format!("-I{}/y", root.display()));
    fs::write(&file, config).unwrap();
    f.git(&["commit", "-qam", "another text"]);
    let report = f.run("one");
    assert_eq!(f.count(), before + 1);
    assert_moved(&report, CHECK, "environment");
}

/// A config that spells the checkout's path out names the same script as one that starts at its
/// top, so what the script starts counts, outside the target's boundary too.
#[test]
fn what_a_script_named_by_its_whole_path_starts_counts() {
    let project = Project::custom(CUSTOM);
    project.write("note", &format!("{NOTE}sh data/helper.sh\n"));
    project.write("data/helper.sh", "true\n");
    let root = fastgate_base::path::canonical(project.root()).unwrap();
    let whole = format!("[sh, '{}/note']", root.display());
    let app = CUSTOM.replace("'**'", "note").replace("[sh, note]", &whole);
    project.boundary(&app);
    project.fresh_once("the first run");
    project.write("data/helper.sh", "false || true\n");
    let report = project.fresh_once("the script that the command starts changed");
    assert_moved(&report, super::whole::CHECK, "files");
}
