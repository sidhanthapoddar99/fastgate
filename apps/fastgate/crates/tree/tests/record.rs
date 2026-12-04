//! What a pass carries: the coverage relation C, the lane and the pass record.

use crate::common::{Bytes, checkout, shape};
use fastgate_tree::{Ask, Check, Counts, Coverage, Digest, Error, Lane, PassRecord, Projection};

fn lint() -> Check {
    Check::new("oxlint", "check", "lint").unwrap()
}

#[test]
fn coverage_must_name_only_labels_the_run_read() {
    let q = shape(&[
        (checkout("src/a.ts"), Ask::READ),
        (checkout("src/b.ts"), Ask::STAT),
        (checkout("fixture.json"), Ask::READ | Ask::STAT),
    ]);
    let mut c = Coverage::new();
    c.cover(&lint(), checkout("src/a.ts")).unwrap();
    c.cover(&lint(), checkout("fixture.json")).unwrap();
    assert_eq!(c.check(&q), Ok(()));
    let mut stat_only = c.clone();
    stat_only.cover(&lint(), checkout("src/b.ts")).unwrap();
    assert_eq!(
        stat_only.check(&q),
        Err(Error::NotRead("checkout/src/b.ts".into()))
    );
    let mut unasked = c.clone();
    unasked.cover(&lint(), checkout("src/c.ts")).unwrap();
    assert_eq!(
        unasked.check(&q),
        Err(Error::NotRead("checkout/src/c.ts".into()))
    );
    let mut directory = c;
    directory.cover(&lint(), checkout("src")).unwrap();
    assert!(
        directory.check(&q).is_err(),
        "a walked directory was not read"
    );
}

#[test]
fn coverage_round_trips_and_its_mode_is_part_of_its_key() {
    let mut c = Coverage::new();
    c.cover(&lint(), checkout("src/b.ts")).unwrap();
    c.cover(&lint(), checkout("src/a.ts")).unwrap();
    let typecheck_only = Check::new("tsc", "type-check-only", "typecheck").unwrap();
    c.cover(&typecheck_only, checkout("src/a.ts")).unwrap();
    let back = Coverage::decode(&c.encode()).unwrap();
    assert_eq!(back, c);
    assert_eq!(back.digest(), c.digest());
    let tsc_lint = Check::new("tsc", "type-check-only", "lint").unwrap();
    assert!(
        back.labels(&tsc_lint).is_none(),
        "a type-check-only run earns no lint coverage"
    );
    assert_eq!(back.rows().count(), 2);
}

#[test]
fn coverage_bytes_out_of_order_or_empty_are_refused() {
    let row = |bytes: &mut Bytes, labels: &[&str]| {
        bytes
            .field(b"oxlint")
            .field(b"check")
            .field(b"lint")
            .u32(labels.len() as u32);
        for path in labels {
            bytes.field(b"checkout").field(path.as_bytes());
        }
    };
    let mut unsorted = Bytes::new(b"coverage");
    unsorted.u32(1);
    row(&mut unsorted, &["b.ts", "a.ts"]);
    assert_eq!(
        Coverage::decode(&unsorted.0),
        Err(Error::Unsorted("coverage labels"))
    );
    let mut empty = Bytes::new(b"coverage");
    empty.u32(1);
    row(&mut empty, &[]);
    assert!(matches!(
        Coverage::decode(&empty.0),
        Err(Error::NonCanonical(_))
    ));
    let mut trailing = Coverage::new().encode();
    trailing.push(0);
    assert_eq!(Coverage::decode(&trailing), Err(Error::TrailingBytes));
}

#[test]
fn weakening_a_lane_collects_its_reasons_in_order() {
    let lane = Lane::StrictCertified.weaken("no read lease").unwrap();
    let lane = lane
        .weaken("a file outside the checkout first seen in the run")
        .unwrap();
    let lane = lane.weaken("no read lease").unwrap();
    assert_eq!(
        lane.to_string(),
        "operational: a file outside the checkout first seen in the run; no read lease"
    );
    assert!(!lane.is_strict());
    assert_eq!(lane.projection(), Projection::Portable);
    assert_eq!(Lane::StrictRaw.projection(), Projection::Raw);
    assert!(Lane::StrictRaw.is_strict());
    assert_eq!(Lane::operational(""), Err(Error::BadText("lane reason")));
}

fn record(lane: Lane) -> PassRecord {
    PassRecord {
        key: Digest::of(b"k"),
        weak: Digest::of(b"w"),
        shape: Digest::of(b"q"),
        answers: Digest::of(b"x"),
        coverage: Coverage::new().digest(),
        counts: Counts {
            passed: 0,
            skipped: 0,
            files: 12,
            checked: 12,
        },
        lane,
        run: "20261203-174500-ab12".into(),
        started_ms: 1_764_780_000_000,
        finished_ms: 1_764_780_000_450,
        version: Some("oxlint 1.2.0".into()),
        producer_checkout: None,
        script_environment: None,
    }
}

#[test]
fn a_pass_record_round_trips_in_every_lane() {
    for lane in [
        Lane::StrictCertified,
        Lane::StrictRaw,
        Lane::operational("no read lease").unwrap(),
    ] {
        let record = record(lane);
        assert_eq!(PassRecord::decode(&record.encode().unwrap()), Ok(record));
    }
    let no_version = PassRecord {
        version: None,
        ..record(Lane::StrictRaw)
    };
    assert_eq!(
        PassRecord::decode(&no_version.encode().unwrap()),
        Ok(no_version)
    );
    let r = record(Lane::StrictRaw);
    assert_eq!(
        r.pass_digest(),
        fastgate_tree::pass_digest(&r.weak, &r.answers)
    );
}

#[test]
fn a_producer_checkout_suffix_round_trips_without_changing_the_pass_key() {
    let original = record(Lane::StrictCertified);
    let producer = Digest::of(b"producer checkout");
    let legacy = original.encode().unwrap();
    let mut bytes = legacy.clone();
    bytes.extend_from_slice(&32_u64.to_le_bytes());
    bytes.extend_from_slice(producer.as_bytes());

    let decoded = PassRecord::decode(&bytes).expect("a framed producer digest");
    assert_eq!(decoded.producer_checkout, Some(producer));
    assert_eq!(decoded.pass_digest(), original.pass_digest());
    assert_eq!(decoded.encode().unwrap(), bytes);
    assert_eq!(PassRecord::decode(&legacy), Ok(original));
    bytes.push(0);
    assert_eq!(PassRecord::decode(&bytes), Err(Error::TrailingBytes));
}

#[test]
fn a_damaged_pass_record_is_refused() {
    let bytes = record(Lane::StrictCertified).encode().unwrap();
    let mut trailing = bytes.clone();
    trailing.push(1);
    assert_eq!(PassRecord::decode(&trailing), Err(Error::TrailingBytes));
    assert_eq!(
        PassRecord::decode(&bytes[..bytes.len() - 1]),
        Err(Error::Truncated)
    );
    let backwards = PassRecord {
        finished_ms: 0,
        ..record(Lane::StrictRaw)
    };
    assert_eq!(
        backwards.encode(),
        Err(Error::BadField("finish before start"))
    );
    let mut retagged = bytes;
    retagged[8] = b'P';
    assert_eq!(PassRecord::decode(&retagged), Err(Error::UnknownTag));
}

#[test]
fn a_script_environment_is_attached_to_the_authenticated_producer() {
    let mut pass = record(Lane::StrictCertified);
    pass.script_environment = Some(Digest::of(b"complete script environment"));
    assert!(pass.encode().is_err());
    pass.producer_checkout = Some(Digest::of(b"producer"));
    let encoded = pass.encode().unwrap();
    assert_eq!(PassRecord::decode(&encoded), Ok(pass));
    assert!(PassRecord::decode(&encoded[..encoded.len() - 1]).is_err());
}
