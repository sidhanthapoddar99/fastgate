//! Only paired, well-formed marks can prove that no attempt is in progress.

use crate::common::{Unit, folder, look_up, open, store_dir, temp};
use fastgate_passes::{Found, Miss, Store};

#[test]
fn nonempty_or_non_file_ends_cannot_resolve_an_attempt() {
    for damage in ["directory", "symlink", "nonempty"] {
        let place = temp();
        let store = open(&store_dir(place.path()));
        let unit = Unit::new(1, 0);
        unit.publish(&store).expect("prior pass");
        let attempt = store.begin(&unit.weak).expect("begin");
        let recipe = folder(&store, "pending").join(unit.weak.to_string());
        let fake = recipe.join(format!("{}.end", attempt.id()));
        match damage {
            "directory" => std::fs::create_dir(fake).expect("directory"),
            "symlink" => {
                let empty = place.path().join("empty");
                std::fs::write(&empty, []).expect("empty file");
                std::os::unix::fs::symlink(empty, fake).expect("symlink");
            }
            _ => std::fs::write(fake, b"not an end mark").expect("nonempty file"),
        }
        assert_unresolved(&store, &unit, damage);
    }
}

#[test]
fn an_orphan_end_cannot_resolve_the_recipe() {
    let place = temp();
    let store = open(&store_dir(place.path()));
    let unit = Unit::new(2, 0);
    unit.publish(&store).expect("prior pass");
    let attempt = store.begin(&unit.weak).expect("begin");
    let recipe = folder(&store, "pending").join(unit.weak.to_string());
    let begun = recipe.join(format!("{}.begin", attempt.id()));
    attempt.end().expect("end");
    std::fs::remove_file(begun).expect("lose the begin mark");
    assert_unresolved(&store, &unit, "orphan end");
}

fn assert_unresolved(store: &Store, unit: &Unit, damage: &str) {
    let found = look_up(store, &unit.key());
    let first = store.cut(&[unit.weak], &[]).expect("M1");
    let second = store.cut(&[unit.weak], &[unit.key()]).expect("M2");
    let admitted = first.admits(&second, &unit.weak, &unit.key());
    assert_eq!(
        (found, admitted),
        (Found::Miss(Miss::Unresolved), Err(Miss::Unresolved)),
        "{damage}"
    );
}
