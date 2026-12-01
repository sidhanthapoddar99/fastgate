//! Snapshot the declared inputs that authorize a warm pass.

use super::Execution;
use crate::commands::run::{
    ordinary_cache::{self, declared::Declared},
    warm::{credit::Proof, identity::Inputs},
};
use fast_gate_observe::ordinary::InputStamp;
use std::{ffi::OsStr, io, os::unix::ffi::OsStrExt, path::Path};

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
        let declared = Declared::start(
            execution.loaded,
            target,
            execution.cwd,
            tools,
            &environment,
            Vec::new(),
        )
        .map_err(|why| io::Error::other(why.0))?;
        let revisions = revisions(&execution.loaded.root, declared.inputs())?;
        let mut key = Inputs::default();
        key.field(target);
        key.field(&identity);
        key.field(native_seal.unwrap_or_default());
        key.field(&revisions);
        key.field(OsStr::from_bytes(&content_key(declared.inputs())?));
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
        if self.revisions != revisions(&execution.loaded.root, self.declared.inputs())? {
            return Err(io::Error::other(
                "a declared warm input was edited during the check",
            ));
        }
        Ok(())
    }
}

/// A content-only cache key can survive an edit that restores the original bytes. Keep file
/// revisions as well when deciding whether one live process can keep using its previous state.
fn revisions(root: &Path, declared: &[InputStamp]) -> io::Result<String> {
    let mut inputs = Inputs::default();
    for input in declared {
        inputs.file(&root.join(input.key().0))?;
    }
    Ok(inputs.finish())
}

fn content_key(inputs: &[InputStamp]) -> io::Result<Vec<u8>> {
    let inputs: Vec<_> = inputs
        .iter()
        .map(|input| (input.key(), input.digest()))
        .collect();
    serde_json::to_vec(&inputs).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_observe::{
        InputKind,
        ordinary::{declared_input, refresh_inputs_at},
    };
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    #[test]
    fn a_quiet_window_memo_does_not_change_warm_credit() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let file = root.join("input.py");
        std::fs::write(&file, "value = 1\n").unwrap();
        let mut inputs = [declared_input(&root, file.clone(), InputKind::Content)
            .unwrap()
            .relative_to(&root)];
        let until = Instant::now() + Duration::from_secs(30);
        assert!(refresh_inputs_at(&root, &mut inputs, until, UNIX_EPOCH).is_some());
        let key = content_key(&inputs).unwrap();
        let revision = revisions(&root, &inputs).unwrap();
        let quiet = SystemTime::now() + Duration::from_secs(3);
        assert_eq!(
            refresh_inputs_at(&root, &mut inputs, until, quiet),
            Some(true)
        );
        assert_eq!(content_key(&inputs).unwrap(), key);
        assert_eq!(revisions(&root, &inputs).unwrap(), revision);
        std::fs::write(file, "value = 2 # edited\n").unwrap();
        assert_ne!(revisions(&root, &inputs).unwrap(), revision);
    }
}
