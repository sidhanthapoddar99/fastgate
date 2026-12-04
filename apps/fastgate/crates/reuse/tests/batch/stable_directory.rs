use super::{Fixture, claim, portable, unit};
use fastgate_answer::Root as Pinned;
use fastgate_reuse::{Lookup, Unit};
use fastgate_tree::{
    Answer, Ask, Facts, Fold, Kind, Label, Listing, Object, Root, Shape, ShapeBuilder,
    StableDirectory,
};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

const TARGET: &str = "target-files";
const DIR: &str = "target-files/debug";

#[test]
fn existence_with_stable_metadata_hits_until_mode_or_identity_changes() {
    let fixture = fixture();
    let facts = Facts::new();
    let unit = unit("directory", &facts);
    let ask = Ask::EXISTS | Ask::ENTER | Ask::STABLE_DIRECTORY;
    install(&fixture, &unit, ask, |_| {});
    let units = [unit];
    let before = claim(&fixture.validate(&units).units[0]).record.key;
    fs::create_dir(fixture.tree.root.join(DIR).join("child")).unwrap();
    assert_eq!(claim(&fixture.validate(&units).units[0]).record.key, before);

    let path = fixture.tree.root.join(DIR);
    let original = fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
    fs::set_permissions(&path, fs::Permissions::from_mode(original ^ 0o100)).unwrap();
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
    fs::set_permissions(&path, fs::Permissions::from_mode(original)).unwrap();
    assert_eq!(claim(&fixture.validate(&units).units[0]).record.key, before);

    fs::rename(&path, fixture.tree.root.join(TARGET).join("old")).unwrap();
    symlink("old", &path).unwrap();
    assert!(Pinned::pin(&path).is_err());
    fixture.tree.settled(Path::new(DIR));
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
    fs::remove_file(&path).unwrap();

    fs::create_dir(&path).unwrap();
    fixture.tree.settled(Path::new(DIR));
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
}

#[test]
fn a_live_directory_with_another_owner_misses() {
    let fixture = fixture();
    let facts = Facts::new();
    let unit = unit("directory-owner", &facts);
    install(&fixture, &unit, Ask::STABLE_DIRECTORY, |recorded| {
        recorded.meta.uid ^= 1;
    });
    assert!(matches!(
        fixture.validate(&[unit]).units[0],
        Lookup::Miss(_)
    ));
}

#[test]
fn a_listing_union_still_misses_when_names_change() {
    let fixture = fixture();
    let facts = Facts::new();
    let unit = unit("directory-listing", &facts);
    install(&fixture, &unit, Ask::STABLE_DIRECTORY | Ask::LIST, |_| {});
    let units = [unit];
    claim(&fixture.validate(&units).units[0]);
    fixture.tree.write(&format!("{DIR}/new.rmeta"), b"artifact");
    assert!(matches!(fixture.validate(&units).units[0], Lookup::Miss(_)));
}

#[test]
fn a_stable_directory_candidate_does_not_hide_an_ordinary_traversal_pass() {
    let fixture = fixture();
    let facts = Facts::new();
    let unit = unit("mixed-directory", &facts);
    install(&fixture, &unit, Ask::ENTER, |_| {});
    let (_, ordinary) = directory_shape(Ask::ENTER);
    let (_, stable) = directory_shape(Ask::STABLE_DIRECTORY | Ask::ENTER | Ask::EXISTS);
    fixture.learn(&stable, &unit.weak);
    assert_eq!(
        claim(&fixture.validate(&[unit]).units[0]).record.shape,
        ordinary.digest()
    );
}

fn fixture() -> Fixture {
    let mut fixture = Fixture::new();
    fs::create_dir_all(fixture.tree.root.join(DIR)).unwrap();
    fixture.tree.settled(Path::new(DIR));
    fixture.tree.roots = fixture
        .tree
        .roots
        .clone()
        .with_artifacts("cargo", &fixture.tree.root.join(TARGET))
        .unwrap();
    fixture
}

fn install(
    fixture: &Fixture,
    unit: &Unit<'_>,
    ask: Ask,
    revise: impl FnOnce(&mut StableDirectory),
) {
    let (label, shape) = directory_shape(ask);
    let root = Pinned::pin(&fixture.tree.root.join(TARGET)).unwrap();
    let mut recorded = root
        .stat(Path::new("debug"))
        .unwrap()
        .stable_directory()
        .unwrap();
    revise(&mut recorded);
    let mut fold = Fold::portable(&shape);
    for id in shape.labels() {
        let mut object = Object::new(Kind::Directory);
        if shape.label(id) == label {
            if ask.contains(Ask::STABLE_DIRECTORY) {
                object.stable_directory = Some(recorded);
            }
            if ask.contains(Ask::LIST) {
                object.listing = Some(Listing::new(Vec::new()).unwrap());
            }
        }
        fold.answer(id, &Answer::present(object)).unwrap();
    }
    let record =
        fixture.record_with_answers(&shape, unit, portable(), fold.root(unit.facts).unwrap());
    fixture.publish(&shape, record);
}

fn directory_shape(ask: Ask) -> (Label, Shape) {
    let label = Label::new(Root::artifact("cargo").unwrap(), b"debug").unwrap();
    let mut shape = ShapeBuilder::new();
    shape.ask(&label, ask).unwrap();
    (label, shape.finish().unwrap())
}
