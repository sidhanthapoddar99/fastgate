//! Encode the phase timing after writing the rest of the JSON document.

use super::super::all_hit::{Phases, millis};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value};
use std::time::Instant;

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
