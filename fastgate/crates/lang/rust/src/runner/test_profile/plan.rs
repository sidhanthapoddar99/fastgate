//! Per-crate Cargo `[profile.test]` table planning from resolved workspace/dependency crates and
//! existing Cargo profile selectors.

use crate::metadata::profile as resolved;
use crate::metadata::runner as runner_meta;
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::{ProfileValue, Source, TestProfile};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use toml::{Table, Value};

/// A profile field fastgate can set crate by crate.
#[derive(Debug)]
pub(super) struct Field {
    pub name: &'static str,
    /// Whether its wide value covers dependencies too. The wide value of the others covers own
    /// crates only, and gives way to a Cargo table that names the crate.
    every_crate: bool,
}

pub(super) const FIELDS: [Field; 4] = [
    Field {
        name: "opt-level",
        every_crate: false,
    },
    Field {
        name: "debug",
        every_crate: true,
    },
    Field {
        name: "codegen-units",
        every_crate: false,
    },
    Field {
        name: "split-debuginfo",
        every_crate: true,
    },
];

/// The selectors of Cargo's own `[profile.<p>.package.<sel>]` tables along the `test` inheritance
/// chain, each with the names of the fields its tables set.
pub(super) type Existing = BTreeMap<String, BTreeSet<&'static str>>;

/// Minimal package record needed for selector resolution and override planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CrateInfo {
    pub name: String,
    pub version: String,
    pub is_own: bool,
    pub is_proc_macro: bool,
    pub is_target_dep: bool,
}

/// Graph of crates available for profile planning.
#[derive(Debug, Default)]
pub(super) struct CrateGraph {
    pub crates: Vec<CrateInfo>,
    pub has_full_graph: bool,
}

impl CrateGraph {
    /// Builds a workspace-only view from `--no-deps` metadata (zero extra Cargo call).
    pub(super) fn from_runner(meta: &runner_meta::Metadata) -> Self {
        let crates = meta
            .packages
            .iter()
            .filter(|pkg| {
                meta.workspace_members.is_empty() || meta.workspace_members.contains(&pkg.id)
            })
            .map(|pkg| {
                let is_proc_macro = pkg
                    .targets
                    .iter()
                    .any(|t| t.kind.iter().any(|k| k == "proc-macro"));
                CrateInfo {
                    name: pkg.name.clone(),
                    version: pkg.version.clone(),
                    is_own: true,
                    is_proc_macro,
                    is_target_dep: false,
                }
            })
            .collect();
        Self {
            crates,
            has_full_graph: false,
        }
    }

    /// Builds the full crate graph from resolved `cargo metadata`, computing non-build /
    /// non-proc-macro target dependencies via BFS from workspace members.
    pub(super) fn from_resolved(meta: &resolved::Metadata) -> Self {
        let proc_macros: BTreeSet<&str> = meta
            .packages
            .iter()
            .filter(|pkg| {
                pkg.targets
                    .iter()
                    .any(|t| t.kind.iter().any(|k| k == "proc-macro"))
            })
            .map(|pkg| pkg.id.as_str())
            .collect();
        let target_deps = compute_target_deps(meta, &proc_macros);
        let crates = meta
            .packages
            .iter()
            .map(|pkg| {
                let is_own = meta.workspace_members.contains(&pkg.id);
                let is_proc_macro = proc_macros.contains(pkg.id.as_str());
                let is_target_dep = !is_own && target_deps.contains(pkg.id.as_str());
                CrateInfo {
                    name: pkg.name.clone(),
                    version: pkg.version.clone(),
                    is_own,
                    is_proc_macro,
                    is_target_dep,
                }
            })
            .collect();
        Self {
            crates,
            has_full_graph: true,
        }
    }

    /// Outside crates by name and version, for a profile that names each one.
    pub(super) fn named(crates: impl IntoIterator<Item = (String, String)>) -> Self {
        let crates = crates.into_iter().map(|(name, version)| CrateInfo {
            name,
            version,
            is_own: false,
            is_proc_macro: false,
            is_target_dep: true,
        });
        Self {
            crates: crates.collect(),
            has_full_graph: false,
        }
    }

    fn name_counts(&self) -> BTreeMap<&str, usize> {
        let mut counts = BTreeMap::new();
        for c in &self.crates {
            *counts.entry(c.name.as_str()).or_insert(0) += 1;
        }
        counts
    }
}

/// BFS from workspace members along target-side edges (`normal` from non-proc-macro crates,
/// `dev` from workspace members — and only `dev` from proc-macro members), stopping before
/// build-only and `proc-macro` crates so Cargo's `build-override` stays intact.
fn compute_target_deps<'a>(
    meta: &'a resolved::Metadata,
    proc_macros: &BTreeSet<&str>,
) -> BTreeSet<&'a str> {
    let Some(resolve) = &meta.resolve else {
        return BTreeSet::new();
    };
    let nodes: BTreeMap<&str, &resolved::Node> = resolve
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let mut visited: BTreeSet<&str> = meta.workspace_members.iter().map(String::as_str).collect();
    let mut queue: VecDeque<&str> = visited.iter().copied().collect();
    let mut target_deps = BTreeSet::new();

    while let Some(id) = queue.pop_front() {
        let Some(node) = nodes.get(id) else {
            continue;
        };
        let from_ws = meta.workspace_members.contains(id);
        let from_pm = proc_macros.contains(id);
        for dep in &node.deps {
            if !is_target_edge(&dep.dep_kinds, from_ws, from_pm) {
                continue;
            }
            let dep_id = dep.pkg.as_str();
            if proc_macros.contains(dep_id) {
                continue;
            }
            if visited.insert(dep_id) {
                if !meta.workspace_members.contains(dep_id) {
                    target_deps.insert(dep_id);
                }
                queue.push_back(dep_id);
            }
        }
    }
    target_deps
}

fn is_target_edge(kinds: &[resolved::DepKind], from_ws: bool, from_pm: bool) -> bool {
    if from_pm {
        return from_ws && kinds.iter().any(|k| k.kind.as_deref() == Some("dev"));
    }
    if kinds.is_empty() {
        return true;
    }
    kinds
        .iter()
        .any(|k| k.kind.is_none() || (from_ws && k.kind.as_deref() == Some("dev")))
}

/// Validates every crate named in project/include/extra/local/flag `[rust.test.profile.package.*]`
/// against the known crates of all workspaces in the project, returning `FG2039` with a typo
/// suggestion (and any missing/unreadable other-workspace `Cargo.lock` paths) when absent from
/// all of them.
pub(super) fn validate_strict_packages(
    strict: &BTreeMap<String, Source>,
    known_crates: &[(String, String)],
    lock_notes: &[String],
) -> fastgate_diag::Result<()> {
    let known_names: BTreeSet<&str> = known_crates.iter().map(|(n, _)| n.as_str()).collect();
    for (spec, source) in strict {
        let matched = known_crates
            .iter()
            .any(|(name, version)| selector_matches(spec, name, version));
        if !matched {
            let suggestion = closest_crate_name(spec, &known_names);
            let mut message = match suggestion {
                Some(near) => format!(
                    "`profile` sets values for the package `{spec}`, and no crate of this project has this name; did you mean `{near}`?"
                ),
                None => format!(
                    "`profile` sets values for the package `{spec}`, and no crate of this project has this name"
                ),
            };
            if !lock_notes.is_empty() {
                message.push_str(&format!(
                    " (could not check other workspace lock file: {})",
                    lock_notes.join(", ")
                ));
            }
            let diag = Diagnostic::error(&codes::config::UNKNOWN_PROFILE_CRATE, message);
            let key = format!("rust.test.profile.package.{spec}");
            return Err(source.place(diag, &key).boxed());
        }
    }
    Ok(())
}

/// fastgate's profile settings as TOML, because each value serializes as Cargo reads it.
pub(super) struct Settings(Table);

impl Settings {
    pub(super) fn new(profile: &TestProfile) -> Result<Self, String> {
        Table::try_from(profile)
            .map(Self)
            .map_err(|why| why.to_string())
    }

    fn wide(&self, field: &Field) -> Option<&Value> {
        self.0.get(field.name)
    }

    fn dependencies(&self, field: &Field) -> Option<ProfileValue<&Value>> {
        chosen(self.0.get("dependencies")?, field)
    }

    /// Joins the package tables that name `c` field by field, so a more specific version selector
    /// wins over a shorter version prefix or a bare crate name.
    fn package(&self, field: &Field, c: &CrateInfo) -> Option<ProfileValue<&Value>> {
        let tables = self.0.get("package")?.as_table()?;
        tables
            .iter()
            .filter(|(spec, _)| selector_matches(spec, &c.name, &c.version))
            .filter_map(|(spec, table)| Some((selector_specificity(spec), chosen(table, field)?)))
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, value)| value)
    }

    /// What the package tables, or else the dependency table, say about `c`.
    fn narrow(&self, field: &Field, c: &CrateInfo) -> Option<ProfileValue<&Value>> {
        self.package(field, c)
            .or_else(|| self.dependencies(field).filter(|_| c.is_target_dep))
    }

    /// The value fastgate sets for `c`: its package table's, then the own or dependency value,
    /// then nothing, so the project's value stands.
    fn value(&self, field: &Field, c: &CrateInfo) -> Option<&Value> {
        match self.narrow(field, c) {
            Some(narrow) => narrow.into_option(),
            None => self
                .wide(field)
                .filter(|_| !c.is_proc_macro && (c.is_own || c.is_target_dep && field.every_crate)),
        }
    }

    /// Whether fastgate sets `field` on a crate that Cargo's `selector` covers. A graph of only
    /// the workspace lists no dependency, so there a value for every crate counts as covering it.
    pub(super) fn covers(&self, selector: &str, field: &Field, graph: &CrateGraph) -> bool {
        let unlisted = !graph.has_full_graph && field.every_crate && self.wide(field).is_some();
        unlisted
            || graph.crates.iter().any(|c| {
                let matched = if selector == "*" {
                    !c.is_own
                } else {
                    selector_matches(selector, &c.name, &c.version)
                };
                matched && self.value(field, c).is_some()
            })
    }
}

/// What a dependency or package table says about `field`.
fn chosen<'a>(table: &'a Value, field: &Field) -> Option<ProfileValue<&'a Value>> {
    let value = table.get(field.name)?;
    Some(match value.as_str() {
        Some("project") => ProfileValue::Project,
        _ => ProfileValue::Value(value),
    })
}

/// Builds the TOML text of the profile `of`, or `None` when nothing needs to be written (so no
/// `--config` is passed to Cargo). Only the tests' own profile gets values for every crate; another
/// one names each crate of `graph`.
pub(super) fn render_profile_toml(
    settings: &Settings,
    existing: &Existing,
    graph: &CrateGraph,
    of: &str,
) -> Result<Option<String>, String> {
    validate_existing_selectors(existing)?;
    let mut planner = Planner {
        settings,
        existing,
        graph,
        wide: of == super::TEST,
        name_counts: graph.name_counts(),
        test: Table::new(),
        packages: BTreeMap::new(),
    };
    if planner.wide
        && let Some(incremental) = settings.0.get("incremental")
    {
        planner
            .test
            .insert("incremental".into(), incremental.clone());
    }
    for every_crate in [true, false] {
        for field in FIELDS.iter().filter(|f| f.every_crate == every_crate) {
            planner.apply(field)?;
        }
    }
    let Planner {
        mut test, packages, ..
    } = planner;
    if !packages.is_empty() {
        let tables = packages.into_iter().map(|(sel, t)| (sel, Value::Table(t)));
        test.insert("package".into(), Value::Table(tables.collect()));
    }
    if test.is_empty() {
        return Ok(None);
    }
    let profile = Table::from_iter([(of.into(), Value::Table(test))]);
    toml::to_string(&Table::from_iter([(
        "profile".into(),
        Value::Table(profile),
    )]))
    .map(Some)
    .map_err(|why| why.to_string())
}

/// The tables written so far, with what decides them.
struct Planner<'a> {
    settings: &'a Settings,
    existing: &'a Existing,
    graph: &'a CrateGraph,
    /// Whether a value may stand for every crate at once.
    wide: bool,
    name_counts: BTreeMap<&'a str, usize>,
    test: Table,
    packages: BTreeMap<String, Table>,
}

impl Planner<'_> {
    fn apply(&mut self, field: &Field) -> Result<(), String> {
        let (settings, crates) = (self.settings, &self.graph.crates);
        let desired: Vec<(&CrateInfo, Option<&Value>)> = crates
            .iter()
            .filter(|c| {
                // A value for every crate leaves build-only crates and procedural macros alone.
                let covered = (c.is_own || c.is_target_dep) && !c.is_proc_macro;
                !field.every_crate || covered || settings.package(field, c).is_some()
            })
            .map(|c| {
                let value = settings.value(field, c);
                (c, value.filter(|_| !self.gives_way(field, c)))
            })
            .collect();
        check_selector_conflicts(field.name, self.existing, &desired)?;

        // A crate that keeps the project's value rules out `[profile.test]`, which would reach it
        // too, so then every other crate gets a table of its own.
        let project = |choice| matches!(choice, Some(ProfileValue::Project));
        let escaped = crates.iter().any(|c| {
            project(settings.package(field, c))
                || c.is_target_dep && project(settings.dependencies(field))
        });
        let whole = self.wide && field.every_crate && !escaped;
        if whole && let Some(value) = settings.wide(field) {
            self.test.insert(field.name.into(), value.clone());
            for (sel, fields) in self.existing {
                if fields.contains(field.name) {
                    self.write(sel.clone(), field, value);
                }
            }
        }
        for (c, value) in desired {
            if let Some(value) = value
                && (!whole || settings.narrow(field, c).is_some())
            {
                for sel in selectors_for(
                    c,
                    self.existing,
                    &self.name_counts,
                    self.graph.has_full_graph,
                ) {
                    self.write(sel, field, value);
                }
            }
        }
        Ok(())
    }

    fn write(&mut self, selector: String, field: &Field, value: &Value) {
        let table = self.packages.entry(selector).or_default();
        table.insert(field.name.into(), value.clone());
    }

    /// Whether a Cargo table that names `c` keeps its value of `field` against a wide one.
    fn gives_way(&self, field: &Field, c: &CrateInfo) -> bool {
        !field.every_crate
            && self.settings.package(field, c).is_none()
            && self.existing.iter().any(|(sel, fields)| {
                fields.contains(field.name) && selector_matches(sel, &c.name, &c.version)
            })
    }
}

/// Refuses when an existing project package selector (such as bare `dup`) covers multiple versions
/// of a crate that need different values for `field_name`.
fn check_selector_conflicts(
    field_name: &str,
    existing: &Existing,
    desired: &[(&CrateInfo, Option<&Value>)],
) -> Result<(), String> {
    for sel in existing.keys() {
        let matched: Vec<(&CrateInfo, Option<&Value>)> = desired
            .iter()
            .filter(|(c, _)| selector_matches(sel, &c.name, &c.version))
            .copied()
            .collect();
        if matched.len() < 2 {
            continue;
        }
        let first = matched[0].1;
        if matched.iter().any(|(_, val)| *val != first) {
            let versions: Vec<String> = matched
                .iter()
                .map(|(c, _)| format!("{}@{}", c.name, c.version))
                .collect();
            return Err(format!(
                "Cargo profile table `[profile.*.package.{sel}]` covers multiple versions ({}) that need different `{field_name}` overrides; use versioned selectors in Cargo's profile or set `{field_name}` for `{sel}` as a whole",
                versions.join(", ")
            ));
        }
    }
    Ok(())
}

fn selector_specificity(spec: &str) -> (usize, usize) {
    let ver_len = match parse_selector(spec) {
        Some(ParsedSelector::Spec {
            version: Some(ver), ..
        }) => ver.len(),
        _ => 0,
    };
    (ver_len, spec.len())
}

/// Returns the Cargo selector key(s) to write for `c`: reuses every existing non-wildcard project
/// selector matching `c`, else emits `name@version` when multiple versions exist or the full graph
/// was not resolved, else bare `name`.
fn selectors_for(
    c: &CrateInfo,
    existing: &Existing,
    name_counts: &BTreeMap<&str, usize>,
    has_full_graph: bool,
) -> Vec<String> {
    let matched: Vec<String> = existing
        .keys()
        .filter(|sel| selector_matches(sel, &c.name, &c.version))
        .cloned()
        .collect();
    if !matched.is_empty() {
        return matched;
    }
    let ambiguous = !has_full_graph || name_counts.get(c.name.as_str()).copied().unwrap_or(0) > 1;
    if ambiguous {
        vec![format!("{}@{}", c.name, c.version)]
    } else {
        vec![c.name.clone()]
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedSelector<'a> {
    Wildcard,
    Spec {
        name: &'a str,
        version: Option<&'a str>,
    },
}

fn validate_existing_selectors(existing: &Existing) -> Result<(), String> {
    for sel in existing.keys() {
        if parse_selector(sel).is_none() {
            return Err(format!(
                "Cargo profile table `[profile.*.package.{sel}]` does not clearly name a crate"
            ));
        }
    }
    Ok(())
}

fn parse_selector(selector: &str) -> Option<ParsedSelector<'_>> {
    if selector == "*" {
        return Some(ParsedSelector::Wildcard);
    }
    if !selector.contains("://") {
        if selector.contains('#') {
            return None;
        }
        return parse_plain_spec(selector);
    }
    parse_url_selector(selector)
}

fn parse_plain_spec(spec: &str) -> Option<ParsedSelector<'_>> {
    if let Some((name, ver)) = split_name_version(spec) {
        (is_crate_name(name) && is_version_prefix(ver)).then_some(ParsedSelector::Spec {
            name,
            version: Some(ver),
        })
    } else {
        is_crate_name(spec).then_some(ParsedSelector::Spec {
            name: spec,
            version: None,
        })
    }
}

fn parse_url_selector(selector: &str) -> Option<ParsedSelector<'_>> {
    let (url, frag) = match selector.split_once('#') {
        Some((u, f)) => (u, Some(f)),
        None => (selector, None),
    };
    if let Some(f) = frag {
        if let Some((name, ver)) = split_name_version(f) {
            return (is_crate_name(name) && is_version_prefix(ver)).then_some(
                ParsedSelector::Spec {
                    name,
                    version: Some(ver),
                },
            );
        }
        if is_version_prefix(f) {
            let name = url_last_crate_name(url)?;
            return Some(ParsedSelector::Spec {
                name,
                version: Some(f),
            });
        }
        return is_crate_name(f).then_some(ParsedSelector::Spec {
            name: f,
            version: None,
        });
    }
    let name = url_last_crate_name(url)?;
    Some(ParsedSelector::Spec {
        name,
        version: None,
    })
}

fn url_last_crate_name(url: &str) -> Option<&str> {
    if url.starts_with("registry+") || url.starts_with("sparse+") {
        return None;
    }
    let without_query = url.split_once('?').map_or(url, |(head, _)| head);
    let (_, after_scheme) = without_query.split_once("://")?;
    let trimmed = after_scheme.trim_end_matches('/');
    let last = trimmed.rsplit('/').next()?;
    let candidate = last.strip_suffix(".git").unwrap_or(last);
    is_crate_name(candidate).then_some(candidate)
}

fn is_crate_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_version_prefix(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_digit()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// Matches a Cargo package ID specification (`name`, `name@ver`, `name:ver`, `url#name@ver`,
/// `url#ver`, `url`) against `(name, version)`. Wildcard `"*"` never matches as a named crate.
pub(super) fn selector_matches(selector: &str, name: &str, version: &str) -> bool {
    match parse_selector(selector) {
        Some(ParsedSelector::Spec {
            name: sel_name,
            version: Some(sel_ver),
            ..
        }) => sel_name == name && version_matches(sel_ver, version),
        Some(ParsedSelector::Spec {
            name: sel_name,
            version: None,
            ..
        }) => sel_name == name,
        _ => false,
    }
}

fn split_name_version(spec: &str) -> Option<(&str, &str)> {
    let (sel_name, sel_ver) = spec.split_once('@').or_else(|| spec.split_once(':'))?;
    if sel_name.is_empty() || sel_ver.is_empty() {
        return None;
    }
    Some((sel_name, sel_ver))
}

fn version_matches(sel_ver: &str, actual_ver: &str) -> bool {
    actual_ver == sel_ver
        || (actual_ver.starts_with(sel_ver)
            && actual_ver.as_bytes().get(sel_ver.len()) == Some(&b'.'))
}

fn closest_crate_name<'a>(spec: &str, known: &BTreeSet<&'a str>) -> Option<&'a str> {
    let base = split_name_version(spec).map_or(spec, |(n, _)| n);
    let max_dist = (base.len() / 3).max(2);
    known
        .iter()
        .filter_map(|&cand| {
            let d = levenshtein(base, cand);
            (d <= max_dist).then_some((d, cand))
        })
        .min_by_key(|&(d, cand)| (d, cand))
        .map(|(_, cand)| cand)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}
