use super::*;
use serde_json::json;

#[test]
fn copies_fit_only_above_a_measured_peak_and_its_margin() {
    let gib = 1 << 30;
    let surplus = |grant, peak| super::surplus(grant, peak, 25 * gib, |_, _| None);
    assert!(surplus(32 * gib, None).is_err());
    assert!(surplus(32 * gib, Some(26 * gib)).is_err());
    assert_eq!(surplus(32 * gib, Some(12 * gib)), Ok(17 * gib));
}

#[test]
fn a_shared_grant_keeps_the_measured_margin_before_files_can_use_machine_room() {
    let gib = 1 << 30;
    let offer = |bytes| {
        surplus(16 * gib, Some(16 * gib), 8 * gib, |minimum, wanted| {
            assert_eq!(minimum, 4 * gib + LEAST);
            assert_eq!(wanted, 12 * gib);
            Some(bytes)
        })
    };
    assert!(offer(4 * gib).is_err());
    assert_eq!(offer(6 * gib), Ok(2 * gib));
}

#[test]
fn the_compilers_and_tests_keep_the_same_width_with_a_ram_folder() {
    let disk = Allowance {
        memory: 32 << 30,
        most: Some(2 << 30),
    };
    let shared = Capacity::beside(disk, 16);
    assert_eq!(shared.jobs, 16);
    assert_eq!(Capacity::alone(disk, 16).jobs, 16);
    assert_eq!(
        surplus(shared.memory, Some(12 << 30), 1 << 30, |_, _| panic!(
            "already funded"
        )),
        Ok(17 << 30)
    );
    assert_eq!(disk.width(16, fastgate_lang_rust::jobs::CASE_BYTES), 16);
}

fn lane_folder() -> BuildFolder {
    BuildFolder::Lane(Lane {
        dir: std::path::PathBuf::from("/lanes/1/build"),
        id: "ws".into(),
        name: "build lane 1".into(),
        lock: (1, 2),
        ram: Some(std::path::PathBuf::from("/ram/target")),
        no_ram: None,
    })
}

fn ram_outcome(reason: Option<&str>) -> Outcome {
    Outcome::new().field(
        "targets",
        json!([
            {"name": "rust.a", "build_placement": "ram", "build_placement_reason": reason},
            {"name": "rust.b", "build_placement": "ram", "build_placement_reason": reason},
            {"name": "web.u", "build_placement": "disk", "build_placement_reason": "non-rust"},
        ]),
    )
}

fn target_placement(outcome: &Outcome, idx: usize) -> (Option<&str>, Option<&str>) {
    let (_, fields, _) = outcome.parts();
    let target = &fields["targets"][idx];
    (
        target["build_placement"].as_str(),
        target["build_placement_reason"].as_str(),
    )
}

#[test]
fn account_keeps_ram_when_nothing_compiled_or_all_in_ram() {
    let ram = BuildFolder::Ram("/ram/target".into());
    for summary in [
        PlacementSummary::default(),
        PlacementSummary {
            units: 10,
            units_in_ram: 10,
            ..PlacementSummary::default()
        },
    ] {
        let out = apply_account(ram_outcome(None), 0, summary.clone(), Some(&ram));
        assert_eq!(target_placement(&out, 0), (Some("ram"), None));
        let (_, fields, _) = out.parts();
        assert_eq!(fields["ram_builds"]["units"], summary.units);
        assert_eq!(fields["ram_builds"]["units_in_ram"], summary.units_in_ram);
    }
}

#[test]
fn account_reports_partial_ram_and_caps_reasons_at_top_three() {
    let summary = PlacementSummary {
        units: 62,
        units_in_ram: 40,
        disk_reasons: vec![
            ("no earlier build of it on the disk".into(), 20),
            ("ram.budget is full".into(), 2),
        ],
        ..PlacementSummary::default()
    };
    let ram = BuildFolder::Ram("/ram/target".into());
    let out = apply_account(ram_outcome(None), 0, summary.clone(), Some(&ram));
    let expected = "40 of 62 crate builds. The others: no earlier build of it on the disk (20), ram.budget is full (2)";
    assert_eq!(target_placement(&out, 0), (Some("ram"), Some(expected)));
    assert_eq!(target_placement(&out, 1), (Some("ram"), Some(expected)));
    assert_eq!(target_placement(&out, 2), (Some("disk"), Some("non-rust")));

    let lane = lane_folder();
    let out_lane = apply_account(ram_outcome(Some("build lane 1")), 0, summary, Some(&lane));
    let expected_lane = format!("build lane 1. {expected}");
    assert_eq!(
        target_placement(&out_lane, 0),
        (Some("ram"), Some(expected_lane.as_str()))
    );

    // At most three most frequent reasons are listed.
    let four = PlacementSummary {
        units: 20,
        units_in_ram: 5,
        disk_reasons: vec![
            ("r1".into(), 8),
            ("r2".into(), 4),
            ("r3".into(), 2),
            ("r4".into(), 1),
        ],
        ..PlacementSummary::default()
    };
    let out_four = apply_account(ram_outcome(None), 0, four, Some(&ram));
    assert_eq!(
        target_placement(&out_four, 0),
        (
            Some("ram"),
            Some("5 of 20 crate builds. The others: r1 (8), r2 (4), r3 (2)")
        )
    );
}

#[test]
fn account_demotes_zero_in_ram_to_disk_or_lane_unless_outputs_admitted() {
    let summary = PlacementSummary {
        units: 62,
        units_in_ram: 0,
        admitted: 0,
        disk_reasons: vec![("no earlier build of it on the disk".into(), 62)],
        ..PlacementSummary::default()
    };
    let ram = BuildFolder::Ram("/ram/target".into());
    let out = apply_account(ram_outcome(None), 0, summary.clone(), Some(&ram));
    assert_eq!(
        target_placement(&out, 0),
        (
            Some("disk"),
            Some("0 of 62 crate builds in RAM: no earlier build of it on the disk")
        )
    );

    let lane = lane_folder();
    let out_lane = apply_account(
        ram_outcome(Some("build lane 1")),
        0,
        summary.clone(),
        Some(&lane),
    );
    assert_eq!(
        target_placement(&out_lane, 0),
        (
            Some("lane"),
            Some("build lane 1. 0 of 62 crate builds in RAM: no earlier build of it on the disk")
        )
    );

    // With outputs admitted into RAM, placement stays `ram`.
    let with_output = PlacementSummary {
        admitted: 4096,
        ..summary
    };
    let out_kept = apply_account(ram_outcome(None), 0, with_output, Some(&ram));
    assert_eq!(
        target_placement(&out_kept, 0),
        (
            Some("ram"),
            Some("0 of 62 crate builds in RAM: no earlier build of it on the disk")
        )
    );
}

#[test]
fn each_target_is_told_what_its_own_build_wrote_to_ram() {
    let row = |outcome: &Outcome, idx: usize| {
        let (_, fields, _) = outcome.parts();
        fields["targets"][idx].clone()
    };
    let summary = PlacementSummary {
        units: 3,
        units_in_ram: 3,
        written: Some([("rust.a".to_owned(), 4096)].into()),
        ..PlacementSummary::default()
    };
    let out = apply_account(ram_outcome(None), 0, summary, None);
    assert_eq!(row(&out, 0)["ram_write_bytes"], 4096);
    assert_eq!(row(&out, 1)["ram_write_bytes"], 0, "it built nothing");
    assert_eq!(row(&out, 2).get("ram_write_bytes"), None, "on disk");
    let unread = apply_account(ram_outcome(None), 0, PlacementSummary::default(), None);
    assert!(row(&unread, 0)["ram_write_bytes"].is_null());
    assert!(row(&unread, 0).get("ram_write_bytes").is_some());

    let refused = PlacementSummary {
        units: 2,
        disk_reasons: vec![("ram.budget is full".into(), 2)],
        written: Some(Default::default()),
        ..PlacementSummary::default()
    };
    let out = apply_account(ram_outcome(None), 0, refused, None);
    assert_eq!(row(&out, 0)[RAM_SKIPPED], "ram.budget is full");
    assert_eq!(row(&out, 2).get(RAM_SKIPPED), None);
}
