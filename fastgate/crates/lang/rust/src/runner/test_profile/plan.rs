//! Per-crate Cargo `[profile.test]` table planning from resolved workspace/dependency crates and
//! existing Cargo profile selectors.

use crate::metadata::profile as resolved;
use crate::metadata::runner as runner_meta;
use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::{
    DebugInfo, DebugName, OptLevel, PackageProfile, ProfileValue, SizeMode, Source, SplitDebuginfo,
    TestProfile,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU32;
use toml::{Table, Value};

/// Which profile fields an existing Cargo `[profile.<p>.package.<sel>]` table sets along the
/// `test` inheritance chain.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ExistingFields {
    pub opt_level: bool,
    pub debug: bool,
    pub codegen_units: bool,
    pub split_debuginfo: bool,
}

impl ExistingFields {
    pub(super) fn merge(&mut self, other: Self) {
        self.opt_level |= other.opt_level;
        self.debug |= other.debug;
        self.codegen_units |= other.codegen_units;
        self.split_debuginfo |= other.split_debuginfo;
    }
}

/// Minimal package record needed for selector resolution and override planning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CrateInfo {
    pub id: String,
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
                    id: pkg.id.clone(),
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
                    id: pkg.id.clone(),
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
                    "`[rust.test.profile.package.{spec}]`: no crate of this project has this name; did you mean `{near}`?"
                ),
                None => format!(
                    "`[rust.test.profile.package.{spec}]`: no crate of this project has this name"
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

/// Which Cargo profile field a Cargo environment override targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProfileField {
    OptLevel,
    Debug,
    CodegenUnits,
    SplitDebuginfo,
}

/// True when fastgate has an explicit override (never the built-in `debug = 0` default) for
/// `field` on at least one crate covered by Cargo's `selector`.
pub(super) fn has_explicit_override_for_selector(
    selector: &str,
    field: ProfileField,
    settings: &TestProfile,
    explicit_debug: bool,
    graph: &CrateGraph,
) -> bool {
    if !graph.has_full_graph {
        let wide = match field {
            ProfileField::Debug => explicit_debug && settings.debug.is_some(),
            ProfileField::SplitDebuginfo => settings.split_debuginfo.is_some(),
            ProfileField::OptLevel | ProfileField::CodegenUnits => false,
        };
        if wide {
            return true;
        }
    }
    graph.crates.iter().any(|c| {
        let matched = if selector == "*" {
            !c.is_own
        } else {
            selector_matches(selector, &c.name, &c.version)
        };
        matched && crate_has_explicit_field(c, field, settings, explicit_debug)
    })
}

fn crate_has_explicit_field(
    c: &CrateInfo,
    field: ProfileField,
    settings: &TestProfile,
    explicit_debug: bool,
) -> bool {
    match field {
        ProfileField::OptLevel => scoped_explicit_for(
            c,
            settings.opt_level.is_some(),
            &settings.dependencies.opt_level,
            package_field_override_for(settings, c, &|p| {
                p.opt_level.map(|v| v.map(opt_level_toml))
            }),
        ),
        ProfileField::CodegenUnits => scoped_explicit_for(
            c,
            settings.codegen_units.is_some(),
            &settings.dependencies.codegen_units,
            package_field_override_for(settings, c, &|p| {
                p.codegen_units.map(|v| v.map(codegen_units_toml))
            }),
        ),
        ProfileField::Debug => global_explicit_for(
            c,
            explicit_debug && settings.debug.is_some(),
            &settings.dependencies.debug,
            package_field_override_for(settings, c, &|p| p.debug.map(|v| v.map(debug_toml))),
        ),
        ProfileField::SplitDebuginfo => global_explicit_for(
            c,
            settings.split_debuginfo.is_some(),
            &settings.dependencies.split_debuginfo,
            package_field_override_for(settings, c, &|p| {
                p.split_debuginfo.map(|v| v.map(split_debuginfo_toml))
            }),
        ),
    }
}

fn scoped_explicit_for<T>(
    c: &CrateInfo,
    base_set: bool,
    deps: &Option<ProfileValue<T>>,
    pkg: Option<ProfileValue<Value>>,
) -> bool {
    match pkg {
        Some(ProfileValue::Value(_)) => true,
        Some(ProfileValue::Project) => false,
        None if c.is_own && !c.is_proc_macro => base_set,
        None if c.is_target_dep => matches!(deps, Some(ProfileValue::Value(_))),
        None => false,
    }
}

fn global_explicit_for<T>(
    c: &CrateInfo,
    base_explicit: bool,
    deps: &Option<ProfileValue<T>>,
    pkg: Option<ProfileValue<Value>>,
) -> bool {
    match pkg {
        Some(ProfileValue::Value(_)) => true,
        Some(ProfileValue::Project) => false,
        None if c.is_own && !c.is_proc_macro => base_explicit,
        None if c.is_target_dep => match deps {
            Some(ProfileValue::Value(_)) => true,
            Some(ProfileValue::Project) => false,
            None => base_explicit,
        },
        None => false,
    }
}

/// Builds the `[profile.test]` TOML text, or `None` when nothing needs to be written (so no
/// `--config` is passed to Cargo).
pub(super) fn render_profile_toml(
    settings: &TestProfile,
    existing: &BTreeMap<String, ExistingFields>,
    graph: &CrateGraph,
) -> Result<Option<String>, String> {
    validate_existing_selectors(existing)?;

    let mut test = Table::new();
    let mut packages: BTreeMap<String, Table> = BTreeMap::new();
    let name_counts = graph.name_counts();

    if let Some(incremental) = settings.incremental {
        test.insert("incremental".into(), Value::Boolean(incremental));
    }

    apply_global_field(
        "debug",
        settings.debug.map(debug_toml),
        settings.dependencies.debug.map(|v| v.map(debug_toml)),
        |pkg| pkg.debug.map(|v| v.map(debug_toml)),
        |f| f.debug,
        settings,
        existing,
        graph,
        &name_counts,
        &mut test,
        &mut packages,
    )?;

    apply_global_field(
        "split-debuginfo",
        settings.split_debuginfo.map(split_debuginfo_toml),
        settings
            .dependencies
            .split_debuginfo
            .map(|v| v.map(split_debuginfo_toml)),
        |pkg| pkg.split_debuginfo.map(|v| v.map(split_debuginfo_toml)),
        |f| f.split_debuginfo,
        settings,
        existing,
        graph,
        &name_counts,
        &mut test,
        &mut packages,
    )?;

    apply_scoped_field(
        "opt-level",
        settings.opt_level.map(opt_level_toml),
        settings
            .dependencies
            .opt_level
            .map(|v| v.map(opt_level_toml)),
        |pkg| pkg.opt_level.map(|v| v.map(opt_level_toml)),
        |f| f.opt_level,
        settings,
        existing,
        graph,
        &name_counts,
        &mut packages,
    )?;

    apply_scoped_field(
        "codegen-units",
        settings.codegen_units.map(codegen_units_toml),
        settings
            .dependencies
            .codegen_units
            .map(|v| v.map(codegen_units_toml)),
        |pkg| pkg.codegen_units.map(|v| v.map(codegen_units_toml)),
        |f| f.codegen_units,
        settings,
        existing,
        graph,
        &name_counts,
        &mut packages,
    )?;

    packages.retain(|_, t| !t.is_empty());
    if !packages.is_empty() {
        let pkg_table: Table = packages
            .into_iter()
            .map(|(sel, t)| (sel, Value::Table(t)))
            .collect();
        test.insert("package".into(), Value::Table(pkg_table));
    }
    if test.is_empty() {
        return Ok(None);
    }
    let profile = Table::from_iter([("test".into(), Value::Table(test))]);
    toml::to_string(&Table::from_iter([(
        "profile".into(),
        Value::Table(profile),
    )]))
    .map(Some)
    .map_err(|why| why.to_string())
}

#[allow(clippy::too_many_arguments)]
fn apply_global_field(
    field_name: &str,
    base: Option<Value>,
    deps: Option<ProfileValue<Value>>,
    pkg_get: impl Fn(&PackageProfile) -> Option<ProfileValue<Value>>,
    existing_sets: impl Fn(&ExistingFields) -> bool,
    settings: &TestProfile,
    existing: &BTreeMap<String, ExistingFields>,
    graph: &CrateGraph,
    name_counts: &BTreeMap<&str, usize>,
    test: &mut Table,
    packages: &mut BTreeMap<String, Table>,
) -> Result<(), String> {
    let has_project_escape = (matches!(deps, Some(ProfileValue::Project))
        && graph.crates.iter().any(|c| c.is_target_dep))
        || graph.crates.iter().any(|c| {
            matches!(
                package_field_override_for(settings, c, &pkg_get),
                Some(ProfileValue::Project)
            )
        });

    if !has_project_escape {
        apply_global_direct(
            field_name,
            base,
            deps,
            &pkg_get,
            &existing_sets,
            settings,
            existing,
            graph,
            name_counts,
            test,
            packages,
        )
    } else {
        apply_global_escaped(
            field_name,
            base,
            deps,
            &pkg_get,
            settings,
            existing,
            graph,
            name_counts,
            packages,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_global_direct(
    field_name: &str,
    base: Option<Value>,
    deps: Option<ProfileValue<Value>>,
    pkg_get: &impl Fn(&PackageProfile) -> Option<ProfileValue<Value>>,
    existing_sets: &impl Fn(&ExistingFields) -> bool,
    settings: &TestProfile,
    existing: &BTreeMap<String, ExistingFields>,
    graph: &CrateGraph,
    name_counts: &BTreeMap<&str, usize>,
    test: &mut Table,
    packages: &mut BTreeMap<String, Table>,
) -> Result<(), String> {
    let desired: Vec<(&CrateInfo, Option<Value>)> = graph
        .crates
        .iter()
        .filter_map(|c| {
            let explicit = package_field_override_for(settings, c, pkg_get);
            if explicit.is_none() && ((!c.is_own && !c.is_target_dep) || c.is_proc_macro) {
                return None;
            }
            let val = match explicit {
                Some(ProfileValue::Value(v)) => Some(v),
                Some(ProfileValue::Project) => None,
                None if c.is_target_dep => match &deps {
                    Some(ProfileValue::Value(v)) => Some(v.clone()),
                    _ => base.clone(),
                },
                None => base.clone(),
            };
            Some((c, val))
        })
        .collect();
    check_selector_conflicts(field_name, existing, &desired)?;

    if let Some(ref val) = base {
        test.insert(field_name.into(), val.clone());
        for (sel, fields) in existing {
            if existing_sets(fields) {
                packages
                    .entry(sel.clone())
                    .or_default()
                    .insert(field_name.into(), val.clone());
            }
        }
    }
    if let Some(ProfileValue::Value(ref val)) = deps {
        for c in graph.crates.iter().filter(|c| c.is_target_dep) {
            write_crate_field(
                packages,
                c,
                existing,
                name_counts,
                graph.has_full_graph,
                field_name,
                val,
            );
        }
    }
    for c in &graph.crates {
        if let Some(ProfileValue::Value(ref val)) = package_field_override_for(settings, c, pkg_get)
        {
            write_crate_field(
                packages,
                c,
                existing,
                name_counts,
                graph.has_full_graph,
                field_name,
                val,
            );
        }
    }
    Ok(())
}

/// A sub-table explicitly asked for `"project"`, so we cannot write at `[profile.test]` without
/// overriding the escaped crates; emit per-crate tables for every non-escaped crate, leaving
/// proc-macro workspace members on Cargo's `build-override`.
#[allow(clippy::too_many_arguments)]
fn apply_global_escaped(
    field_name: &str,
    base: Option<Value>,
    deps: Option<ProfileValue<Value>>,
    pkg_get: &impl Fn(&PackageProfile) -> Option<ProfileValue<Value>>,
    settings: &TestProfile,
    existing: &BTreeMap<String, ExistingFields>,
    graph: &CrateGraph,
    name_counts: &BTreeMap<&str, usize>,
    packages: &mut BTreeMap<String, Table>,
) -> Result<(), String> {
    let desired: Vec<(&CrateInfo, Option<Value>)> = graph
        .crates
        .iter()
        .filter_map(|c| {
            let explicit = package_field_override_for(settings, c, pkg_get);
            if explicit.is_none() && ((!c.is_own && !c.is_target_dep) || c.is_proc_macro) {
                return None;
            }
            let resolved = match explicit {
                Some(ProfileValue::Project) => None,
                Some(ProfileValue::Value(v)) => Some(v),
                None if c.is_own => base.clone(),
                None if c.is_target_dep => match &deps {
                    Some(ProfileValue::Project) => None,
                    Some(ProfileValue::Value(v)) => Some(v.clone()),
                    None => base.clone(),
                },
                None => None,
            };
            Some((c, resolved))
        })
        .collect();
    check_selector_conflicts(field_name, existing, &desired)?;
    for (c, val) in desired {
        if let Some(ref val) = val {
            write_crate_field(
                packages,
                c,
                existing,
                name_counts,
                graph.has_full_graph,
                field_name,
                val,
            );
        }
    }
    Ok(())
}

fn write_crate_field(
    packages: &mut BTreeMap<String, Table>,
    c: &CrateInfo,
    existing: &BTreeMap<String, ExistingFields>,
    name_counts: &BTreeMap<&str, usize>,
    has_full_graph: bool,
    field_name: &str,
    val: &Value,
) {
    for sel in selectors_for(c, existing, name_counts, has_full_graph) {
        packages
            .entry(sel)
            .or_default()
            .insert(field_name.into(), val.clone());
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_scoped_field(
    field_name: &str,
    base: Option<Value>,
    deps: Option<ProfileValue<Value>>,
    pkg_get: impl Fn(&PackageProfile) -> Option<ProfileValue<Value>>,
    existing_sets: impl Fn(&ExistingFields) -> bool,
    settings: &TestProfile,
    existing: &BTreeMap<String, ExistingFields>,
    graph: &CrateGraph,
    name_counts: &BTreeMap<&str, usize>,
    packages: &mut BTreeMap<String, Table>,
) -> Result<(), String> {
    let desired: Vec<(&CrateInfo, Option<Value>)> = graph
        .crates
        .iter()
        .map(|c| {
            let val = match package_field_override_for(settings, c, &pkg_get) {
                Some(ProfileValue::Value(v)) => Some(v),
                Some(ProfileValue::Project) => None,
                None if c.is_own && !c.is_proc_macro => {
                    if has_named_project_field(c, existing, &existing_sets) {
                        None
                    } else {
                        base.clone()
                    }
                }
                None if c.is_target_dep => {
                    if has_named_project_field(c, existing, &existing_sets) {
                        None
                    } else {
                        match &deps {
                            Some(ProfileValue::Value(v)) => Some(v.clone()),
                            _ => None,
                        }
                    }
                }
                None => None,
            };
            (c, val)
        })
        .collect();
    check_selector_conflicts(field_name, existing, &desired)?;
    for (c, val) in desired {
        if let Some(ref val) = val {
            write_crate_field(
                packages,
                c,
                existing,
                name_counts,
                graph.has_full_graph,
                field_name,
                val,
            );
        }
    }
    Ok(())
}

/// Refuses when an existing project package selector (such as bare `dup`) covers multiple versions
/// of a crate that need different values for `field_name`.
fn check_selector_conflicts(
    field_name: &str,
    existing: &BTreeMap<String, ExistingFields>,
    desired: &[(&CrateInfo, Option<Value>)],
) -> Result<(), String> {
    for sel in existing.keys() {
        let matched: Vec<(&CrateInfo, &Option<Value>)> = desired
            .iter()
            .filter(|(c, _)| selector_matches(sel, &c.name, &c.version))
            .map(|(c, v)| (*c, v))
            .collect();
        if matched.len() < 2 {
            continue;
        }
        let first = matched[0].1;
        if matched.iter().any(|(_, val)| val != &first) {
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

fn has_named_project_field(
    c: &CrateInfo,
    existing: &BTreeMap<String, ExistingFields>,
    existing_sets: &impl Fn(&ExistingFields) -> bool,
) -> bool {
    existing
        .iter()
        .any(|(sel, fields)| existing_sets(fields) && selector_matches(sel, &c.name, &c.version))
}

/// Resolves one field for `c` across `[rust.test.profile.package.*]`, joining versioned and bare
/// tables field by field so a more specific version selector wins over a shorter version prefix or
/// bare crate name.
fn package_field_override_for(
    settings: &TestProfile,
    c: &CrateInfo,
    pkg_get: &impl Fn(&PackageProfile) -> Option<ProfileValue<Value>>,
) -> Option<ProfileValue<Value>> {
    settings
        .package
        .iter()
        .filter(|(spec, _)| selector_matches(spec, &c.name, &c.version))
        .filter_map(|(spec, pkg)| pkg_get(pkg).map(|val| (selector_specificity(spec), val)))
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, val)| val)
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
    existing: &BTreeMap<String, ExistingFields>,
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

fn validate_existing_selectors(existing: &BTreeMap<String, ExistingFields>) -> Result<(), String> {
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

fn opt_level_toml(level: OptLevel) -> Value {
    match level {
        OptLevel::Level(n) => Value::Integer(i64::from(n)),
        OptLevel::Size(SizeMode::S) => Value::String("s".into()),
        OptLevel::Size(SizeMode::Z) => Value::String("z".into()),
    }
}

fn debug_toml(debug: DebugInfo) -> Value {
    match debug {
        DebugInfo::Level(n) => Value::Integer(i64::from(n)),
        DebugInfo::Flag(b) => Value::Boolean(b),
        DebugInfo::Named(DebugName::None) => Value::String("none".into()),
        DebugInfo::Named(DebugName::LineDirectivesOnly) => {
            Value::String("line-directives-only".into())
        }
        DebugInfo::Named(DebugName::LineTablesOnly) => Value::String("line-tables-only".into()),
        DebugInfo::Named(DebugName::Limited) => Value::String("limited".into()),
        DebugInfo::Named(DebugName::Full) => Value::String("full".into()),
    }
}

fn codegen_units_toml(n: NonZeroU32) -> Value {
    Value::Integer(i64::from(n.get()))
}

fn split_debuginfo_toml(mode: SplitDebuginfo) -> Value {
    match mode {
        SplitDebuginfo::Off => Value::String("off".into()),
        SplitDebuginfo::Packed => Value::String("packed".into()),
        SplitDebuginfo::Unpacked => Value::String("unpacked".into()),
    }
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
