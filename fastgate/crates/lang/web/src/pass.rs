//! What a pass of a Vitest, Jest or Bun target depends on beside the checkout's own files: the
//! program that runs the tests, the test tool, and the packages that are installed.

use crate::Folder;
use crate::install::{self, Mark};
use crate::runner::{OLDEST_JEST, OLDEST_VITEST};
use fastgate_run::language::{Ask, PassInputs, ToolQuery};
use fastgate_workspace::config::{Suite, SuiteTool};
use sha2::{Digest, Sha256};
use std::path::Path;

/// `jest_cache` is the folder that fastgate names to Jest for what it compiles, which no test
/// reads. Vitest keeps its own below `node_modules`, and Bun keeps none in the checkout.
pub(crate) fn inputs(
    (root, cwd): (&Path, &Path),
    suite: &Suite,
    ask: &Ask<'_>,
    jest_cache: Folder<'_>,
) -> Result<PassInputs, String> {
    if let Some(code) = suite.selection_refusal() {
        return Err(code.title.to_owned());
    }
    let mut inputs = PassInputs::default();
    if matches!(suite.tool, SuiteTool::Jest) {
        // A folder that could not be made names no output, so nothing more is left out.
        inputs.build_outputs.extend(jest_cache().ok());
    }
    let mut version = |program: &str| {
        let mut words = suite.launcher.iter().cloned().chain([program.to_owned()]);
        let query = ToolQuery::new(
            words.next().expect("the program at least"),
            words.chain(["--version".to_owned()]),
            cwd,
        );
        let said = ask(&query)?;
        inputs
            .facts
            .push((program.to_owned(), said.trim().to_owned()));
        Ok::<_, String>(())
    };
    let tool = suite.tool.name();
    let oldest = match suite.tool {
        SuiteTool::Vitest { .. } => Some(OLDEST_VITEST),
        SuiteTool::Jest => Some(OLDEST_JEST),
        _ => None,
    };
    if oldest.is_some() {
        version(crate::runtime(suite))?;
    }
    match (&suite.executable, oldest) {
        (Some(own), _) => version(&own.to_string_lossy())?,
        (None, None) => version(tool)?,
        (None, Some(oldest)) => {
            let found = install::tool(root, cwd, tool, oldest)?;
            inputs.facts.push((tool.to_owned(), found.version));
        }
    }
    installed(root, cwd, &mut inputs)?;
    if let SuiteTool::Bun {
        bunfig: Some(name), ..
    } = &suite.tool
    {
        inputs.files.push(cwd.join(name));
    }
    inputs.files.extend(suite.executable.clone());
    Ok(inputs)
}

/// The packages that the target's tests can load.
fn installed(root: &Path, cwd: &Path, inputs: &mut PassInputs) -> Result<(), String> {
    for mark in install::marks(root, cwd)? {
        match mark {
            Mark::File(path) => inputs.files.push(path),
            Mark::Packages(names) => {
                let names: Vec<_> = names.into_iter().collect();
                let digest = fastgate_base::hex::encode(Sha256::digest(names.join("\n")));
                inputs.facts.push(("node_modules".to_owned(), digest));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
