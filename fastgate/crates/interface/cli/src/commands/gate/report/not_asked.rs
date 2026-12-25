//! What a gate says of the checks that it left out because they run only when somebody asks. They
//! are slow or reach a real service, so no gate starts one by itself, and none is silent about it.

use crate::frame::folder;
use crate::runview::verdict;
use serde_json::{Value, json};

/// How many the line names. The report lists every one.
const SHOWN: usize = 8;

/// The names of the checks, as the config has them.
pub(in crate::commands::gate) struct NotAsked(Vec<String>);

impl NotAsked {
    /// `None` when there are none.
    pub(in crate::commands::gate) fn of(names: Vec<String>) -> Option<Self> {
        (!names.is_empty()).then_some(Self(names))
    }

    pub(super) fn text(&self) -> String {
        let shown = &self.0[..self.0.len().min(SHOWN)];
        let more = match self.0.len() - shown.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let run = format!("fastgate run {}", shown.join(" "));
        verdict::single_line(&format!(
            "not run: {}{more} (when: asked). {}",
            shown.join(", "),
            folder::command(&run)
        ))
    }

    pub(super) fn document(&self) -> Value {
        json!({"targets": self.0, "line": self.text()})
    }
}

#[test]
fn a_long_list_is_cut_in_the_line_and_whole_in_the_report() {
    let names: Vec<String> = (1..=10).map(|at| format!("api.t{at}")).collect();
    let told = NotAsked::of(names).expect("some");
    let line = told.text();
    assert!(line.starts_with("not run: api.t1, api.t2,"), "{line}");
    assert!(
        line.contains("api.t8 and 2 more (when: asked). fastgate run api.t1 "),
        "{line}"
    );
    assert_eq!(
        told.document()["targets"].as_array().map(Vec::len),
        Some(10)
    );
}
