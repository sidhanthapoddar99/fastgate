use super::*;
use fastgate_tree::{Kind, Name, RawEntry};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
fn fresh_and_imported_directory_listings_join_by_portable_entries() {
    let name = Name::new(b"module.rs").unwrap();
    let mut fresh = Object::new(Kind::Directory);
    fresh.listing = Some(
        Listing::native(vec![RawEntry {
            name: name.clone(),
            kind: Kind::Regular,
            ino: 8,
            offset: 17,
        }])
        .unwrap(),
    );
    let mut imported = Object::new(Kind::Directory);
    imported.listing = Some(Listing::new(vec![(name.clone(), Kind::Regular)]).unwrap());
    let mut held = Answer::present(fresh);
    let original = held.clone();

    assert!(join_answer(&mut held, &Answer::present(imported.clone())).is_some());
    assert_eq!(held, original);

    imported.listing = Some(Listing::new(vec![(name, Kind::Directory)]).unwrap());
    assert!(join_answer(&mut held, &Answer::present(imported)).is_none());
}

#[test]
fn an_imported_absent_name_spans_the_run_under_its_settled_directory() {
    let scratch = PathBuf::from(env!("FG_TEST_RUNTIME"));
    std::fs::create_dir_all(&scratch).unwrap();
    let directory = tempfile::tempdir_in(scratch).unwrap();
    let root = fastgate_answer::Root::pin(directory.path()).unwrap();
    let stamp = root.stat(Path::new("")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let start = loop {
        let start = RunStart::now().unwrap();
        if start.settled_before(&stamp) {
            break start;
        }
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    };

    let absent = Label::new(fastgate_tree::Root::Checkout, b"missing-module").unwrap();
    let parent = Label::new(fastgate_tree::Root::Checkout, b"").unwrap();
    let answer = Answer::present(Object::new(Kind::Directory));
    let mut fresh = fastgate_tree::ShapeBuilder::new();
    fresh.ask(&parent, Ask::ENTER).unwrap();
    let fresh = Answers {
        shape: fresh.finish().unwrap(),
        answers: vec![answer.clone()],
        stamps: vec![Some(stamp)],
        lane: Lane::StrictCertified,
    };
    let mut shape = fastgate_tree::ShapeBuilder::new();
    shape.ask(&absent, Ask::EXISTS).unwrap();
    let shape = shape.finish().unwrap();
    let mut imported = CheckedInputs {
        shape,
        answers: vec![answer, Answer::Absent],
        stamps: vec![Some(stamp), None],
        checkout_bound: false,
        lane: Lane::StrictCertified,
        checkout: fastgate_tree::Digest::of(b"checkout"),
        proof: None,
    };

    let combined = combine(&fresh, std::slice::from_ref(&imported), start).unwrap();
    let id = combined.shape.find(&absent).unwrap();
    assert_eq!(combined.answers[id.index()], Answer::Absent);

    imported.stamps[0] = None;
    assert!(combine(&fresh, &[imported], start).is_err());
}
