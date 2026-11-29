//! One check's cases through both tools, and the report of every difference.

use crate::explained;
use crate::oracle::{self, Answer, Status};
use crate::side;
use fast_gate_select::{Changes, Compiled, Plan};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// One change set to compare, with a label for the report.
pub struct Case {
    pub label: String,
    pub changes: Changes,
}

/// A target the oracle selects that fast-gate does not. Always a failure.
pub struct Missing {
    pub case: String,
    pub target: String,
    pub oracle: Status,
    pub fast_gate: Status,
}

/// A target fast-gate selects that the oracle does not, with the reasons fast-gate gives.
pub struct Extra {
    pub case: String,
    pub target: String,
    pub reasons: Vec<String>,
    pub explanation: Option<&'static str>,
}

pub struct Report {
    pub name: String,
    pub cases: usize,
    pub missing: Vec<Missing>,
    pub extras: Vec<Extra>,
    /// How many cases ran every default target because of an unknown path or an empty reach.
    pub fallback_oracle: usize,
    pub fallback_fast_gate: usize,
    /// The cases fast-gate ran every default target for, by label.
    pub fallback_cases: Vec<String>,
    /// Cases whose status differs, by (oracle, fast-gate).
    pub status_differences: BTreeMap<(Status, Status), usize>,
}

fn is_fallback(s: Status) -> bool {
    matches!(s, Status::Unowned | Status::NoReach)
}

impl Report {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            cases: 0,
            missing: Vec::new(),
            extras: Vec::new(),
            fallback_oracle: 0,
            fallback_fast_gate: 0,
            fallback_cases: Vec::new(),
            status_differences: BTreeMap::new(),
        }
    }

    /// Adds one case's two answers.
    pub fn add(&mut self, case: &Case, oracle: &Answer, fast_gate: &Answer, plan: &Plan) {
        self.cases += 1;
        self.fallback_oracle += usize::from(is_fallback(oracle.status));
        if is_fallback(fast_gate.status) {
            self.fallback_fast_gate += 1;
            self.fallback_cases.push(case.label.clone());
        }
        if oracle.status != fast_gate.status {
            *self
                .status_differences
                .entry((oracle.status, fast_gate.status))
                .or_default() += 1;
        }
        for t in oracle.targets.difference(&fast_gate.targets) {
            self.missing.push(Missing {
                case: case.label.clone(),
                target: t.clone(),
                oracle: oracle.status,
                fast_gate: fast_gate.status,
            });
        }
        for t in fast_gate.targets.difference(&oracle.targets) {
            let planned = plan
                .run
                .iter()
                .find(|p| &p.name == t)
                .expect("a run target");
            self.extras.push(Extra {
                case: case.label.clone(),
                target: t.clone(),
                reasons: planned.reasons.iter().map(side::describe).collect(),
                explanation: explained::explain(t, &planned.reasons, oracle),
            });
        }
    }

    pub fn unexplained(&self) -> impl Iterator<Item = &Extra> {
        self.extras.iter().filter(|e| e.explanation.is_none())
    }

    /// The report as Markdown.
    pub fn render(&self) -> String {
        let mut out = format!("# Parity: {}\n\n", self.name);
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
            "- every-default fallback: oracle {}, fast-gate {}",
            self.fallback_oracle, self.fallback_fast_gate
        );
        for ((o, f), n) in &self.status_differences {
            let _ = writeln!(
                out,
                "- status differs, oracle {o:?} and fast-gate {f:?}: {n} case(s)"
            );
        }
        out.push_str("\n## Every-default fallback in fast-gate\n\n");
        for c in self.fallback_cases.iter().take(50) {
            let _ = writeln!(out, "- {c}");
        }
        out.push_str("\n## Missing\n\n");
        for m in &self.missing {
            let _ = writeln!(
                out,
                "- `{}` in {} (oracle {:?}, fast-gate {:?})",
                m.target, m.case, m.oracle, m.fast_gate
            );
        }
        out.push_str("\n## Extra, by explanation\n\n");
        let mut by: BTreeMap<&str, Vec<&Extra>> = BTreeMap::new();
        for e in &self.extras {
            by.entry(e.explanation.unwrap_or("UNEXPLAINED"))
                .or_default()
                .push(e);
        }
        for (why, extras) in by {
            let _ = writeln!(out, "### {why} ({} target(s))\n", extras.len());
            for e in extras.iter().take(50) {
                let _ = writeln!(out, "- `{}` in {}", e.target, e.case);
                for r in e.reasons.iter().take(3) {
                    let _ = writeln!(out, "  - {r}");
                }
            }
            if extras.len() > 50 {
                let _ = writeln!(out, "- and {} more", extras.len() - 50);
            }
            out.push('\n');
        }
        out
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
        let summary: String = self
            .render()
            .lines()
            .take_while(|l| !l.starts_with("## "))
            .collect::<Vec<_>>()
            .join("\n");
        println!("{summary}\nreport: {}", file.display());
        assert!(
            self.missing.is_empty() && self.unexplained().next().is_none(),
            "{} missing, {} unexplained extra; see {}",
            self.missing.len(),
            self.unexplained().count(),
            file.display()
        );
    }
}

/// Runs every case through both tools and reports.
pub fn compare(name: &str, studio: &Path, compiled: &Compiled, cases: &[Case]) -> Report {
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
    let answers = oracle::run_cases(studio, &paths);
    let mut report = Report::new(name);
    for (case, oracle) in cases.iter().zip(&answers) {
        let (fast_gate, plan) = side::answer(compiled, &case.changes);
        report.add(case, oracle, &fast_gate, &plan);
    }
    report
}
