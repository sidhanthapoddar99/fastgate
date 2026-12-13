//! Whether a target may reuse a pass, and the one line that says why not.

use super::{Mode, self_selecting};
use fastgate_workspace::config::{
    Config, Loaded, Reuse, Run, RunKind, Source, keys::target::CacheInputs,
};
use std::borrow::Cow;

type Reason = Cow<'static, str>;

/// Whether a project that writes nothing about reuse reuses the passes of every runner, also of a
/// target that declares no inputs.
const EVERY_RUNNER_BY_DEFAULT: bool = false;

const UNASKED: &str = "the target does not set `cache-inputs = \"declared\"`, so it reuses passes \
                       only with `--cache` or a written `[cache] reuse = true`";
const ALWAYS_RUNS: &str = "the target sets `cache-inputs = \"never\"`, so it always runs";

/// Whether a run of `loaded` reuses the passes of every runner without being asked: a config file
/// turns `[cache] reuse` on, or it is the built-in default.
pub fn every_runner(loaded: &Loaded) -> bool {
    let reuse = &loaded.project.cache.reuse;
    reuse.value != Reuse::Nothing && (EVERY_RUNNER_BY_DEFAULT || reuse.source != Source::Default)
}

/// Why `target` may reuse no pass in a run of `mode`, or `None` when it may. Every runner asks here
/// and nowhere else.
pub(super) fn refusal(loaded: &Loaded, target: &str, mode: Mode) -> Option<Reason> {
    let Some(run) = loaded.config.runs.get(target) else {
        return Some("the config has no such target".into());
    };
    if matches!(run.kind, RunKind::Parts(_)) {
        return Some("each part keeps its own pass".into());
    }
    undeclared(loaded, target, mode)
        .map(Reason::from)
        .or_else(|| outside(loaded, target, run).map(Reason::from))
        .or_else(|| chooses(loaded, run))
        .or_else(|| {
            let asked = mode == Mode::Every || matches!(run.kind, RunKind::Rust(_));
            (!asked).then(|| "this runner reuses passes only with `--cache`".into())
        })
}

/// Why the target's `cache-inputs` lets it reuse no pass, or `None` when it may.
fn undeclared(loaded: &Loaded, target: &str, mode: Mode) -> Option<&'static str> {
    let definition = loaded.project.target.get(target);
    let inputs = definition.map_or_else(CacheInputs::default, |target| target.value.cache_inputs);
    match inputs {
        CacheInputs::Declared => None,
        CacheInputs::Never => Some(ALWAYS_RUNS),
        // Its key holds the whole checkout, which a run uses only when it was asked for.
        CacheInputs::Auto => (mode != Mode::Every).then_some(UNASKED),
    }
}

/// What the target reaches that its key does not hold: an external tree, or a test database. A
/// Rust target reaches a database only through a wrapper.
fn outside(loaded: &Loaded, target: &str, run: &Run) -> Option<&'static str> {
    let wrapped = match &run.kind {
        RunKind::Rust(rust) if !rust.case_wrap.is_empty() => {
            return Some(
                "the target sets `case-wrap`, whose external state is outside the pass key",
            );
        }
        RunKind::Rust(_) => !run.wrap.is_empty(),
        _ => true,
    };
    if reads_external(&loaded.config, target) {
        return Some("the target reads an external tree outside the pass key");
    }
    (wrapped && !loaded.project.database.is_empty())
        .then_some("the project sets a `[database]`, whose state is outside the pass key")
}

/// Whether a tree outside the checkout names the target, or a `parts` target that runs it.
pub(super) fn reads_external(config: &Config, target: &str) -> bool {
    let mut readers = config.external.iter().flat_map(|tree| &tree.targets);
    readers.any(|by| config.execution_names(by).any(|name| name == target))
}

/// What in the target's own words chooses the tests it runs. A Rust target's words are a test
/// filter, which every run reads alike.
fn chooses(loaded: &Loaded, run: &Run) -> Option<Reason> {
    if matches!(run.kind, RunKind::Rust(_)) {
        return None;
    }
    let words: Vec<String> = run
        .wrap
        .iter()
        .chain(run.kind.arguments())
        .cloned()
        .collect();
    let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
    self_selecting::choice(cwd, &words).map(|choice| {
        format!("the target always runs, because `{choice}` chooses its tests by Git's history or the last run").into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    const COMMAND: &str = "runner = \"command\"\ncommand = [\"true\"]\n";

    /// A config whose target `t` holds `body` and declares its inputs, with `rest` after it.
    fn loaded(body: &str, rest: &str) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        for folder in [".git", "models"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let inputs = match body.contains("cache-inputs") {
            true => "",
            false => "cache-inputs = \"declared\"\n",
        };
        let text = format!("[target.t]\n{body}{inputs}{rest}");
        std::fs::write(dir.path().join("fastgate.toml"), text).unwrap();
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()
    }

    fn why(body: &str, rest: &str) -> Option<String> {
        refusal(&loaded(body, rest), "t", Mode::Every).map(Cow::into_owned)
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
            assert_eq!(why(&body, rest), None, "{body}");
            let default = refusal(&loaded(&body, rest), "t", Mode::Rust);
            assert!(default.is_some_and(|why| why.contains("--cache")), "{body}");
        }
    }

    #[test]
    fn a_target_that_declares_nothing_reuses_only_when_the_run_is_asked() {
        for body in [COMMAND, "runner = \"rust\"\npackages = [\"a\"]\n"] {
            let loaded = loaded(&format!("{body}cache-inputs = \"auto\"\n"), "");
            assert_eq!(refusal(&loaded, "t", Mode::Every), None, "{body}");
            let default = refusal(&loaded, "t", Mode::Rust);
            assert!(default.is_some_and(|why| why.contains("--cache")), "{body}");
        }
    }

    #[test]
    fn a_target_that_reaches_outside_its_key_or_chooses_its_tests_always_runs() {
        let database = "[database.main]\nimage = \"postgres:17\"\nschemas = [\"test_d\"]\ninputs = [\"m.sql\"]\nbuild-template = [\"true\"]\n";
        let external = "[external.m]\nroot = \"models\"\ntargets = [\"t\"]\n";
        let rust = "runner = \"rust\"\npackages = [\"a\"]\n";
        for (body, rest, part) in [
            (
                format!("{COMMAND}cache-inputs = \"never\"\n"),
                "",
                "\"never\"",
            ),
            (COMMAND.to_owned(), database, "[database]"),
            (format!("{rust}wrap = [\"env\"]\n"), database, "[database]"),
            (COMMAND.to_owned(), external, "external tree"),
            (format!("{rust}case-wrap = [\"env\"]\n"), "", "`case-wrap`"),
            (
                COMMAND.replace("\"true\"", "\"jest\", \"-o\""),
                "",
                "`jest -o`",
            ),
        ] {
            let why = why(&body, rest).unwrap_or_default();
            assert!(why.contains(part), "{body}: {why:?}");
        }
        assert_eq!(
            why(rust, database),
            None,
            "a plain Rust target has no database"
        );
    }

    #[test]
    fn only_a_written_reuse_turns_every_runner_on() {
        for (written, every) in [
            ("", EVERY_RUNNER_BY_DEFAULT),
            ("[cache]\nreuse = true\n", true),
            ("[cache]\nreuse = false\n", false),
        ] {
            assert_eq!(
                every_runner(&loaded(COMMAND, written)),
                every,
                "{written:?}"
            );
        }
    }
}
