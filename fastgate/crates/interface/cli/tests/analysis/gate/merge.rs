//! `fastgate merge`: the merged tree is gated in the branch's own checkout, and the receiving
//! branch moves only after that gate passed.

use super::{fixture_for_linked_worktree, guard_off};
use crate::common::{LIGHT_JOBS, Sample, code, commit, conforms, git, git_command};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What `[merge]` says in the samples: land on main, write the version command's words, and print
/// a next step once landed.
const MERGE: &str = "\n[merge]\ninto = \"main\"\nversion = [\"sh\", \"-c\", \"echo \\\"$*\\\" > VERSION\", \"version\", \"{base}\"]\nafter = [\"sh\", \"-c\", \"echo next: open the release PR\"]\n";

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
    assert_eq!(
        merged["after_output"], "next: open the release PR\n",
        "{doc:#}"
    );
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
/// landing stands, and the merge says the main checkout's files did not follow, and how to look,
/// never a raw move that would overwrite the file.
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
    assert!(
        !doc.to_string().contains("read-tree"),
        "no raw move past an ignored file: {doc:#}"
    );
    assert!(doc.to_string().contains("status"), "{doc:#}");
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

/// Git moves main, then dies with no answer while the repository cannot be read: the merge says
/// it does not know, never that nothing landed, and leaves the checkout's index as it was.
#[cfg(unix)]
#[test]
fn a_landing_whose_answer_and_ref_are_lost_is_unknown() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let root = diverged.sample.dir.path();
    let base = tip(root, "main");
    let (head, aside) = (root.join(".git/HEAD"), root.join(".git/HEAD.aside"));
    let hook = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q ' refs/heads/main$' || exit 0\nmv '{}' '{}'; kill -9 $PPID\n",
        head.display(),
        aside.display()
    );
    crate::common::write_script(&root.join(".git/hooks/reference-transaction"), &hook);
    let doc = diverged.merge(3);
    std::fs::rename(&aside, &head).unwrap();
    assert_eq!(doc["diagnostics"][0]["code"], "FG3030", "{doc:#}");
    assert_eq!(doc["stopped_at"], "land", "{doc:#}");
    assert_ne!(tip(root, "main"), base, "git did move main");
    let staged = git_command(root, &["diff", "--cached", "--name-only", &base])
        .output()
        .unwrap();
    assert!(
        staged.status.success() && staged.stdout.is_empty(),
        "the index is the old commit's"
    );
}

/// Once main moved, a second worktree takes it, so which checkout holds main cannot be told: the
/// landing stands, the main checkout is named as pending, and no command to finish is offered.
#[cfg(unix)]
#[test]
fn a_landing_whose_holder_cannot_be_told_is_pending() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let root = diverged.sample.dir.path();
    let twin = root.with_file_name(format!(
        "{}-twin",
        root.file_name().unwrap().to_string_lossy()
    ));
    let hook = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q ' refs/heads/main$' || exit 0\ngit -C '{}' worktree add -q -f '{}' main >/dev/null 2>&1\n",
        root.display(),
        twin.display()
    );
    crate::common::write_script(&root.join(".git/hooks/reference-transaction"), &hook);
    let doc = diverged.merge(1);
    let _ = std::fs::remove_dir_all(&twin);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3029", "{doc:#}");
    let landed = doc["merge"]["landed"].as_str().expect("landed");
    assert_eq!(tip(root, "main"), landed, "the landing stands");
    assert!(!doc.to_string().contains("read-tree"), "{doc:#}");
}

/// An ignored local file changes a target in the branch's checkout: the gate's definition is not
/// all in the commit, which is rare and allowed, so the gate warns and names the target, and the
/// merge's own report repeats it.
#[cfg(unix)]
#[test]
fn a_local_file_that_changes_a_target_is_named_by_the_gate_and_the_merge() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    crate::common::write(root, ".git/info/exclude", "fastgate.local.toml\n");
    crate::common::write(
        slot,
        "fastgate.local.toml",
        "[target.app-tests]\ncommand = [\"/bin/sh\", \"-c\", \"true\"]\n",
    );
    let doc = diverged.merge(0);
    let named = |list: &Value| {
        list.as_array().into_iter().flatten().any(|d| {
            d["severity"] == "warning"
                && d["cause"]
                    .as_str()
                    .is_some_and(|m| m.contains("`app-tests`"))
        })
    };
    assert!(
        named(&doc["gate"]["diagnostics"]),
        "the gate warns: {doc:#}"
    );
    assert!(named(&doc["diagnostics"]), "the merge repeats it: {doc:#}");
}

/// The branch's project link reaches its config through a folder link that only the branch's
/// checkout has, and git ignores: the commit alone cannot select that config, so nothing lands.
#[cfg(unix)]
#[test]
fn an_ignored_folder_link_on_the_way_to_the_config_lands_nothing() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    let green = std::fs::read_to_string(slot.join("fastgate.toml")).unwrap();
    crate::common::write(root, ".git/info/exclude", "selected\n");
    crate::common::write(slot, "green/gate.toml", &green);
    std::fs::remove_file(slot.join("fastgate.toml")).unwrap();
    std::os::unix::fs::symlink("selected/gate.toml", slot.join("fastgate.toml")).unwrap();
    commit(
        slot,
        "the project file reaches its config through `selected`",
    );
    std::os::unix::fs::symlink("green", slot.join("selected")).unwrap();
    let base = tip(root, "main");
    let (doc, out) = diverged
        .sample
        .json_env(&["merge", "feature"], &[LIGHT_JOBS]);
    assert_ne!(
        code(&out),
        0,
        "the commit cannot select its config: {doc:#}"
    );
    let said = doc.to_string();
    assert!(
        said.contains("selected") && said.contains("does not track"),
        "{doc:#}"
    );
    assert_eq!(tip(root, "main"), base, "main did not move");
}

/// The merge's own report goes to a new file in the branch's checkout while the version command
/// changes a file: the report is not the version commit's, so the merge refuses before it writes.
#[cfg(unix)]
#[test]
fn a_report_written_into_the_branchs_checkout_is_never_committed() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    let (base, tip_before) = (tip(root, "main"), tip(root, "feature"));
    let report = std::fs::File::create(slot.join("merge-result.json")).unwrap();
    let out = diverged
        .sample
        .command()
        .args(["merge", "feature", "--json"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdout(report)
        .output()
        .unwrap();
    assert_ne!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(tip(root, "main"), base, "main did not move");
    assert_eq!(tip(root, "feature"), tip_before, "nothing was placed");
    let logged = git_command(
        root,
        &["log", "--all", "--format=%H", "--", "merge-result.json"],
    )
    .output()
    .unwrap();
    assert!(logged.stdout.is_empty(), "no commit holds the report");
}

/// The main worktree holds the branch, main is checked out nowhere, and a hook's `GIT_INDEX_FILE`
/// names a clean copy of the worktree's index while its own index holds a staged edit: the merge
/// would check one index and write the other, so it refuses before it writes.
#[cfg(unix)]
#[test]
fn an_inherited_index_file_is_refused_before_any_write() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let (root, slot) = (diverged.sample.dir.path(), &diverged.slot);
    git(slot, &["switch", "-q", "--detach"]);
    git(root, &["switch", "-q", "feature"]);
    let (base, tip_before) = (tip(root, "main"), tip(root, "feature"));
    let admin = root.join(".git");
    std::fs::copy(admin.join("index"), admin.join("clean-index")).unwrap();
    let kept = std::fs::read_to_string(root.join("app/lint.py")).unwrap();
    crate::common::write(root, "app/lint.py", "value = 'staged and valuable'\n");
    git(root, &["add", "app/lint.py"]);
    crate::common::write(root, "app/lint.py", &kept);
    let index = admin.join("clean-index");
    let (doc, out) = diverged.sample.json_env(
        &["merge", "feature"],
        &[LIGHT_JOBS, ("GIT_INDEX_FILE", index.to_str().unwrap())],
    );
    assert_ne!(code(&out), 0, "{doc:#}");
    assert!(doc.to_string().contains("GIT_INDEX_FILE"), "{doc:#}");
    assert_eq!(
        (tip(root, "main"), tip(root, "feature")),
        (base, tip_before)
    );
    let staged = git_command(root, &["diff", "--cached", "--name-only"])
        .output()
        .unwrap();
    let staged = String::from_utf8_lossy(&staged.stdout);
    assert_eq!(staged.trim(), "app/lint.py", "the staged edit stays");
}
