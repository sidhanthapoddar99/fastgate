use super::*;

fn missing(order: u64, path: &Path) -> Question {
    Question {
        act: Act::Stat,
        outcome: Outcome::Error("ENOENT".into()),
        ..change(order, "statx", path)
    }
}

#[test]
fn a_missing_leaf_and_its_generated_parent_are_outputs() {
    let build = Build::new();
    let query = missing(2, &build.dir.join("libmissing.rlib"));
    let proof = build.prove(&[build.mkdir(), query.clone()]);
    assert!(proof.replayed_lookup(&query));
    assert!(proof.created_directory(&query, &build.dir).is_some());
    assert!(proof.created_directory(&query, &build.target).is_none());
}

#[test]
fn a_missing_leaf_keeps_its_question_under_an_existing_written_parent() {
    let build = Build::new();
    let query = missing(1, &build.dir.join("libmissing.rlib"));
    let child = build.dir.join("generated");
    fs::create_dir(&child).unwrap();
    let write = change(2, "mkdirat", &child);
    let proof = build.prove(&[query.clone(), write]);
    assert!(!proof.replayed_lookup(&query));
    assert!(proof.written_directory(&query, &build.dir).is_some());
    assert!(proof.written_directory(&query, &query.path).is_none());
}

#[test]
fn a_regular_file_generation_explains_readlink_einval() {
    let build = Build::new();
    fs::write(&build.entry, "generated").unwrap();
    let query = Question {
        act: Act::ReadLink,
        outcome: Outcome::Error("EINVAL".into()),
        ..change(3, "readlinkat", &build.entry)
    };
    let proof = build.prove(&[build.mkdir(), build.create(), query.clone()]);
    assert!(proof.replayed_lookup(&query));
    assert!(proof.created_directory(&query, &build.dir).is_some());
    let proof = build.prove(std::slice::from_ref(&query));
    assert!(!proof.replayed_lookup(&query));
}

#[test]
fn a_present_retired_rlib_is_not_a_missing_output() {
    let build = Build::new();
    let leaf = build.dir.join("libmissing.rlib");
    let query = missing(2, &leaf);
    fs::write(&leaf, "unaccounted for").unwrap();
    let proof = build.prove(&[build.mkdir(), query.clone()]);
    assert!(!proof.replayed_lookup(&query));
}

#[test]
fn a_foreign_plant_leaves_a_probe_under_the_new_directory_ordinary() {
    let build = Build::new();
    let query = missing(3, &build.dir.join("libmissing.rlib"));
    let mut planted = open(2, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    planted.pid = 102;
    fs::write(&build.entry, "foreign").unwrap();
    let proof = build.prove(&[build.mkdir(), planted, query.clone()]);
    assert!(!proof.replayed_lookup(&query));
    assert!(proof.created_directory(&query, &build.dir).is_none());
}

#[test]
fn a_created_directory_witness_belongs_to_the_original_lineage_call() {
    let build = Build::new();
    let leaf = build.dir.join("leaf");
    let query = missing(2, &leaf);
    let mut foreign = missing(3, &leaf);
    foreign.pid = 102;
    let proof = build.prove(&[build.mkdir(), query.clone(), foreign.clone()]);
    assert!(proof.created_directory(&query, &build.dir).is_some());
    assert!(proof.created_directory(&foreign, &build.dir).is_none());
    assert!(!proof.replayed_lookup(&foreign));
    let mut changed = query;
    changed.outcome = Outcome::Error("EACCES".into());
    assert!(proof.created_directory(&changed, &build.dir).is_none());
}

#[test]
fn readlink_on_a_gone_regular_generation_needs_proved_retirement() {
    let build = Build::new();
    let query = Question {
        act: Act::ReadLink,
        outcome: Outcome::Error("EINVAL".into()),
        ..change(3, "readlinkat", &build.entry)
    };
    let deletion = change(4, "unlinkat", &build.entry);
    let proof = build.prove(&[build.mkdir(), build.create(), query.clone()]);
    assert!(!proof.replayed_lookup(&query));
    let proof = build.prove(&[build.mkdir(), build.create(), query.clone(), deletion]);
    assert!(proof.replayed_lookup(&query));
    let mut wrong = query;
    wrong.outcome = Outcome::Error("ENOTDIR".into());
    assert!(!proof.replayed_lookup(&wrong));
}

#[test]
fn the_retired_name_cannot_be_missing_by_substituting_a_link() {
    let build = Build::new();
    let query = missing(2, &build.entry);
    let clean = build.prove(&[build.mkdir(), query.clone()]);
    assert!(clean.replayed_lookup(&query));
    let plant = change(3, "symlinkat", &build.entry);
    let erase = change(4, "unlinkat", &build.entry);
    let proof = build.prove(&[build.mkdir(), query.clone(), plant, erase]);
    assert!(!proof.replayed_lookup(&query));
}
