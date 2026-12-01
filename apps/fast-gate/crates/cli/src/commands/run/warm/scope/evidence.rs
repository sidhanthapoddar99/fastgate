//! Snapshot the declared inputs that authorize a warm pass.

use super::Execution;
use crate::commands::run::{
    ordinary_cache::{self, declared::Declared},
    warm::{credit::Proof, identity::Inputs},
};
use std::{ffi::OsStr, io, os::unix::ffi::OsStrExt};

#[derive(Clone, Copy)]
pub(in crate::commands::run::warm) struct Earn<'a> {
    pub(in crate::commands::run::warm) evidence: &'a Evidence,
    pub(in crate::commands::run::warm) proof: &'a Proof,
    pub(in crate::commands::run::warm) sample: bool,
}

pub(in crate::commands::run::warm) struct Evidence {
    pub(in crate::commands::run::warm) identity: String,
    pub(super) key: String,
    target: String,
    declared: Declared,
    revisions: String,
}

impl Evidence {
    pub(in crate::commands::run::warm) fn take(
        execution: &Execution<'_>,
        target: &str,
        native_seal: Option<&str>,
    ) -> io::Result<Self> {
        if !ordinary_cache::declared(execution.loaded, target) {
            return Err(io::Error::other(
                "this warm target needs cache-inputs = \"declared\"",
            ));
        }
        let identity = execution.identity()?;
        let mut tools = vec![execution.argv[0].clone()];
        if let Some(native) = &execution.native {
            tools.push(native.executable().to_owned());
        }
        let environment: Vec<_> = execution.environment().into_iter().collect();
        let declared =
            Declared::start(execution.loaded, target, execution.cwd, tools, &environment)
                .map_err(|why| io::Error::other(why.0))?;
        let revisions = revisions(&declared)?;
        let mut key = Inputs::default();
        key.field(target);
        key.field(&identity);
        key.field(native_seal.unwrap_or_default());
        key.field(&revisions);
        key.field(OsStr::from_bytes(
            &serde_json::to_vec(declared.inputs()).map_err(io::Error::other)?,
        ));
        Ok(Self {
            identity,
            key: key.finish(),
            target: target.into(),
            declared,
            revisions,
        })
    }

    pub(in crate::commands::run::warm) fn verify(
        &self,
        execution: &Execution<'_>,
    ) -> io::Result<()> {
        execution.verify_identity(&self.identity)?;
        self.declared
            .finish(execution.loaded, &self.target)
            .map_err(io::Error::other)?;
        if self.revisions != revisions(&self.declared)? {
            return Err(io::Error::other(
                "a declared warm input was edited during the check",
            ));
        }
        Ok(())
    }
}

/// A content-only cache key can survive an edit that restores the original bytes. Keep file
/// revisions as well when deciding whether one live process can keep using its previous state.
fn revisions(declared: &Declared) -> io::Result<String> {
    let mut inputs = Inputs::default();
    for input in declared.inputs() {
        inputs.file(input.path())?;
    }
    Ok(inputs.finish())
}
