use super::*;

fn a_change_fails_confirmation(alter: impl FnOnce(&mut FileSystemKind)) {
    let root = Root::pin(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let label = Path::new("Cargo.toml");
    let stamp = root.stat(label).unwrap();
    let mut before = root.filesystem_kind(label, &stamp).unwrap();
    alter(&mut before);
    let mut observation = Observation {
        presence: Presence::Present(stamp),
        mount_strict: false,
        revision: None,
        details: Details {
            filesystem_kind: Some(before),
            ..Details::default()
        },
    };

    assert!(matches!(
        observation.confirm(&root, label, Ask::FILESYSTEM_KIND, Ok(stamp)),
        Err(Failure::Moved)
    ));
}

#[test]
fn changed_filesystem_type_fails_confirmation() {
    a_change_fails_confirmation(|first| first.magic ^= 1);
}

#[test]
fn changed_mount_flags_fail_confirmation() {
    a_change_fails_confirmation(|first| first.flags ^= 1);
}

#[test]
fn the_same_filesystem_kind_confirms_and_becomes_the_answer() {
    let root = Root::pin(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let label = Path::new("Cargo.toml");
    let stamp = root.stat(label).unwrap();
    let ask = Ask::FILESYSTEM_KIND;
    let mut observation =
        Observation::read(&root, label, ask, Ok(stamp), Coarse::from_nanos(i64::MAX)).unwrap();
    observation.confirm(&root, label, ask, Ok(stamp)).unwrap();
    let Answer::Present(object) = observation.answer(ask).unwrap() else {
        panic!("the filesystem-kind answer must be present");
    };
    assert_eq!(
        object.filesystem_kind,
        Some(root.filesystem_kind(label, &stamp).unwrap())
    );
    assert!(object.content.is_none());
}
