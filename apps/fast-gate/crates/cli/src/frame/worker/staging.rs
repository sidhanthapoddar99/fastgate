//! The sealed staging assignment of an exact queue job.

use crate::frame::spec::Failure;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_process::sandbox::launch::writes::QueryBinding;
use fast_gate_queue::Lease;
use fast_gate_queue::jobs::output::{GenerationId, OutputRole, OutputView};
use fast_gate_run::session::{PrepareMode, Staging};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assignment {
    Produce {
        generation: GenerationId,
        steps: Vec<String>,
        root: PathBuf,
        private: Vec<PathBuf>,
        private_files: Vec<PathBuf>,
        mode: PrepareMode,
    },
    Read {
        generation: GenerationId,
        completed: Vec<String>,
    },
}

impl Assignment {
    pub fn enter(&self, lease: &Lease) -> Result<Entered<'_>, Failure> {
        let (generation, role) = match self {
            Self::Produce { generation, .. } => (generation, OutputRole::Producer),
            Self::Read { generation, .. } => (generation, OutputRole::Reader),
        };
        let view = lease.verify_output_view(generation, role)?;
        if matches!(self, Self::Produce { .. }) {
            empty_writer(view.root())
                .map_err(|why| Diagnostic::error(&code::COMMAND_NOT_RUN, why.to_string()))?;
        }
        let lookup = serde_json::to_string(generation).map_err(|_| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the verified output generation cannot be serialised",
            )
        })?;
        let registration = serde_json::to_string(&lease.registration()).map_err(|_| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the output job registration cannot be serialised",
            )
        })?;
        let mut binding = QueryBinding::new(registration, lookup.clone(), view.root().to_owned());
        if role == OutputRole::Reader {
            let memory = std::num::NonZeroU64::new(lease.memory()).ok_or_else(|| {
                Diagnostic::error(
                    &code::COMMAND_NOT_RUN,
                    "the reader has no enforced memory cap",
                )
            })?;
            binding = binding.with_reader_boundary(lease.shared_output_parents(), memory);
        }
        Ok(Entered {
            assignment: self,
            view,
            binding,
            lookup,
        })
    }
}

pub struct Entered<'a> {
    assignment: &'a Assignment,
    view: OutputView,
    binding: QueryBinding,
    lookup: String,
}

impl Entered<'_> {
    pub fn assignment(&self) -> Staging<'_> {
        let path = self.view.root();
        let lookup = &self.lookup;
        let binding = &self.binding;
        match self.assignment {
            Assignment::Produce {
                steps,
                root,
                private,
                private_files,
                mode,
                ..
            } => Staging::Produce {
                path,
                lookup,
                binding,
                steps,
                root,
                private,
                private_files,
                mode: *mode,
            },
            Assignment::Read { completed, .. } => Staging::Read {
                path,
                lookup,
                binding,
                completed,
            },
        }
    }
}

/// Check at the actual writer's entry, after the queue has verified its exact role.
fn empty_writer(path: &std::path::Path) -> std::io::Result<()> {
    use rustix::fs::{self, Dir, Mode, OFlags, ResolveFlags};
    let fd = fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let stat = fs::fstat(&fd)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o7777 != 0o700 {
        return Err(std::io::Error::other(
            "the prepare output is not its private 0700 directory",
        ));
    }
    for child in Dir::read_from(&fd)? {
        let child = child?;
        if !matches!(child.file_name().to_bytes(), b"." | b"..") {
            return Err(std::io::Error::other(format!(
                "the prepare output already contains `{}` before the producer started",
                path.join(child.file_name().to_string_lossy().as_ref())
                    .display()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn producer_entry_refuses_a_file_planted_after_the_grant() {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(empty_writer(root.path()).is_ok());
        std::fs::write(root.path().join("foreign"), b"preexisting").unwrap();
        assert!(
            empty_writer(root.path())
                .unwrap_err()
                .to_string()
                .contains("foreign")
        );
    }
}
