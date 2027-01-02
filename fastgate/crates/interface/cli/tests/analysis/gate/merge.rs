//! `fastgate merge`: the merged tree is gated in the branch's own checkout, and the receiving
//! branch moves only after that gate passed.

use super::{fixture_for_linked_worktree, guard_off};
use crate::commands::older_version::{installs, said};
use crate::common::kinds::{KINDS, kinds};
use crate::common::{LIGHT_JOBS, Sample, code, commit, conforms, git, git_command};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[cfg(unix)]
mod linked;
mod nested;

/// The project's main file, which says how to merge.
const MAIN: &str = ".fastgate/fastgate.yaml";

/// What `merge` says in the samples: land on main, write the version command's words, and print a
/// next step once landed.
const MERGE: &str = r#"merge:
  into: main
  version: [sh, -c, 'echo "$*" > VERSION', version, '{base}']
  after: [sh, -c, 'echo next: open the release PR']
"#;

/// The gate fixture with `merge` set, the branch `feature` checked out in `.worktrees/slot-1`,
/// which git ignores, and a `release` branch at the start. Each catalog example of `merge` runs
/// on it in turn.
pub(crate) fn sample() -> (Sample, PathBuf) {
    let sample = fixture_for_linked_worktree();
    let root = sample.dir.path();
    // fastgate's own commits need a name, which a fixture has no global config for.
    git(root, &["config", "user.name", "t"]);
    git(root, &["config", "user.email", "t@example.invalid"]);
    crate::common::write(root, MAIN, MERGE);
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

/// Records a newer fastgate in the home, and gives what a run says of it.
#[track_caller]
fn installs_newer(sample: &Sample) -> String {
    let out = sample.run(&["home", "init"]);
    assert_eq!(code(&out), 0, "a home that can hold the record");
    let program = sample.home.path().join("newer-fastgate");
    installs(sample, &program, "999.0.0");
    said("999.0.0", &program)
}

/// The merge tells the line of its run about a newer fastgate.
#[track_caller]
fn assert_repeats(doc: &Value, line: &str) {
    assert_eq!(doc["run"]["newer_fastgate"]["line"], line, "{doc:#}");
    let progress = doc["progress"].as_array().expect("its lines");
    assert!(progress.contains(&format!("run: {line}").into()), "{doc:#}");
}

/// An ignored local file changes a boundary in the branch's checkout: the gate's definition is not
/// all in the commit, which is rare and allowed, so the gate warns and names the boundary, and the
/// merge's own report repeats it. It repeats too that a newer fastgate is installed.
#[test]
fn a_branch_lands_once_its_merged_tree_passes_the_gate() {
    if guard_off() {
        return;
    }
    let diverged = Diverged::new("pass\n");
    let root = diverged.sample.dir.path();
    let base = tip(root, "main");
    crate::common::write(root, ".git/info/exclude", ".fastgate/local/\n");
    let local = ".fastgate/local/boundaries/app.yaml";
    crate::common::write(&diverged.slot, local, "limit: 5m\n");
    let line = installs_newer(&diverged.sample);
    let doc = diverged.merge(0);
    assert_repeats(&doc, &line);
    let warned = |list: &Value| {
        let cause = |d: &Value| d["cause"].as_str().map(str::to_owned);
        let mut warnings = list.as_array().into_iter().flatten();
        warnings.any(|d| {
            d["severity"] == "warning" && cause(d).is_some_and(|m| m.contains("boundary `app`"))
        })
    };
    assert!(warned(&doc["run"]["diagnostics"]), "the gate: {doc:#}");
    let kinds = kinds(&doc["run"]);
    let names: Vec<_> = kinds.iter().map(|kind| &kind["name"]).collect();
    assert_eq!(names, KINDS, "the whole merged tree: {doc:#}");
    assert!(doc["run"]["narrowed"].is_null(), "{doc:#}");
    assert!(warned(&doc["diagnostics"]), "the merge: {doc:#}");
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
    assert_eq!(doc["stopped_at"], "run", "{doc:#}");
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
        doc["run"]["exit_code"], 1,
        "the gate's own document is kept: {doc:#}"
    );
    assert_eq!(tip(root, "main"), base, "main did not move");
    assert!(doc["merge"]["landed"].is_null(), "{doc:#}");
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

#[cfg(unix)]
fn wait_message(child: &mut std::process::Child) {
    let mut stderr = child.stderr.take().unwrap();
    crate::common::busy::until_output(child, &mut stderr, "the merge lock wait", |bytes| {
        String::from_utf8_lossy(bytes).contains("waiting for")
    });
    child.stderr = Some(stderr);
}

#[cfg(unix)]
fn interrupt_wait(lease: bool) {
    use rustix::process::{Pid, Signal, kill_process};
    use std::time::{Duration, Instant};

    let (sample, slot) = sample();
    let root = sample.dir.path();
    let git_dir = tip(&slot, "--absolute-git-dir");
    let file = if lease {
        root.join(".git/fastgate-merge.lock")
    } else {
        Path::new(&git_dir).join("fastgate-checkout.lock")
    };
    let held = fastgate_base::fs::flock::open_lock_file(&file).unwrap();
    held.lock().unwrap();
    let before = (tip(root, "main"), tip(root, "feature"));
    let mut child = crate::common::busy::piped(sample.kept_command().args(["merge", "feature"]));
    wait_message(&mut child);
    kill_process(Pid::from_child(&child), Signal::INT).unwrap();
    let end = Instant::now() + Duration::from_secs(1);
    let status = fastgate_base::launch::wait_until(&mut child, end).unwrap();
    if status.is_none() {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert_eq!(status.and_then(|s| s.code()), Some(130));
    assert_eq!(before, (tip(root, "main"), tip(root, "feature")));
    assert!(!slot.join("VERSION").exists());
    if lease {
        assert!(!root.join(".git/fastgate-merge.holder").exists());
    }
    drop(held);
}

#[cfg(unix)]
#[test]
fn interrupt_ends_the_merge_lease_wait_before_the_holder_leaves() {
    interrupt_wait(true);
}

#[cfg(unix)]
#[test]
fn interrupt_ends_the_merge_checkout_wait_before_the_holder_leaves() {
    interrupt_wait(false);
}
