//! The question in the JSON report, and as the one line that an agent or a person reads.

use super::Kind;
use crate::frame::folder;
use serde_json::{Value, json};
use std::io::IsTerminal;

/// The question about a fault, and the commands for a yes and for a no. `run` names the run when its
/// report is kept.
pub(super) fn question(kind: Kind, title: &str, run: Option<&str>) -> Value {
    let name = kind.name();
    let run = run.map_or_else(String::new, |id| format!(" --run {id}"));
    let draft = format!("fastgate report draft --fault {name}{run}");
    json!({
        "question": format!("report to fastgate's GitHub that {}?", inside(title)),
        "yes": [folder::command(&draft), "fastgate report send <file> --yes"],
        "no": format!("fastgate report decline {name}"),
    })
}

/// A title as it stands inside a sentence.
fn inside(title: &str) -> String {
    match title.strip_prefix("A ") {
        Some(rest) => format!("a {rest}"),
        None => title.to_owned(),
    }
}

/// The line for whoever reads stdout: a person at a terminal, an agent behind a pipe.
pub(crate) fn for_reader(doc: &Value) -> Option<String> {
    match std::io::stdout().is_terminal() {
        true => for_person(doc),
        false => for_agent(doc),
    }
}

/// The line for an agent, which puts the question to its user. `None` when nothing is to be asked.
pub(crate) fn for_agent(doc: &Value) -> Option<String> {
    let ask = &doc["fault"]["ask"];
    let (question, no) = (ask["question"].as_str()?, ask["no"].as_str()?);
    let [draft, send] = [&ask["yes"][0], &ask["yes"][1]].map(Value::as_str);
    Some(format!(
        "ask the user once, yes or no: {question} yes: {}, then {} · no: {no}",
        draft?, send?
    ))
}

/// The shorter line for a person at a terminal.
pub(crate) fn for_person(doc: &Value) -> Option<String> {
    let (title, ask) = (doc["fault"]["title"].as_str()?, &doc["fault"]["ask"]);
    let (draft, no) = (ask["yes"][0].as_str()?, ask["no"].as_str()?);
    Some(format!(
        "{title}. Report it: {draft} · never ask again: {no}"
    ))
}
