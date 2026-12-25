//! Whether a target may reuse a pass, and the reasons that say why not.

use super::always::{Always, always_runs};
use super::reach::SESSION_NAMES;
use crate::contract::ToolReplay;
use fastgate_workspace::config::{Config, Loaded, RunKind};

const ALWAYS_RUNS: &str = "the target says `reuse: false`, so it always runs";

/// Why `target` may reuse no pass in a run that reuses passes, or `None` when it may. Every runner asks here
/// and nowhere else.
pub(super) fn refusal(loaded: &Loaded, target: &str, always: Always) -> Option<String> {
    let Some(run) = loaded.config.runs.get(target) else {
        return Some("the config has no such target".into());
    };
    if matches!(run.kind, RunKind::Parts(_)) {
        return Some("each part keeps its own pass".into());
    }
    let mut reasons = Vec::new();
    if always == Always::Runs && always_runs(loaded, target) {
        reasons.push(ALWAYS_RUNS);
    }
    if in_database_session() {
        reasons.push("the run is inside a database session, whose state is outside the pass key");
    }
    if !reasons.is_empty() {
        reasons.push(
            "commands and their scripts were not inspected because the target already runs fresh",
        );
    }
    (!reasons.is_empty()).then(|| reasons.join("\n"))
}

fn in_database_session() -> bool {
    SESSION_NAMES
        .iter()
        .any(|name| std::env::var_os(name).is_some())
}

/// Decide once for all runners. A whole pass can hold image IDs that a tool's
/// cache cannot. A skipped or failed lookup proves nothing about scripts, even
/// when the reason for skipping it was unrelated to the service.
pub(crate) fn tool_replay(
    config: &Config,
    target: &str,
    parent: Option<&str>,
    cache: Option<&super::Run<'_>>,
) -> ToolReplay {
    if config.fresh_results.contains(target) {
        return ToolReplay::Off;
    }
    if let Some(replay) = cache.and_then(|run| run.inspected_replay(target)) {
        return replay;
    }
    let run = &config.runs[target];
    if config.has_prerequisites_for_leaf(target, parent)
        || !run.wrap.is_empty()
        || run.kind.arguments().next().is_some()
        || in_database_session()
    {
        ToolReplay::Off
    } else {
        // A plain native runner has no other commands to inspect. A substring
        // filter alone need not cost Go its package results.
        ToolReplay::Allow
    }
}

/// Each shared attempt must satisfy every consumer, including parent steps
/// and a later consumer whose commands have not been inspected yet.
pub fn fresh_steps(
    config: &Config,
    targets: &[String],
    recipe: &[String],
    inspected: impl Fn(&str) -> bool,
) -> bool {
    !recipe.is_empty()
        && targets
            .iter()
            .flat_map(|name| config.graph.leaves(name).unwrap_or_default())
            .any(|leaf| {
                let name = leaf.id.run_name();
                (config.fresh_results.contains(name) || !inspected(name))
                    && leaf.prepares.iter().any(|step| recipe.contains(step))
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
    use std::path::Path;

    fn at(configure: impl FnOnce(&Path)) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        configure(dir.path());
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()
    }

    /// The boundary `suite` with these lines.
    fn loaded(lines: &str) -> Loaded {
        let suite = format!("paths: ['**']\n{lines}");
        let made = "run: [make]\nreads: [a]\nwrites: [b]\n";
        let files = [
            ("boundaries/suite.yaml", &*suite),
            ("recipes/made.yaml", made),
        ];
        at(|root| test_project::write(root, &files))
    }

    fn why(loaded: &Loaded) -> Option<String> {
        let (name, _) = loaded.config.runs.first_key_value().expect("a check");
        refusal(loaded, name, Always::Runs)
    }

    /// The boundary's one command, which reads nothing but the boundary's files.
    fn custom(more: &str) -> String {
        format!("custom: {{ t: {{ type: test, reads: [], {more} }} }}\n")
    }

    #[test]
    fn every_runner_may_reuse_a_pass_whatever_stands_around_it() {
        for lines in [
            custom("run: ['true']"),
            custom("run: ['true'], report: junit"),
            custom("run: ['true'], wrap: [env]"),
            custom("run: ['true'], recipes: [made]"),
            custom("run: [sh, '{file}'], each: ['a/*']"),
            "language: go\ntest: { t: { packages: [./...] } }\n".to_owned(),
        ] {
            assert_eq!(why(&loaded(&lines)), None, "{lines}");
        }
    }

    #[test]
    fn a_check_that_nothing_vouches_for_always_runs() {
        for lines in [
            custom("run: ['true'], reuse: false"),
            // Nobody says what it opens.
            "custom: { t: { type: test, run: ['true'] } }\n".to_owned(),
        ] {
            let why = why(&loaded(&lines)).unwrap_or_default();
            assert!(why.contains("`reuse: false`"), "{lines}: {why:?}");
        }
    }

    #[test]
    fn a_missing_store_cannot_hide_settings_that_require_fresh_tests() {
        let replays = |loaded: &Loaded| {
            let (name, _) = loaded.config.runs.first_key_value().expect("a check");
            tool_replay(&loaded.config, name, None, None)
        };
        for setting in ["reuse: false", "container-images: ['db:1']"] {
            let lines = format!("language: go\ntest: {{ t: {{ {setting} }} }}\n");
            assert!(replays(&loaded(&lines)) == ToolReplay::Off, "{setting}");
        }
    }
    #[test]
    fn a_service_disables_inner_replay_without_disabling_fastgate_passes() {
        let service = "services: { top: { run: [mail, serve], reads: [], cleanup: ['true'] } }\n";
        let api = "language: go\npaths: ['**']\n\
                   test: { t: { resources: [mail.top] }, plain: {} }\n";
        let files = [
            ("resources/mail.yaml", service),
            ("boundaries/api.yaml", api),
        ];
        let loaded = at(|root| test_project::write(root, &files));
        let replays = |name: &str| tool_replay(&loaded.config, name, None, None);
        assert!(refusal(&loaded, "api.t", Always::Runs).is_none());
        assert!(replays("api.plain") == ToolReplay::Allow);
        assert!(replays("api.t") == ToolReplay::Off);
    }

    #[test]
    fn a_recipe_disables_inner_replay_without_a_store() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let put = |name: &str, text: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
        put(
            ".fastgate/recipes/gen.yaml",
            "run: ['true']\nreuse: false\n",
        );
        put(
            ".fastgate/boundaries/go.yaml",
            "paths: ['**']\nlanguage: go\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  stepped: { packages: ['./a'], recipes: [gen] }\n  \
             plain: { packages: ['./b'] }\n",
        );
        put("go.mod", "module example.com/t\ngo 1.22\n");
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
        let cfg = &loaded.config;
        assert!(tool_replay(cfg, "go.stepped", None, None) == ToolReplay::Off);
        assert!(tool_replay(cfg, "go.plain", None, None) == ToolReplay::Allow);
    }
}
