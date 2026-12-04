use super::*;

fn readlink(order: u64, path: &Path) -> Question {
    Question {
        act: Act::ReadLink,
        outcome: Outcome::Error("EINVAL".into()),
        ..change(order, "readlinkat", path)
    }
}

fn mkdir_again(order: u64, path: &Path) -> Question {
    Question {
        outcome: Outcome::Error("EEXIST".into()),
        ..change(order, "mkdirat", path)
    }
}

#[test]
fn kind_probes_in_the_lifetime_of_a_created_directory_replay() {
    let build = Build::new();
    let readlink = readlink(2, &build.dir);
    let mkdir = mkdir_again(3, &build.dir);
    let proof = build.prove(&[build.mkdir(), readlink.clone(), mkdir.clone()]);
    assert!(proof.replayed_lookup(&readlink));
    assert!(proof.replayed_lookup(&mkdir));
    let mut changed_errno = readlink.clone();
    changed_errno.outcome = Outcome::Error("ENOENT".into());
    assert!(!proof.replayed_lookup(&changed_errno));
}

#[test]
fn kind_probes_on_a_removed_directory_need_the_lineage_removal() {
    let build = Build::new();
    fs::remove_dir(&build.dir).unwrap();
    let readlink = readlink(2, &build.dir);
    let mkdir = mkdir_again(3, &build.dir);
    let delete = change(4, "rmdir", &build.dir);
    let calls = [build.mkdir(), readlink.clone(), mkdir.clone()];
    let unproved = build.prove(&calls);
    assert!(!unproved.replayed_lookup(&readlink));
    assert!(!unproved.replayed_lookup(&mkdir));
    let proof = build.prove(&[calls.as_slice(), &[delete]].concat());
    assert!(proof.replayed_lookup(&readlink));
    assert!(proof.replayed_lookup(&mkdir));
}

#[test]
fn kind_probes_on_a_preexisting_written_directory_keep_its_retired_identity() {
    let build = Build::new();
    let write = change(3, "mkdirat", &build.dir.join("child"));
    fs::create_dir(&write.path).unwrap();
    let readlink = readlink(1, &build.dir);
    let mkdir = mkdir_again(2, &build.dir);
    let proof = build.prove(&[readlink.clone(), mkdir.clone(), write]);
    assert!(!proof.replayed_lookup(&readlink));
    assert!(!proof.replayed_lookup(&mkdir));
    assert!(proof.written_directory(&readlink, &build.dir).is_some());
    assert!(proof.written_directory(&mkdir, &build.dir).is_some());
    assert!(proof.written_directory(&readlink, &build.target).is_none());
}

#[test]
fn kind_probes_need_the_exact_errno_and_a_verified_actor() {
    let build = Build::new();
    let mut foreign = readlink(2, &build.dir);
    foreign.pid = 102;
    let mut wrong = mkdir_again(3, &build.dir);
    wrong.outcome = Outcome::Error("EACCES".into());
    let born_late = mkdir_again(0, &build.dir);
    let proof = build.prove(&[
        born_late.clone(),
        build.mkdir(),
        foreign.clone(),
        wrong.clone(),
    ]);
    assert!(!proof.replayed_lookup(&foreign));
    assert!(!proof.replayed_lookup(&wrong));
    assert!(!proof.replayed_lookup(&born_late));
    let own = change(4, "mkdirat", &build.dir.join("child"));
    fs::create_dir(&own.path).unwrap();
    let proof = build.prove(&[foreign.clone(), wrong.clone(), own]);
    assert!(proof.written_directory(&foreign, &build.dir).is_none());
    assert!(proof.written_directory(&wrong, &build.dir).is_none());
}

#[test]
fn kind_probes_on_read_only_or_outside_directories_remain_ordinary() {
    let build = Build::new();
    let outside = build.target.parent().unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    let inside_query = readlink(1, &build.dir);
    let outside_query = mkdir_again(2, &outside);
    let write = change(3, "mkdirat", &outside.join("child"));
    fs::create_dir(&write.path).unwrap();
    let proof = build.prove(&[inside_query.clone(), outside_query.clone(), write]);
    assert!(!proof.replayed_lookup(&inside_query));
    assert!(!proof.replayed_lookup(&outside_query));
    assert!(proof.written_directory(&inside_query, &build.dir).is_none());
    assert!(proof.written_directory(&outside_query, &outside).is_none());
}

#[test]
fn kind_probes_cannot_explain_a_directory_swapped_for_a_link() {
    let build = Build::new();
    let replacement = build.target.join("replacement");
    fs::rename(&build.dir, &replacement).unwrap();
    std::os::unix::fs::symlink(&replacement, &build.dir).unwrap();
    fs::create_dir(replacement.join("child")).unwrap();
    let readlink = readlink(2, &build.dir);
    let write = change(3, "mkdirat", &build.dir.join("child"));
    let created = build.prove(&[build.mkdir(), readlink.clone(), write.clone()]);
    assert!(!created.replayed_lookup(&readlink));
    let written = build.prove(&[readlink.clone(), write]);
    assert!(written.written_directory(&readlink, &build.dir).is_none());
}
