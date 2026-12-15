use super::{HEAD, SIZE, kind, read};
use crate::{Opened, Scope, Seen};
use std::path::Path;

/// A map with `lines` in it, as the library writes them.
fn map(lines: &[(u8, &str)]) -> Vec<u8> {
    let mut map = vec![0; HEAD];
    for (kind, text) in lines {
        map.push(*kind);
        map.extend(text.as_bytes());
        map.push(0);
    }
    let next = u32::try_from(map.len() - HEAD).unwrap();
    map[..4].copy_from_slice(&next.to_le_bytes());
    map.resize(map.len() + 64, 0);
    map
}

fn opened(lines: &[(u8, &str)]) -> Opened {
    let scope = Scope::new(Path::new("/repo"), Path::new("/run/own"), ["/run".into()]);
    let path = |text: &str| Ok(Some(text.to_owned()).filter(|text| !text.starts_with("/dev")));
    read(&map(lines), scope, &path)
}

#[test]
fn what_a_program_finds_lists_and_makes_stands_in_the_record() {
    let got = opened(&[
        (kind::LOADED, "1"),
        (kind::THERE, "/repo/a"),
        (kind::MISSING, "/repo/b"),
        (kind::LISTS, "/repo"),
        (kind::MAKES, "/tmp/x"),
        (kind::THERE, "/tmp/x"),
        (kind::CHANGES, "/tmp/x/y"),
        (kind::THERE, "/run/own/z"),
        (kind::THERE, "/dev/null"),
    ]);
    let seen = [
        Seen::There("/repo/a".into()),
        Seen::Missing("/repo/b".into()),
        Seen::Names("/repo".into()),
    ];
    assert_eq!(got.unsure, None);
    assert_eq!(got.seen, seen.into());
}

#[test]
fn a_write_in_the_checkout_or_to_another_file_is_a_doubt() {
    let writes = |kind, path| opened(&[(kind::LOADED, "1"), (kind, path)]).unsure;
    assert!(
        writes(kind::MAKES, "/repo/new")
            .unwrap()
            .contains("in the checkout")
    );
    assert!(
        writes(kind::CHANGES, "/etc/hosts")
            .unwrap()
            .contains("did not make")
    );
    assert!(
        writes(kind::THERE, "/run/left")
            .unwrap()
            .contains("another test left")
    );
    assert_eq!(
        writes(kind::DOUBT, "it uses the network").unwrap(),
        "it uses the network"
    );
}

#[test]
fn every_program_that_starts_must_load_the_recorder() {
    let starts = |lines: &[(u8, &str)]| opened(lines).unsure;
    let child = [
        (kind::LOADED, "1"),
        (kind::STARTS, "/repo/tool"),
        (kind::LOADED, "2"),
    ];
    assert_eq!(starts(&child), None);
    let failed = [
        (kind::LOADED, "1"),
        (kind::STARTS, "/none"),
        (kind::FAILED, ""),
    ];
    assert_eq!(starts(&failed), None);
    let blind = [
        (kind::LOADED, "1"),
        (kind::STARTS, "/repo/x"),
        (kind::STARTS, "/bin/cat"),
    ];
    let blind = starts(&[blind[0], blind[1], blind[2], (kind::LOADED, "2")]);
    assert!(blind.unwrap().contains("`/bin/cat`"));
    assert!(starts(&[]).unwrap().contains("could not enter"));
}

#[test]
fn a_cut_or_full_or_unknown_record_is_unsure() {
    let mut cut = map(&[(kind::LOADED, "1"), (kind::THERE, "/repo/a")]);
    cut[HEAD + 3] = 0;
    assert!(
        read(&cut, Scope::default(), &|text| Ok(Some(text.into())))
            .unsure
            .is_some()
    );
    let mut full = map(&[(kind::LOADED, "1")]);
    full[..4].copy_from_slice(&u32::try_from(SIZE).unwrap().to_le_bytes());
    assert!(
        read(&full, Scope::default(), &|text| Ok(Some(text.into())))
            .unsure
            .is_some()
    );
    assert!(
        opened(&[(kind::LOADED, "1"), (b'Q', "/a")])
            .unsure
            .is_some()
    );
    assert!(opened(&[(kind::LOADED, "1"), (0, "/a")]).unsure.is_some());
}
