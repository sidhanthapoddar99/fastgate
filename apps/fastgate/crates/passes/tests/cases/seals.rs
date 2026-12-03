//! Seals: one per checkout, named by its physical path and its root's device and inode, replaced
//! whole, and read only by the home and the checkout that wrote them.

use crate::common::{TestKey, folder, open, store_dir};
use fastgate_passes::{Checkout, SealRead, Store};
use fastgate_segment::{Seal, SealBuilder, Unsealed};
use std::path::Path;
use std::sync::Arc;

fn seal_for(checkout: &Checkout, labels: u32) -> Unsealed {
    let mut builder = SealBuilder::new(&checkout.identity(), b"epoch");
    for n in 0..labels {
        let name = format!("src/file_{n}.rs");
        builder
            .label(name.as_bytes(), &[n as u8; 80], &[1; 32])
            .expect("label");
    }
    builder.finish().expect("seal")
}

fn found(read: SealRead) -> Box<Seal> {
    match read {
        SealRead::Found(seal) => seal,
        SealRead::Absent => panic!("no seal"),
        SealRead::Unusable(why) => panic!("an unusable seal: {why}"),
    }
}

fn checkout(place: &Path, name: &str) -> Checkout {
    let dir = place.join(name);
    std::fs::create_dir_all(&dir).expect("checkout");
    Checkout::of(&dir).expect("checkout")
}

#[test]
fn a_seal_round_trips_and_is_replaced_whole() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let slot = checkout(place.path(), "slot");
    assert!(matches!(
        store.read_seal(&slot).expect("read"),
        SealRead::Absent
    ));
    store.write_seal(&slot, seal_for(&slot, 3)).expect("write");
    let seal = found(store.read_seal(&slot).expect("read"));
    assert_eq!(seal.labels(), 3);
    assert_eq!(seal.meta(), b"epoch");
    store
        .write_seal(&slot, seal_for(&slot, 5))
        .expect("replace");
    assert_eq!(found(store.read_seal(&slot).expect("read")).labels(), 5);
    let seals: Vec<_> = std::fs::read_dir(folder(&store, "seals"))
        .expect("list")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(seals.len(), 2, "the tag and one seal: {seals:?}");
}

#[test]
fn each_checkout_has_its_own_seal() {
    let place = crate::common::temp();
    let store = open(&store_dir(place.path()));
    let (one, two) = (checkout(place.path(), "one"), checkout(place.path(), "two"));
    store.write_seal(&one, seal_for(&one, 1)).expect("write");
    store.write_seal(&two, seal_for(&two, 2)).expect("write");
    assert_eq!(found(store.read_seal(&one).expect("read")).labels(), 1);
    assert_eq!(found(store.read_seal(&two).expect("read")).labels(), 2);
}

#[test]
fn a_seal_of_another_checkout_or_another_home_is_unusable() {
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    let (one, two) = (checkout(place.path(), "one"), checkout(place.path(), "two"));
    store.write_seal(&one, seal_for(&one, 1)).expect("write");
    store.write_seal(&two, seal_for(&two, 1)).expect("write");
    let seals = folder(&store, "seals");
    let names: Vec<_> = std::fs::read_dir(&seals)
        .expect("list")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "seal"))
        .collect();
    assert_eq!(names.len(), 2);
    std::fs::copy(&names[0], &names[1]).expect("swap one seal for the other");
    let unusable = [store.read_seal(&one), store.read_seal(&two)]
        .into_iter()
        .filter(|read| matches!(read, Ok(SealRead::Unusable(_))))
        .count();
    assert_eq!(unusable, 1, "the copied seal names the other checkout");

    let other_home = Store::open_at(&dir, Arc::new(TestKey([9; 32]))).expect("open");
    let read = other_home.read_seal(&one).expect("read");
    assert!(
        matches!(read, SealRead::Unusable(_)),
        "another home's seal is never read"
    );
}

#[test]
fn a_checkout_is_its_physical_path_and_its_folders_identity() {
    let place = crate::common::temp();
    let slot = checkout(place.path(), "slot");
    assert_eq!(
        Checkout::from_identity(&slot.identity()),
        Some(slot.clone())
    );
    assert_eq!(Checkout::from_identity(&slot.identity()[1..]), None);
    let mut longer = slot.identity();
    longer.push(b'x');
    assert_eq!(Checkout::from_identity(&longer), None);
    assert!(slot.exists().expect("stat"));

    std::os::unix::fs::symlink(place.path().join("slot"), place.path().join("link")).expect("link");
    let through_link = Checkout::of(&place.path().join("link")).expect("checkout");
    assert_eq!(through_link, slot, "a link resolves to the folder it names");

    std::fs::rename(place.path().join("slot"), place.path().join("moved")).expect("move");
    std::fs::create_dir(place.path().join("slot")).expect("a new folder in its place");
    assert!(
        !slot.exists().expect("stat"),
        "a replaced folder is another checkout"
    );
}
