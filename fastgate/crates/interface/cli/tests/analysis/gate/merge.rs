//! `fastgate merge`: the merged tree is gated in the branch's own checkout, and the receiving
//! branch moves only after that gate passed.

use super::{fixture_for_linked_worktree, guard_off};
use crate::common::{LIGHT_JOBS, Sample, code, commit, conforms, git, git_command};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What `[merge]` says in the samples: land on main, and write the version command's words.
const MERGE: &str = "\n[merge]\ninto = \"main\"\nversion = [\"sh\", \"-c\", \"echo \\\"$*\\\" > VERSION\", \"version\", \"{base}\"]\n";

/// The gate fixture with `[merge]` set, the branch `feature` checked out in `.worktrees/slot-1`,
/// which git ignores, and a `release` branch at the start. Each catalog example of `merge` runs
/// on it in turn.
pub(crate) fn sample() -> (Sample, PathBuf) {
    let sample = fixture_for_linked_worktree();
    let root = sample.dir.path();
    // fastgate's own commits need a name, which a fixture has no global config for.
    git(root, &["config", "user.name", "t"]);
    git(root, &["config", "user.email", "t@example.invalid"]);
    let config = std::fs::read_to_string(root.join("fastgate.toml")).unwrap();
    crate::common::write(root, "fastgate.toml", &format!("{config}{MERGE}"));
    let ignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
    crate::common::write(root, ".gitignore", &format!("{ignore}/.worktrees/\n"));
    commit(root, "log nowhere, and land on main");
    git(root, &["branch", "release"]);
    let slot = root.join(".worktrees/slot-1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            slot.to_str().unwrap(),
        ],
    );
    crate::common::write(&slot, "app/lint.py", "value = 2\n");
    commit(&slot, "the branch's change");
    (sample, slot)
}

/// [`sample`] with one more commit on main, so landing `feature` takes a merge commit, and a
/// branch whose test reads `verdict`.
struct Diverged {
    sample: Sample,
    slot: PathBuf,
}

impl Diverged {
    fn new(verdict: &str) -> Self {
        let (sample, slot) = sample();
        crate::common::write(&slot, "verdict.txt", verdict);
        git(
            &slot,
            &["commit", "-qam", "the branch's verdict", "--allow-empty"],
        );
        let root = sample.dir.path();
        crate::common::write(root, "app/a.ts", "export const value = 2;\n");
        commit(root, "main moves on");
        Self { sample, slot }
    }

    fn merge(&self, expected: i32) -> Value {
        let (doc, out) = self.sample.json_env(&["merge", "feature"], &[LIGHT_JOBS]);
        assert_eq!(code(&out), expected, "{doc:#}");
        conforms(&self.sample, &["merge"], &doc);
        doc
    }
}

fn tip(dir: &Path, rev: &str) -> String {
    let out = git_command(dir, &["rev-parse", rev]).output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_branch_lands_once_its_merged_tree_passes_the_gate() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let root = diverged.sample.dir.path();
    let base = tip(root, "main");
    let doc = diverged.merge(0);
    let merged = &doc["merge"];
    let landed = merged["landed"].as_str().expect("landed").to_owned();
    let merge = merged["merge_commit"].as_str().expect("a merge commit");
    assert_eq!(tip(root, "main"), landed);
    assert_eq!(tip(root, &format!("{merge}^1")), base);
    assert_eq!(tip(root, &format!("{landed}^1")), merge);
    assert_eq!(
        tip(&diverged.slot, "HEAD"),
        landed,
        "the slot holds what landed"
    );
    assert!(doc["stopped_at"].is_null(), "{doc:#}");
    // The version command ran in the slot with the base, and its edit landed in its own commit.
    let version = merged["version_commit"].as_str().expect("a version commit");
    assert_eq!(version, landed);
    let written = std::fs::read_to_string(diverged.slot.join("VERSION")).unwrap();
    assert_eq!(written, format!("{base}\n"));
    // The main checkout held main, so it has the branch's file now.
    let text = std::fs::read_to_string(root.join("app/lint.py")).unwrap();
    assert_eq!(text, "value = 2\n");
}

#[test]
fn a_red_gate_lands_nothing_and_names_the_checkout_to_fix() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("fail\n");
    let root = diverged.sample.dir.path();
    let base = tip(root, "main");
    let doc = diverged.merge(1);
    assert_eq!(doc["stopped_at"], "gate", "{doc:#}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3026", "{doc:#}");
    let cause = doc["diagnostics"][0]["cause"].as_str().unwrap();
    assert!(cause.contains("slot-1"), "{cause}");
    let kept = doc["merge"]["version_commit"].as_str().unwrap();
    assert_eq!(
        tip(&diverged.slot, "HEAD"),
        kept,
        "the slot keeps the merge to fix"
    );
    assert_eq!(
        doc["gate"]["exit_code"], 1,
        "the gate's own document is kept: {doc:#}"
    );
    assert_eq!(tip(root, "main"), base, "main did not move");
    assert!(doc["merge"]["landed"].is_null(), "{doc:#}");
}

/// A project in `tools/sub` whose only test fails, with `[merge]` landing on main.
const NESTED: &str = "[share]\nmemory = \"1GiB\"\ncpu = \"2\"\n\n[boundary.sub]\npaths = [\"**\"]\n\n[target.sub-tests]\nrunner = \"command\"\ncommand = [\"/bin/sh\", \"-c\", \"exit 1\"]\ncache-inputs = \"declared\"\nboundary = \"sub\"\n\n[merge]\ninto = \"main\"\n";

#[test]
fn the_merge_gates_the_project_it_was_started_on() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let root = diverged.sample.dir.path();
    crate::common::write(root, "tools/sub/fastgate.toml", NESTED);
    commit(root, "a nested project whose test fails");
    let base = tip(root, "main");
    let args = ["merge", "feature", "--config", "tools/sub/fastgate.toml"];
    let (doc, out) = diverged.sample.json_env(&args, &[LIGHT_JOBS]);
    assert_eq!(code(&out), 1, "the nested project's gate is red: {doc:#}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3026", "{doc:#}");
    let gated = doc["gate"]["root"].as_str().unwrap_or_default();
    assert!(gated.ends_with("slot-1/tools/sub"), "{doc:#}");
    assert_eq!(tip(root, "main"), base, "main did not move");
}

/// The project file is a link the branch points elsewhere: main's `fastgate.toml` leads to
/// `green.toml`, and the branch's leads to `red.toml`, whose gate cannot pass, because it leaves
/// out a rung that has a unit. Both files stay in both.
#[cfg(unix)]
#[test]
fn the_merge_gates_the_config_the_branchs_link_selects() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    let green = std::fs::read_to_string(root.join("fastgate.toml")).unwrap();
    let red = format!("{green}\n[gate]\nwithout = [\"lint\"]\n");
    crate::common::write(root, "green.toml", &green);
    crate::common::write(root, "red.toml", &red);
    std::fs::remove_file(root.join("fastgate.toml")).unwrap();
    std::os::unix::fs::symlink("green.toml", root.join("fastgate.toml")).unwrap();
    commit(root, "the project file is a link to green.toml");
    git(slot, &["merge", "-q", "--no-edit", "main"]);
    std::fs::remove_file(slot.join("fastgate.toml")).unwrap();
    std::os::unix::fs::symlink("red.toml", slot.join("fastgate.toml")).unwrap();
    commit(slot, "the branch selects red.toml");
    let base = tip(root, "main");
    let (doc, out) = diverged
        .sample
        .json_env(&["merge", "feature"], &[LIGHT_JOBS]);
    assert_ne!(code(&out), 0, "the branch's config cannot pass: {doc:#}");
    assert_eq!(doc["stopped_at"], "gate", "{doc:#}");
    assert_eq!(tip(root, "main"), base, "main did not move");
}

/// A hook that runs once main moved puts an ignored file where the branch adds a tracked one: the
/// landing stands, and the merge says the main checkout's files did not follow and how to finish.
#[cfg(unix)]
#[test]
fn a_landing_whose_checkout_cannot_follow_says_it_landed() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    crate::common::write(root, ".git/info/exclude", "added.txt\n");
    crate::common::write(slot, "added.txt", "the branch's\n");
    git(slot, &["add", "-f", "added.txt"]);
    git(
        slot,
        &["commit", "-qm", "the branch adds a file main ignores"],
    );
    let hook = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\nwhile read -r old new name; do\n  [ \"$name\" = refs/heads/main ] && echo mine > '{}'\ndone\nexit 0\n",
        root.join("added.txt").display()
    );
    crate::common::write_script(&root.join(".git/hooks/reference-transaction"), &hook);
    let doc = diverged.merge(1);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3029", "{doc:#}");
    let landed = doc["merge"]["landed"].as_str().expect("landed");
    assert_eq!(tip(root, "main"), landed, "the landing stands");
    assert_eq!(doc["stopped_at"], "land", "{doc:#}");
    assert!(doc.to_string().contains("read-tree -m -u"), "{doc:#}");
    let kept = std::fs::read_to_string(root.join("added.txt")).unwrap();
    assert_eq!(kept, "mine\n", "the ignored file is kept");
}

/// The branch's tracked project link selects an ignored local config: the commit does not hold
/// what the gate would read, so nothing lands.
#[cfg(unix)]
#[test]
fn a_tracked_link_to_an_ignored_config_lands_nothing() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    let green = std::fs::read_to_string(slot.join("fastgate.toml")).unwrap();
    crate::common::write(root, ".git/info/exclude", "local.toml\n");
    crate::common::write(slot, "local.toml", &green);
    std::fs::remove_file(slot.join("fastgate.toml")).unwrap();
    std::os::unix::fs::symlink("local.toml", slot.join("fastgate.toml")).unwrap();
    commit(slot, "the project file links to an ignored local config");
    let base = tip(root, "main");
    let (doc, out) = diverged
        .sample
        .json_env(&["merge", "feature"], &[LIGHT_JOBS]);
    assert_ne!(code(&out), 0, "the commit lacks its config: {doc:#}");
    assert_eq!(doc["stopped_at"], "gate", "{doc:#}");
    let said = doc.to_string();
    assert!(
        said.contains("local.toml") && said.contains("does not track"),
        "{doc:#}"
    );
    assert_eq!(tip(root, "main"), base, "main did not move");
}
