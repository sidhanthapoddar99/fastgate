use super::*;

#[test]
fn replay_refuses_durable_stage_identity_without_birth_time() {
    let control = private_tempdir();
    let payload = private_tempdir();
    let owner = owner();
    let mut before = journal(control.path());
    before.begin(None, owner.clone()).unwrap();
    let root = payload.path().join("stage");
    before
        .reserve(&owner, [("stage".into(), stage(payload.path(), "stage"))])
        .unwrap();
    std::fs::create_dir(&root).unwrap();
    let known = RootIdentity::durable(File::open(&root).unwrap()).unwrap();
    let missing_birth = RootIdentity {
        birth: None,
        ..known
    };
    before.bind(&owner, "stage", known).unwrap();
    let child = root.join("child");
    std::fs::write(&child, b"keep").unwrap();
    let id = RootIdentity::durable(File::open(&child).unwrap()).unwrap();
    before
        .persist(
            STAGE_INVENTORY,
            &StageInventory {
                claim: before.object(&owner, "stage").unwrap().nonce.clone(),
                children: [(
                    PathBuf::from("child"),
                    Child {
                        previous: Some(RootIdentity { birth: None, ..id }),
                        create: None,
                    },
                )]
                .into(),
            },
        )
        .unwrap();
    assert_eq!(
        before.recover().unwrap_err().raw_os_error(),
        Some(Errno::OPNOTSUPP.raw_os_error())
    );
    before
        .change(|record| {
            record.claims.get_mut("stage").unwrap().bound = Some(missing_birth);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        before.recover().unwrap_err().raw_os_error(),
        Some(Errno::OPNOTSUPP.raw_os_error())
    );
    assert_eq!(std::fs::read(child).unwrap(), b"keep");
    assert_eq!(before.active(), Some(&owner));
}
