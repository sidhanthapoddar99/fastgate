use super::*;

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().expect("a folder");
    let work = dir.path().join(WORK);
    std::fs::create_dir(&work).expect("work");
    let program = dir.path().join("fastgate.exe");
    let new = work.join("fastgate.exe");
    let aside = dir.path().join(format!("{OLD}7.exe"));
    std::fs::write(&program, "old").expect("old");
    std::fs::write(&new, "new").expect("new");
    (dir, program, new, aside)
}

#[test]
fn a_locked_new_file_fails_before_the_installed_program_is_moved() {
    let (_dir, program, new, aside) = setup();
    let mut calls = 0;
    let err = swap_with(&new, &program, Some(&aside), |_, _| {
        calls += 1;
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"))
    })
    .expect_err("refused");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(calls, 1, "stopped before touching program");
    assert_eq!(std::fs::read_to_string(&program).expect("old"), "old");
    assert!(!aside.exists());
}

#[test]
fn a_failed_final_rename_puts_the_old_program_back() {
    let (_dir, program, new, aside) = setup();
    let mut step = 0;
    let err = swap_with(&new, &program, Some(&aside), |from, to| {
        step += 1;
        if step == 3 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "busy"));
        }
        std::fs::rename(from, to)
    })
    .expect_err("failed on final move");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read_to_string(&program).expect("restored"), "old");
    assert!(!aside.exists(), "aside moved back");
    assert_eq!(std::fs::read_to_string(&new).expect("staged back"), "new");
}

#[test]
fn a_held_file_is_tried_again_and_another_error_is_not() {
    let mut calls = 0;
    patient(Duration::from_secs(60), || {
        calls += 1;
        if calls < 3 {
            return Err(io::Error::from_raw_os_error(HELD));
        }
        Ok(())
    })
    .expect("free at the third try");
    assert_eq!(calls, 3);

    let mut calls = 0;
    patient(Duration::from_secs(60), || {
        calls += 1;
        Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused"))
    })
    .expect_err("another error ends it");
    assert_eq!(calls, 1);

    let still = patient(Duration::ZERO, || Err(io::Error::from_raw_os_error(HELD)));
    assert_eq!(
        still.expect_err("the limit ends it").raw_os_error(),
        Some(HELD)
    );
}

#[test]
fn aside_path_avoids_an_existing_file_with_the_same_pid() {
    let dir = tempfile::tempdir().expect("a folder");
    let first = aside_path(dir.path());
    assert!(
        first
            .file_name()
            .expect("name")
            .to_string_lossy()
            .starts_with(OLD)
    );
    std::fs::write(&first, "still running").expect("occupied");
    let second = aside_path(dir.path());
    assert_ne!(second, first);
    assert!(
        second
            .file_name()
            .expect("name")
            .to_string_lossy()
            .starts_with(OLD)
    );
}

#[test]
fn sweep_if_idle_clears_old_files_only_when_no_update_is_running() {
    let dir = tempfile::tempdir().expect("a folder");
    let program = dir.path().join("fastgate.exe");
    let old = dir.path().join(format!("{OLD}42.exe"));
    let running_old = dir.path().join(format!("{OLD}99.exe"));
    let work = dir.path().join(WORK);
    std::fs::write(&program, "new").expect("new");
    std::fs::write(&old, "old").expect("old");
    std::fs::write(&running_old, "running").expect("running");
    std::fs::create_dir(&work).expect("update running");

    sweep_if_idle(dir.path(), Some(&running_old));
    assert!(old.exists(), "must not sweep while an update holds WORK");

    std::fs::remove_dir(&work).expect("update ended");
    sweep_if_idle(dir.path(), Some(&running_old));
    assert!(!old.exists(), "swept once idle");
    assert!(running_old.exists(), "never removes the kept program");
    assert!(program.exists(), "installed program stays");
}
