//! Answers: what X binds, what it refuses, and the portable and raw projections.

use crate::common::{checkout, full_x, label, listing, object, present, shape};
use fastgate_tree::{
    Answer, Ask, Digest, Errno, Error, Facts, FileSystemKind, Fold, Kind, Listing, Meta, Object,
    Projection, RawEntry, RawMeta, Root, Shape, Time,
};
use std::collections::BTreeMap;

const EACCES: i32 = 13;
const ENOTDIR: i32 = 20;

/// X for `q` with `file` answered by `answer` and every other label present.
fn x_with(q: &Shape, file: &str, answer: &Answer) -> fastgate_tree::Result<Digest> {
    let target = q.find(&checkout(file)).expect("asked");
    let mut fold = Fold::portable(q);
    for id in q.labels() {
        let given = if id == target {
            answer.clone()
        } else {
            present(q, id, 1)
        };
        fold.answer(id, &given)?;
    }
    fold.root(&Facts::new())
}

#[test]
fn an_added_ask_bit_changes_x() {
    let read = shape(&[(checkout("a.rs"), Ask::READ)]);
    let read_exists = shape(&[(checkout("a.rs"), Ask::READ | Ask::EXISTS)]);
    let stat = shape(&[(checkout("a.rs"), Ask::STAT)]);
    let file = Answer::present(object(Ask::READ, Kind::Regular, 7));
    let xs = [&read, &read_exists, &stat].map(|q| x_with(q, "a.rs", &file).unwrap());
    assert_ne!(xs[0], xs[1]);
    assert_ne!(xs[0], xs[2]);
    assert_ne!(xs[1], xs[2]);
}

fn filesystem_x(magic: u64, flags: u64) -> Digest {
    let q = shape(&[(checkout("Cargo.lock"), Ask::FILESYSTEM_KIND)]);
    let file = Answer::present(Object {
        filesystem_kind: Some(FileSystemKind { magic, flags }),
        ..Object::new(Kind::Regular)
    });
    x_with(&q, "Cargo.lock", &file).unwrap()
}

#[test]
fn a_different_filesystem_type_changes_x() {
    assert_ne!(filesystem_x(0xef53, 0x1020), filesystem_x(0x6969, 0x1020));
}

#[test]
fn different_mount_flags_change_x() {
    assert_ne!(filesystem_x(0xef53, 0x1020), filesystem_x(0xef53, 0x1021));
}

#[test]
fn only_a_filesystem_kind_question_requires_mount_fields() {
    let q = shape(&[(checkout("Cargo.lock"), Ask::FILESYSTEM_KIND)]);
    let mut file = Object::new(Kind::Regular);
    assert!(matches!(
        x_with(&q, "Cargo.lock", &Answer::present(file.clone())),
        Err(Error::AnswerMismatch {
            field: "filesystem kind",
            ..
        })
    ));
    file.filesystem_kind = Some(FileSystemKind {
        magic: 0xef53,
        flags: 0x1020,
    });
    let q = shape(&[(checkout("Cargo.lock"), Ask::EXISTS)]);
    assert!(matches!(
        x_with(&q, "Cargo.lock", &Answer::present(file)),
        Err(Error::AnswerMismatch {
            field: "filesystem kind",
            ..
        })
    ));
}

#[test]
fn a_controlling_terminal_question_requires_the_device_identity() {
    let ask = Ask::CONTROLLING_TERMINAL_DEVICE;
    assert_eq!(Ask::from_bits(ask.bits()), Ok(ask));
    let q = shape(&[(checkout("device"), ask)]);
    let meta = Meta {
        mode: 0o666,
        uid: 0,
        gid: 0,
    };
    let generic_device = Answer::present(Object {
        meta: Some(meta),
        ..Object::new(Kind::CharDevice)
    });
    assert!(matches!(
        x_with(&q, "device", &generic_device),
        Err(Error::AnswerMismatch {
            field: "controlling terminal device",
            ..
        })
    ));
    assert!(x_with(&q, "device", &Answer::Absent).is_err());
    let selector = Object {
        controlling_terminal_device: true,
        character_device: Some((5, 0)),
        meta: Some(meta),
        ..Object::new(Kind::CharDevice)
    };
    let x = x_with(&q, "device", &Answer::present(selector.clone())).unwrap();
    let other = Answer::present(Object {
        character_device: Some((1, 3)),
        ..selector.clone()
    });
    assert!(x_with(&q, "device", &other).is_err());
    let changed_mode = Answer::present(Object {
        meta: Some(Meta {
            mode: 0o660,
            ..meta
        }),
        ..selector
    });
    assert_ne!(x_with(&q, "device", &changed_mode).unwrap(), x);
}

#[test]
fn absent_and_two_denials_give_three_digests() {
    let q = shape(&[(checkout("a/b.rs"), Ask::READ)]);
    let answers = [
        Answer::Absent,
        Answer::denied(EACCES).unwrap(),
        Answer::denied(ENOTDIR).unwrap(),
    ];
    let xs: Vec<_> = answers
        .iter()
        .map(|a| x_with(&q, "a/b.rs", a).unwrap())
        .collect();
    assert_ne!(xs[0], xs[1]);
    assert_ne!(xs[0], xs[2]);
    assert_ne!(xs[1], xs[2]);
    assert_eq!(
        Errno::new(2),
        Err(Error::BadField("errno")),
        "ENOENT is Absent"
    );
    assert!(Errno::new(0).is_err() && Errno::new(4096).is_err() && Errno::new(-1).is_err());
}

#[test]
fn the_same_answers_give_the_same_x_and_changed_bytes_another() {
    let q = shape(&[
        (checkout("src/a.rs"), Ask::READ),
        (checkout("src"), Ask::LIST),
    ]);
    assert_eq!(full_x(&q, 1), full_x(&q, 1));
    assert_ne!(full_x(&q, 1), full_x(&q, 2));
}

/// The answer `change` makes of a fitting answer to an exec, and whether X refuses it.
fn refused(change: impl FnOnce(&mut Object)) -> bool {
    let q = shape(&[(checkout("run.sh"), Ask::EXEC)]);
    let mut object = object(Ask::EXEC, Kind::Regular, 1);
    change(&mut object);
    let x = x_with(&q, "run.sh", &Answer::present(object));
    matches!(x, Err(Error::AnswerMismatch { .. }))
}

#[test]
fn an_answer_that_lacks_a_field_its_question_asks_for_is_refused() {
    assert!(!refused(|_| ()), "the fitting answer");
    assert!(refused(|o| o.content = None), "no content");
    assert!(refused(|o| o.exec = None), "no exec bits");
    assert!(refused(|o| o.meta = None), "no mode or owner");
}

#[test]
fn an_answer_with_an_unasked_or_impossible_field_is_refused() {
    assert!(refused(|o| o.link = Some(b"x".to_vec())), "an unasked link");
    let setuid = Meta {
        mode: 0o4755,
        uid: 0,
        gid: 0,
    };
    assert!(refused(|o| o.meta = Some(setuid)), "a set-id executable");
    assert!(refused(|o| o.exec = Some(0o200)), "exec bits beyond 0o111");
    assert!(
        refused(|o| o.listing = Some(listing(1))),
        "a listing of a file"
    );
}

/// A symbolic link binds its target whatever was asked of it, so retargeting a link changes X
/// even where the walk recorded no LINK on it.
#[test]
fn a_symlink_binds_its_target_whatever_was_asked() {
    let cases = [
        ("a", Ask::READ, "a"),
        ("a", Ask::EXISTS, "a"),
        ("a", Ask::EXEC, "a"),
        ("a", Ask::LIST, "a"),
        ("a/b", Ask::READ, "a"),
    ];
    for (asked, ask, link) in cases {
        let q = shape(&[(checkout(asked), ask)]);
        let id = q.find(&checkout(link)).unwrap();
        let x = |target: Option<&[u8]>| {
            let mut object = object(q.ask(id), Kind::Symlink, 1);
            object.link = target.map(<[u8]>::to_vec);
            x_with(&q, link, &Answer::present(object))
        };
        let at = format!("{link} asked {:?}", q.ask(id));
        assert_ne!(x(Some(b"one")).unwrap(), x(Some(b"two")).unwrap(), "{at}");
        let missing = x(None);
        let field =
            matches!(missing, Err(Error::AnswerMismatch { field, .. }) if field == "link target");
        assert!(field, "{at}: a link with no target is refused");
    }
}

#[test]
fn a_changed_kind_is_a_different_answer_not_an_error() {
    let q = shape(&[(checkout("a.rs"), Ask::READ)]);
    let file = x_with(
        &q,
        "a.rs",
        &Answer::present(object(Ask::READ, Kind::Regular, 1)),
    );
    let dir = x_with(
        &q,
        "a.rs",
        &Answer::present(object(Ask::READ, Kind::Directory, 1)),
    );
    assert_ne!(file.unwrap(), dir.unwrap());
}

#[test]
fn nothing_under_an_absent_directory_needs_an_answer() {
    let q = shape(&[(checkout("a/b.rs"), Ask::READ)]);
    let a = q.find(&checkout("a")).unwrap();
    let b = q.find(&checkout("a/b.rs")).unwrap();
    let root = q.find(&checkout("")).unwrap();
    let mut fold = Fold::portable(&q);
    fold.answer(root, &present(&q, root, 0)).unwrap();
    fold.answer(a, &Answer::Absent).unwrap();
    assert!(fold.root(&Facts::new()).is_ok(), "b is not hashed");
    fold.answer(a, &present(&q, a, 0)).unwrap();
    assert_eq!(
        fold.root(&Facts::new()),
        Err(Error::MissingAnswer("checkout/a/b.rs".into()))
    );
    fold.answer(b, &present(&q, b, 0)).unwrap();
    assert!(fold.root(&Facts::new()).is_ok());
}

/// Every label of `q` answered with `raw` metadata and a listing in `order`, folded under
/// `projection` with the checkout at `place`.
fn x_for(q: &Shape, projection: Projection, raw: RawMeta, order: &[&str], place: &str) -> Digest {
    let mut fold = match projection {
        Projection::Portable => Fold::portable(q),
        Projection::Raw => Fold::raw(q, &BTreeMap::from([(Root::Checkout, place.into())])).unwrap(),
    };
    let entries = order.iter().map(|n| RawEntry {
        name: crate::common::name(n),
        kind: Kind::Regular,
        ino: raw.ino,
        offset: 0,
    });
    let listing = Listing::native(entries.collect()).unwrap();
    for id in q.labels() {
        let Answer::Present(mut object) = present(q, id, 1) else {
            unreachable!()
        };
        object.raw = Some(raw);
        if object.listing.is_some() {
            object.listing = Some(listing.clone());
        }
        fold.answer(id, &Answer::Present(object)).unwrap();
    }
    fold.root(&Facts::new()).unwrap()
}

#[test]
fn the_portable_projection_drops_paths_inodes_times_and_order_and_raw_keeps_them() {
    let q = shape(&[
        (checkout("src/a.rs"), Ask::READ),
        (checkout("src"), Ask::LIST),
    ]);
    let base = RawMeta {
        ino: 10,
        mtime: Time { sec: 100, nsec: 0 },
        ..RawMeta::default()
    };
    let moved = RawMeta { ino: 11, ..base };
    let touched = RawMeta {
        mtime: Time { sec: 101, nsec: 0 },
        ..base
    };
    let variants = [
        (base, ["a.rs", "b.rs"], "/w/one"),
        (base, ["a.rs", "b.rs"], "/w/two"),
        (moved, ["a.rs", "b.rs"], "/w/one"),
        (touched, ["a.rs", "b.rs"], "/w/one"),
        (base, ["b.rs", "a.rs"], "/w/one"),
    ];
    let x = |p, (raw, order, place): (RawMeta, [&str; 2], &str)| x_for(&q, p, raw, &order, place);
    let portable: Vec<_> = variants
        .iter()
        .map(|v| x(Projection::Portable, *v))
        .collect();
    assert!(
        portable.iter().all(|d| *d == portable[0]),
        "portable X ignores them all"
    );
    let raw: Vec<_> = variants.iter().map(|v| x(Projection::Raw, *v)).collect();
    for (i, a) in raw.iter().enumerate() {
        assert!(
            raw[i + 1..].iter().all(|b| a != b),
            "raw X binds each of them"
        );
    }
    assert_ne!(portable[0], raw[0], "the projection is part of X");
}

#[test]
fn the_raw_projection_refuses_what_it_cannot_bind() {
    let q = shape(&[(checkout("src"), Ask::LIST)]);
    let host = BTreeMap::from([(Root::Host, b"/".to_vec())]);
    assert!(matches!(Fold::raw(&q, &host), Err(Error::Places(_))));
    let relative = BTreeMap::from([(Root::Checkout, b"w/one".to_vec())]);
    assert!(matches!(Fold::raw(&q, &relative), Err(Error::Places(_))));
    let places = BTreeMap::from([(Root::Checkout, b"/w/one".to_vec())]);
    let mut fold = Fold::raw(&q, &places).unwrap();
    let src = q.find(&checkout("src")).unwrap();
    let mut dir = object(Ask::LIST, Kind::Directory, 1);
    dir.raw = None;
    let missing_raw = fold.answer(src, &Answer::present(dir.clone()));
    assert!(matches!(
        missing_raw,
        Err(Error::AnswerMismatch {
            field: "raw metadata",
            ..
        })
    ));
    dir.raw = Some(RawMeta::default());
    dir.listing = Some(Listing::new(listing(1).entries().to_vec()).unwrap());
    let unordered = fold.answer(src, &Answer::present(dir));
    assert!(matches!(
        unordered,
        Err(Error::AnswerMismatch {
            field: "native listing order",
            ..
        })
    ));
    assert_eq!(label(Root::Checkout, "src").to_string(), "checkout/src");
}
