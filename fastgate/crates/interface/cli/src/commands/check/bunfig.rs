//! Check that every `bunfig` names a regular file in the folder where its tests run, unless a
//! recipe writes it.

use fastgate_diag::{Diagnostic, codes::config::BAD_VALUE};
use fastgate_workspace::config::{Loaded, RunKind, SuiteTool};
use std::path::Path;

pub(super) fn errors(loaded: &Loaded) -> Vec<Diagnostic> {
    let made = loaded.config.recipes.made_all();
    let mut faults = Vec::new();
    for (target, run) in &loaded.config.runs {
        let RunKind::Suite(suite) = &run.kind else {
            continue;
        };
        let SuiteTool::Bun {
            bunfig: Some(file), ..
        } = &suite.tool
        else {
            continue;
        };
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let full = cwd.join(file);
        if let Ok(rel) = full.strip_prefix(&loaded.root)
            && made.holds(&rel.to_string_lossy().replace('\\', "/"))
        {
            continue;
        }
        let regular = fastgate_base::fs::Beneath::open(cwd)
            .and_then(|dir| dir.regular(Path::new(file)))
            .ok()
            .flatten();
        if regular == Some(true) {
            continue;
        }
        faults.push(missing(loaded, target, cwd, file));
    }
    faults
}

fn missing(loaded: &Loaded, target: &str, cwd: &Path, file: &str) -> Diagnostic {
    let cwd_rel = cwd
        .strip_prefix(&loaded.root)
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .filter(|s| !s.is_empty());
    let cause = match &cwd_rel {
        Some(dir) => format!(
            "`bunfig` for `{target}` names `{file}`, which is not a regular file under `{dir}` \
             (where the tests run)"
        ),
        None => format!(
            "`bunfig` for `{target}` names `{file}`, which is not a regular file in the project root"
        ),
    };
    let mut diag = Diagnostic::error(&BAD_VALUE, cause);
    if let Some(bunfig) = loaded
        .project
        .target
        .get(target)
        .and_then(|t| t.value.bunfig.as_ref())
    {
        diag = bunfig.source.place(diag, &bunfig.key);
    } else if let Some(t) = loaded.config.model.targets.get(target) {
        diag = diag.at(t.source.clone());
    }
    if let Some(dir) = &cwd_rel {
        let root_file = fastgate_base::fs::Beneath::open(&loaded.root)
            .and_then(|root| root.regular(Path::new(file)))
            .ok()
            .flatten();
        if root_file == Some(true) {
            let prefix = format!("{dir}/");
            let note = match file.strip_prefix(&prefix) {
                Some(stripped) => format!(
                    "`{file}` exists from the project root; write `bunfig: {stripped}` because \
                     `bunfig` counts from `{dir}`"
                ),
                None => format!("`bunfig` counts from `{dir}`, where the tests run"),
            };
            diag = diag.note(note);
        }
    }
    diag
}
