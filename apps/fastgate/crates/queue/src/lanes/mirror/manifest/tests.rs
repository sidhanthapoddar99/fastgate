use super::*;
use crate::lanes::mirror::{Contents, Mirror, SourceChange, SourceDelta, tests::fixture};
use crate::lanes::{LanePins, RootIdentity};
use crate::model::RunId;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::DirBuilderExt;
use std::time::SystemTime;

fn invalid_name() -> PathBuf {
    OsString::from_vec(b"assets/source-\xff.rs".to_vec()).into()
}

fn assert_named_refusal(fault: &Diagnostic, name: &Path) {
    assert_eq!(fault.code.id, "FG3005");
    assert_eq!(fault.code.exit.code(), 3);
    assert_eq!(fault.cause, format!("{name:?} is not UTF-8"));
    assert!(fault.cause.contains(r"source-\xFF.rs"));
}

#[test]
fn a_raw_source_name_refuses_the_full_snapshot_and_delta() {
    let name = invalid_name();
    let input = Source::File {
        bytes: b"test",
        executable: false,
    };
    let snapshot = Snapshot::new([
        ("valid.rs".into(), input),
        (
            name.clone(),
            Source::File {
                bytes: b"raw",
                executable: false,
            },
        ),
    ]);
    let delta = SourceDelta::from_verified_changes(
        [0; 32],
        SystemTime::now(),
        [(name.clone(), SourceChange::Remove)],
    );
    assert_named_refusal(&snapshot.err().expect("snapshot must fail"), &name);
    assert_named_refusal(&delta.err().expect("delta must fail"), &name);
}

#[test]
fn a_raw_source_name_is_named_before_the_stage_journal_changes() {
    let (temp, lane, _, owner) = fixture();
    let control = temp.path().join("control");
    let payload = temp.path().join("payload");
    let mut private = fs::DirBuilder::new();
    private.mode(0o700);
    private.create(&control).unwrap();
    private.create(&payload).unwrap();
    let identity = RootIdentity::durable(File::open(&control).unwrap()).unwrap();
    let mut pins = LanePins::open(
        lane,
        RunId::new("raw-source-name").unwrap(),
        &control,
        identity,
    )
    .unwrap();
    let generation = pins.begin_write(owner.clone()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &owner),
        File::open(&payload).unwrap(),
        OsStr::new("stage"),
    )
    .unwrap();
    let journal = control.join("ownership.json");
    let before = fs::read(&journal).unwrap();

    // Model a snapshot reaching preparation without going through the public constructor.
    let mut snapshot = Snapshot::new([]).unwrap();
    let name = invalid_name();
    snapshot
        .manifest
        .entries
        .insert(name.clone(), Entry::Directory);
    assert_named_refusal(&mirror.prepare(&generation, &snapshot).unwrap_err(), &name);
    assert_eq!(fs::read(journal).unwrap(), before);
    assert!(matches!(mirror.contents, Contents::Empty));
    assert_eq!(
        fs::read_dir(payload.join(&mirror.root.name))
            .unwrap()
            .count(),
        0
    );
}
