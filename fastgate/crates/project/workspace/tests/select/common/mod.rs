//! A small builder for selection models, so each test states only the boundaries it is about.
#![allow(dead_code)]

use fastgate_diag::Location;
use fastgate_workspace::config::FastIgnore;
use fastgate_workspace::select::{
    Boundary, Changes, Compiled, Model, Name, Pattern, Plan, Rule, Rung, SelectionKind, Target,
};

const FILE: &str = "fastgate.yaml";

/// Names as the loader gives them: each with its own place, `<key>[<index>]`.
pub(super) fn names(key: &str, names: &[&str]) -> Vec<Name> {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| Name {
            name: (*n).into(),
            source: Location::file(FILE).key(format!("{key}[{i}]")),
        })
        .collect()
}

pub(super) fn pat(glob: &str) -> Pattern {
    Pattern {
        glob: glob.into(),
        source: Location::file(FILE),
    }
}

#[derive(Default)]
pub(super) struct M(pub Model);

impl M {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// A boundary with these paths, whose changes reach its own targets and the boundaries that use
    /// it: `reaches`.
    pub(super) fn boundary(self, name: &str, globs: &[&str], reaches: &[&str]) -> Self {
        self.boundary_except(name, globs, &[], reaches)
    }

    /// The same, where lines with `!` take the paths `except` out again.
    pub(super) fn boundary_except(
        mut self,
        name: &str,
        globs: &[&str],
        except: &[&str],
        reaches: &[&str],
    ) -> Self {
        let line = u32::try_from(self.0.rules.len()).unwrap_or(0) + 1;
        self.0.rules.push(Rule {
            boundary: name.into(),
            paths: globs.iter().map(|g| pat(g)).collect(),
            except: except.iter().map(|g| pat(g)).collect(),
            source: Location::file(FILE).at(line, 1),
        });
        self.reaches(name, reaches)
    }

    /// Sets what a boundary reaches and leaves its paths alone.
    pub(super) fn reaches(mut self, name: &str, list: &[&str]) -> Self {
        self.0.boundaries.insert(
            name.into(),
            Boundary {
                reaches: names(&format!("boundary.{name}.reaches"), list),
                source: Location::file(FILE),
            },
        );
        self
    }

    /// The lines of `.fastignore`.
    pub(super) fn ignore(mut self, lines: &[&str]) -> Self {
        let files = [(".fastignore".to_owned(), lines.join("\n"))];
        self.0.fastignore = FastIgnore::parse(files.into()).expect("the lines are valid");
        self
    }

    pub(super) fn target(self, name: &str) -> Self {
        self.target_with(name, SelectionKind::Default, &[])
    }

    pub(super) fn target_with(
        mut self,
        name: &str,
        selection: SelectionKind,
        reads: &[&str],
    ) -> Self {
        self.0.targets.insert(
            name.into(),
            Target {
                rung: Default::default(),
                selection,
                reads: reads.iter().map(|g| pat(g)).collect(),
                looks: Vec::new(),
                rewrites: Vec::new(),
                follows: Vec::new(),
                made_from: Vec::new(),
                description: None,
                source: Location::file(FILE),
            },
        );
        self
    }

    /// A check unit of `rung` that follows `follows`.
    pub(super) fn unit(
        mut self,
        name: &str,
        rung: Rung,
        selection: SelectionKind,
        follows: &[&str],
    ) -> Self {
        self = self.target_with(name, selection, &[]);
        if let Some(t) = self.0.targets.get_mut(name) {
            t.rung = rung;
            t.follows = names(&format!("target.{name}.follows"), follows);
        }
        self
    }

    /// The target `name`, which runs the opt-in targets `parts` in its place.
    pub(super) fn whole(mut self, name: &str, parts: &[&str]) -> Self {
        for part in parts {
            self = self.target_with(part, SelectionKind::OptIn, &[]);
        }
        let parts = parts.iter().map(|part| (*part).to_owned()).collect();
        self.0.parts.insert(name.into(), parts);
        self.target(name)
    }

    pub(super) fn untracked_ignored(mut self, globs: &[&str]) -> Self {
        self.0.ignore_untracked = globs.iter().map(|g| pat(g)).collect();
        self
    }

    pub(super) fn compile(self) -> Compiled {
        match Compiled::new(self.0) {
            Ok(c) => c,
            Err(faults) => panic!("the model is invalid: {faults:#?}"),
        }
    }

    pub(super) fn faults(self) -> Vec<fastgate_diag::Diagnostic> {
        Compiled::new(self.0).expect_err("the model should be invalid")
    }
}

pub(super) fn changes(paths: &[&str]) -> Changes {
    Changes {
        paths: paths.iter().map(|s| s.to_string()).collect(),
        ..Changes::default()
    }
}

pub(super) fn plan(c: &Compiled, paths: &[&str]) -> Plan {
    fastgate_workspace::select::select(c, &changes(paths)).expect("selection succeeds")
}

pub(super) fn run(plan: &Plan) -> Vec<&str> {
    plan.run_names().collect()
}
