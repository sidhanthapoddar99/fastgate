//! The settings of the story's project, as the program would hand them to the view: a few of each
//! kind, set in each layer, one overridden by a variable, and one the view does not edit.

mod files;
mod more;

pub(crate) use files::text;

use crate::catalogue::{
    Catalogue, Change, Entry, From, Held, Integration, Kind, Layer, Saved, Value,
};

pub(super) const ROOT: &str = "/home/dev/projects/fastgate/.worktrees/slot-3";
const HOME_FILE: &str = "/home/dev/.fastgate/fastgate.toml";

pub(super) fn file(layer: Layer) -> String {
    match layer {
        Layer::Global => HOME_FILE.to_owned(),
        Layer::Project => format!("{ROOT}/fastgate.toml"),
        Layer::Local => format!("{ROOT}/fastgate.local.toml"),
    }
}

/// The main file of each of these layers.
pub(super) fn main_files(layers: &[Layer]) -> Vec<(Layer, String)> {
    layers.iter().map(|layer| (*layer, file(*layer))).collect()
}

pub(super) fn held(value: &str, layer: Layer, line: u32) -> Held {
    Held {
        value: value.to_owned(),
        from: From::Layer(layer),
        file: format!("{}:{line}", file(layer)),
    }
}

pub(super) fn entry(
    key: &str,
    group: &str,
    about: &str,
    kind: Kind,
    default: Option<&str>,
) -> Entry {
    Entry {
        key: key.to_owned(),
        group: group.to_owned(),
        about: about.to_owned(),
        kind,
        default: default.map(str::to_owned),
        name: key.split_once('.').map_or(key, |(_, name)| name).to_owned(),
        files: main_files(&Layer::ALL),
        set: Vec::new(),
        note: None,
        setup: None,
    }
}

pub(super) fn size() -> Kind {
    Kind::Text {
        pattern: Some(r"^[0-9]+(\.[0-9]+)? ?(B|KiB|MiB|GiB|TiB|KB|MB|GB|TB)$".to_owned()),
        example: Some("2 GiB".to_owned()),
    }
}

pub(super) fn duration() -> Kind {
    Kind::Text {
        pattern: Some(r"^[0-9]+(ms|s|m|h)$".to_owned()),
        example: Some("90s".to_owned()),
    }
}

fn general() -> Vec<Entry> {
    let mut tier = entry(
        "general.tier",
        "general",
        "Which checks a run picks when it is not told: the quick ones, or every one.",
        Kind::OneOf(vec![
            (
                "quick".into(),
                "lint, format and the tests the change reaches".into(),
            ),
            ("full".into(), "every check of every target".into()),
        ]),
        Some("\"quick\""),
    );
    tier.set = vec![
        Held {
            value: "\"full\"".into(),
            from: From::Env("FASTGATE_TIER".into()),
            file: String::new(),
        },
        held("\"quick\"", Layer::Project, 4),
    ];
    let mut insights = entry(
        "show-insights",
        "general",
        "Whether a run ends with a tip about what would make it faster.",
        Kind::Flag,
        Some("true"),
    );
    insights.files = main_files(&[Layer::Global, Layer::Project, Layer::Local]);
    insights.set = vec![held("false", Layer::Global, 3)];
    insights.setup = Some("show-insights".into());
    let mut updates = entry(
        "general.check-updates",
        "general",
        "Whether fastgate looks for a newer release once a day, while a person uses it.",
        Kind::Flag,
        Some("true"),
    );
    updates.files = main_files(&[Layer::Global]);
    vec![tier, insights, updates]
}

fn test() -> Vec<Entry> {
    let mut budget = entry(
        "test.budget",
        "test",
        "How long one run of the tests may take before fastgate stops it.",
        duration(),
        Some("\"10m\""),
    );
    budget.set = vec![
        held("\"4m\"", Layer::Local, 2),
        held("\"6m\"", Layer::Project, 9),
    ];
    let mut parallel = entry(
        "test.parallel",
        "test",
        "Whether tests may run side by side. Unset: they may.",
        Kind::Flag,
        None,
    );
    parallel.set = vec![held("false", Layer::Project, 10)];
    vec![budget, parallel]
}

fn machine() -> Vec<Entry> {
    let mut reserve = entry(
        "reserve.cpu",
        "reserve",
        "The cores tests may use on this machine.",
        Kind::Text {
            pattern: Some(r"^[0-9]+%?$".to_owned()),
            example: Some("75%".to_owned()),
        },
        Some("\"75%\""),
    );
    reserve.files = main_files(&[Layer::Global]);
    reserve.set = vec![held("\"90%\"", Layer::Global, 6)];
    reserve.setup = Some("reserve.cpu".into());
    let mut passes = entry(
        "retention.max-pass-bytes",
        "retention",
        "How much room the passes kept for reuse may take, across every project.",
        size(),
        Some("\"512 MiB\""),
    );
    passes.files = main_files(&[Layer::Global, Layer::Project, Layer::Local]);
    passes.setup = Some("retention.max-pass-bytes".into());
    vec![reserve, passes]
}

fn boundary() -> Vec<Entry> {
    let mut paths = entry(
        "boundary.core.paths",
        "boundary core",
        "The files that belong to this boundary, as globs from the project's root.",
        Kind::List,
        None,
    );
    paths.files = main_files(&[Layer::Project, Layer::Local]);
    paths.set = vec![held(
        "[\"crates/**\", \"Cargo.toml\", \"Cargo.lock\"]",
        Layer::Project,
        14,
    )];
    paths.note = Some(
        "fastgate keeps passes only while the boundary's file is committed; a local value keeps \
         none."
            .into(),
    );
    let mut runner = entry(
        "target.fastgate.runner",
        "target fastgate",
        "What runs this target's tests.",
        Kind::OneOf(vec![
            (
                "cargo".into(),
                "Cargo builds and lists the test harnesses".into(),
            ),
            ("nextest".into(), "cargo-nextest runs the tests".into()),
        ]),
        None,
    );
    runner.files = main_files(&[Layer::Project, Layer::Local]);
    runner.set = vec![held("\"cargo\"", Layer::Project, 20)];
    let mut rules = entry(
        "rule",
        "rules",
        "Which targets a changed path reaches, in order.",
        Kind::Other,
        None,
    );
    rules.files = main_files(&[Layer::Project]);
    rules.set = vec![held("2 rules", Layer::Project, 30)];
    vec![paths, runner, rules]
}

/// Every setting the story shows.
pub(crate) fn story() -> Catalogue {
    let mut entries = general();
    entries.extend(test());
    entries.extend(machine());
    entries.extend(boundary());
    entries.extend(more::entries());
    Catalogue {
        root: Some(ROOT.to_owned()),
        files: Layer::ALL.iter().map(|l| (*l, file(*l))).collect(),
        entries,
        sources: files::sources(),
        problems: Vec::new(),
    }
}

/// The value as TOML writes it.
fn written(value: &Value) -> String {
    match value {
        Value::Flag(on) => on.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Text(text) => format!("{text:?}"),
        Value::List(items) => {
            let items: Vec<String> = items.iter().map(|i| format!("{i:?}")).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

/// Saves into the story's settings as the program would: refused where the layer may not hold
/// the key, a no-op where the file already says so.
pub(crate) fn save(
    catalogue: &mut Catalogue,
    layer: Layer,
    key: &str,
    change: Change,
) -> Result<Saved, String> {
    let entry = catalogue.entries.iter_mut().find(|e| e.key == key);
    let entry = entry.ok_or_else(|| format!("fastgate has no setting {key}"))?;
    if entry.file(layer).is_none() {
        return Err(format!("{key} cannot be set in the {} file", layer.name()));
    }
    let was = entry.set.iter().position(|h| h.from == From::Layer(layer));
    let now = match change {
        Change::Set(value) => Some(held(&written(&value), layer, 1)),
        Change::Remove => None,
    };
    let changed = was.map(|at| &entry.set[at]).map(|h| &h.value) != now.as_ref().map(|h| &h.value);
    if let Some(at) = was {
        entry.set.remove(at);
    }
    if let Some(now) = now {
        // Env and flags stand above every file; a file's place among the others is its layer's.
        let above = entry.set.iter().take_while(|h| match &h.from {
            From::Layer(other) => *other > layer,
            _ => true,
        });
        let at = above.count();
        entry.set.insert(at, now);
    }
    Ok(Saved {
        file: file(layer),
        changed,
        in_force: entry.in_force(),
    })
}

/// The agents the story's skill can be added to.
pub(crate) fn integrations() -> Vec<Integration> {
    vec![Integration {
        agent: "Claude Code".into(),
        steps: vec![(
            "Add the plugin's marketplace".into(),
            "/plugin marketplace add example/marketplace".into(),
        )],
    }]
}
