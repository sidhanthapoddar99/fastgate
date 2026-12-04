use super::{RECORD, project, toolchain, tools};
use crate::common::{self, Sample, fixture};
use serde_json::Value;

#[test]
fn a_retired_recorders_real_peak_sizes_the_next_recorded_run() {
    if common::guard_off() {
        return;
    }
    const MIB: u64 = 1 << 20;
    let sample = project("#[test] fn passes() {}\n");
    let (path, home, rustup) = toolchain(&sample);
    let environment: Vec<_> = tools(&path, &home, &rustup)
        .into_iter()
        .chain(RECORD.iter().copied())
        .chain([("FG_TEST_COLD_MEMORY_MIB", "2048")])
        .collect();
    let (cold_peak, cold_cap) = run(&sample, &environment);
    let (_, measured_cap) = run(&sample, &environment);
    let expected = (cold_peak + cold_peak / 4).div_ceil(MIB) * MIB;
    assert!(expected < cold_cap, "peak {cold_peak}, cold cap {cold_cap}");
    assert_eq!(measured_cap, expected);
}

fn run(sample: &Sample, environment: &[(&str, &str)]) -> (u64, u64) {
    let output = fixture::run(
        sample.dir.path(),
        &sample.home.path().join("fastgate"),
        &["run", "--no-cache", "rust", "--json"],
        environment,
    );
    assert_eq!(common::code(&output), 0, "{}", common::stderr(&output));
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["cases"]["passed"], 1);
    let log = std::fs::read_to_string(document["targets"][0]["log"].as_str().unwrap()).unwrap();
    let (peak, cap) = log
        .lines()
        .find_map(|line| {
            let (_, measure) = line.split_once("Rust recorder peak ")?;
            let (peak, cap) = measure.split_once(" bytes at a hard cap of ")?;
            Some((
                peak.parse().ok()?,
                cap.strip_suffix(" bytes")?.parse().ok()?,
            ))
        })
        .unwrap_or_else(|| panic!("{log}"));
    (peak, cap)
}
