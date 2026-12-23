//! The run file: everything `wrap-db` and `db copy` need for one run, in one JSON file, so a case
//! reads no project config, opens no home and calls no Docker command.
//!
//! The server credential stays in the server's private store. The session removes the run file
//! when the run ends.

use crate::spec::Hook;
use fastgate_diag::{Diagnostic, codes::db as code};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The run file's format. A reader refuses any other.
pub const FORMAT: u32 = 3;
pub(crate) const CLOSING_EXTENSION: &str = "closing";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct RunFile {
    pub format: u32,
    pub run: String,
    pub queue_run: fastgate_base::RunId,
    pub database: String,
    pub project_root: PathBuf,
    pub identity: String,
    pub user: String,
    /// Loaded from the server's private store, never written to the run file.
    #[serde(skip)]
    pub(crate) password: String,
    /// One loopback port per shard.
    pub ports: Vec<u16>,
    /// The Docker id of each shard's container, in shard order.
    #[serde(default)]
    pub containers: Vec<String>,
    pub template: String,
    /// The template's schema names, which each copy renames.
    pub schemas: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub before_rename: Option<Hook>,
    pub after_copy: Option<Hook>,
    pub before_drop: Option<Hook>,
    #[serde(default)]
    pub capacity: Option<crate::Capacity>,
    pub connection_limit: u32,
    pub(crate) active_width: u32,
    /// The first shards are shared. Each remaining shard belongs to one exact CREATEDB case.
    pub(crate) shared_shards: usize,
    #[serde(default)]
    pub createdb_cases: Vec<String>,
    #[serde(default)]
    pub handout_timings: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pool_copies: Option<u32>,
    #[serde(default)]
    pub(crate) hook_socket: Option<crate::hook_worker::Worker>,
    #[serde(default)]
    pub(crate) worker_scope: Option<fastgate_base::RunId>,
    /// Set in the process that opened the session inside its own run.
    #[serde(skip)]
    pub(crate) within: Option<crate::target::Within>,
    /// What the copies' hooks of a session inside a run start from, without any secret, so a
    /// collection after a crash gives a before-drop hook the run's own folder and settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) launch: Option<fastgate_base::env::LaunchEnv>,
    /// A keyed hash of each value `launch` left out as a secret, by name. A collection gives the
    /// hook its own value of each name only when the hash proves it the run's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) withheld: BTreeMap<String, String>,
    /// The names of inherited variables `launch` could not hold because they are not text. A
    /// collection runs no hook without them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) unwritable: Vec<String>,
    /// Where each case writes its record and its hooks' logs.
    pub cases_dir: PathBuf,
}

impl RunFile {
    /// What the copies' hooks start from: the live session's own, else what the run file kept.
    pub(crate) fn launch_env(&self) -> Option<&fastgate_base::env::LaunchEnv> {
        let live = self.within.as_ref().map(|within| &within.env);
        live.or(self.launch.as_ref())
    }
}

impl std::fmt::Debug for RunFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunFile")
            .field("run", &self.run)
            .field("queue_run", &self.queue_run)
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

impl RunFile {
    pub(crate) fn closing_path(&self) -> PathBuf {
        self.cases_dir.with_extension(CLOSING_EXTENSION)
    }

    /// The folder of the server that the run is on, which holds its runs.
    pub(crate) fn server_dir(&self) -> PathBuf {
        let dir = self.cases_dir.ancestors().nth(2);
        dir.expect("a run is in its server's folder").to_owned()
    }

    /// Move admission to an independent cleanup record before releasing SQL reservations.
    /// The caller holds the run's exclusive admissions lock.
    pub(crate) fn revoke(&self) -> fastgate_diag::Result<()> {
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
        fastgate_base::hex::encode(hash)
    }

    pub fn target(&self, shard: usize, database: &str) -> crate::wire::Target {
        crate::server::target(self.ports[shard], &self.password, database)
    }

    /// A connection to the management database of `shard`, as the broker. A target's wait for
    /// the broker's place ends at the target's deadline.
    pub fn management(&self, shard: usize) -> Result<crate::wire::Conn, crate::wire::PgError> {
        crate::wire::Conn::connect(&self.management_target(shard))
    }

    /// [`Self::management`] on the one connection that the room of the copy `room` keeps for the
    /// broker, so it waits for no place.
    pub(crate) fn management_in_room(
        &self,
        shard: usize,
        room: &str,
    ) -> Result<crate::wire::Conn, crate::wire::PgError> {
        crate::wire::Conn::connect_in_room(&self.management_target(shard), room)
    }

    fn management_target(&self, shard: usize) -> crate::wire::Target {
        let mut target = self.target(shard, crate::ident::MANAGEMENT_DB);
        target.until = self.within.as_ref().map(|within| within.until);
        target
    }

    pub fn write(&self, path: &Path) -> fastgate_diag::Result<()> {
        let json = serde_json::to_vec_pretty(self).expect("a run file serialises");
        let _ = fastgate_base::fs::atomic::write(path, &json)?;
        Ok(())
    }

    pub fn read(path: &Path) -> fastgate_diag::Result<Self> {
        let bad = |why: String| {
            Diagnostic::error(&code::BAD_RUN_FILE, format!("{}: {why}", path.display())).boxed()
        };
        let bytes = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
        // The format is read on its own first, so a file in another format is refused by its
        // number, whatever else it holds.
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let Format { format } = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
        if format != FORMAT {
            return Err(bad(format!(
                "format {format}, and this fastgate reads format {FORMAT}"
            )));
        }
        let mut file: Self = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
        if file.ports.is_empty() || !crate::ident::is_run(&file.run) {
            return Err(bad("no shard, or a run ID that is not 16 hex digits".into()));
        }
        let shared = file.shared_shards;
        if shared == 0 || shared.checked_add(file.createdb_cases.len()) != Some(file.ports.len()) {
            return Err(bad(
                "the shared and isolated shards do not match the run's cases".into(),
            ));
        }
        if file.before_rename.is_some()
            && (file.pool_copies.is_some() || !file.createdb_cases.is_empty())
        {
            return Err(bad("before-rename requires ordinary unpooled copies".into()));
        }
        if file.pool_copies.is_some_and(|depth| {
            file.capacity.is_none()
                || depth == 0
                || depth > crate::lifecycle::pool::MAX_DEPTH
                || depth > file.active_width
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

#[cfg(test)]
impl RunFile {
    pub(crate) fn fixture(dir: &Path) -> Self {
        Self {
            format: FORMAT,
            run: "0123456789abcdef".into(),
            queue_run: fastgate_base::RunId::new("queue-run").expect("run ID"),
            database: "app".into(),
            project_root: dir.to_path_buf(),
            identity: "identity".into(),
            user: "broker".into(),
            password: "never-written".into(),
            ports: vec![5432],
            containers: vec!["fixture-container".into()],
            template: "template".into(),
            schemas: vec!["public".into()],
            env: BTreeMap::new(),
            before_rename: None,
            after_copy: None,
            before_drop: None,
            capacity: None,
            connection_limit: 4,
            active_width: 2,
            shared_shards: 1,
            createdb_cases: Vec::new(),
            handout_timings: false,
            pool_copies: None,
            hook_socket: None,
            worker_scope: None,
            within: None,
            launch: None,
            withheld: BTreeMap::new(),
            unwritable: Vec::new(),
            cases_dir: dir.join("identity/runs/0123456789abcdef"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current(dir: &Path) -> serde_json::Value {
        serde_json::to_value(RunFile::fixture(dir)).expect("a run file serialises")
    }

    fn read_refusal(dir: &Path, value: &serde_json::Value) -> Box<Diagnostic> {
        let path = dir.join("run.json");
        std::fs::write(&path, serde_json::to_vec(value).expect("encode")).expect("write");
        RunFile::read(&path).expect_err("the run file is refused")
    }

    #[test]
    fn a_format_2_run_file_is_refused_by_its_number() {
        let dir = tempfile::tempdir().expect("temp");
        let mut old = current(dir.path());
        assert_eq!(old["format"], 3);
        assert_eq!(old["active-width"], 2);
        assert!(
            old.get("password").is_none(),
            "the credential is never written"
        );
        // Format 2 could leave out the width and shards, name its worker by path alone and keep
        // the credential. Each is refused by the number before any of them is read.
        let fields = old.as_object_mut().expect("an object");
        fields.insert("format".into(), 2.into());
        fields.remove("active-width");
        fields.remove("shared-shards");
        fields.insert("hook-socket".into(), "/run/hook.sock".into());
        fields.insert("password".into(), "old-credential".into());
        let refused = read_refusal(dir.path(), &old);
        assert_eq!(refused.code.id, "FG7006");
        assert_eq!(
            refused.cause,
            format!(
                "{}: format 2, and this fastgate reads format 3",
                dir.path().join("run.json").display()
            )
        );
    }

    #[test]
    fn a_format_3_run_file_needs_its_width_and_shards_and_holds_no_credential() {
        let dir = tempfile::tempdir().expect("temp");
        for field in ["active-width", "shared-shards"] {
            let mut file = current(dir.path());
            file.as_object_mut().expect("an object").remove(field);
            let refused = read_refusal(dir.path(), &file);
            assert_eq!(refused.code.id, "FG7006");
            assert!(
                refused.cause.contains(&format!("missing field `{field}`")),
                "{refused}"
            );
        }
        let mut file = current(dir.path());
        file["password"] = "old-credential".into();
        let refused = read_refusal(dir.path(), &file);
        assert!(
            refused.cause.contains("unknown field `password`"),
            "{refused}"
        );
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn private_credentials_stay_out_of_debug() {
        let run = RunFile::fixture(Path::new("."));
        let mut copy = crate::copy::plan(&run.run, 1).unwrap();
        copy.password = run.password.clone();
        let urls = crate::spec::Urls {
            server: copy.server_url(42000),
            database: copy.name.clone(),
            schemas: copy.schemas.clone(),
            root: run.project_root.clone(),
            container: None,
        };
        let target = copy.target(42000, &copy.name);
        for (name, text) in [
            ("run", format!("{run:?}")),
            ("copy", format!("{copy:?}")),
            ("target", format!("{target:?}")),
            ("urls", format!("{urls:?}")),
        ] {
            assert!(!text.contains(&run.password), "{name} exposed a credential");
        }
    }

    #[test]
    fn run_file_rejects_prepared_copies_with_before_rename() {
        let root = tempfile::tempdir().unwrap();
        let mut file = RunFile::fixture(root.path());
        file.before_rename = Some(Hook {
            expand: Default::default(),
            cases: vec![],
            command: vec!["true".into()],
        });
        let path = root.path().join("run.json");
        for pooled in [true, false] {
            file.pool_copies = pooled.then_some(1);
            if !pooled {
                file.ports.push(5433);
                file.createdb_cases.push("a".into());
            }
            file.write(&path).unwrap();
            assert!(
                RunFile::read(&path)
                    .unwrap_err()
                    .cause
                    .contains("before-rename")
            );
        }
    }
}
