//! What binds a landing to the repository it found: its lease and checkout locks are still the
//! files at their paths when it writes, a checkout it saw holding the branch does not vanish
//! unnoticed, and history read through replacements is refused after every wait.

use crate::fixture::{Fake, Repo, git};
use crate::publication::{diverged, on_ref, stop};
use std::path::{Path, PathBuf};

fn common(repo: &Repo) -> PathBuf {
    PathBuf::from(git(
        &repo.main,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ))
}

#[test]
fn a_lease_file_replaced_during_the_gate_stops_the_landing() {
    let repo = Repo::new();
    diverged(&repo);
    let base = repo.tip("main");
    let (path, common) = (repo.lease(), common(&repo));
    let successor = std::rc::Rc::new(std::cell::RefCell::new(None));
    let held = successor.clone();
    let mut fake = Fake::passing();
    fake.on_gate = Some(Box::new(move || {
        std::fs::rename(&path, path.with_extension("aside")).unwrap();
        let lease = fastgate_merge::Lease::take(&common, |_| {}).unwrap();
        *held.borrow_mut() = Some(lease);
    }));
    let ended = fake.merge(&repo.request("feature"));
    assert!(
        successor.borrow().is_some(),
        "the second merge held the lease"
    );
    assert!(ended.report.landed.is_none(), "{:?}", ended.stop);
    assert_eq!(repo.tip("main"), base, "main moves only under the lease");
}

#[test]
fn a_checkout_lock_replaced_once_main_moved_leaves_the_files_pending() {
    let repo = Repo::new();
    diverged(&repo);
    let lock = fastgate_store::checkout_lock::path(&repo.main.join(".git"));
    let script = format!("mv '{0}' '{0}.aside'; : > '{0}'", lock.display());
    on_ref(&repo, "main", "committed", &script);
    let ended = Fake::passing().merge(&repo.request("feature"));
    let landed = ended.report.landed.clone().expect("it landed");
    assert_eq!(repo.tip("main"), landed);
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(!said.contains("read-tree"), "{said}");
    assert!(
        !repo.main.join("feature.txt").exists(),
        "no file moved without the lock"
    );
}

/// The main worktree on another branch, and a linked worktree `w` holding main.
fn linked_main(repo: &Repo) -> PathBuf {
    git(&repo.main, &["switch", "-q", "-c", "elsewhere"]);
    let w = repo.main.with_file_name("w");
    git(
        &repo.main,
        &["worktree", "add", "-q", w.to_str().unwrap(), "main"],
    );
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    repo.commit_in(&w, "main.txt", "main\n", "main moves");
    w
}

#[test]
fn a_holder_that_drops_out_of_the_list_once_main_moved_is_pending() {
    let repo = Repo::new();
    let w = linked_main(&repo);
    let base = repo.tip("main");
    let admin = common(&repo).join("worktrees/w");
    // Out of `worktrees/`, so git lists no record for `w` at all.
    let aside = common(&repo).join("w-aside");
    let script = format!("mv '{}' '{}'", admin.display(), aside.display());
    on_ref(&repo, "main", "committed", &script);
    let mut request = repo.request("feature");
    let out = repo.main.with_file_name("after-ran");
    request.after = ["sh", "-c", &format!(": > '{}'", out.display())]
        .map(str::to_owned)
        .to_vec();
    let ended = Fake::passing().merge(&request);
    std::fs::rename(&aside, &admin).unwrap();
    let landed = ended.report.landed.clone().expect("it landed");
    assert_eq!(repo.tip("main"), landed);
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(!said.contains("read-tree"), "{said}");
    assert!(!out.exists(), "the after command did not run");
    let staged = git(&w, &["diff", "--cached", "--name-only", &base]);
    assert_eq!(staged, "", "w's index is still the old commit's");
}

#[test]
fn a_holder_whose_head_cannot_be_read_is_refused_before_main_moves() {
    let repo = Repo::new();
    linked_main(&repo);
    let base = repo.tip("main");
    // Git lists a worktree whose HEAD it cannot read with the all-zero ID and no branch; a
    // malformed HEAD does that for any user, where a file mode would not stop a privileged one.
    let head = common(&repo).join("worktrees/w/HEAD");
    let kept = std::fs::read(&head).unwrap();
    std::fs::write(&head, "not a ref\n").unwrap();
    let listed = git(&repo.main, &["worktree", "list", "--porcelain"]);
    assert!(
        listed.contains(&"0".repeat(40)),
        "the fixture hides w's HEAD: {listed}"
    );
    let ended = Fake::passing().merge(&repo.request("feature"));
    std::fs::write(&head, kept).unwrap();
    assert!(ended.report.landed.is_none(), "{:?}", ended.stop);
    assert_eq!(repo.tip("main"), base);
}

#[test]
fn a_replacement_made_once_main_moved_leaves_the_files_pending() {
    let repo = Repo::new();
    let base = diverged(&repo);
    let script = format!("git replace -f \"$(git rev-parse refs/heads/main)\" {base}");
    on_ref(&repo, "main", "committed", &script);
    let ended = Fake::passing().merge(&repo.request("feature"));
    let replaced = git(
        &repo.main,
        &["for-each-ref", "--format=%(refname)", "refs/replace/"],
    );
    for name in replaced.lines() {
        git(&repo.main, &["update-ref", "-d", name]);
    }
    let landed = ended.report.landed.clone().expect("it landed");
    assert_eq!(repo.tip("main"), landed);
    let said = stop(&ended);
    assert!(said.contains("FG3029"), "{said}");
    assert!(!said.contains("read-tree"), "{said}");
    assert!(
        !Path::new(&repo.main.join("feature.txt")).exists(),
        "no file moved"
    );
}
