//! A checkout that an earlier landing was moving when its process died: the next landing that
//! takes the checkout's lock finishes or undoes that move, or stops and names it.

use crate::fixture::{Fake, Repo, git, refused};

/// Leaves `main`'s checkout as a landing that died between moving the files and moving the
/// branch would: the journal written, the files of `to`, the branch still at `from`.
fn died_mid_move(repo: &Repo, to: &str) -> (String, std::path::PathBuf) {
    let from = repo.tip("main");
    let git_dir = git(&repo.main, &["rev-parse", "--absolute-git-dir"]);
    let journal = std::path::Path::new(&git_dir).join("fastgate-merge-move");
    std::fs::write(&journal, format!("refs/heads/main\n{from}\n{to}\n")).unwrap();
    git(&repo.main, &["read-tree", "-m", "-u", &from, to]);
    (from, journal)
}

#[test]
fn files_moved_without_their_branch_are_put_back_before_the_next_landing() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let (from, journal) = died_mid_move(&repo, &tip);
    assert!(repo.main.join("feature.txt").exists(), "the files moved");
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert!(ended.stop.is_none(), "{:?}", ended.stop);
    assert!(!journal.exists(), "the journal is settled");
    let landed = ended.report.landed.expect("it lands");
    assert_ne!(landed, from);
    assert_eq!(repo.tip("main"), landed);
    assert!(repo.clean(&repo.main), "{}", git(&repo.main, &["status"]));
}

#[test]
fn a_state_the_journal_cannot_explain_stops_the_landing_and_keeps_the_journal() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let (from, journal) = died_mid_move(&repo, &tip);
    std::fs::write(repo.main.join("shared.txt"), "an edit after the crash\n").unwrap();
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    assert!(journal.exists(), "the journal stays for a person to read");
    assert_eq!(repo.tip("main"), from);
    let kept = std::fs::read_to_string(repo.main.join("shared.txt")).unwrap();
    assert_eq!(kept, "an edit after the crash\n");
}
