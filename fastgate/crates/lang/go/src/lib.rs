//! Everything fastgate knows about Go: the `go test` runner, which reads the cases and their results
//! from Go's JSON stream, when Go's saved results may answer, the build cache it uses and its
//! trimpath choice, and what a pass depends on. The CLI registers [`Go`] with the run.

pub mod cache;
mod goflags;
mod listed;
mod lists;
mod pass;
mod runner;
mod settings;
mod trust;
mod wide;

use cache::Source;
use fastgate_run::contract::{Runner, Schedule};
use fastgate_run::language::{
    Ask, Language, PassInputs, Setting, SettledAnswer, Settles, ToolQuery,
};
use fastgate_workspace::config::{Config, Run, RunKind};
use fastgate_workspace::select::Changes;
use runner::GoRunner;
use std::collections::BTreeMap;
use std::path::Path;

use fastgate_run::language::Folder;

/// The Go language, registered by the CLI with the folders of the run's project.
pub struct Go<'a> {
    shared_cache: Folder<'a>,
    /// Where Go links test programs.
    temp: Folder<'a>,
    fresh: bool,
    only_source: bool,
    config: Option<&'a Config>,
}

impl<'a> Go<'a> {
    /// `fresh` is for a run that reuses nothing, so not a build that Go cannot tell is stale.
    pub fn new(shared_cache: Folder<'a>, temp: Folder<'a>, fresh: bool) -> Self {
        Self {
            shared_cache,
            temp,
            fresh,
            only_source: false,
            config: None,
        }
    }

    /// For a run over a change. `only_source` is what [`changes_are_only_source`] says of it.
    pub fn over_change(self, only_source: bool) -> Self {
        Self {
            only_source,
            ..self
        }
    }

    /// Gives Go the project's config so `only_source` is decided per Go check: a check without
    /// steps or recipes keeps Go's own cache even when another Go check waits for one.
    pub fn with_config(self, config: &'a Config) -> Self {
        Self {
            config: Some(config),
            ..self
        }
    }
}

/// Whether `changes` hold Go source alone, so what else a check without steps or recipes reads is
/// as it is in the base. Source below a `testdata` folder is data of a test.
pub fn changes_are_only_source(changes: &Changes) -> bool {
    let source = |path: &String| {
        path.ends_with(".go") && !path.split('/').any(|folder| folder == "testdata")
    };
    let mut paths = changes.paths.iter().chain(&changes.outside).peekable();
    paths.peek().is_some() && paths.all(source)
}

/// Whether `changes` hold Go source alone and no Go target in `config` has a step or recipe.
pub fn changes_only_source(config: &Config, changes: &Changes) -> bool {
    let stepped = |(name, run): (&String, &Run)| {
        matches!(run.kind, RunKind::Go(_) | RunKind::Parts(_)) && config.has_prerequisites(name)
    };
    changes_are_only_source(changes) && !config.runs.iter().any(stepped)
}

impl Language for Go<'_> {
    fn runs(&self, run: &Run) -> bool {
        matches!(run.kind, RunKind::Go(_))
    }

    fn runner<'a>(&'a self, run: &'a Run, _schedule: Schedule<'a>) -> Option<Box<dyn Runner + 'a>> {
        GoRunner::of(
            &run.kind,
            self.shared_cache,
            (self.fresh, self.only_source),
            self.config,
        )
        .map(|runner| Box::new(runner) as Box<dyn Runner + 'a>)
    }

    fn prepare_env(
        &self,
        run: &Run,
        env: &mut BTreeMap<String, String>,
    ) -> fastgate_diag::Result<()> {
        Source::of(&run.env).apply(env, self.shared_cache)?;
        cache::temp::apply(&run.env, env, self.temp)
    }

    fn inherited_env(&self) -> &'static [&'static str] {
        // The Go toolchain is found through it.
        &["GOROOT"]
    }

    /// The variables that `prepare_env` sets name folders of the project in fastgate's home, where
    /// its passes are too, so no pass sees another value.
    fn setting(&self, name: &str) -> Option<Setting> {
        pass::MANIFESTS.contains(&name).then_some(Setting::Found)
    }

    fn pass_inputs(
        &self,
        root: &Path,
        run: &Run,
        env: &BTreeMap<String, String>,
        ask: &Ask<'_>,
    ) -> Option<Result<PassInputs, String>> {
        self.runs(run).then(|| pass::inputs(root, (run, env), ask))
    }

    fn settled_by(&self, query: &ToolQuery) -> Vec<Settles> {
        pass::settled_by(query)
    }

    fn settled_answer(
        &self,
        query: &ToolQuery,
        answer: &str,
        settlers: &[(&ToolQuery, &str)],
        ask: &Ask<'_>,
    ) -> Option<SettledAnswer> {
        pass::settled_answer(query, answer, settlers, ask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, Loaded, load, test_project};

    /// The tests of the boundary that [`project`] has.
    pub(super) const TESTS: &str = "app.unit";

    /// The project in `root`, whose one boundary has all files and these lines `more`.
    pub(super) fn project(root: &Path, more: &str) -> Loaded {
        let boundary = format!("language: go\npaths: ['**']\n{more}");
        let server = "run: [go, build, -o, bin/server, ./server]\nreads: [server/**]\nwrites: [bin/server]\n";
        test_project::write(
            root,
            &[
                ("boundaries/app.yaml", &boundary),
                ("recipes/server.yaml", server),
            ],
        );
        load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loads")
    }

    fn only_source(more: &str, inside: &[&str], outside: &[&str]) -> bool {
        let dir = tempfile::tempdir().expect("project");
        let loaded = project(dir.path(), more);
        let owned = |paths: &[&str]| paths.iter().map(|&path| path.into()).collect();
        let changes = Changes {
            paths: owned(inside),
            outside: owned(outside),
            ..Changes::default()
        };
        changes_only_source(&loaded.config, &changes)
    }

    #[test]
    fn only_go_files_outside_testdata_are_source() {
        let only = |inside: &[&str], outside: &[&str]| only_source("", inside, outside);
        assert!(only(&["a/b.go", "mytestdata/c.go"], &["other/d.go"]));
        assert!(!only(&["a/b.go", "a/data.txt"], &[]));
        assert!(!only(&["a/b.go"], &["go.mod"]));
        assert!(!only(&["a/b.go", "a/testdata/c.go"], &[]));
        assert!(!only(&[], &[]), "no change says nothing of what moved");
    }

    #[test]
    fn a_recipe_of_the_tests_can_build_what_go_does_not_see() {
        assert!(only_source("", &["a.go"], &[]));
        let named = "recipes: [server]\n";
        assert!(!only_source(named, &["a.go"], &[]));
    }

    #[test]
    fn a_recipe_of_a_go_target_can_build_what_go_does_not_see() {
        let dir = tempfile::tempdir().expect("project");
        let root = dir.path();
        let put = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        put(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
        put(
            ".fastgate/recipes/build.yaml",
            "run: [go, build, ./server]\nreads: [server/**]\nwrites: [bin/server]\n",
        );
        put("go.mod", "module example.com/t\ngo 1.22\n");
        let changes = Changes {
            paths: vec!["a.go".into()],
            ..Changes::default()
        };
        put(
            ".fastgate/boundaries/go.yaml",
            "paths: ['**']\nlanguage: go\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  plain: { packages: ['./...'] }\n",
        );
        let plain = load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loads");
        assert!(changes_only_source(&plain.config, &changes));
        put(
            ".fastgate/boundaries/go.yaml",
            "paths: ['**']\nlanguage: go\nlint: false\nformat: false\ntypecheck: false\n\
             test:\n  stepped: { packages: ['./...'], recipes: [build] }\n",
        );
        let stepped = load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loads");
        assert!(!changes_only_source(&stepped.config, &changes));
    }
}
