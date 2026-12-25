//! The target explanation a run retains, with the selection and only the evidence it settled.

use super::Picked;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_run::process::redact::Redactor;
use fastgate_store::{Area, ProjectId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const NAME: &str = "why.json";
const LIMIT: usize = 512 * 1024;

#[derive(Debug)]
pub(crate) struct Retention {
    root: PathBuf,
    project: ProjectId,
    entries: BTreeMap<String, Selection>,
    redactor: Redactor,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Selection {
    pub selected: bool,
    pub because: String,
    pub reasons: Vec<Value>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Target {
    pub selection: Selection,
    pub execution: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache: Option<Value>,
    pub waits: Vec<Value>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    version: u32,
    root: PathBuf,
    project: String,
    run: String,
    targets: BTreeMap<String, Target>,
}

impl Selection {
    pub(crate) fn from_pick(picked: &Picked, name: &str) -> Option<Self> {
        let selected = picked.targets.iter().any(|target| target == name);
        let reasons = picked
            .reasons
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let render = reasons.first().map(crate::selection::text::reason);
        let because = if selected {
            render.unwrap_or_else(|| "named on the command line".into())
        } else {
            picked
                .left_out
                .iter()
                .find(|(target, _)| target == name)?
                .1
                .clone()
        };
        Some(Self {
            selected,
            because,
            reasons: reasons.iter().map(crate::selection::json::reason).collect(),
        })
    }
}

impl Retention {
    pub(crate) fn new(
        root: &Path,
        project: ProjectId,
        picked: &Picked,
        redactor: Redactor,
    ) -> Self {
        let entries = picked
            .targets
            .iter()
            .chain(picked.left_out.iter().map(|(name, _)| name))
            .filter_map(|name| Selection::from_pick(picked, name).map(|item| (name.clone(), item)))
            .collect();
        Self {
            root: root.to_owned(),
            project,
            entries,
            redactor,
        }
    }

    pub(crate) fn save(self, doc: &Value) -> Result<(), String> {
        let Some(run) = doc["run_id"].as_str() else {
            return Ok(());
        };
        let dir = directory(&self.project, run).ok_or("invalid or missing run directory")?;
        if doc["run_dir"].as_str().map(Path::new) != Some(dir.as_path()) {
            return Err("the settled report names another run directory".into());
        }
        let targets: BTreeMap<_, _> = self
            .entries
            .into_iter()
            .map(|(name, selection)| {
                let item = observed(doc, &name, selection, &self.redactor);
                (name, item)
            })
            .collect();
        let record = Record {
            version: 1,
            root: self.root,
            project: self.project.as_str().to_owned(),
            run: run.to_owned(),
            targets,
        };
        let value = serde_json::to_value(record).map_err(|e| e.to_string())?;
        let bytes = crate::frame::emit::bounded_json(&value, LIMIT).map_err(|e| e.to_string())?;
        Folder::open_private(&dir)?.replace(NAME, bytes.as_bytes())
    }
}

fn observed(doc: &Value, name: &str, mut selection: Selection, redactor: &Redactor) -> Target {
    selection.because = redactor.apply(&selection.because);
    for reason in &mut selection.reasons {
        mask(reason, redactor);
    }
    let run_target = find(doc, "targets", "name", name);
    let mut execution = run_target.map(|row| {
        json!({
            "status": row["status"],
            "state": row["state"],
            "blocked_by": row["blocked_by"],
        })
    });
    if execution.is_none()
        && doc["stopped"]["untouched_targets"]
            .as_array()
            .is_some_and(|names| names.iter().any(|value| value == name))
    {
        execution = Some(json!({"status": "not_run", "state": "untouched"}));
    }
    let mut waits: Vec<_> = doc["admission_waits"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(ticket, wait)| {
            wait["target"] == name
                || (doc["run_id"] == ticket.as_str() && wait["target"] == "run:targets")
        })
        .take(8)
        .map(|(ticket, wait)| json!({"ticket": ticket, "last": wait["last"]}))
        .collect();
    for value in execution.iter_mut().chain(waits.iter_mut()) {
        mask(value, redactor);
    }
    let mut cache = run_target.and_then(|row| row.get("cache")).cloned();
    if let Some(note) = &mut cache {
        mask(note, redactor);
    }
    Target {
        selection,
        execution,
        cache,
        waits,
    }
}

fn mask(value: &mut Value, redactor: &Redactor) {
    match value {
        Value::String(text) => *text = redactor.apply(text),
        Value::Array(items) => items.iter_mut().for_each(|item| mask(item, redactor)),
        Value::Object(fields) => fields.values_mut().for_each(|item| mask(item, redactor)),
        _ => {}
    }
}

fn find<'a>(doc: &'a Value, array: &str, field: &str, name: &str) -> Option<&'a Value> {
    doc[array].as_array()?.iter().find(|row| row[field] == name)
}

pub(crate) fn recorded(
    root: &Path,
    project: &ProjectId,
    run: &str,
    target: &str,
) -> Option<Target> {
    let bytes = Folder::open_private(&directory(project, run)?)
        .ok()?
        .read_bounded(NAME, LIMIT)
        .ok()??;
    let mut record: Record = serde_json::from_slice(&bytes).ok()?;
    if record.version != 1
        || record.run != run
        || record.project != project.as_str()
        || record.root != root
    {
        return None;
    }
    record.targets.remove(target)
}

/// Where `run` keeps its files, as its report names it: an open home resolves each link on its path.
fn directory(project: &ProjectId, run: &str) -> Option<PathBuf> {
    let run = fastgate_base::RunId::new(run).ok()?;
    let home = fastgate_base::path::canonical(&fastgate_store::locate().ok()?.path).ok()?;
    Some(
        Area::Logs
            .path(&home)
            .join(project.folder_name())
            .join(run.as_str()),
    )
}
