//! The project's version and after-merge commands, and a receiving branch that moves meanwhile.

use crate::fixture::{Fake, Repo, git, refused};

fn sh(script: &str) -> Vec<String> {
    vec![
        "sh".to_owned(),
        "-c".to_owned(),
        script.to_owned(),
        "version".to_owned(),
    ]
}

#[test]
fn the_version_command_gets_the_base_and_its_edits_are_committed_and_gated() {
    let repo = Repo::new();
    let base = repo.tip("main");
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let mut request = repo.request("feature");
    request.version = sh(r#"printf '%s %s\n' "{base}" "$*" > VERSION; echo "app 1.0.0 → 1.0.1""#);
    request.version_args = vec!["--minor".to_owned()];
    request.after = sh(r#"echo "{commit} $FASTGATE_MERGE_BRANCH" > ../after.txt"#);
    let mut driver = Fake::passing();
    let ended = driver.merge(&request);
    assert!(ended.stop.is_none(), "{:?}", ended.stop);
    let version = ended
        .report
        .version_commit
        .clone()
        .expect("a version commit");
    assert_eq!(repo.tip("main"), version);
    assert_eq!(
        driver.gated[0].1, version,
        "the gate saw the version commit"
    );
    let written = std::fs::read_to_string(repo.main.join("VERSION")).unwrap();
    assert_eq!(written, format!("{base} --minor\n"));
    let message = git(&repo.main, &["log", "-1", "--format=%B", &version]);
    assert!(message.contains("app 1.0.0 → 1.0.1"), "{message}");
    let after = repo.main.parent().unwrap().join("after.txt");
    assert_eq!(
        std::fs::read_to_string(after).unwrap(),
        format!("{version} feature\n")
    );
}

#[test]
fn a_failing_version_command_lands_nothing() {
    let repo = Repo::new();
    let base = repo.tip("main");
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let mut request = repo.request("feature");
    request.version = sh("echo the version file is broken >&2; exit 4");
    let mut driver = Fake::passing();
    let ended = driver.merge(&request);
    assert_eq!(refused(&ended), "FG3027");
    let Some(fastgate_merge::Stop::Refused { why, .. }) = &ended.stop else {
        unreachable!()
    };
    assert!(
        why.cause.ends_with(":\nthe version file is broken"),
        "{}",
        why.cause
    );
    assert_eq!(repo.tip("main"), base);
    assert!(driver.gated.is_empty());
}

#[test]
fn a_receiving_branch_that_moves_meanwhile_is_refused_and_keeps_its_commit() {
    let repo = Repo::new();
    repo.commit_in(&repo.slot, "feature.txt", "new\n", "a feature");
    let mut request = repo.request("feature");
    // Another writer adds a commit to main, with main's own tree, while the merge runs.
    request.version = sh(
        r#"c=$(git commit-tree "$FASTGATE_MERGE_BASE^{tree}" -p "$FASTGATE_MERGE_BASE" -m other) && git update-ref refs/heads/main "$c" && echo "$c" > ../moved.txt"#,
    );
    let ended = Fake::passing().merge(&request);
    assert_eq!(refused(&ended), "FG3023");
    let moved = std::fs::read_to_string(repo.main.parent().unwrap().join("moved.txt")).unwrap();
    assert_eq!(repo.tip("main"), moved.trim());
}
