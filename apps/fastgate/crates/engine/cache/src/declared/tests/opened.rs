//! A snapshot lists through a checkout its caller already opened, and still sees new files.

use super::*;
use crate::inventory::tests::OPENS;
use fastgate_workspace::git::Repo;

fn opens() -> usize {
    OPENS.with(std::cell::Cell::get)
}

fn stamps(request: &Request<'_>) -> Vec<InputStamp> {
    collect_verdict(request, &[], deadline())
        .unwrap()
        .into_stamps()
}

#[test]
fn a_snapshot_reuses_the_opened_checkout_and_still_lists_new_files() {
    let fixture = Fixture::new("sub", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let tools = ["/bin/sh".to_owned()];
    let start = opens();
    let own = stamps(&fixture.request(&root, &tools));
    assert_eq!(opens(), start + 1);

    let repo = Repo::open(&root).unwrap();
    let request = Request {
        repo: Some(&repo),
        ..fixture.request(&root, &tools)
    };
    assert_eq!(stamps(&request), own);
    fs::write(root.join("package-lock.json"), "{}").unwrap();
    let after = stamps(&request);
    assert_eq!(opens(), start + 1, "the opened checkout was opened again");
    let added = Path::new("package-lock.json");
    assert!(
        after.iter().any(|stamp| stamp.key().0 == added),
        "{after:?}"
    );
}

#[test]
fn a_checkout_opened_at_another_folder_is_not_used() {
    let fixture = Fixture::new("sub", "default", Some("test.sh"));
    let root = fixture.project.root.clone();
    let top = Repo::open(root.parent().unwrap()).unwrap();
    let tools = ["/bin/sh".to_owned()];
    let own = stamps(&fixture.request(&root, &tools));
    let start = opens();
    let request = Request {
        repo: Some(&top),
        ..fixture.request(&root, &tools)
    };
    assert_eq!(stamps(&request), own);
    assert_eq!(opens(), start + 1);
}
