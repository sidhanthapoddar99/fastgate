use super::*;

fn input_events(path: &Path) -> String {
    format!(
        "{}1 flock(4<{}>, LOCK_EX) = 0\n",
        open(path, path, "O_RDWR|O_CLOEXEC"),
        path.display()
    )
}

#[test]
fn cargo_can_lock_an_existing_read_write_open_without_writing() {
    let setup = Setup::new();
    let path = setup.home.parent().unwrap().join("Cargo.lock");
    fs::write(&path, "input").unwrap();
    let evidence = setup
        .finish(&input_events(&path), Some(setup.capture()))
        .unwrap();
    assert_eq!(evidence.questions().len(), 3);
    assert!(evidence.questions()[1].is_unchanged_cargo_open());
}

#[test]
fn a_one_byte_write_after_locking_a_writable_input_refuses() {
    let setup = Setup::new();
    let path = setup.home.parent().unwrap().join("Cargo.lock");
    fs::write(&path, "input").unwrap();
    let events = format!(
        "{}1 write(4<{}>, \"\"..., 1) = 1\n",
        input_events(&path),
        path.display()
    );
    assert_eq!(
        setup.finish(&events, Some(setup.capture())),
        Err(unsupported(REWRITE))
    );
}

#[test]
fn a_verified_cargo_fcntl_lock_on_the_global_cache_is_bookkeeping() {
    let setup = Setup::new();
    let path = setup.home.join(".global-cache");
    let events = format!(
        "{}1 fcntl(4<{}>, F_SETLK, {{l_type=F_WRLCK, l_whence=SEEK_SET, l_start=0, l_len=0}}) = 0\n",
        open(&path, &path, "O_RDWR|O_CLOEXEC"),
        path.display()
    );
    let log = setup.finish(&events, Some(setup.capture())).unwrap();
    assert_eq!(log.questions().len(), 1);
}
