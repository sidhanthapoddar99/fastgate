use super::*;

#[test]
fn a_recreated_file_can_use_the_old_inode_number_with_a_new_birth_time() {
    let identity = |birth| CargoFingerprintIdentity::new(11, (259, 10), 72, birth, 1).unwrap();
    let before = identity(100);
    for (birth, expected) in [(100, false), (200, true)] {
        let mut file = Fingerprint::new(before, FingerprintKind::File);
        for (event, order) in [
            (Event::Unlink((10, 1)), 10),
            (Event::Truncate((20, 2)), 20),
            (Event::PositiveWrite((20, 2)), 30),
        ] {
            file.step(
                event,
                Interval {
                    start: order,
                    end: order,
                },
            );
        }
        let after = CargoArtifactVersion::new(identity(birth), 3, 300, 301, 0o600, 1000, 1000);
        let proof = file.finish("/build/fingerprint/output-lib-core".into(), after, false);
        assert_eq!(proof.is_some(), expected, "retired birth time {birth}");
    }
}
