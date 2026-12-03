//! One check's cases through both tools, and the report of every difference.

use crate::explained;
use crate::oracle::{self, Answer, Status};
use crate::side;
use crate::studio::Studio;
use fastgate_select::{Changes, Compiled, Plan};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// One change set to compare, with a label for the report.
pub struct Case {
    pub label: String,
    pub changes: Changes,
}

/// A case whose paths are all under the project root.
pub fn case(label: impl Into<String>, paths: Vec<String>) -> Case {
    Case {
        label: label.into(),
        changes: Changes {
            paths,
            outside: Vec::new(),
        },
    }
}

/// A target the oracle selects that fastgate does not. Always a failure.
pub struct Missing {
    pub case: String,
    pub target: String,
    pub oracle: Status,
    pub fastgate: Status,
}

/// A target fastgate selects that the oracle does not, with the reasons fastgate gives.
pub struct Extra {
    pub case: String,
    pub target: String,
    pub reasons: Vec<String>,
    pub explanation: Option<&'static str>,
}

pub struct Report {
    pub name: String,
    /// The Studio checkout and commit the oracle and the port were read from.
    pub studio: String,
    pub cases: usize,
    pub missing: Vec<Missing>,
    pub extras: Vec<Extra>,
    /// How many cases ran every default target because of an unknown path or an empty reach.
    pub fallback_oracle: usize,
    pub fallback_fastgate: usize,
    /// The cases fastgate ran every default target for, by label.
    pub fallback_cases: Vec<String>,
    /// Cases whose status differs: the case, the oracle's status, fastgate's, and whether it is
    /// explained. Only one difference is: the oracle ran nothing for documentation and every target
    /// fastgate runs instead is an explained extra. Any other fails, because two statuses with the
    /// same empty target set can still give a run different exits.
    pub status_differences: Vec<StatusDifference>,
}

pub struct StatusDifference {
    pub case: String,
    pub oracle: Status,
    pub fastgate: Status,
    pub explained: bool,
}

fn is_fallback(s: Status) -> bool {
    matches!(s, Status::Unowned | Status::NoReach)
}

impl Report {
    pub fn new(name: &str, studio: &Studio) -> Self {
        Self {
            name: name.to_string(),
            studio: studio.described(),
            cases: 0,
            missing: Vec::new(),
            extras: Vec::new(),
            fallback_oracle: 0,
            fallback_fastgate: 0,
            fallback_cases: Vec::new(),
            status_differences: Vec::new(),
        }
    }

    /// Adds one case's two answers.
    pub fn add(&mut self, case: &Case, oracle: &Answer, fastgate: &Answer, plan: &Plan) {
        self.cases += 1;
        self.fallback_oracle += usize::from(is_fallback(oracle.status));
        if is_fallback(fastgate.status) {
            self.fallback_fastgate += 1;
            self.fallback_cases.push(case.label.clone());
        }
        let extras_before = self.extras.len();
        for t in oracle.targets.difference(&fastgate.targets) {
            self.missing.push(Missing {
                case: case.label.clone(),
                target: t.clone(),
                oracle: oracle.status,
                fastgate: fastgate.status,
            });
        }
        for t in fastgate.targets.difference(&oracle.targets) {
            self.extras.push(extra(case, t, oracle, plan));
        }
        if oracle.status != fastgate.status {
            let added = &self.extras[extras_before..];
            // Studio says documentation only and fastgate selects: explained when every target
            // fastgate added has an accepted explanation.
            let explained = oracle.status == Status::Docs
                && fastgate.status == Status::Selected
                && !added.is_empty()
                && added.iter().all(|e| e.explanation.is_some());
            self.status_differences.push(StatusDifference {
                case: case.label.clone(),
                oracle: oracle.status,
                fastgate: fastgate.status,
                explained,
            });
        }
    }

    pub fn unexplained_status(&self) -> impl Iterator<Item = &StatusDifference> {
        self.status_differences.iter().filter(|d| !d.explained)
    }

    pub fn unexplained(&self) -> impl Iterator<Item = &Extra> {
        self.extras.iter().filter(|e| e.explanation.is_none())
    }

    /// No missing target, no unexplained extra and no status difference.
    pub fn passes(&self) -> bool {
        self.missing.is_empty()
            && self.unexplained().next().is_none()
            && self.unexplained_status().next().is_none()
    }

    /// The counts, as the terminal shows them.
    pub fn summary(&self) -> String {
        let mut out = format!("# Parity: {}\n\n", self.name);
        let _ = writeln!(out, "- Studio: {}", self.studio);
        let unexplained = self.unexplained().count();
        let _ = writeln!(out, "- cases: {}", self.cases);
        let _ = writeln!(out, "- missing targets (fail): {}", self.missing.len());
        let _ = writeln!(
            out,
            "- extra targets: {} ({unexplained} unexplained, which fail)",
            self.extras.len()
        );
        let _ = writeln!(
            out,
            "- status differences: {} ({} unexplained, which fail)",
            self.status_differences.len(),
            self.unexplained_status().count()
        );
        let _ = writeln!(
            out,
            "- every-default fallback: oracle {}, fastgate {}",
            self.fallback_oracle, self.fallback_fastgate
        );
        out
    }

    /// The whole report as Markdown: every case and every reason, with no limit.
    pub fn render(&self) -> String {
        let mut out = self.summary();
        out.push_str("\n## Status differences\n\n");
        for d in &self.status_differences {
            let note = if d.explained {
                "explained by its extras"
            } else {
                "UNEXPLAINED"
            };
            let _ = writeln!(
                out,
                "- {}: oracle {:?}, fastgate {:?} ({note})",
                d.case, d.oracle, d.fastgate
            );
        }
        out.push_str("\n## Every-default fallback in fastgate\n\n");
        for c in &self.fallback_cases {
            let _ = writeln!(out, "- {c}");
        }
        out.push_str("\n## Missing\n\n");
        for m in &self.missing {
            let _ = writeln!(
                out,
                "- `{}` in {} (oracle {:?}, fastgate {:?})",
                m.target, m.case, m.oracle, m.fastgate
            );
        }
        self.render_extras(&mut out);
        out
    }

    /// The extra targets, grouped by their explanation, each with every reason fastgate gave.
    fn render_extras(&self, out: &mut String) {
        out.push_str("\n## Extra, by explanation\n\n");
        let mut by: BTreeMap<&str, Vec<&Extra>> = BTreeMap::new();
        for e in &self.extras {
            by.entry(e.explanation.unwrap_or("UNEXPLAINED"))
                .or_default()
                .push(e);
        }
        for (why, extras) in by {
            let _ = writeln!(out, "### {why} ({} target(s))\n", extras.len());
            for e in extras {
                let _ = writeln!(out, "- `{}` in {}", e.target, e.case);
                for r in &e.reasons {
                    let _ = writeln!(out, "  - {r}");
                }
            }
            out.push('\n');
        }
    }

    /// Writes the report beside the harness's build and returns its path.
    pub fn write(&self) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
        std::fs::create_dir_all(&dir).expect("the report folder");
        let file = dir.join(format!("{}.md", self.name));
        std::fs::write(&file, self.render()).expect("the report is written");
        file
    }

    /// Prints the summary, writes the report, and fails on a missing or unexplained target.
    pub fn assert_passes(&self) {
        let file = self.write();
        println!("{}report: {}", self.summary(), file.display());
        assert!(
            self.passes(),
            "{} missing, {} unexplained extra, {} unexplained status differences; see {}",
            self.missing.len(),
            self.unexplained().count(),
            self.unexplained_status().count(),
            file.display()
        );
    }
}

/// A target fastgate runs that Studio does not, with fastgate's reasons and its explanation.
fn extra(case: &Case, target: &str, oracle: &Answer, plan: &Plan) -> Extra {
    let planned = plan
        .run
        .iter()
        .find(|p| p.name == target)
        .expect("a run target");
    Extra {
        case: case.label.clone(),
        target: target.to_string(),
        reasons: planned.reasons.iter().map(side::describe).collect(),
        explanation: explained::explain(target, &planned.reasons, oracle),
    }
}

/// Runs every case through both tools and reports.
pub fn compare(name: &str, studio: &Studio, compiled: &Compiled, cases: &[Case]) -> Report {
    compare_using(name, studio, compiled, cases, |paths| {
        oracle::run_cases(&studio.root, paths, 1)
    })
}

/// Compares independent oracle requests in supervised batches.
pub fn compare_batched(
    name: &str,
    studio: &Studio,
    compiled: &Compiled,
    cases: &[Case],
    workers: usize,
) -> Report {
    compare_using(name, studio, compiled, cases, |paths| {
        oracle::run_batched(&studio.root, paths, workers)
    })
}

fn compare_using(
    name: &str,
    studio: &Studio,
    compiled: &Compiled,
    cases: &[Case],
    ask: impl FnOnce(&[Vec<String>]) -> Vec<Answer>,
) -> Report {
    let paths: Vec<Vec<String>> = cases
        .iter()
        .map(|c| {
            c.changes
                .paths
                .iter()
                .chain(&c.changes.outside)
                .cloned()
                .collect()
        })
        .collect();
    compare_answers(name, studio, compiled, cases, &ask(&paths))
}

/// Compare with complete oracle answers already collected in case order.
pub fn compare_answers(
    name: &str,
    studio: &Studio,
    compiled: &Compiled,
    cases: &[Case],
    answers: &[Answer],
) -> Report {
    assert_eq!(answers.len(), cases.len(), "one oracle answer per case");
    let mut report = Report::new(name, studio);
    for (case, oracle) in cases.iter().zip(answers) {
        let (fastgate, plan) = side::answer(compiled, &case.changes);
        report.add(case, oracle, &fastgate, &plan);
    }
    report
}
