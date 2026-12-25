//! `~/.fastgate/fastgate.toml` becomes `fastgate.yaml` and `languages/`. Only what holds for a
//! computer stays there; what can change a result belongs to a project.

use super::draft::Draft;
use super::note::NoteKind;
use crate::config::form::yaml::Map;
use fastgate_base::config_files::{MAIN, OLD_MAIN};

const ORDER: [&str; 11] = [
    "checks",
    "check-updates",
    "show-insights",
    "run-graph",
    "reserve",
    "ram",
    "retention",
    "log",
    "vulnerabilities",
    "resources",
    "",
];

/// The new file of a computer whose old settings need none.
pub(super) const NOTHING: &str =
    "# The settings of this computer, for every project. Nothing is set.\n";

pub(super) fn write(draft: &mut Draft<'_>) {
    let header = draft.comments.header(std::path::Path::new(OLD_MAIN));
    let mut map = Map::open();
    let mut checks = Map::open();
    draft.copy(&mut checks, "case-limit", &["test", "budget"]);
    draft.copy(&mut checks, "parallel", &["test", "parallel"]);
    draft.copy(&mut checks, "fail-fast", &["test", "fail-fast"]);
    map.put_full("checks", checks);
    draft.copy(&mut map, "check-updates", &["general", "check-updates"]);
    draft.copy(&mut map, "show-insights", &["general", "show-insights"]);
    draft.copy(&mut map, "run-graph", &["cache", "run-graph"]);
    for key in [
        "reserve",
        "ram",
        "retention",
        "log",
        "vulnerabilities",
        "resources",
    ] {
        draft.copy(&mut map, key, &[key]);
        if let Some(section) = map.map_mut(key) {
            section.shape = Map::open().shape;
        }
    }
    map.sort(&ORDER);
    draft.page(MAIN, header, map);
    let mut rust = Map::open();
    draft.copy(&mut rust, "share-builds", &["rust", "test", "share-builds"]);
    draft.page("languages/rust.yaml", Vec::new(), rust);
    notes(draft);
}

fn notes(draft: &mut Draft<'_>) {
    let project = "changes a result, so it belongs to each project: write it under `checks:` of \
                   its `.fastgate/fastgate.yaml`";
    for key in ["reuse", "strip-session-env", "env-mode", "pass-env"] {
        draft.note_at(NoteKind::ByHand, &["cache", key], project);
    }
    let profile = "holds for a project now: write it into `.fastgate/languages/rust.yaml`";
    draft.note_at(NoteKind::ByHand, &["rust", "test", "profile"], profile);
    draft.note_at(
        NoteKind::Dropped,
        &["general", "tier"],
        "goes, because `limit` is enough",
    );
    for key in ["build-once", "one-target"] {
        draft.note_at(
            NoteKind::Dropped,
            &["rust", "test", key],
            "goes: fastgate decides it",
        );
    }
    let one = "goes: one value holds for all of a computer's checks, under `checks`";
    let wide: [&[&str]; 12] = [
        &["lint", "parallel"],
        &["format", "parallel"],
        &["typecheck", "parallel"],
        &["rust", "parallel"],
        &["rust", "test", "parallel"],
        &["rust", "test", "budget"],
        &["rust", "lint", "parallel"],
        &["rust", "typecheck", "parallel"],
        &["typescript"],
        &["python", "parallel"],
        &["python", "test"],
        &["go"],
    ];
    for path in wide {
        draft.note_at(NoteKind::ByHand, path, one);
    }
    let database = [
        (
            "memory",
            NoteKind::Dropped,
            "goes: fastgate learns it from earlier runs",
        ),
        (
            "tmpfs",
            NoteKind::ByHand,
            "stands in a service now: `PG_DATA_SIZE` under its `env`",
        ),
        (
            "max-connections",
            NoteKind::ByHand,
            "stands in a service now: `max_connections` in its `run`",
        ),
        (
            "idle-stop-minutes",
            NoteKind::Dropped,
            "goes: fastgate decides it",
        ),
    ];
    for (key, kind, text) in database {
        draft.note_at(kind, &["db", key], text);
    }
}
