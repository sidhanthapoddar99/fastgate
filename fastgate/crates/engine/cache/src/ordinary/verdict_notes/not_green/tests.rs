use super::*;
use crate::ordinary::tests::Fixture;

type Parts = Option<BTreeSet<String>>;

fn some(names: &[&str]) -> Parts {
    Some(names.iter().map(|&name| name.to_owned()).collect())
}

/// Tells the ends in turn, each a second after the one before, and gives what is known then. An end
/// is what it speaks for and what it left.
fn after(ends: &[(Parts, Parts)]) -> Option<(i64, Parts)> {
    let Fixture { root, store, .. } = &Fixture::new();
    for (second, (over, left)) in (1..).zip(ends) {
        let end = End {
            check: "t",
            over: over.as_ref().map(Cow::Borrowed),
            left: left.as_ref().map(Cow::Borrowed),
        };
        let kept = store.keep_end(root.path(), &end, second * 1000);
        kept.expect("kept");
    }
    let known = store.not_green(root.path(), "t");
    known.map(|known| (known.since_ms, known.parts))
}

#[test]
fn only_a_green_end_over_as_much_takes_a_check_away() {
    let (red, green) = ((None, None), (None, some(&[])));
    assert_eq!(after(&[red.clone(), red.clone()]), Some((1000, None)));
    assert_eq!(after(&[red.clone(), green.clone()]), None);
    let part = |over: &[&str], left: &[&str]| (some(over), some(left));
    assert_eq!(
        after(&[red.clone(), part(&["a", "b"], &[])]),
        Some((1000, None)),
        "a green end over some parts says nothing of the others"
    );
    let both = (some(&["a", "b"]), None);
    assert_eq!(
        after(&[both.clone(), part(&["a", "c"], &[])]),
        Some((1000, some(&["b"])))
    );
    assert_eq!(after(&[both.clone(), part(&["a", "b"], &[])]), None);
    assert_eq!(
        after(&[both.clone(), part(&["c"], &["c"])]),
        Some((1000, some(&["a", "b", "c"])))
    );
    assert_eq!(after(&[both, red.clone()]), Some((1000, None)));
    assert_eq!(
        after(&[red.clone(), green, red]),
        Some((3000, None)),
        "the moment is that of the first end since the last green one"
    );
}

#[test]
fn an_end_that_names_what_failed_leaves_only_that() {
    let whole = |left: &[&str]| (None, some(left));
    assert_eq!(after(&[whole(&["a"])]), Some((1000, some(&["a"]))));
    assert_eq!(after(&[whole(&["a"]), (some(&["a"]), some(&[]))]), None);
    assert_eq!(
        after(&[whole(&["a"]), whole(&["b"])]),
        Some((1000, some(&["b"])))
    );
    assert_eq!(
        after(&[(None, None), whole(&["b"])]),
        Some((1000, some(&["b"])))
    );
}

#[test]
fn a_file_that_cannot_be_read_speaks_for_the_whole_check() {
    let Fixture { root, store, .. } = &Fixture::new();
    let path = store.not_green_path(root.path(), "t");
    fs::write(path, "torn").expect("written");
    let known = store.not_green(root.path(), "t").expect("known");
    assert!(known.parts.is_none() && known.since_ms > 0, "{known:?}");
    assert_eq!(store.not_green(root.path(), "u"), None);
}
