//! Folders that are watched as one: with everything under them, or not at all when they are too many.

use super::super::{Gap, Observed, Observer, Together, Watched};
use super::support::{put, quiet, read, root, set, settle};

#[test]
fn folders_taken_as_one_are_all_watched_or_none_is() {
    let (_dir, root) = root();
    let [top, plain, one, deep, left] =
        ["top", "plain/a", "made/b", "made/deep/c", "made/left/d"].map(|name| root.join(name));
    for path in [&top, &plain, &one, &deep, &left] {
        put(path, "x");
    }
    settle(&[&top, &plain, &one, &deep]);
    let seen = |bound: usize| -> Observed {
        let watched = Watched {
            roots: std::slice::from_ref(&root),
            files: &[],
            prune: &|_| false,
            cache: None,
        };
        let together = Together {
            holds: &|folder| folder.ends_with("made"),
            prune: &|folder| folder.ends_with("left"),
            bound,
        };
        let observer = Observer::arm_together(watched, together);
        for path in [&top, &plain, &one, &deep, &left] {
            read(path);
        }
        observer.finish()
    };
    let all = seen(2);
    assert_eq!(all.stable, set(&[&top, &plain, &one, &deep]));
    quiet(&all);

    let few = seen(1);
    assert_eq!(few.stable, set(&[&top, &plain]));
    assert_eq!(few.gaps, [Gap::TooMany { bound: 1, more: 2 }]);
}
