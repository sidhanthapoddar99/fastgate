//! Check declared input boundaries and describe the environment used by targets.

use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::{Loaded, Source};
use std::collections::BTreeMap;

pub(super) fn inspect(
    loaded: &Loaded,
    git_ok: bool,
    diagnostics: &mut Vec<Diagnostic>,
    hints: &mut Vec<String>,
) {
    let cache = &loaded.project.cache;
    if !matches!(cache.default_excludes.source, Source::Default) && any_active(loaded) {
        diagnostics.push(cache.default_excludes.source.place(
            Diagnostic::warning(
                &codes::config::IGNORED_CACHE_EXCLUDES,
                "`cache.default-excludes` has no effect where `git-ignore` is on",
            ),
            &cache.default_excludes.key,
        ));
    }
    if git_ok {
        if let Some(saved) = last_hints(loaded) {
            hints.extend(saved)
        }
        let redactor = std::cell::OnceCell::new();
        let visible = |path: &std::path::Path| {
            redactor
                .get_or_init(|| fastgate_run::session::run_redactor(&loaded.config, None))
                .visible_ignored(path)
                .is_some()
        };
        match fastgate_cache::declared::ignored_hints(loaded, visible) {
            Ok(ignored) => hints.extend(ignored),
            Err(why) => diagnostics.push(Diagnostic::error(&codes::git::GIT_FAILED, why.0)),
        }
    }
    if !loaded.config.runs.is_empty() || !loaded.config.checks.is_empty() {
        environment_hints(loaded, hints);
    }
    clippy_reuse_hints(loaded, hints);
    trimpath_hints(loaded, hints);
}

/// The last walk already established which folder crossed the limit. Never repeat it here.
fn last_hints(loaded: &Loaded) -> Option<std::collections::BTreeSet<String>> {
    let location = fastgate_store::locate().ok()?;
    if !location.path.is_dir() {
        return None;
    }
    let home = fastgate_store::Home::open(&location).ok()?;
    let id = crate::runview::project_id(loaded).ok()?;
    let results = fastgate_cache::ordinary::Results::open_read_only(&home, &id).ok()?;
    Some(
        loaded
            .config
            .model
            .targets
            .keys()
            .filter_map(|name| {
                let note = results.verdict_note(&loaded.root, name)?;
                loaded.project.fastignore.current_hint(&note.why)
            })
            .collect(),
    )
}

/// Names the Go targets that build with trimmed paths, because a test that finds its own files
/// through `runtime.Caller` then reads an import path instead of a folder.
fn trimpath_hints(loaded: &Loaded, hints: &mut Vec<String>) {
    use fastgate_lang_go::cache::trimpath::Trimpath;
    use fastgate_workspace::config::RunKind;

    let mut trimmed: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (name, run) in &loaded.config.runs {
        if let RunKind::Go(go) = &run.kind
            && let Some(stop) = Trimpath::of(go.trimpath, &run.env).turn_off()
        {
            trimmed.entry(stop).or_default().push(format!("`{name}`"));
        }
    }
    for (stop, names) in trimmed {
        hints.push(format!(
            "Go builds {} with -trimpath, so `runtime.Caller` returns an import path and not a folder; \
             {stop} where a test reads its files through it",
            names.join(", ")
        ));
    }
}

fn clippy_reuse_hints(loaded: &Loaded, hints: &mut Vec<String>) {
    use fastgate_workspace::check::Tool;
    use fastgate_workspace::select::Rung;

    let clippy_units = |rung| {
        loaded
            .config
            .checks
            .iter()
            .filter(move |(name, check)| {
                check.unit.tool == Tool::Clippy
                    && loaded
                        .config
                        .model
                        .targets
                        .get(*name)
                        .is_some_and(|t| t.rung == rung)
            })
            .map(|(name, check)| (name.as_str(), &check.unit))
    };
    let lint_units: Vec<_> = clippy_units(Rung::Lint).collect();
    for (tc_name, tc_unit) in clippy_units(Rung::Typecheck) {
        for &(lint_name, lint_unit) in &lint_units {
            if lint_unit.same_target(tc_unit) && lint_unit.clippy != tc_unit.clippy {
                hints.push(format!(
                    "typecheck unit `{tc_name}` runs its own Clippy beside lint unit \
                     `{lint_name}`, because `[rust.lint]` and `[rust.typecheck]` set different \
                     `all-targets` or `no-deps` values; a passing `{lint_name}` already gives the \
                     gate's typecheck rung every module it checked, so keep `{tc_name}` only for \
                     the check it asks for on its own"
                ));
            }
        }
    }
}

fn environment_hints(loaded: &Loaded, hints: &mut Vec<String>) {
    use fastgate_workspace::config::session_environment::{is_name, strips};

    let mut stripped = Vec::new();
    let mut unlisted = 0;
    for (name, value) in std::env::vars_os() {
        let remove = strips(
            &name,
            &value,
            &loaded.config.strip_session_env,
            &loaded.config.pass_env,
        );
        match name.into_string() {
            Ok(name) if remove => stripped.push(name),
            Ok(name) if is_name(&name) => (),
            _ => unlisted += 1,
        }
    }
    stripped.sort_unstable();
    if !stripped.is_empty() {
        // A shell can hold dozens, and a longer list hides the hints beside it.
        const NAMED: usize = 5;
        let more = stripped.len().saturating_sub(NAMED);
        stripped.truncate(NAMED);
        let names = stripped.join(", ");
        let more = match more {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        hints.push(format!(
            "tests and prepare steps remove these inherited session variables before execution \
             ({names}{more})"
        ));
    }
    if unlisted > 0 {
        hints.push(format!(
            "the current environment contains {unlisted} inherited variables whose names are not shell identifiers"
        ));
    }
}

fn any_active(loaded: &Loaded) -> bool {
    let default = &loaded.project.cache.git_ignore;
    default.value
        || loaded
            .project
            .target
            .values()
            .any(|target| target.value.git_ignore.as_ref().unwrap_or(default).value)
}
