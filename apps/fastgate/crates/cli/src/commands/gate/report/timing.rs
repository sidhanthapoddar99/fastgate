//! Encode the phase timing after writing the rest of the JSON document.

use super::super::all_hit::{Phases, millis};
use super::Row;
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value};
use std::fmt::Write;
use std::time::{Duration, Instant};

pub(super) fn document(value: &Value, phases: Option<Phases>, started: Instant) -> String {
    let encoded = match phases {
        Some(phases) => serde_json::to_string_pretty(&Timed {
            fields: value.as_object().expect("the gate document is an object"),
            phases,
            started,
        }),
        None => serde_json::to_string_pretty(value),
    };
    encoded.expect("gate report serializes")
}

struct Timed<'a> {
    fields: &'a Map<String, Value>,
    phases: Phases,
    started: Instant,
}

impl Serialize for Timed<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len() + 1))?;
        for (name, value) in self.fields {
            map.serialize_entry(name, value)?;
        }
        let mut phases = self.phases;
        phases.report_ms = millis(self.started.elapsed());
        map.serialize_entry("phases", &phases)?;
        map.end()
    }
}

pub(super) fn rung(out: &mut String, name: &str, row: &Row) {
    let status = serde_json::json!(row.status);
    let _ = write!(
        out,
        "{name}: {}",
        status.as_str().expect("rung status is text")
    );
    if let Some(elapsed) = row.elapsed_ms {
        let seconds = Duration::from_millis(elapsed).as_secs_f64();
        let _ = write!(out, " ({seconds:.3} s)");
    }
    out.push('\n');
    if name == "test" {
        for target in row
            .details
            .iter()
            .filter_map(|details| details["targets"].as_array())
            .flatten()
        {
            case_reuse(out, target);
        }
    }
}

fn case_reuse(out: &mut String, target: &Value) {
    let reuse = &target["case_reuse"];
    if let (Some(name), Some(ran), Some(credited), Some(hedged)) = (
        target["name"].as_str(),
        reuse["ran"].as_u64(),
        reuse["credited"].as_u64(),
        reuse["hedged"].as_u64(),
    ) {
        let name = crate::runview::verdict::single_line(name);
        let _ = writeln!(
            out,
            "  {name}: {ran} Rust cases ran, {credited} reused, {hedged} hedged"
        );
    }
}
