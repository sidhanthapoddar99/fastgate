use super::*;
use crate::ordinary::tests::Fixture;

fn files(names: &[&str]) -> Option<BTreeSet<String>> {
    Some(names.iter().map(|&name| name.to_owned()).collect())
}

/// Tells the ends in turn, each a second after the one before, and gives what is known then.
fn after(ends: &[(bool, Option<BTreeSet<String>>)]) -> Option<(i64, Option<BTreeSet<String>>)> {
    let Fixture { root, store, .. } = &Fixture::new();
    for (second, (green, files)) in (1..).zip(ends) {
        let end = End {
            check: "t",
            green: *green,
            files: files.as_ref().map(Cow::Borrowed),
        };
        let kept = store.keep_end(root.path(), &end, second * 1000);
        kept.expect("kept");
    }
    let known = store.not_green(root.path(), "t");
    known.map(|known| (known.since_ms, known.files))
}

#[test]
fn only_a_green_end_over_as_much_takes_a_check_away() {
    let (red, green) = (false, true);
    assert_eq!(after(&[(red, None), (red, None)]), Some((1000, None)));
    assert_eq!(after(&[(red, None), (green, None)]), None);
    let part = files(&["a", "b"]);
    assert_eq!(
        after(&[(red, None), (green, part.clone())]),
        Some((1000, None)),
        "a green end over some files says nothing of the others"
    );
    assert_eq!(
        after(&[(red, part.clone()), (green, files(&["a", "c"]))]),
        Some((1000, files(&["b"])))
    );
    assert_eq!(after(&[(red, part.clone()), (green, part.clone())]), None);
    assert_eq!(
        after(&[(red, part.clone()), (red, files(&["c"]))]),
        Some((1000, files(&["a", "b", "c"])))
    );
    assert_eq!(after(&[(red, part), (red, None)]), Some((1000, None)));
    assert_eq!(
        after(&[(red, None), (green, None), (red, None)]),
        Some((3000, None)),
        "the moment is that of the first end since the last green one"
    );
}

#[test]
fn a_file_that_cannot_be_read_speaks_for_the_whole_check() {
    let Fixture { root, store, .. } = &Fixture::new();
    let path = store.not_green_path(root.path(), "t");
    fs::write(path, "torn").expect("written");
    let known = store.not_green(root.path(), "t").expect("known");
    assert!(known.files.is_none() && known.since_ms > 0, "{known:?}");
    assert_eq!(store.not_green(root.path(), "u"), None);
}
