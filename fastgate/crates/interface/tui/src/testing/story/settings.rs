//! The settings in force in the folder in view, and what fastgate can use on the machine.

use super::{FASTGATE, HOME, NOW, tree};
use fastgate_status::{Capability, ConfigRow, ConfigView, Switch};

/// Set in a file: key, value, and the place.
const CHANGED: [(&str, &str, &str); 8] = [
    ("reserve.cpu", "90%", "GLOBAL:5:8"),
    ("retention.listed-runs", "2500", "GLOBAL:8:16"),
    ("show-insights", "false", "GLOBAL:2:16"),
    ("id", "fastgate", ".fastgate/fastgate.yaml:2:5"),
    ("checks.limit", "4m", ".fastgate/local/fastgate.yaml:2:10"),
    (
        "checks.env.API_TOKEN",
        "[redacted]",
        ".fastgate/fastgate.yaml:9:16",
    ),
    (
        "fastgate.language",
        "rust",
        ".fastgate/boundaries/fastgate.yaml:3:11",
    ),
    (
        "fastgate.reuse",
        "false",
        ".fastgate/boundaries/fastgate.yaml:7:12",
    ),
];

/// Not set, so the built-in value holds.
const DEFAULTS: &str = "\
checks.case-limit=30s|checks.fail-fast=true|checks.parallel=true|checks.reuse=true|\
check-updates=true|run-graph=beside|log.enabled=true|reserve.memory-floor=1.5GiB|\
reserve.disk-floor=5%|reserve.starve-after=10m|retention.max-pass-bytes=536870912|\
fastgate.reads=[]|fastgate.when=always|fastgate.lint=true|languages.rust.no-deps=true|\
languages.rust.share-builds=auto";

pub(super) fn config() -> ConfigView {
    let global = format!("{HOME}/.fastgate/fastgate.yaml");
    let row = |key: &str, value: &str, source: String, overrides| ConfigRow {
        key: key.into(),
        value: value.into(),
        source,
        overrides,
    };
    let changed = CHANGED.map(|(key, value, source)| {
        let overrides = u32::from(key == "checks.limit");
        row(key, value, source.replace("GLOBAL", &global), overrides)
    });
    let defaults = DEFAULTS.split('|').map(|line| {
        let (key, value) = line.split_once('=').expect("a key and its value");
        row(key, value, "built-in default".into(), 0)
    });
    let mut rows: Vec<ConfigRow> = changed.into_iter().chain(defaults).collect();
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    let root = tree(FASTGATE, "slot-3");
    ConfigView {
        file: format!("{root}/.fastgate/fastgate.yaml").into(),
        root: root.into(),
        rows,
        warnings: Vec::new(),
        read_at_ms: NOW as u64 - 2_000,
    }
}

/// Four of them, and the disk's wear is the fifth, which the disks say themselves.
pub(super) fn abilities() -> Vec<Capability> {
    let on = |name: &str, title: &str, detail: &str| Capability {
        name: name.into(),
        title: title.into(),
        state: Switch::On,
        detail: detail.into(),
        enable: None,
        waits_for: None,
    };
    vec![
        on(
            "systemd-scopes",
            "Runs in systemd user scopes",
            "each run's processes live in a scope of their own, measured by its cgroup",
        ),
        Capability {
            state: Switch::Off,
            enable: Some("fastgate doctor --fix io-accounting".into()),
            ..on(
                "io-accounting",
                "Bytes written, from the cgroup",
                "the user manager does not expose `io`: measured with the per-tree counter",
            )
        },
        on(
            "pressure",
            "Memory pressure stop",
            "the queue starts nothing while memory is short and its pressure is high",
        ),
        on(
            "write-cap",
            "write cap: sampled (may miss short-lived reaped children)",
            "A run reports enforced after verifying delegated I/O accounting in its own cgroup.",
        ),
    ]
}
