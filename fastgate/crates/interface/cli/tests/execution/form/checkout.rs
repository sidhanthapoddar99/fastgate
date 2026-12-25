//! `{project}` in the words of a command: the path of the checkout, which no pass counts.

use super::Project;
use std::path::Path;

const TOOLS: &str = "paths: [tools/**]\ncustom:\n  one:\n    type: test\n    reads: []\n    \
     args: { AT: '{project}/data/a' }\n    \
     run: [sh, tools/note.sh, '-I{project}/x', '{AT}']\n";
/// The folder of Git is one for all worktrees, and no text here names it.
const NOTE: &str =
    "echo \"$1 $2\" >> \"$(git rev-parse --git-common-dir)/notes/log\"\ncat \"$2\"\n";

#[test]
fn a_command_gets_the_path_of_its_checkout_and_two_worktrees_share_the_pass() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/tools.yaml", TOOLS),
        ("tools/note.sh", NOTE),
        ("data/a", "a"),
    ]);
    let trees = tempfile::tempdir().expect("a folder");
    let tree = trees.path().join("tree");
    let path = tree.to_str().expect("a plain path");
    crate::common::git(
        project.root(),
        &["worktree", "add", "-q", "--detach", path, "HEAD"],
    );
    // What the command notes of a run at `root`.
    let ran = |root: &Path, words: &[&str]| {
        let mut command = project.sample.kept_command();
        let out = command.current_dir(root).args(words).arg("--json").output();
        let (report, exit) = crate::common::document(&out.expect("the binary runs"));
        assert_eq!(exit, 0, "{words:?}: {report:#}");
        project.noted()
    };
    let told = |root: &Path| {
        let root = fastgate_base::path::canonical(root).expect("a path");
        let root = root.display();
        vec![format!("-I{root}/x {root}/data/a")]
    };
    assert_eq!(ran(project.root(), &["run"]), told(project.root()));
    assert_eq!(
        ran(&tree, &["run"]),
        Vec::<String>::new(),
        "the pass counts in both"
    );
    assert_eq!(ran(&tree, &["run", "--no-cache"]), told(&tree));
    // A file that a word names counts, though no boundary has it.
    std::fs::write(tree.join("data/a"), "b").expect("written");
    assert_eq!(ran(&tree, &["run"]), told(&tree), "an edit of the file");
}
