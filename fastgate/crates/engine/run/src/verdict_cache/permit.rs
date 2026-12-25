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
    if config.has_prerequisites_for_leaf(target, parent)
        || !run.wrap.is_empty()
        || run.kind.arguments().next().is_some()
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
    use fastgate_workspace::config::{Find, LoadOptions, load};

    const COMMAND: &str = "runner = \"command\"\ncommand = [\"true\"]\n";

    /// A config whose target `t` holds `body`, with `rest` after it.
    fn loaded(body: &str, rest: &str) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        for folder in [".git", "models"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let text = format!(
            "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\n{body}{rest}"
        );
        fastgate_workspace::config::migrate::write_test_project(
            dir.path().join("fastgate.toml"),
            text,
        )
        .unwrap();
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()
    }

    fn why(body: &str, rest: &str) -> Option<String> {
        refusal(&loaded(body, rest), "t", Always::Runs).map(|reason| reason.why)
    }

    #[test]
    fn every_runner_may_reuse_a_pass_whatever_stands_around_it() {
        let step = "[step.s]\ncommand = [\"make\"]\ninputs = [\"a\"]\n";
        for (body, rest) in [
            (COMMAND.to_owned(), ""),
            (format!("{COMMAND}junit = true\n"), ""),
            (format!("{COMMAND}wrap = [\"env\"]\n"), ""),
            (format!("{COMMAND}needs = [\"s\"]\n"), step),
            (format!("{COMMAND}path-independent = false\n"), ""),
            ("runner = \"go\"\npackages = [\"./...\"]\n".into(), ""),
            (
                "runner = \"command\"\nper-file = { command = [\"sh\", \"{file}\"], files = [\"a/*\"] }\n".into(),
                "",
            ),
        ] {
            for inputs in ["", "cache-inputs = \"declared\"\n"] {
                assert_eq!(why(&format!("{body}{inputs}"), rest), None, "{body}{inputs}");
            }
        }
    }

    #[test]
    fn a_target_that_reaches_outside_its_key_always_runs() {
        let external = "[external.m]\nroot = \"models\"\ntargets = [\"t\"]\n";
        let rust = "runner = \"rust\"\npackages = [\"a\"]\n";
        for (body, rest, part) in [
            (
                format!("{COMMAND}cache-inputs = \"never\"\n"),
                "",
                "`reuse: false`",
            ),
            (COMMAND.to_owned(), external, "external tree"),
            (format!("{rust}case-wrap = [\"env\"]\n"), "", "`case-wrap`"),
        ] {
            let why = why(&body, rest).unwrap_or_default();
            assert!(why.contains(part), "{body}: {why:?}");
        }
    }

    #[test]
    fn a_missing_store_cannot_hide_settings_that_require_fresh_tests() {
        let step = "[step.service]\ncommand = ['true']\n";
        for setting in [
            "cache-inputs = 'never'",
            "container-images = ['db:1']",
            "needs = ['service']",
        ] {
            let target = loaded(&format!("runner = 'go'\n{setting}\n"), step);
            assert!(
                tool_replay(&target.config, "t", None, None) == ToolReplay::Off,
                "{setting}"
            );
        }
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
            assert_eq!(why(&body, database), None, "{body}");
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
