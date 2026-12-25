//! Whether a target may reuse a pass, and the reasons that say why not.

use super::always::{Always, always_runs};
use super::reach::SESSION_NAMES;
use crate::contract::ToolReplay;
use fastgate_diag::Code;
use fastgate_workspace::config::{Config, Loaded, RunKind};

pub(super) struct Reason {
    pub(super) why: String,
    pub(super) code: Option<&'static Code>,
}

impl From<&str> for Reason {
    fn from(why: &str) -> Self {
        Self {
            why: why.into(),
            code: None,
        }
    }
}

const ALWAYS_RUNS: &str = "the target says `reuse: false`, so it always runs";

/// Why `target` may reuse no pass in a run that reuses passes, or `None` when it may. Every runner asks here
/// and nowhere else.
pub(super) fn refusal(loaded: &Loaded, target: &str, always: Always) -> Option<Reason> {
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
    if matches!(&run.kind, RunKind::Rust(rust) if !rust.case_wrap.is_empty()) {
        reasons.push("the target sets `case-wrap`, whose external state is outside the pass key");
    }
    if reads_external(&loaded.config, target) {
        reasons.push("the target reads an external tree outside the pass key");
    }
    if in_database_session() {
        reasons.push("the run is inside a database session, whose state is outside the pass key");
    }
    let code = run.kind.suite().and_then(|s| s.selection_refusal());
    let message;
    if let Some(code) = code {
        message = format!("{} · {}. {}", code.id, code.title, code.explain);
        reasons.push(&message);
    }
    if !reasons.is_empty() {
        reasons.push(
            "commands and their scripts were not inspected because the target already runs fresh",
        );
    }
    (!reasons.is_empty()).then(|| Reason {
        why: reasons.join("\n"),
        code,
    })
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
    if !run.needs.is_empty()
        || !run.wrap.is_empty()
        || run.kind.arguments().next().is_some()
        || parent.is_some_and(|name| !config.runs[name].needs.is_empty())
        || reads_external(config, target)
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

/// Whether a tree outside the checkout names the target, or a `parts` target that runs it.
pub(super) fn reads_external(config: &Config, target: &str) -> bool {
    let mut readers = config.external.iter().flat_map(|tree| &tree.targets);
    readers.any(|by| config.execution_names(by).any(|name| name == target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load, test_project};
    use std::path::Path;

    const COMMAND: &str = "runner = \"command\"\ncommand = [\"true\"]\n";

    fn at(configure: impl FnOnce(&Path)) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        for folder in [".git", "models"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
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

    /// The target `t` with the lines `body`, and `rest` after it, of a config with words that only
    /// the old one has.
    fn old(body: &str, rest: &str) -> Loaded {
        let text = format!(
            "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\n{body}{rest}"
        );
        let write = fastgate_workspace::config::migrate::write_test_project;
        at(|root| write(root.join("fastgate.toml"), text).unwrap())
    }

    fn why(loaded: &Loaded) -> Option<String> {
        let (name, _) = loaded.config.runs.first_key_value().expect("a check");
        refusal(loaded, name, Always::Runs).map(|reason| reason.why)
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
        let step = "needs = [\"s\"]\n[step.s]\ncommand = [\"make\"]\ninputs = [\"a\"]\n";
        assert_eq!(why(&old(COMMAND, step)), None, "a step");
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
    fn a_target_that_reaches_outside_its_key_always_runs() {
        let external = "[external.m]\nroot = \"models\"\ntargets = [\"t\"]\n";
        let rust = "runner = \"rust\"\npackages = [\"a\"]\ncase-wrap = [\"env\"]\n";
        for (body, rest, part) in [
            (COMMAND, external, "external tree"),
            (rust, "", "`case-wrap`"),
        ] {
            let why = why(&old(body, rest)).unwrap_or_default();
            assert!(why.contains(part), "{body}: {why:?}");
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
        let step = "[step.service]\ncommand = ['true']\n";
        let behind = old("runner = 'go'\nneeds = ['service']\n", step);
        assert!(replays(&behind) == ToolReplay::Off, "a step");
    }

    #[test]
    fn a_declared_database_keeps_no_target_from_its_pass() {
        let database = "[database.main]\nimage = \"postgres:17\"\nschemas = [\"test_d\"]\ninputs = [\"m.sql\"]\nbuild-template = [\"true\"]\n";
        let rust = "runner = \"rust\"\npackages = [\"a\"]\n";
        for body in [
            COMMAND.to_owned(),
            rust.to_owned(),
            format!("{rust}wrap = [\"env\"]\n"),
            format!("{rust}database = \"main\"\n"),
        ] {
            assert_eq!(why(&old(&body, database)), None, "{body}");
        }
    }
}

#[cfg(test)]
mod resource_replay {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    #[test]
    fn a_resource_disables_inner_replay_without_disabling_fastgate_passes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let put = |name: &str, text: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(
            "fastgate.toml",
            "[step.pre]\ncommand=['true']\ninputs=['x']",
        );
        put(
            ".fastgate/resources/mail.yaml",
            "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []",
        );
        put(
            ".fastgate/boundaries/api.toml",
            "paths=['**']\nresources=['mail']\n[target.t]\nrunner='go'\n[target.c]\nrunner='command'\ncommand=['true']\nneeds=['pre']\n[target.plain]\nrunner='go'\nresources=[]",
        );
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
        let cfg = &loaded.config;
        assert!(refusal(&loaded, "t", Always::Runs).is_none());
        assert!(tool_replay(cfg, "plain", None, None) == ToolReplay::Allow);
        assert!(tool_replay(cfg, "t", None, None) == ToolReplay::Off);
        assert!(fresh_steps(cfg, &["c".into()], &["pre".into()], |_| true));
    }
}
