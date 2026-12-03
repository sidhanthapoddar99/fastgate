use super::*;

const LIMIT: Duration = Duration::from_secs(1);

#[test]
fn too_much_stdout_is_refused_even_if_the_child_hangs_after_writing_it() {
    overflow_before_hang("printf 12345; exec /bin/sleep 60");
}

#[test]
fn too_much_stderr_is_refused_even_if_the_child_hangs_after_writing_it() {
    overflow_before_hang("printf 12345 >&2; exec /bin/sleep 60");
}

fn overflow_before_hang(script: &str) {
    let dir = tempfile::tempdir().expect("fixture folder");
    let (plain, recorded, _) = both_with_limit(dir.path(), &["/bin/sh", "-c", script], 4, LIMIT);
    assert!(matches!(plain, Err(Failed::Incomplete(_))), "{plain:?}");
    assert!(
        matches!(recorded, Err(Failed::Incomplete(_))),
        "{recorded:?}"
    );
}

#[test]
fn a_child_that_hangs_after_output_within_its_allowance_still_times_out() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let script = "printf 1234 >&2; exec /bin/sleep 60";
    let (plain, recorded, _) = both_with_limit(dir.path(), &["/bin/sh", "-c", script], 4, LIMIT);
    for result in [plain, recorded] {
        assert!(
            matches!(result, Err(Failed::Timeout(limit)) if limit == LIMIT),
            "{result:?}"
        );
    }
}
