use super::*;
use fast_gate_process::process::scope::name::component;
use std::time::Duration;

fn fixture(root: &Path, path: &str, bytes: u64) {
    let dir = root.join(path);
    fs::create_dir_all(&dir).expect("cgroup directory");
    fs::write(dir.join("memory.current"), bytes.to_string()).expect("memory counter");
}

#[test]
fn outside_totals_exclude_grants_and_never_count_a_child_twice() {
    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    let grant = component('q', "grant");
    fixture(root, "user.slice", 1_400);
    fixture(root, "user.slice/editor.service", 300);
    fixture(root, "user.slice/editor.service/child", 100);
    fixture(root, &format!("user.slice/user-{grant}.slice"), 900);
    fixture(root, "other.slice/server.scope", 200);
    let (largest, complete) = read_at(root, Instant::now() + Duration::from_secs(1));
    assert!(complete);
    assert_eq!(
        largest,
        [
            OutsideMemory {
                cgroup: "/user.slice/editor.service".into(),
                memory_current: 300
            },
            OutsideMemory {
                cgroup: "/other.slice/server.scope".into(),
                memory_current: 200
            },
        ]
    );
}

#[test]
fn an_expired_walk_or_unreadable_counter_marks_the_result_partial() {
    let tree = tempfile::tempdir().unwrap();
    let (largest, complete) = read_at(tree.path(), Instant::now());
    assert!(!complete);
    assert!(largest.is_empty());
    fixture(tree.path(), "other.scope", 200);
    fs::write(tree.path().join("other.scope/memory.current"), "broken").unwrap();
    let (largest, complete) = read_at(tree.path(), Instant::now() + Duration::from_secs(1));
    assert!(!complete);
    assert!(largest.is_empty());
}
