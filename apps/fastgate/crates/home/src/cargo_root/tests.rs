use super::*;
use crate::{Located, Source};
use std::os::unix::fs::{PermissionsExt, symlink};

const RUN: &str = "run-creation-7";

struct Fixture {
    _tmp: tempfile::TempDir,
    home: Home,
    project: ProjectId,
    target: PathBuf,
    root: CargoRootIdentity,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home::open(&Located {
            path: tmp.path().join("home"),
            source: Source::Variable,
        })
        .unwrap();
        let project = ProjectId::explicit("crate").unwrap();
        let target = tmp.path().canonicalize().unwrap().join("target");
        let owner = fs::metadata(home.root()).unwrap();
        Self {
            _tmp: tmp,
            home,
            project,
            target,
            root: CargoRootIdentity {
                mount: 7,
                device: (0, 44),
                inode: 651,
                born: 17_222_434_546,
                uid: owner.uid(),
                gid: owner.gid(),
                mode: 0o700,
            },
        }
    }

    fn record(&self) {
        assert!(matches!(
            self.home
                .record_cargo_root_creation(&self.project, &self.target, self.root, RUN,)
                .unwrap(),
            atomic::Written::Durable
        ));
    }

    fn lookup(&self, live: CargoRootIdentity) -> Option<String> {
        self.home
            .verified_cargo_root_creation(&self.project, &self.target, live)
            .unwrap()
    }

    fn file(&self) -> PathBuf {
        Location::new(&self.home, &self.project, &self.target)
            .unwrap()
            .file()
    }
}

fn mode(path: &Path, value: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
}

#[test]
fn a_missing_record_does_not_create_storage_or_a_key() {
    let fixture = Fixture::new();
    assert_eq!(fixture.lookup(fixture.root), None);
    assert!(!fixture.file().parent().unwrap().exists());
    assert!(fixture.home.existing_case_keys().unwrap().is_none());
}

#[test]
fn recording_refuses_an_owner_mismatch_before_creating_metadata() {
    let fixture = Fixture::new();
    let foreign = CargoRootIdentity {
        uid: fixture.root.uid ^ 1,
        ..fixture.root
    };
    assert!(
        fixture
            .home
            .record_cargo_root_creation(&fixture.project, &fixture.target, foreign, RUN,)
            .is_err()
    );
    assert!(!fixture.file().parent().unwrap().exists());
    assert!(fixture.home.existing_case_keys().unwrap().is_none());
}

#[test]
fn the_same_path_and_identity_return_its_creating_run() {
    let fixture = Fixture::new();
    fixture.record();
    assert_eq!(fixture.lookup(fixture.root).as_deref(), Some(RUN));
    let file = fixture.file();
    assert!(!file.starts_with(&fixture.target));
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(
        fs::metadata(file.parent().unwrap()).unwrap().mode() & 0o7777,
        0o700
    );
}

#[test]
fn a_record_copied_to_another_roots_name_cannot_grant_trust() {
    let fixture = Fixture::new();
    fixture.record();
    let other = fixture.target.with_file_name("other-target");
    let location = Location::new(&fixture.home, &fixture.project, &other).unwrap();
    fs::copy(fixture.file(), location.file()).unwrap();
    assert_eq!(
        fixture
            .home
            .verified_cargo_root_creation(&fixture.project, &other, fixture.root)
            .unwrap(),
        None,
    );
}

#[test]
fn a_tampered_creating_run_or_tag_cannot_grant_trust() {
    let fixture = Fixture::new();
    fixture.record();
    let path = fixture.file();
    let original = fs::read(&path).unwrap();
    for index in [original.len() - 1, original.len() - TAG_LEN - 1] {
        let mut modified = original.clone();
        modified[index] ^= 1;
        fs::write(&path, modified).unwrap();
        assert_eq!(fixture.lookup(fixture.root), None);
    }
}

#[test]
fn every_live_identity_field_must_match() {
    let fixture = Fixture::new();
    fixture.record();
    let root = fixture.root;
    for other in [
        CargoRootIdentity {
            mount: root.mount + 1,
            ..root
        },
        CargoRootIdentity {
            device: (root.device.0, root.device.1 + 1),
            ..root
        },
        CargoRootIdentity {
            inode: root.inode + 1,
            ..root
        },
        CargoRootIdentity {
            born: root.born + 1,
            ..root
        },
        CargoRootIdentity {
            uid: root.uid ^ 1,
            ..root
        },
        CargoRootIdentity {
            gid: root.gid ^ 1,
            ..root
        },
        CargoRootIdentity {
            mode: 0o755,
            ..root
        },
    ] {
        assert_eq!(fixture.lookup(other), None, "{other:?}");
    }
}

#[test]
fn loose_permissions_oversized_records_and_links_refuse() {
    let fixture = Fixture::new();
    fixture.record();
    let file = fixture.file();
    mode(&file, 0o644);
    assert_eq!(fixture.lookup(fixture.root), None);
    mode(&file, 0o600);
    let parent = file.parent().unwrap();
    mode(parent, 0o750);
    assert_eq!(fixture.lookup(fixture.root), None);
    mode(parent, 0o700);
    let extra = parent.join("alias");
    fs::hard_link(&file, &extra).unwrap();
    assert_eq!(fixture.lookup(fixture.root), None);
    fs::remove_file(&file).unwrap();
    symlink(&extra, &file).unwrap();
    assert_eq!(fixture.lookup(fixture.root), None);
    fs::remove_file(&file).unwrap();
    fs::rename(extra, &file).unwrap();
    fs::write(&file, vec![0; RECORD_LIMIT + 1]).unwrap();
    assert_eq!(fixture.lookup(fixture.root), None);
}

#[test]
fn a_new_generation_can_replace_the_record_at_the_same_path() {
    let fixture = Fixture::new();
    fixture.record();
    let prior = fixture.root;
    let root = CargoRootIdentity {
        inode: prior.inode + 1,
        ..prior
    };
    let written = fixture
        .home
        .record_cargo_root_creation(&fixture.project, &fixture.target, root, "run-8")
        .unwrap();
    assert!(matches!(written, atomic::Written::Durable));
    assert_eq!(fixture.lookup(prior), None);
    assert_eq!(fixture.lookup(root).as_deref(), Some("run-8"));
}
