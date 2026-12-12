//! The snapshots of one moment share one listing: the checkout is listed once and each input
//! stamped once for all of them. A snapshot that must see what changed after that moment takes a
//! new listing, and it sees an added file and an edited one.

use super::*;
use crate::inventory::tests::OPENS;

fn opens() -> usize {
    OPENS.with(std::cell::Cell::get)
}

fn stamps(request: &Request<'_>, listing: &Listing) -> Vec<InputStamp> {
    collect_shared_verdict(request, None, listing, &[], deadline())
        .unwrap()
        .into_stamps()
}

#[test]
fn one_listing_serves_its_moment_and_a_new_one_sees_later_changes() {
    let fixture = Fixture::new("", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let moment = Listing::default();
    let start = opens();
    let first = stamps(&request, &moment);
    assert_eq!(opens(), start + 1);

    fs::write(root.join("test.sh"), "exit 1\n").unwrap();
    fs::write(root.join("package-lock.json"), "{}").unwrap();
    assert_eq!(
        stamps(&request, &moment),
        first,
        "the moment was read again"
    );
    assert_eq!(opens(), start + 1, "the moment's checkout was listed again");

    let later = collect_shared_verdict(&request, None, &Listing::default(), &[], deadline());
    let later = later.unwrap();
    assert_eq!(opens(), start + 2);
    let added = Path::new("package-lock.json");
    assert!(later.stamps().iter().any(|stamp| stamp.key().0 == added));
    let edited = |stamps: &[InputStamp]| {
        let script = Path::new("test.sh");
        stamps.iter().find(|stamp| stamp.key().0 == script).cloned()
    };
    assert_ne!(edited(later.stamps()), edited(&first));
}

#[test]
fn a_listing_that_maps_its_files_once_finds_what_a_fresh_mapping_finds() {
    let fixture = Fixture::new("sub", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = [shell()];
    let request = fixture.request(&root, &tools);
    let fresh = stamps(&request, &Listing::default());
    let mapped = Listing::of(&fixture.project.compiled);
    assert_eq!(stamps(&request, &mapped), fresh);
    assert_eq!(stamps(&request, &mapped), fresh, "the kept mapping differs");
}
