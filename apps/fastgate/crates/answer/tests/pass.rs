use crate::common::Tree;
use fastgate_answer::{Refused, stat_pass};
use rustix::io::Errno;
use std::{fs, path::PathBuf, time::Instant};

/// Present files spread over folders the way a checkout's inputs are, plus absent names.
fn synthetic(tree: &Tree, present: usize, absent: usize) -> Vec<PathBuf> {
    let mut labels = Vec::with_capacity(present + absent);
    for folder in 0..present.div_ceil(200) {
        let dir = format!("src/m{folder:03}");
        fs::create_dir_all(tree.path(&dir)).unwrap();
        labels.push(PathBuf::from(&dir));
    }
    for index in 0..present {
        let label = format!("src/m{:03}/f{index}.rs", index / 200);
        fs::write(tree.path(&label), index.to_le_bytes()).unwrap();
        labels.push(label.into());
    }
    for index in 0..absent {
        labels.push(format!("src/m{:03}/missing{index}.ts", index % 50).into());
    }
    labels
}

#[test]
fn a_stat_pass_on_eight_threads_equals_one_thread() {
    let tree = Tree::new();
    let labels = synthetic(&tree, 20_000, 0);
    let serial = stat_pass(&tree.root, &labels, 1);
    let parallel = stat_pass(&tree.root, &labels, 8);
    assert_eq!(serial.len(), labels.len());
    assert!(serial.iter().all(Result::is_ok));
    assert_eq!(serial, parallel);
}

#[test]
fn a_stat_pass_keeps_each_refusal_in_its_place() {
    let tree = Tree::new();
    tree.write("a", b"x");
    let labels = ["a", "gone", ".env.local", "../a", "a"];
    let stamps = stat_pass(&tree.root, &labels, 3);
    assert!(stamps[0].is_ok());
    assert_eq!(stamps[1], Err(Refused::Errno(Errno::NOENT)));
    assert_eq!(stamps[2], Err(Refused::Forbidden));
    assert_eq!(stamps[3], Err(Refused::NotALabel));
    assert_eq!(stamps[4], stamps[0]);
    assert!(stat_pass::<&str>(&tree.root, &[], 8).is_empty());
}

/// The acceptance measure: 20,421 synthetic paths, 8,815 present and 11,606 absent, the shape of
/// Studio's eight units. It prints the times and asserts only that the passes agree.
#[test]
fn a_stat_pass_over_studio_sized_inputs_is_measured() {
    let tree = Tree::new();
    let mut labels = synthetic(&tree, 8_815, 11_606);
    labels.truncate(20_421);
    let warm = stat_pass(&tree.root, &labels, 8);
    let mut timings = Vec::new();
    for threads in [1, 8] {
        let start = Instant::now();
        let stamps = stat_pass(&tree.root, &labels, threads);
        timings.push((threads, start.elapsed()));
        assert_eq!(stamps, warm);
    }
    eprintln!(
        "stat pass over {} labels on {}: {timings:?}",
        labels.len(),
        tree.root
            .file_system()
            .name()
            .unwrap_or("an unknown file system"),
    );
}
