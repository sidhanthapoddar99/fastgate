use super::*;

fn files(paths: &[&str]) -> Files {
    Files {
        each: paths
            .iter()
            .map(|p| ((*p).to_owned(), "digest".to_owned()))
            .collect(),
        seen: None,
    }
}

fn base_check<'a>(
    current: &'a Files,
    diff: &'a MadeDiff,
    watch: &'a MadeWatch,
) -> RecipeCheck<'a> {
    RecipeCheck {
        recipe: "stage",
        current,
        diff: Some(diff),
        diff_matches_prev: true,
        top_folders: vec!["copy".into()],
        watch: Some(watch),
        built_files: BTreeSet::new(),
        built_dirs: BTreeSet::new(),
        only_recipe_changed: true,
        build_known: true,
        service_reads_made: false,
        has_reads: false,
    }
}

#[test]
fn in_place_edit_outside_opened_is_proven_while_added_file_is_not() {
    let cur = files(&["copy/a/use.txt", "copy/b/other.txt"]);
    let watch = MadeWatch {
        opened: BTreeSet::from(["copy/a/use.txt".into()]),
        listed: BTreeSet::new(),
        watched_dirs: BTreeSet::from(["copy".into(), "copy/a".into(), "copy/b".into()]),
        complete: true,
    };
    let edited = MadeDiff {
        from: "1".into(),
        to: "2".into(),
        modified: vec!["copy/b/other.txt".into()],
        modified_count: 1,
        added_or_removed: 0,
    };
    let cause = evaluate_recipe(base_check(&cur, &edited, &watch));
    assert!(cause.unopened_proven);
    assert_eq!(cause.opened_dirs, vec!["copy/a"]);
    assert!(!cause.top_folder_listed);

    let added = MadeDiff {
        added_or_removed: 1,
        ..edited.clone()
    };
    let cause = evaluate_recipe(base_check(&cur, &added, &watch));
    assert!(!cause.unopened_proven);

    let opened_edit = MadeDiff {
        modified: vec!["copy/a/use.txt".into()],
        ..edited
    };
    let cause = evaluate_recipe(base_check(&cur, &opened_edit, &watch));
    assert!(!cause.unopened_proven);
}

#[test]
fn listed_top_folder_keeps_proof_and_marks_top_folder_listed() {
    let cur = files(&["copy/a/use.txt", "copy/b/other.txt"]);
    let watch = MadeWatch {
        opened: BTreeSet::from(["copy/a/use.txt".into()]),
        listed: BTreeSet::from(["copy".into()]),
        watched_dirs: BTreeSet::from(["copy".into(), "copy/a".into(), "copy/b".into()]),
        complete: true,
    };
    let diff = MadeDiff {
        from: "1".into(),
        to: "2".into(),
        modified: vec!["copy/b/other.txt".into()],
        modified_count: 1,
        added_or_removed: 0,
    };
    let cause = evaluate_recipe(base_check(&cur, &diff, &watch));
    assert!(cause.unopened_proven);
    assert!(cause.top_folder_listed);
}

#[test]
fn built_from_files_count_as_used_even_when_not_opened_and_service_blocks_proof() {
    let cur = files(&["copy/crates/a/lib.rs", "copy/crates/b/other.rs"]);
    let watch = MadeWatch {
        opened: BTreeSet::new(),
        listed: BTreeSet::new(),
        watched_dirs: BTreeSet::from([
            "copy".into(),
            "copy/crates/a".into(),
            "copy/crates/b".into(),
        ]),
        complete: true,
    };
    let diff_other = MadeDiff {
        from: "1".into(),
        to: "2".into(),
        modified: vec!["copy/crates/b/other.rs".into()],
        modified_count: 1,
        added_or_removed: 0,
    };
    let mut check = base_check(&cur, &diff_other, &watch);
    check.built_files.insert("copy/crates/a/lib.rs".into());
    let cause = evaluate_recipe(check);
    assert!(cause.unopened_proven);
    assert_eq!(cause.built_dirs, vec!["copy/crates/a"]);

    let diff_built = MadeDiff {
        modified: vec!["copy/crates/a/lib.rs".into()],
        ..diff_other.clone()
    };
    let mut check = base_check(&cur, &diff_built, &watch);
    check.built_files.insert("copy/crates/a/lib.rs".into());
    assert!(!evaluate_recipe(check).unopened_proven);

    let mut check = base_check(&cur, &diff_other, &watch);
    check.service_reads_made = true;
    assert!(!evaluate_recipe(check).unopened_proven);
}
