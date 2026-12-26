//! The index saves work and never decides an answer.

use super::*;
use std::sync::Arc;

#[test]
fn an_unchanged_look_reads_no_file() {
    let fixture = Fixture::new(&["a", "src/b", "src/deep/c"]);
    fixture.write("new", "not yet added");
    later();
    let first = fixture.look();
    assert_eq!(first.hashed(), 4);
    let second = fixture.look();
    assert_eq!(second.hashed(), 0);
    assert_eq!(second.whole(), first.whole());
    assert_eq!(second.again(until()), Ok(()));
    let paths: Vec<_> = second.paths().collect();
    assert_eq!(paths, names(&["a", "new", "src/b", "src/deep/c"]));
}

#[test]
fn a_file_that_is_new_is_read_on_every_look() {
    let fixture = Fixture::new(&["a"]);
    just_written(&fixture.root.join("a"));
    assert_eq!(fixture.look().hashed(), 1);
    assert_eq!(fixture.look().hashed(), 1, "its stamp cannot vouch yet");
    let look = scan::look(&fixture.root, &Default::default(), until());
    let found = look.at("a", None).expect("a file");
    assert!(!found.quiet);
    let wrong = [42; 32];
    let hint = |quiet| Seen {
        quiet,
        digest: wrong,
        ..found
    };
    let digest = |hint| look.at("a", Some(&hint)).expect("a file").digest;
    assert_eq!(digest(hint(false)), found.digest);
    assert_eq!(digest(hint(true)), wrong, "a quiet stamp saves the read");
}

#[test]
fn a_file_that_changes_while_it_is_read_is_read_again() {
    let fixture = Fixture::new(&["a"]);
    let file = fixture.root.join("a");
    let edit = move || fs::write(file, "other").expect("written");
    AFTER_READ.set(Some(Box::new(edit)));
    let look = scan::look(&fixture.root, &Default::default(), until());
    let found = look.at("a", None).expect("a file");
    assert_eq!(found.digest[..], Sha256::digest("other")[..]);
}

#[test]
fn a_damaged_index_is_no_index() {
    let fixture = Fixture::new(&["a", "src/b"]);
    later();
    let whole = fixture.look().whole();
    let index = fs::read_dir(fixture.index()).expect("a folder").next();
    let index = index.expect("an index").expect("read").path();
    let good = fs::read(&index).expect("read");
    let mut bad = good.clone();
    // The digest of a file's content, so only the checksum can tell.
    let at = bad.len() - 60;
    bad[at] ^= 1;
    for (bytes, read) in [(&bad, 2), (&good[..40].into(), 2), (&good, 0)] {
        fs::write(&index, bytes).expect("written");
        let files = fixture.look();
        assert_eq!((files.whole(), files.hashed()), (whole, read));
        fs::write(&index, bytes).expect("written");
    }
}

#[test]
fn the_index_is_private_and_is_written_only_when_much_of_it_is_old() {
    let many: Vec<String> = (0..=STALE).map(|n| format!("f{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let fixture = Fixture::new(&many);
    later();
    fixture.look();
    let index = || {
        let found = fs::read_dir(fixture.index()).expect("a folder").next();
        found.expect("an index").expect("read").path()
    };
    let bytes = || fs::read(index()).expect("an index");
    let first = bytes();
    #[cfg(unix)]
    for path in [fixture.index(), index()] {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).expect("there").permissions().mode();
        assert_eq!(mode & 0o077, 0);
    }
    sleep(Duration::from_millis(10));
    fixture.write("f1", "x");
    assert_eq!(fixture.look().hashed(), 1);
    if cfg!(unix) {
        assert_eq!(bytes(), first, "one file is cheaper to read again");
    }
    for path in &many {
        fixture.write(path, "y");
    }
    fixture.look();
    assert_ne!(bytes(), first);
}

/// A look that found a move counts the rows that the index on disk lacks, also those of the look
/// before it, and writes the index once they are many.
#[test]
fn a_moved_look_rewrites_the_index_once_enough_rows_are_stale() {
    let paths: Vec<String> = (0..130).map(|n| format!("f{n:03}")).collect();
    let fixture = Fixture::new(&paths.iter().map(String::as_str).collect::<Vec<_>>());
    later();
    let first = fixture.look();
    let edit = |paths: &[String]| paths.iter().for_each(|path| fixture.write(path, "edited"));
    edit(&paths[..60]);
    let (second, _) = first.later(until()).expect("a look").expect("a move");
    assert_eq!(second.hashed(), 60);
    assert_eq!(
        fixture.look().hashed(),
        60,
        "60 rows are not enough to write"
    );
    edit(&paths[60..120]);
    let (third, _) = second.later(until()).expect("a look").expect("a move");
    assert_eq!(third.hashed(), 60);
    let trusted = fixture.look();
    assert_eq!(trusted.hashed(), 0);
    assert_eq!(trusted.whole(), third.whole());
    assert_eq!(trusted.whole(), fixture.afresh().whole());
}

#[test]
fn a_look_out_of_time_gives_no_digest_and_keeps_its_list() {
    let fixture = Fixture::new(&["a"]);
    later();
    let repo = Repo::open(&fixture.root).expect("a checkout");
    let look = |until| Files::look(&repo, &fixture.index(), &fixture.exclude, until);
    let why = "could not finish looking at the checkout's files in time";
    assert_eq!(look(Instant::now()).err().expect("late").0, why);
    let files = fixture.look();
    assert_eq!(
        files.again(Instant::now()),
        Err(Changed::Unknown(why.into()))
    );
    let items = Arc::new((0..200).collect::<Vec<u32>>());
    let end = Instant::now() + Duration::from_millis(300);
    let found = pool::each(items, end, |&n| {
        if n == 130 {
            sleep(Duration::from_millis(400));
        }
        n
    });
    assert_eq!(
        found[..128].iter().flatten().count(),
        128,
        "what is done is kept"
    );
    assert_eq!(found[130], None);
}

#[cfg(unix)]
#[test]
fn the_files_read_before_the_time_was_up_are_not_read_again() {
    let many: Vec<String> = (0..200).map(|n| format!("f{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let fixture = Fixture::new(&many);
    // No machine reads this in a second, and it takes no room on the disk.
    let endless = fixture.root.join("last");
    let file = File::create(&endless).expect("made");
    file.set_len(1 << 40).expect("a long file");
    later();
    let repo = Repo::open(&fixture.root).expect("a checkout");
    let until = Instant::now() + Duration::from_millis(1500);
    let late = Files::look(&repo, &fixture.index(), &fixture.exclude, until);
    assert!(late.err().expect("late").0.contains("in time"));
    fs::remove_file(endless).expect("removed");
    // The worker that met the long file held up to one share of the others.
    assert!(fixture.look().hashed() < 64);
}

/// A look that writes the index keeps the row the index had for each file it did not look at. The
/// row only saves a read while the file's stamps are what they were, so other bytes of the same
/// size and write time are read again.
#[test]
fn a_row_a_look_left_out_is_kept_and_vouches_only_for_its_own_bytes() {
    let fixture = Fixture::new(&["a", "docs/x"]);
    later();
    fixture.look();
    let index = store::path(&fixture.index(), &fixture.root, &fixture.exclude);
    let kept = store::read(&index, &fixture.root).expect("an index").table;
    assert!(kept.at("docs/x").is_some());
    let only_a = kept
        .rows()
        .map(|(path, seen)| Ok(seen.filter(|_| path == "a")));
    let scan = scan::Scan {
        paths: Arc::clone(&kept.paths),
        rows: only_a.collect(),
        read: 0,
        stale: 0,
    };
    store::write_keeping(&index, &fixture.root, &scan, Some(&kept)).expect("written");
    let carried = store::read(&index, &fixture.root).expect("an index").table;
    assert_eq!(carried.at("docs/x"), kept.at("docs/x"));
    assert_eq!(carried.at("a"), kept.at("a"));
    fixture.swap("docs/x", "docs/y");
    let look = scan::look(&fixture.root, &Default::default(), until());
    let found = look
        .at("docs/x", carried.at("docs/x").as_ref())
        .expect("a file");
    assert_eq!(found.digest[..], Sha256::digest("docs/y")[..]);
}
