//! Check declared input boundaries and describe the environment used by targets.

use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::{Loaded, Source};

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
        match fastgate_cache::declared::ignored_hints(loaded) {
            Ok(ignored) => hints.extend(ignored),
            Err(why) => diagnostics.push(Diagnostic::error(&codes::git::GIT_FAILED, why.0)),
        }
    }
    if !loaded.config.runs.is_empty() || !loaded.config.checks.is_empty() {
        environment_hints(loaded, hints);
    }
}

fn environment_hints(loaded: &Loaded, hints: &mut Vec<String>) {
    use fastgate_workspace::config::session_environment::{is_name, strips};

    let mut stripped = Vec::new();
    let mut unlisted = 0;
    for (name, _) in std::env::vars_os() {
        let remove = strips(
            &name,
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
        hints.push(format!(
            "tests and prepare steps remove these inherited session variables before execution ({})",
            stripped.join(", ")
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
