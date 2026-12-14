//! What a pass of a pytest target depends on outside the checkout's own files: the interpreter and
//! the packages of its environment. It reads files only, so a reused pass starts no Python.

use crate::env::Python;
use fastgate_base::path::canonical;
use fastgate_run::language::PassInputs;
use std::path::Path;

pub(crate) fn inputs(root: &Path, python: &Python) -> Result<PassInputs, String> {
    let program = canonical(&python.program).map_err(|why| why.to_string())?;
    let Some(home) = &python.env else {
        return Err(format!(
            "{} is in no virtual environment, so its packages are not known",
            program.display()
        ));
    };
    Ok(PassInputs {
        folders: vec![root.to_owned()],
        facts: vec![("python".to_owned(), program.display().to_string())],
        files: vec![program],
        python: Some(home.clone()),
        ..PassInputs::default()
    })
}
