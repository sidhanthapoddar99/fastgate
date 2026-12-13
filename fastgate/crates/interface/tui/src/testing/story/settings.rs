//! The settings in force in the folder in view, and what fastgate can use on the machine.

use super::{FASTGATE, HOME, NOW, tree};
use fastgate_status::{Capability, ConfigRow, ConfigView, Switch};

/// Set in a file: key, value, and the place.
const CHANGED: [(&str, &str, &str); 7] = [
    ("reserve.cpu", "8 threads", "GLOBAL:3:1"),
    ("reserve.memory", "16 GiB", "GLOBAL:4:1"),
    ("retention.keep-days", "14", "GLOBAL:9:1"),
    ("general.id", "fastgate", "fastgate.toml:2:1"),
    ("test.budget", "1s", "fastgate.toml:6:1"),
    ("target.fastgate.runner", "rust", "fastgate.toml:11:1"),
    (
        "database.main.build-env.API_TOKEN",
        "[redacted]",
        "fastgate.toml:31:1",
    ),
];

/// Not set, so the built-in value holds.
const DEFAULTS: &str = "\
general.include=[]|general.show-insights=true|general.tier=fast|test.fail-fast=true|\
selection.ignore-untracked=[]|cache.git-ignore=true|cache.include-ignored=[]|\
cache.default-excludes=true|cache.exclude=[]|cache.strip-session-env=[]|cache.env-mode=inherit|\
cache.pass-env=[]|log.enabled=true|beta.intelligence.enabled=false|rust.test.build-once=true|\
rust.test.one-target=alone|reserve.memory-floor=1.5GiB|reserve.disk-floor=5%|\
reserve.starve-after=10m|retention.max-pass-bytes=536870912|retention.max-trace-bytes=67108864|\
db.memory=3g|db.tmpfs=2g|db.max-connections=400|db.idle-stop-minutes=30|\
database.main.image=postgres:18|database.main.schemas=[]|database.main.settings=[]|\
database.main.initdb-args=[]|database.main.shards=1|database.main.description=|\
target.fastgate.root=fastgate|target.fastgate.paths=[]|target.fastgate.packages=[]|\
target.fastgate.features=[]|target.fastgate.needs=[]|target.fastgate.owns=[]|\
target.fastgate.reaches=[]|target.fastgate.reads=[]|target.fastgate.wrap=[]|\
target.fastgate.case-wrap=[]|target.fastgate.cache-inputs=none|target.fastgate.doc=true|\
target.fastgate.git-ignore=true|target.fastgate.include-ignored=[]|target.fastgate.tier=fast|\
target.fastgate.selection=changed|target.fastgate.path-independent=false|\
target.fastgate.run-ignored=false|target.fastgate.description=|target.lint.rung=lint|\
target.lint.paths=[]|target.lint.needs=[]|target.lint.reads=[]|target.lint.tier=fast|\
target.lint.cache-inputs=none|target.lint.description=";

pub(super) fn config() -> ConfigView {
    let global = format!("{HOME}/.fastgate/fastgate.toml");
    let row = |key: &str, value: &str, source: String, overrides| ConfigRow {
        key: key.into(),
        value: value.into(),
        source,
        overrides,
    };
    let changed = CHANGED.map(|(key, value, source)| {
        let overrides = u32::from(key == "test.budget");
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
        file: format!("{root}/fastgate.toml").into(),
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
            "the queue starts nothing while memory pressure is high",
        ),
        on(
            "write-cap",
            "write cap: sampled (may miss short-lived reaped children)",
            "A run reports enforced after verifying delegated I/O accounting in its own cgroup.",
        ),
    ]
}
