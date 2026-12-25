use super::*;
use std::{fs, time::Duration};
const KEY: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const OTHER: &str = "10112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
fn lock(home: &Path, key: &str) -> Slot {
    Slot::lock(
        home,
        key,
        Instant::now() + Duration::from_secs(5),
        || Ok(()),
    )
    .unwrap()
}

#[test]
fn a_cancelled_waiter_releases_no_live_build_and_never_ties_up_the_pool() {
    let home = tempfile::tempdir().unwrap();
    let owner = lock(home.path(), KEY);
    let checked = std::cell::Cell::new(false);
    let result = Slot::lock(
        home.path(),
        KEY,
        Instant::now() + Duration::from_millis(400),
        || {
            if checked.replace(true) {
                Err("cancelled".into())
            } else {
                Ok(())
            }
        },
    );
    assert!(matches!(result, Err(why) if why == "cancelled"));
    let seed = Claimed::claim(&home.path().join("seed")).unwrap();
    fs::write(seed.path().join("data"), "seed").unwrap();
    let ready = owner.stage(&seed, || Ok(())).unwrap().unwrap();
    owner.publish(ready).unwrap();
    drop(owner);
    let mut target = Claimed::claim(&home.path().join("result")).unwrap();
    assert!(
        lock(home.path(), KEY)
            .restore(&mut target, || Ok(()))
            .unwrap()
    );
}

#[test]
fn a_different_key_recovers_a_dead_publisher_but_never_a_live_one() {
    use std::net::TcpListener;
    use std::process::Command;
    let home = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "session::resources::prepare::cache::tests::child_between_stage_and_publication",
        ])
        .env("FG_PREPARE_TEST_HOME", home.path())
        .env("FG_PREPARE_TEST_ADDR", addr.to_string())
        .spawn()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let ack = std::thread::spawn(move || tx.send(listener.accept().unwrap().0));
    let socket = rx.recv_timeout(Duration::from_secs(10));
    let dir = Area::Resources.path(home.path()).join("prepared").join(KEY);
    let stage = || {
        fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.path().join("data").is_file())
    };
    if socket.is_ok() {
        drop(lock(home.path(), OTHER));
        assert!(stage());
    } else {
        let _ = std::net::TcpStream::connect(addr);
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = ack.join();
    socket.unwrap();
    drop(lock(home.path(), OTHER));
    assert!(!stage(), "staging left behind after process death");
    let owner = lock(home.path(), KEY);
    let mut target = Claimed::claim(&home.path().join("consumer")).unwrap();
    assert!(!owner.restore(&mut target, || Ok(())).unwrap());
    fs::write(target.path().join("data"), "rebuilt").unwrap();
    let seal = owner.stage(&target, || Ok(())).unwrap().unwrap();
    owner.publish(seal).unwrap();
    drop(owner);
    assert!(stage(), "new publication was discarded");
}

#[test]
#[ignore = "run only as a child of the test above"]
fn child_between_stage_and_publication() {
    let home = std::path::PathBuf::from(std::env::var_os("FG_PREPARE_TEST_HOME").unwrap());
    let seed = Claimed::claim(&home.join("seed")).unwrap();
    fs::write(seed.path().join("data"), "seed").unwrap();
    let slot = lock(&home, KEY);
    let _stage = slot.stage(&seed, || Ok(())).unwrap().unwrap();
    let mut socket =
        std::net::TcpStream::connect(std::env::var("FG_PREPARE_TEST_ADDR").unwrap()).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let _ = std::io::Read::read(&mut socket, &mut [0u8]);
}

#[cfg(all(test, unix))]
mod modes {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Bytes, files and folder modes all count. A copy that differs goes, and one without a readable
    /// record stays, because nobody knows whose it is.
    #[test]
    fn only_an_unchanged_copy_with_its_record_is_handed_out() {
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let set = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode));
        type Change<'a> = &'a dyn Fn(&Path, &Path);
        let changes: [(&str, Change<'_>, bool, bool); 6] = [
            ("nothing", &|_, _| (), true, true),
            (
                "a byte",
                &|_, copy| fs::write(copy.join("data"), "seeD").unwrap(),
                false,
                false,
            ),
            (
                "a file less",
                &|_, copy| fs::remove_file(copy.join("data")).unwrap(),
                false,
                false,
            ),
            (
                "a folder's mode",
                &|_, copy| set(&copy.join("nested"), 0o700).unwrap(),
                false,
                false,
            ),
            (
                "no record",
                &|key, _| fs::remove_file(key.join(RECEIPT)).unwrap(),
                false,
                true,
            ),
            (
                "a torn record",
                &|key, _| fs::write(key.join(RECEIPT), "{\"generation\":").unwrap(),
                false,
                true,
            ),
        ];
        for (name, change, restored, kept) in changes {
            let home = tempfile::tempdir().unwrap();
            let seed = Claimed::claim(&home.path().join("seed")).unwrap();
            fs::write(seed.path().join("data"), "seed").unwrap();
            fs::create_dir(seed.path().join("nested")).unwrap();
            fs::write(seed.path().join("nested/more"), "more").unwrap();
            set(&seed.path().join("nested"), 0o710).unwrap();
            let slot = lock(home.path(), KEY);
            let seal = slot.stage(&seed, || Ok(())).unwrap().unwrap();
            let key = Area::Resources.path(home.path()).join("prepared").join(KEY);
            let copy = key.join(seal.generation.as_str());
            slot.publish(seal).unwrap();
            change(&key, &copy);
            let mut target = Claimed::claim(&home.path().join("result")).unwrap();
            let answer = slot.restore(&mut target, || Ok(())).unwrap();
            assert_eq!((answer, copy.exists()), (restored, kept), "{name}");
            if restored {
                assert_eq!(mode(&target.path().join("nested")), 0o710);
                let more = fs::read_to_string(target.path().join("nested/more"));
                assert_eq!(more.unwrap(), "more");
            } else {
                let left = fs::read_dir(target.path()).unwrap().count();
                assert_eq!(left, 0, "{name}: bad files reached the borrower");
            }
        }
    }
}
