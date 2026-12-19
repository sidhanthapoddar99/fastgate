//! Landings on real repositories: what moves, what stays, and what each refusal leaves. Git writes
//! cannot keep fastgate's locks on Windows, where a landing refuses, so these run elsewhere.
#![cfg(unix)]

mod bindings;
mod concurrent;
mod fixture;
mod project_commands;
mod publication;
mod races;

use fastgate_merge::{GateVerdict, Stage, Stop};
use fixture::{Fake, Repo, git, refused};

#[test]
fn a_branch_that_contains_main_lands_as_a_fast_forward_with_no_merge_commit() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let mut driver = Fake::passing();
    let ended = driver.merge(&repo.request("feature"));
    assert!(ended.stop.is_none(), "{:?}", ended.stop);
    assert_eq!(ended.report.merge_commit, None);
    assert_eq!(ended.report.landed.as_deref(), Some(tip.as_str()));
    assert_eq!(repo.tip("main"), tip);
    assert_eq!(driver.gated, [(repo.slot.clone(), tip.clone())]);
    // The main checkout holds main, so its files moved with it.
    assert_eq!(
        std::fs::read_to_string(repo.main.join("feature.txt")).unwrap(),
        "new\n"
    );
    assert_eq!(git(&repo.main, &["status", "--porcelain"]), "");
}

#[test]
fn a_branch_behind_main_lands_through_a_merge_commit_gated_in_its_own_checkout() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.commit_in(&repo.main, "other.txt", "main's\n", "main moves");
    let mut driver = Fake::passing();
    let ended = driver.merge(&repo.request("feature"));
    assert!(ended.stop.is_none(), "{:?}", ended.stop);
    let merge = ended.report.merge_commit.clone().expect("a merge commit");
    assert_eq!(git(&repo.main, &["rev-parse", &format!("{merge}^1")]), base);
    assert_eq!(git(&repo.main, &["rev-parse", &format!("{merge}^2")]), tip);
    assert_eq!(repo.tip("main"), merge);
    assert_eq!(
        repo.tip("feature"),
        merge,
        "the branch took the merge commit"
    );
    assert_eq!(driver.gated, [(repo.slot.clone(), merge.clone())]);
    assert!(
        repo.slot.join("other.txt").exists(),
        "the slot holds the merged tree"
    );
}

#[test]
fn a_conflict_is_refused_with_its_paths_and_writes_nothing() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "shared.txt", "one\nTWO\nthree\n", "branch edit");
    let base = repo.commit_in(&repo.main, "shared.txt", "one\n2\nthree\n", "main edit");
    let mut driver = Fake::passing();
    let ended = driver.merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3020");
    let Some(Stop::Refused { stage, why }) = &ended.stop else {
        unreachable!()
    };
    assert_eq!(*stage, Stage::Merge);
    assert!(why.cause.contains("shared.txt"), "{}", why.cause);
    assert_eq!((repo.tip("main"), repo.tip("feature")), (base, tip.clone()));
    assert_eq!(repo.tip_in(&repo.slot), tip);
    assert_eq!(git(&repo.slot, &["status", "--porcelain"]), "");
    assert!(driver.gated.is_empty());
}

#[test]
fn a_red_gate_leaves_main_where_it_was() {
    for (verdict, code) in [
        (GateVerdict::Failed, "FG3026"),
        (GateVerdict::CouldNotRun, "FG3028"),
    ] {
        let repo = Repo::new();
        let base = repo.tip("main");
        repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
        let ended = Fake::giving(verdict).merge(&repo.request("feature"));
        assert_eq!(refused(&ended), code);
        assert_eq!(repo.tip("main"), base);
        assert_eq!(ended.report.landed, None);
    }
}

#[test]
fn an_interrupt_before_the_landing_moves_nothing_and_frees_the_lease() {
    let repo = Repo::new();
    let base = repo.tip("main");
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let ended = Fake::giving(GateVerdict::Interrupted).merge(&repo.request("feature"));
    assert!(matches!(
        ended.stop,
        Some(Stop::Interrupted { stage: Stage::Gate })
    ));
    assert_eq!(repo.tip("main"), base);
    let mut asked = Fake::passing();
    asked.stop = true;
    let ended = asked.merge(&repo.request("feature"));
    assert!(matches!(
        ended.stop,
        Some(Stop::Interrupted {
            stage: Stage::Resolve
        })
    ));
    // The lease went with the first landing, so the next one takes it at once.
    let mut next = Fake::passing();
    assert!(next.merge(&repo.request("feature")).stop.is_none());
    assert!(
        next.said.iter().all(|line| !line.contains("waiting")),
        "{:?}",
        next.said
    );
}

#[test]
fn a_dirty_checkout_is_refused_before_any_wait() {
    let repo = Repo::new();
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    std::fs::write(repo.slot.join("loose.txt"), "untracked\n").unwrap();
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    std::fs::remove_file(repo.slot.join("loose.txt")).unwrap();
    // The main checkout may hold untracked files, but not changes to tracked ones.
    std::fs::write(repo.main.join("loose.txt"), "untracked\n").unwrap();
    std::fs::write(repo.main.join("shared.txt"), "edited\n").unwrap();
    let ended = Fake::passing().merge(&repo.request("feature"));
    assert_eq!(refused(&ended), "FG3021");
    let Some(Stop::Refused { stage, why }) = &ended.stop else {
        unreachable!()
    };
    assert_eq!(*stage, Stage::Resolve);
    assert!(
        why.cause.contains("shared.txt") && !why.cause.contains("loose.txt"),
        "{}",
        why.cause
    );
}

#[test]
fn a_branch_no_worktree_holds_and_a_missing_target_are_refused() {
    let repo = Repo::new();
    git(&repo.main, &["branch", "loose"]);
    assert_eq!(
        refused(&Fake::passing().merge(&repo.request("loose"))),
        "FG3022"
    );
    let mut request = repo.request("feature");
    request.into = None;
    assert_eq!(refused(&Fake::passing().merge(&request)), "FG3025");
    request.into = Some("feature".to_owned());
    assert_eq!(refused(&Fake::passing().merge(&request)), "FG3025");
}

#[test]
fn a_dry_run_finds_the_merged_tree_and_writes_nothing() {
    let repo = Repo::new();
    let tip = repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let base = repo.commit_in(&repo.main, "other.txt", "main's\n", "main moves");
    let mut request = repo.request("feature");
    request.dry_run = true;
    let ended = Fake::passing().merge(&request);
    assert!(ended.stop.is_none(), "{:?}", ended.stop);
    assert!(ended.report.tree.is_some());
    assert_eq!(ended.report.merge_commit, None);
    assert_eq!((repo.tip("main"), repo.tip("feature")), (base, tip));
    assert!(!repo.lease().exists(), "a dry run takes no lease");
    let stages: Vec<_> = ended
        .report
        .stages
        .iter()
        .map(|timed| timed.stage)
        .collect();
    assert_eq!(stages, [Stage::Resolve, Stage::Merge]);
}
