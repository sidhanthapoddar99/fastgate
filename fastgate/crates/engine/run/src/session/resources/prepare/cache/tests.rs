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
#[ignore]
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
