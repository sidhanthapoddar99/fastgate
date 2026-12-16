//! Helpers the layer tests share: a project and a home folder, and a load with variables and
//! flags.
#![allow(dead_code)]

use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{
    Find, FlagValue, LoadOptions, Loaded, RunKind, Source, TestProfile, load,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

pub(super) const TARGET: &str = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n";

/// The source position of a token within a unique excerpt of the every-key sample.
pub(super) fn every_key_position(excerpt: &str, token: &str) -> (u32, u32) {
    let sample = include_str!("../fixtures/every-key/fastgate.toml");
    let mut matches = sample.match_indices(excerpt);
    let (start, _) = matches.next().expect("excerpt is in the every-key sample");
    assert!(
        matches.next().is_none(),
        "ambiguous sample excerpt: {excerpt}"
    );
    let before = &sample[..start + excerpt.find(token).expect("token is in the excerpt")];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().expect("prefix").chars().count() + 1;
    (
        line.try_into().expect("line"),
        column.try_into().expect("column"),
    )
}

pub(super) fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
}

/// A project and a home folder, each with these files.
pub(super) struct Setup {
    pub project: tempfile::TempDir,
    pub home: tempfile::TempDir,
}

impl Setup {
    pub(super) fn new(project: &[(&str, &str)], home: &[(&str, &str)]) -> Self {
        let s = Self {
            project: tempfile::tempdir().expect("temp"),
            home: tempfile::tempdir().expect("temp"),
        };
        write(s.project.path(), project);
        write(s.home.path(), home);
        s
    }

    pub(super) fn options(&self, env: &[(&str, &str)], flags: &[(&str, &str)]) -> LoadOptions {
        LoadOptions {
            find: Find::Upward(self.project.path().into()),
            home: Some(self.home.path().into()),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            flags: flags
                .iter()
                .map(|(k, v)| FlagValue::option(*k, *v))
                .collect(),
            running_version: None,
        }
    }

    pub(super) fn load(
        &self,
        env: &[(&str, &str)],
        flags: &[(&str, &str)],
    ) -> Result<Loaded, Vec<Diagnostic>> {
        load(&self.options(env, flags))
    }
}

pub(super) fn budget_source(l: &Loaded) -> String {
    l.tree
        .at(&["test", "budget"])
        .map_or_else(|| Source::Default.to_string(), |n| n.source.to_string())
}

/// Loads and checks the budget in force and where it came from.
pub(super) fn assert_budget(
    s: &Setup,
    env: &[(&str, &str)],
    flags: &[(&str, &str)],
    secs: u64,
    source: &str,
) {
    let l = s.load(env, flags).expect("loads");
    assert_eq!(l.config.budget, Duration::from_secs(secs), "from {source}");
    let got = budget_source(&l);
    assert!(got.ends_with(source), "{got} is not {source}");
}

/// The test profile of the Rust target `target`.
pub(super) fn rust_profile(loaded: &Loaded, target: &str) -> TestProfile {
    let RunKind::Rust(r) = &loaded.config.runs[target].kind else {
        panic!("expected rust target {target}");
    };
    (*r.build.settings.profile).clone()
}
