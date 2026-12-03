//! Many processes on one store at once: publishing in one and looking up in another, two writers
//! with one key, writers and readers together, writers killed at each step of a publication, and
//! opens and resets that race.

use crate::common::procs::{Proc, release, spawn};
use crate::common::roles::{RESUME, ROUNDS, STOP, UNITS, refused_first};
use crate::common::{Unit, folder, hit, look_up, open, segment_files, store_dir};
use fastgate_passes::{Found, Miss};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;

#[test]
fn a_pass_published_in_one_process_is_found_in_another() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let mut writer = spawn(place.path(), "publish", "1,0");
    writer.wait_line("published");
    writer.succeed();
    assert_eq!(
        hit(look_up(&store, &Unit::new(1, 0).key())).record.run,
        "run-1-0"
    );

    Unit::new(2, 0).publish(&store).expect("publish");
    let mut reader = spawn(place.path(), "look-up", "2,0");
    assert_eq!(reader.wait_line("found"), "run-2-0");
    reader.succeed();
}

#[test]
fn two_writers_publishing_one_key_at_once_share_no_file() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let mut writers = vec![
        spawn(place.path(), "publish-at-barrier", "3,first"),
        spawn(place.path(), "publish-at-barrier", "3,second"),
    ];
    release(&mut writers, place.path());
    let names: BTreeSet<String> = writers
        .iter_mut()
        .map(|w| w.wait_line("published"))
        .collect();
    writers.iter_mut().for_each(Proc::succeed);
    assert_eq!(names.len(), 2, "each writer wrote its own segment");
    assert_eq!(
        segment_files(&store),
        names.iter().cloned().collect::<Vec<_>>()
    );
    let inodes: BTreeSet<u64> = names
        .iter()
        .map(|n| {
            std::fs::metadata(folder(&store, "seg").join(n))
                .expect("stat")
                .ino()
        })
        .collect();
    assert_eq!(inodes.len(), 2);
    let run = hit(look_up(&store, &Unit::new(3, 0).key())).record.run;
    assert!(run == "first" || run == "second", "{run}");
}

#[test]
fn writers_and_readers_at_once_never_see_a_wrong_or_refused_pass() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let mut readers: Vec<Proc> = (0..2).map(|_| spawn(place.path(), "reader", "")).collect();
    for reader in &mut readers {
        reader.wait_line("reading");
    }
    let mut writers: Vec<Proc> = (0..6)
        .map(|id| spawn(place.path(), "writer", &id.to_string()))
        .collect();
    for writer in &mut writers {
        writer.wait_line("wrote");
        writer.succeed();
    }
    std::fs::write(place.path().join(STOP), "").expect("stop");
    for reader in &mut readers {
        reader.wait_line("checked");
        reader.succeed();
    }
    assert_eq!(segment_files(&store).len() as u64, 6 * ROUNDS);
    let view = store.segments().expect("view");
    assert!(view.skipped().is_empty());
    for n in 0..UNITS {
        let unit = Unit::new(n, 0);
        match view.pass_at(&unit.key(), 3_000).expect("look-up") {
            Found::Pass(found) => {
                assert!(!refused_first(n) && n % 6 != 4, "unit {n}");
                assert_eq!(found.record, unit.record);
            }
            Found::Miss(Miss::Refused) => assert!(n % 6 >= 4, "unit {n}"),
            Found::Miss(other) => panic!("unit {n}: {other}"),
        }
        assert!(store.attempts(&unit.weak).expect("read").is_resolved());
    }
    let temporary = std::fs::read_dir(folder(&store, "seg"))
        .expect("list")
        .filter(|e| {
            e.as_ref()
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        })
        .count();
    assert_eq!(temporary, 0, "every writer finished its files");
}

#[test]
fn a_writer_killed_at_each_step_leaves_a_store_that_reads_clean() {
    for (step, visible) in [
        ("Written", false),
        ("Flushed", false),
        ("Renamed", true),
        ("Durable", true),
    ] {
        let place = crate::common::temp();
        let store = open(&store_dir(place.path()));
        let mut writer = spawn(place.path(), "stop-at", &format!("{step},4"));
        writer.wait_line(&format!("at {step}"));
        writer.kill();

        let view = store.segments().expect("the store opens after the kill");
        assert!(view.skipped().is_empty(), "{step}: {:?}", view.skipped());
        assert_eq!(view.len(), usize::from(visible), "{step}");
        let unit = Unit::new(4, 0);
        let expected = if visible {
            Miss::Unresolved
        } else {
            Miss::Absent
        };
        assert_eq!(
            view.pass_at(&unit.key(), 3_000).expect("look-up"),
            Found::Miss(expected),
            "{step}"
        );
        let other = Unit::new(5, 0);
        other.publish(&store).expect("a later writer publishes");
        hit(look_up(&store, &other.key()));
    }
}

#[test]
fn a_writer_without_an_attempt_cannot_publish_a_pass() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let mut writer = spawn(place.path(), "try-unmanaged-publish", "Renamed,7");
    let notice = writer.wait_line("publication ");
    if notice.starts_with("reached") {
        writer.kill();
    } else {
        writer.succeed();
    }
    let unit = Unit::new(7, 0);
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Absent));
    assert!(segment_files(&store).is_empty());
    assert_eq!(notice, "rejected FG5022");
}

#[test]
fn a_killed_attempt_leaves_its_recipe_unresolved() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(6, 0);
    unit.publish(&store).expect("publish");
    let mut attempt = spawn(place.path(), "begin", "6");
    attempt.wait_line("begun");
    attempt.kill();
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Unresolved));
}

#[test]
fn processes_opening_a_new_store_at_once_agree_on_its_generation() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let mut openers: Vec<Proc> = (0..6)
        .map(|_| spawn(place.path(), "open-at-barrier", ""))
        .collect();
    release(&mut openers, place.path());
    for opener in &mut openers {
        assert_eq!(opener.wait_line("generation"), "1");
        opener.succeed();
    }
    let generations: Vec<_> = std::fs::read_dir(&dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
        .filter(|name| name.starts_with("gen-"))
        .collect();
    assert_eq!(generations, vec!["gen-1"]);
}

#[test]
fn resets_racing_in_many_processes_each_raise_the_pointer() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    open(&dir);
    let mut resets: Vec<Proc> = (0..5)
        .map(|_| spawn(place.path(), "reset-at-barrier", ""))
        .collect();
    release(&mut resets, place.path());
    let mut numbers: Vec<u64> = resets
        .iter_mut()
        .map(|r| r.wait_line("reset").parse().expect("a number"))
        .collect();
    resets.iter_mut().for_each(Proc::succeed);
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        vec![2, 3, 4, 5, 6],
        "each reset made its own generation"
    );
    assert_eq!(open(&dir).generation(), 6, "the pointer names the highest");
}

#[test]
fn a_writer_in_another_process_paused_across_a_reset_is_never_found() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let mut writer = spawn(place.path(), "paused-writer", "7");
    assert_eq!(writer.wait_line("opened"), "1");
    open(&dir).reset().expect("reset");
    std::fs::write(place.path().join(RESUME), "").expect("resume");
    writer.wait_line("published");
    writer.succeed();
    assert_eq!(
        std::fs::read_dir(dir.join("gen-1").join("seg"))
            .expect("list")
            .count(),
        2
    );
    let fresh = open(&dir);
    assert_eq!(fresh.generation(), 2);
    assert_eq!(
        look_up(&fresh, &Unit::new(7, 0).key()),
        Found::Miss(Miss::Absent)
    );
}
