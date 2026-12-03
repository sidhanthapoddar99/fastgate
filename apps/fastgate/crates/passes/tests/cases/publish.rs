//! Publishing and looking up in one process: what a segment holds, what a pass must agree with,
//! and that a look-up writes nothing.

use crate::common::{Unit, folder, hit, key, look_up, open, segment_files, snapshot, store_dir};
use fastgate_home::{Area, CacheShare, Home, Located, ProjectId, Source};
use fastgate_passes::{Batch, Checkout, Found, Miss, Step, Store};
use fastgate_segment::SealBuilder;
use std::time::Duration;

#[test]
fn a_published_pass_is_found_with_its_question_tree_and_coverage() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(1, 0);
    let published = unit.publish(&store).expect("publish").expect("written");
    assert_eq!(segment_files(&store), vec![published.name.clone()]);
    assert!(
        published.bytes > 0 && published.records >= 4,
        "{published:?}"
    );

    let view = store.segments().expect("view");
    let found = hit(view.pass_at(&unit.key(), 3_000).expect("look-up"));
    assert_eq!(found.record, unit.record);
    assert_eq!(found.segment, published.id);
    let tree = view
        .shape(&unit.shape.digest())
        .expect("the tree is in the segment");
    assert_eq!(tree.digest(), unit.shape.digest());
    assert_eq!(tree.label_count(), unit.shape.label_count());
    let coverage = view.coverage(&unit.record.coverage).expect("read");
    assert_eq!(coverage, Some(unit.coverage.clone()));
    assert_eq!(
        view.candidates(&unit.weak).expect("read"),
        vec![unit.shape.digest()]
    );
}

#[test]
fn a_tree_stored_without_a_pass_is_a_candidate_and_no_pass() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(2, 0);
    let mut batch = Batch::new();
    batch.shape(&unit.weak, &unit.shape).expect("shape");
    store
        .publish(&batch, &[])
        .expect("publish")
        .expect("written");
    let view = store.segments().expect("view");
    assert_eq!(
        view.candidates(&unit.weak).expect("read"),
        vec![unit.shape.digest()]
    );
    assert_eq!(
        view.pass_at(&unit.key(), 3_000).expect("read"),
        Found::Miss(Miss::Absent)
    );
}

#[test]
fn a_recipes_newest_trees_come_first_and_at_most_64() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let weak = Unit::new(0, 0).weak;
    let trees: Vec<_> = (100..180).map(crate::common::shape).collect();
    for part in [&trees[..40], &trees[40..]] {
        let mut batch = Batch::new();
        for tree in part {
            batch.shape(&weak, tree).expect("shape");
        }
        store.publish(&batch, &[]).expect("publish");
        crate::common::next_millisecond();
    }
    let found = store
        .segments()
        .expect("view")
        .candidates(&weak)
        .expect("read");
    let newest_first: Vec<_> = trees.iter().rev().take(64).map(|t| t.digest()).collect();
    assert_eq!(found, newest_first);
}

#[test]
fn the_segment_published_last_supplies_the_newest_candidate() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(20, 0);
    let other_shape = crate::common::shape(21);
    let mut other = Batch::new();
    other.shape(&unit.weak, &other_shape).expect("shape");
    let mut publish_other_first = |step| {
        if step == Step::Flushed {
            crate::common::next_millisecond();
            store
                .publish(&other, &[])
                .expect("publish while the first writer waits");
            crate::common::next_millisecond();
        }
    };
    let attempt = store.begin(&unit.weak).expect("begin");
    store
        .publish_stepped(&unit.batch(), &[&attempt], &mut publish_other_first)
        .expect("publish last");
    attempt.end().expect("end");

    let view = store.segments().expect("view");
    let trees = view.candidates(&unit.weak).expect("candidates");
    assert_eq!(trees, vec![unit.shape.digest(), other_shape.digest()]);
}

#[test]
fn a_pass_whose_parts_disagree_is_not_stored() {
    let unit = Unit::new(3, 0);
    let other = Unit::new(4, 0);
    let mut batch = Batch::new();
    let wrong_tree = batch.pass(unit.record.clone(), &other.shape, &unit.coverage);
    let mut wrong_cover = unit.record.clone();
    wrong_cover.coverage = other.coverage.digest();
    let wrong_cover = batch.pass(wrong_cover, &unit.shape, &unit.coverage);
    let mut stat_only = unit.coverage.clone();
    let check = fastgate_tree::Check::new("rustfmt", "check", "lint").expect("check");
    stat_only
        .cover(&check, crate::common::label("Cargo.toml"))
        .expect("cover");
    let mut unread = unit.record.clone();
    unread.coverage = stat_only.digest();
    let unread = batch.pass(unread, &unit.shape, &stat_only);
    for refused in [wrong_tree, wrong_cover] {
        assert_eq!(refused.expect_err("refused").code.id, "FG5022");
    }
    let unread = unread.expect_err("a coverage label the run did not read is refused");
    assert_eq!(unread.code.id, "FG5022");
    assert!(batch.is_empty());
}

#[test]
fn a_pass_whose_key_is_not_this_homes_is_not_stored_and_nothing_is_written() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let mut unit = Unit::new(5, 0);
    unit.record.key = Unit::new(6, 0).key();
    let mut batch = Batch::new();
    batch
        .pass(unit.record.clone(), &unit.shape, &unit.coverage)
        .expect("the batch cannot check the key");
    let attempt = store.begin(&unit.weak).expect("begin");
    let refused = store
        .publish(&batch, &[&attempt])
        .expect_err("the key is checked before writing");
    assert_eq!(refused.code.id, "FG5022");
    assert!(refused.cause.contains("this home's key"));
    attempt.end().expect("end without storing a pass");
    assert!(segment_files(&store).is_empty());
    let left = std::fs::read_dir(folder(&store, "seg"))
        .expect("list")
        .count();
    assert_eq!(left, 1, "only the tag is left");
}

#[test]
fn a_batch_rejects_partial_and_foreign_attempts_before_writing() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    let another_handle = open(&dir);
    let (one, two) = (Unit::new(30, 0), Unit::new(31, 0));
    let mut batch = one.batch();
    two.add_to(&mut batch);
    let first = store.begin(&one.weak).expect("first attempt");
    let foreign = another_handle.begin(&two.weak).expect("foreign attempt");
    let seg = folder(&store, "seg");
    let before = snapshot(&seg);

    let partial = store
        .publish(&batch, &[&first])
        .expect_err("missing an attempt");
    assert!(partial.cause.contains("no active attempt"));
    let bad = store
        .publish(&batch, &[&first, &foreign])
        .expect_err("foreign attempt");
    assert!(bad.cause.contains("different store handle"));
    assert_eq!(snapshot(&seg), before);
    foreign.end().expect("end without storing a pass");

    let second = store.begin(&two.weak).expect("second attempt");
    store
        .publish(&batch, &[&first, &second])
        .expect("publish both passes");
    first.end().expect("end first attempt");
    second.end().expect("end second attempt");
    assert_eq!(segment_files(&store).len(), 1);
    hit(look_up(&store, &one.key()));
    hit(look_up(&store, &two.key()));
}

#[test]
fn an_empty_batch_writes_nothing() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    assert_eq!(store.publish(&Batch::new(), &[]).expect("publish"), None);
    assert!(segment_files(&store).is_empty());
}

#[test]
fn a_pass_older_than_the_keep_time_is_not_believed() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path())).keeping(Duration::from_millis(500));
    let unit = Unit::new(7, 0);
    unit.publish(&store).expect("publish");
    let view = store.segments().expect("view");
    let finished = unit.record.finished_ms;
    hit(view.pass_at(&unit.key(), finished + 500).expect("read"));
    let late = view.pass_at(&unit.key(), finished + 501).expect("read");
    assert_eq!(late, Found::Miss(Miss::Expired));
}

#[test]
fn the_tags_mark_the_segments_and_the_seals_and_never_the_marks() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    for (name, tagged) in [
        ("seg", true),
        ("seals", true),
        ("refused", false),
        ("quarantine", false),
        ("pending", false),
    ] {
        let tag = folder(&store, name).join("CACHEDIR.TAG");
        assert_eq!(tag.exists(), tagged, "{name}");
        if tagged {
            let body = std::fs::read(&tag).expect("tag");
            assert!(body.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55"));
        }
    }
    assert!(!store.path().join("CACHEDIR.TAG").exists());
}

#[test]
fn a_look_up_and_its_cuts_write_nothing() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let unit = Unit::new(8, 0);
    let checkout = Checkout::of(place.path()).expect("checkout");
    {
        let store = open(&dir);
        unit.publish(&store).expect("publish");
        let seal = SealBuilder::new(&checkout.identity(), b"")
            .finish()
            .expect("seal");
        store.write_seal(&checkout, seal).expect("write the seal");
    }
    let before = snapshot(&dir);
    let store = open(&dir);
    let first = store.cut(&[unit.weak], &[]).expect("cut");
    let view = store.segments().expect("view");
    hit(view.pass_at(&unit.key(), 3_000).expect("look-up"));
    view.candidates(&unit.weak).expect("candidates");
    view.shape(&unit.shape.digest()).expect("shape");
    view.coverage(&unit.record.coverage).expect("coverage");
    store.read_seal(&checkout).expect("seal");
    let second = store.cut(&[unit.weak], &[unit.key()]).expect("cut");
    first
        .admits(&second, &unit.weak, &unit.key())
        .expect("admitted");
    store.bytes().expect("count");
    assert_eq!(snapshot(&dir), before, "a hit wrote under the store");
}

#[test]
fn the_byte_count_adds_every_segment_and_seal() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let tag = std::fs::metadata(folder(&store, "seg").join("CACHEDIR.TAG"))
        .expect("tag")
        .len();
    assert_eq!(store.bytes().expect("count"), 2 * tag);
    let one = Unit::new(9, 0)
        .publish(&store)
        .expect("publish")
        .expect("written");
    let checkout = Checkout::of(place.path()).expect("checkout");
    let seal = SealBuilder::new(&checkout.identity(), b"")
        .finish()
        .expect("seal");
    store.write_seal(&checkout, seal).expect("write seal");
    let seal_size = std::fs::read_dir(folder(&store, "seals"))
        .expect("list")
        .map(|entry| entry.expect("entry"))
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "seal"))
        .expect("seal file")
        .metadata()
        .expect("seal size")
        .len();
    store.reset().expect("reset");
    let fresh = open(store.path());
    let two = Unit::new(10, 0)
        .publish(&fresh)
        .expect("publish")
        .expect("written");
    assert_eq!(
        fresh.bytes().expect("count"),
        4 * tag + one.bytes + two.bytes + seal_size
    );
}

#[test]
fn the_store_is_the_projects_tree_share_and_a_link_there_is_refused() {
    let place = crate::common::temp();
    let located = Located {
        path: place.path().join("home"),
        source: Source::Variable,
    };
    let home = Home::open(&located).expect("home");
    let project = ProjectId::explicit("demo").expect("project");
    let store = Store::open(&home, &project, key()).expect("open");
    let project_cache = Area::Cache.path(home.root()).join(project.folder_name());
    assert_eq!(store.path(), project_cache.join(CacheShare::Tree.name()));
    assert_eq!(store.generation(), 1);
    drop(store);

    std::fs::rename(project_cache.join("tree"), place.path().join("moved")).expect("move");
    std::os::unix::fs::symlink(place.path().join("moved"), project_cache.join("tree"))
        .expect("link");
    let refused = Store::open(&home, &project, key())
        .err()
        .expect("a link is never followed");
    assert!(refused.cause.contains("link"), "{refused}");
}

#[test]
fn a_view_that_found_a_segment_keeps_reading_it_after_it_is_removed() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(11, 0);
    let published = unit.publish(&store).expect("publish").expect("written");
    let view = store.segments().expect("view");
    std::fs::remove_file(folder(&store, "seg").join(&published.name)).expect("remove");
    hit(view.pass_at(&unit.key(), 3_000).expect("look-up"));
    assert_eq!(look_up(&store, &unit.key()), Found::Miss(Miss::Absent));
}
