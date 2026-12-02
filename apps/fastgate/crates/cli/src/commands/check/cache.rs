use fastgate_config::{Loaded, Source};
use fastgate_diag::{Diagnostic, codes};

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
