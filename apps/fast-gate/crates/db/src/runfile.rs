//! The run file: everything `wrap-db` and `db copy` need for one run, in one JSON file, so a case
//! reads no project config, opens no home and calls no Docker command.
//!
//! The server credential stays in the server's private store. The session removes the run file
//! when the run ends.

use crate::spec::Hook;
use fast_gate_diag::{Diagnostic, codes::db as code};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The variable that names the run file for every process of a run.
pub const RUN_FILE_ENV: &str = "FASTGATE_DB_RUN_FILE";

/// The run file's format. A reader refuses any other.
pub const FORMAT: u32 = 2;
pub(crate) const CLOSING_EXTENSION: &str = "closing";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RunFile {
    pub format: u32,
    pub run: String,
    pub queue_run: fast_gate_queue::RunId,
    pub database: String,
    pub project_root: PathBuf,
    pub identity: String,
    pub user: String,
    /// Loaded from the server's private store. The old field can still be read during cleanup.
    #[serde(default, skip_serializing)]
    pub(crate) password: String,
    /// One loopback port per shard.
    pub ports: Vec<u16>,
    pub template: String,
    /// The template's schema names, which each copy renames.
    pub schemas: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub after_copy: Option<Hook>,
    pub before_drop: Option<Hook>,
    #[serde(default)]
    pub capacity: Option<crate::Capacity>,
    pub connection_limit: u32,
    #[serde(default)]
    pub(crate) active_width: Option<u32>,
    /// The first shards are shared. Each remaining shard belongs to one exact CREATEDB case.
    #[serde(default)]
    pub(crate) shared_shards: Option<usize>,
    #[serde(default)]
    pub createdb_cases: Vec<String>,
    #[serde(default)]
    pub handout_timings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pool_copies: Option<u32>,
    #[serde(default)]
    pub(crate) hook_socket: Option<crate::hook_worker::Worker>,
    #[serde(default)]
    pub(crate) worker_scope: Option<fast_gate_queue::RunId>,
    /// Where each case writes its record and its hooks' logs.
    pub cases_dir: PathBuf,
}

impl RunFile {
    pub(crate) fn active_width(&self) -> u32 {
        self.active_width
            .or(self.capacity.map(|capacity| capacity.test_threads))
            .unwrap_or(1)
    }

    pub(crate) fn closing_path(&self) -> PathBuf {
        self.cases_dir.with_extension(CLOSING_EXTENSION)
    }

    /// Move admission to an independent cleanup record before releasing SQL reservations.
    /// The caller holds the run's exclusive admissions lock.
    pub(crate) fn revoke(&self) -> fast_gate_diag::Result<()> {
        use crate::server::state_error;
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        let closing = self.closing_path();
        let active = self.cases_dir.with_extension("json");
        match std::fs::symlink_metadata(&closing) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => {
                return Err(state_error(
                    &closing,
                    "used for cleanup",
                    &std::io::ErrorKind::InvalidData.into(),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match renameat_with(CWD, &active, CWD, &closing, RenameFlags::NOREPLACE) {
                    Ok(()) => {}
                    Err(rustix::io::Errno::NOENT) => self.write(&closing)?,
                    Err(e) => return Err(state_error(&active, "revoked", &e.into())),
                }
            }
            Err(e) => return Err(state_error(&closing, "read", &e)),
        }
        let parent = closing
            .parent()
            .expect("run records have a parent directory");
        std::fs::File::open(parent)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| state_error(parent, "flushed", &e))
    }

    /// Reconstruct a copy's credential without putting it in the run or case records.
    pub(crate) fn copy_password(&self, name: &str) -> String {
        let domain = format!("fast-gate copy password v1:{name}");
        let hash = crate::wire::scram::hmac(self.password.as_bytes(), domain.as_bytes());
        hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn target(&self, shard: usize, database: &str) -> crate::wire::Target {
        crate::server::target(self.ports[shard], &self.password, database)
    }

    /// A connection to the management database of `shard`, as the broker.
    pub fn management(&self, shard: usize) -> Result<crate::wire::Conn, crate::wire::PgError> {
        crate::server::management(self.ports[shard], &self.password)
    }

    pub fn write(&self, path: &Path) -> fast_gate_diag::Result<()> {
        let json = serde_json::to_vec_pretty(self).expect("a run file serialises");
        let _ = fast_gate_home::atomic::write(path, &json)?;
        Ok(())
    }

    pub fn read(path: &Path) -> fast_gate_diag::Result<Self> {
        let bad = |why: String| {
            Box::new(Diagnostic::error(
                &code::BAD_RUN_FILE,
                format!("{}: {why}", path.display()),
            ))
        };
        let bytes = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
        let mut file: Self = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
        if file.format != FORMAT {
            return Err(bad(format!(
                "format {}, and this fast-gate reads format {FORMAT}",
                file.format
            )));
        }
        if file.ports.is_empty() || !crate::ident::is_run(&file.run) {
            return Err(bad("no shard, or a run ID that is not 16 hex digits".into()));
        }
        if let Some(shared) = file.shared_shards
            && (shared == 0
                || shared.checked_add(file.createdb_cases.len()) != Some(file.ports.len()))
        {
            return Err(bad(
                "the shared and isolated shards do not match the run's cases".into(),
            ));
        }
        if file.pool_copies.is_some_and(|depth| {
            file.capacity.is_none()
                || depth == 0
                || depth > crate::lifecycle::pool::MAX_DEPTH
                || depth > file.active_width()
        }) {
            return Err(bad(
                "the database pool exceeds its run's width or limit".into()
            ));
        }
        // A run record can be copied for inspection. Its absolute cases directory still points
        // at the broker state that owns the private credential.
        let cases = file
            .cases_dir
            .canonicalize()
            .map_err(|e| bad(e.to_string()))?;
        let dir = cases
            .parent()
            .filter(|_| cases.file_name() == Some(OsStr::new(&file.run)))
            .filter(|dir| dir.file_name() == Some(OsStr::new("runs")))
            .and_then(Path::parent)
            .filter(|dir| dir.file_name() == Some(OsStr::new(&file.identity)))
            .ok_or_else(|| {
                bad("the case records must be in this run's broker server directory".into())
            })?;
        file.password = crate::server::read_password(dir)?;
        Ok(file)
    }
}
