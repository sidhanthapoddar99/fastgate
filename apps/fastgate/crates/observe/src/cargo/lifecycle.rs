//! The observed lifetime of an exact Cargo-home bookkeeping file.

use super::{ObservedCall, diagnostic};
use crate::{Act, Base, Kernel, Question};
use std::path::{Path, PathBuf};

pub(crate) struct Effect {
    regular: bool,
    projected: bool,
    interference: Option<Interference>,
    last_call: Option<ObservedCall>,
    last_mutation: Option<ObservedCall>,
}

struct Interference {
    why: &'static str,
    path: PathBuf,
    call: ObservedCall,
}

impl Effect {
    pub(super) fn new(regular: bool) -> Self {
        Self {
            regular,
            projected: false,
            interference: None,
            last_call: None,
            last_mutation: None,
        }
    }

    pub(crate) fn interfere(&mut self, call: &Question, path: &Path, why: &'static str) {
        self.interference.get_or_insert_with(|| Interference {
            why,
            path: path.to_owned(),
            call: ObservedCall::of(call),
        });
    }

    pub(crate) fn project(
        &mut self,
        call: &Question,
        path: &Path,
        cargo: bool,
        package_lock: bool,
    ) -> bool {
        if call.call == "flock" {
            let supported = cargo
                && package_lock
                && self.regular
                && self.interference.is_none()
                && call.outcome.is_ok()
                && matches!(call.base, Base::Descriptor(_))
                && call.path.as_os_str().is_empty();
            if !cargo {
                self.interfere(call, path, "a call outside the verified Cargo lineage");
            }
            self.projected |= supported;
            return supported;
        }
        let seen = ObservedCall::of(call);
        if call.outcome.is_ok() && (call.act == Act::Change || creates(call)) {
            self.last_mutation = Some(seen.clone());
        }
        self.last_call = Some(seen);
        if !cargo {
            self.interfere(call, path, "a call outside the verified Cargo lineage");
        } else if call.outcome.is_ok() && self.unproved_mutation(call, path) {
            self.interfere(call, path, "an unverified mutation or alias");
        }
        if self.interference.is_some() || !self.supported(call, path) {
            return false;
        }
        if call.outcome.errno() == Some("ENOENT") || unlinks(call) {
            self.regular = false;
        } else if call.outcome.is_ok() && creates(call) {
            self.regular = true;
        }
        self.projected = true;
        true
    }

    fn supported(&self, call: &Question, path: &Path) -> bool {
        let success = call.outcome.is_ok();
        if !success && call.outcome.errno() != Some("ENOENT") {
            return false;
        }
        match call.act {
            Act::Open => {
                !["O_PATH", "O_DIRECTORY", "O_TMPFILE"]
                    .into_iter()
                    .any(|flag| call.flag(flag))
                    && (!success || (self.regular || creates(call)) && direct_open(call, path))
            }
            Act::Stat => !call.is_access(),
            Act::Change => unlinks(call) || self.regular && truncates(call),
            _ => false,
        }
    }

    fn unproved_mutation(&self, call: &Question, path: &Path) -> bool {
        call.act == Act::Change && !unlinks(call) && !(self.regular && truncates(call))
            || call.act == Act::Open && (call.flag("O_DIRECTORY") || !direct_open(call, path))
    }

    pub(super) fn verify(&self) -> Result<(), String> {
        if let Some(interference) = self.interference.as_ref().filter(|_| self.projected) {
            return Err(format!(
                "{} on {}: {}",
                interference.why,
                interference.path.display(),
                interference.call
            ));
        }
        Ok(())
    }

    pub(super) fn observed(&self) -> String {
        let call = diagnostic::suffix(self.last_call.as_ref());
        match &self.last_mutation {
            Some(mutation) if Some(mutation) != self.last_call.as_ref() => {
                format!("{call}; last observed mutation {mutation}")
            }
            _ => call,
        }
    }
}

fn creates(call: &Question) -> bool {
    call.act == Act::Open
        && call.flag("O_CREAT")
        && !["O_PATH", "O_DIRECTORY", "O_TMPFILE"]
            .into_iter()
            .any(|flag| call.flag(flag))
}

fn direct_open(call: &Question, path: &Path) -> bool {
    matches!(&call.kernel, Some(Kernel::Path(actual)) if actual == path)
}

fn unlinks(call: &Question) -> bool {
    matches!(call.call, "unlink" | "unlinkat") && !call.flag("AT_REMOVEDIR")
}

fn truncates(call: &Question) -> bool {
    matches!(call.call, "ftruncate" | "ftruncate64")
}
