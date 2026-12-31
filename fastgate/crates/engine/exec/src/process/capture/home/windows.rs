//! No later process can prove here whether a capture's commands still run.
use super::super::GRACE;
use crate::producer::Home;
use std::path::Path;

pub(super) struct Scope;

impl Scope {
    pub(super) fn new() -> Self {
        Self
    }

    pub(super) fn home(&self) -> Home {
        Home::own(None, GRACE)
    }

    pub(super) fn cap(&self, _bytes: u64) -> Result<(), String> {
        Err("cannot cap a foreign recovery scope".into())
    }

    pub(super) fn record(&self, _folder: &Path) -> Result<String, String> {
        Err("cleanup requires an independently recoverable scope".into())
    }
}

pub(super) fn recover(_record: &str) -> Result<(), String> {
    Err("cannot recover a foreign scope".into())
}
