use super::*;

fn stat(run: &Case) -> String {
    format!(
        "1 statx(AT_FDCWD</p>, \"{}\", AT_STATX_SYNC_AS_STAT, STATX_ALL, {{stx_mode=S_IFREG|0600}}) = 0\n",
        run.path.display()
    )
}

fn unlink(run: &Case) -> String {
    format!("1 unlink(\"{}\") = 0\n", run.path.display())
}

fn exact_calls(log: &QuestionLog, expected: &[&str]) -> Vec<(u64, u32)> {
    let questions = &log.questions()[1..];
    assert_eq!(
        questions.iter().map(|call| call.call).collect::<Vec<_>>(),
        expected
    );
    questions
        .iter()
        .map(|call| (call.order, call.pid))
        .collect()
}

#[test]
fn a_cargo_logfile_unlink_then_write_proves_its_new_inode() {
    let run = Case::named("output-test-integration-test-integration");
    let _old = fs::File::open(&run.path).unwrap();
    fs::remove_file(&run.path).unwrap();
    fs::write(&run.path, "new bytes").unwrap();
    let log = run.log(&format!(
        "{}{}{}{}{}",
        stat(&run),
        unlink(&run),
        run.replace(),
        run.write(),
        run.write(),
    ));
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected unlink and recreate proof");
    };
    let calls = exact_calls(&log, &["statx", "unlink", "openat"]);
    assert_eq!(proof.overwrite_calls(), Some(calls.as_slice()));
    assert_eq!(
        proof.replacement(),
        CargoFingerprintReplacement::UnlinkRecreate {
            unlink: calls[1],
            open: calls[2],
        }
    );
    assert_ne!(proof.before(), proof.after());
    assert!(proof.matches_retired(CargoArtifactVersion::read(&run.target, &run.path).unwrap()));
}

#[test]
fn a_cargo_integration_dep_truncate_allows_metadata_and_a_later_fd_timestamp() {
    let run = Case::named("dep-test-integration-test-integration");
    fs::write(&run.path, "new bytes").unwrap();
    let timestamp = format!(
        "1 utimensat(4<{}>, NULL, NULL, 0) = 0\n",
        run.path.display()
    );
    let log = run.trusted_log(&format!(
        "{}{}{}{}{timestamp}{}",
        stat(&run),
        run.replace(),
        run.write(),
        run.read(1),
        stat(&run),
    ));
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected truncate without an old read");
    };
    let calls = exact_calls(&log, &["statx", "openat", "openat", "utimensat", "statx"]);
    assert_eq!(proof.overwrite_calls(), Some(calls.as_slice()));
    assert_eq!(proof.before(), proof.after());
}

#[test]
fn a_direct_enrolled_file_in_the_legacy_layout_can_be_overwritten() {
    let run = Case::named_in("compile-report", "debug/.fingerprint/a-0123456789abcdef");
    fs::write(&run.path, "new bytes").unwrap();
    let log = run.log(&format!("{}{}{}", stat(&run), run.replace(), run.write()));
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected a witnessed overwrite without a basename special case");
    };
    assert_eq!(
        proof.overwrite_calls(),
        Some(exact_calls(&log, &["statx", "openat"]).as_slice())
    );
}

#[test]
fn an_old_open_can_only_earn_the_existing_read_then_truncate_proof() {
    let run = Case::named("dep-test-integration-test-integration");
    let path = run.path.display();
    let read = run.read(1);
    let replacement = run.replace();
    let write = run.write();
    let log = run.log(&format!(
        "{read}1 read(4<{path}>, \"\"..., 3) = 3\n{replacement}{write}"
    ));
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected the old-read witness");
    };
    assert_eq!(proof.old_reads().len(), 1);
    assert!(proof.overwrite_calls().is_none());
    let log = run.log(&format!(
        "{read}1 mmap(NULL, 4096, PROT_READ, MAP_PRIVATE, 4<{path}>, 0) = 0x7eff0000\n{replacement}{write}"
    ));
    assert!(log.cargo_fingerprints().is_empty());
}

#[test]
fn a_timestamp_by_name_or_through_another_tasks_descriptor_refuses_overwrite() {
    let run = Case::named("dep-test-integration-test-integration");
    let path = run.path.display();
    let start = format!("{}{}{}", run.replace(), run.write(), run.read(1));
    for timestamp in [
        format!("1 utimensat(AT_FDCWD</p>, \"{path}\", NULL, 0) = 0\n"),
        format!("{SHARED}2 utimensat(4<{path}>, NULL, NULL, 0) = 0\n{EXIT}"),
        format!("1 utimensat(8<{path}>, NULL, NULL, 0) = 0\n"),
    ] {
        let log = run.trusted_log(&format!("{start}{timestamp}"));
        assert!(log.cargo_fingerprints().is_empty(), "{timestamp}");
    }
}

#[test]
fn an_integration_dep_truncate_still_needs_a_positive_write_and_a_live_file() {
    let run = Case::named("dep-test-integration-test-integration");
    let truncate = run.replace();
    let written = format!("{truncate}{}", run.write());
    assert!(run.log(&truncate).cargo_fingerprints().is_empty());
    fs::write(&run.path, "").unwrap();
    assert!(run.log(&written).cargo_fingerprints().is_empty());
}

#[test]
fn a_logfile_read_or_a_reused_inode_refuses_unlink_recreate() {
    let run = Case::named("output-test-integration-test-integration");
    let recreated = format!("{}{}{}", unlink(&run), run.replace(), run.write());
    // No filesystem replacement occurred. The original inode survived the purported unlink.
    assert!(run.log(&recreated).cargo_fingerprints().is_empty());
    let _old = fs::File::open(&run.path).unwrap();
    fs::remove_file(&run.path).unwrap();
    fs::write(&run.path, "new bytes").unwrap();
    let log = run.log(&format!("{}{recreated}", run.read(1)));
    assert!(log.cargo_fingerprints().is_empty());
}
