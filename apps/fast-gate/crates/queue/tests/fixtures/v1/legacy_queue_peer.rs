// Compile this fixture against the pinned format-1 queue library.
use fast_gate_queue::machine::Machine;
use fast_gate_queue::{
    Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use std::path::{Path, PathBuf};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().expect("fixture mode");
    let root = PathBuf::from(args.next().expect("private queue"));
    let store = Store::at(&root).expect("open legacy queue");
    match mode.to_str() {
        Some("prune") => {
            std::fs::write(store.root().join("pruned"), b"").expect("make prune due");
            store.cleanup();
        }
        Some("hold") | Some("contest") => {
            let id = args.next().expect("run identifier");
            let ready = PathBuf::from(args.next().expect("ready marker"));
            if mode == "contest" {
                contest(store, &root, &id.to_string_lossy(), &ready);
            } else {
                hold(store, &id.to_string_lossy(), &ready);
            }
        }
        _ => panic!("unknown fixture mode"),
    }
}

fn admit(store: Store, id: &str, ready: &Path) -> Result<fast_gate_queue::Lease, String> {
    let mut q = Queue::new(
        store,
        Limits::from_config(&Default::default()).expect("limits"),
    );
    q.scopes = false;
    q.probe = Probe::Fixed(Machine::fixed(16, 32 << 30, 32 << 30));
    let req = Request {
        run: RunId::new(id).expect("fixture run ID"),
        project: "fixture".into(),
        worktree: ready.parent().expect("private project").to_path_buf(),
        target: "fixture".into(),
        class: Class::Edit,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 256 << 20,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
    };
    q.admit(req, Wait::No, &mut |_| {}).map_err(|d| d.cause)
}

fn hold(store: Store, id: &str, ready: &Path) {
    let lease = admit(store, id, ready).expect("legacy grant");
    std::fs::write(ready, b"granted").expect("ready");
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).expect("hold until EOF");
    drop(lease);
}

fn contest(store: Store, root: &Path, id: &str, ready: &Path) {
    use std::fs::{File, TryLockError};

    let lock = File::options()
        .write(true)
        .open(root.join("admit.lock"))
        .expect("admission lock");
    assert!(matches!(lock.try_lock(), Err(TryLockError::WouldBlock)));
    std::fs::write(ready, b"shared lock held").expect("notify the activator");
    let cause = admit(store, id, ready).expect_err("legacy admission must lose to the fence");
    assert!(cause.contains("job-queue-v2-upgrade-required"), "{cause}");
}
