use super::{Log, fault, io_fault, preflight, worker};
use fastgate_diag::Result;
use fastgate_git::{Inherited, Repo};
use fastgate_queue::landing::{PostsubmitBatch, Receipt};
use std::path::Path;
use tempfile::TempDir;

pub(super) struct Workspace<'a> {
    batch: &'a PostsubmitBatch,
    dir: TempDir,
}

impl<'a> Workspace<'a> {
    pub(super) fn new(batch: &'a PostsubmitBatch) -> Result<Self> {
        let parent = batch
            .log
            .parent()
            .ok_or_else(|| fault("the postsubmit log has no folder"))?;
        let dir = tempfile::Builder::new()
            .prefix("postsubmit-")
            .tempdir_in(parent)
            .map_err(io_fault)?;
        Ok(Self { batch, dir })
    }

    pub(super) fn path(&self) -> &Path {
        self.dir.path()
    }

    pub(super) fn checkout(&self, head: &str, log: &mut Log) -> Result<Checkout> {
        let dir = tempfile::tempdir_in(self.path()).map_err(io_fault)?;
        let mut clone = worker::git::command(self.path());
        clone.args(["clone", "--quiet", "--shared", "--no-checkout", "--"]);
        clone.arg(&self.batch.repository).arg(dir.path());
        if !log.run(&mut clone).map_err(io_fault)?.success() {
            return Err(fault("could not create an isolated postsubmit checkout"));
        }
        let checkout = Checkout(dir);
        checkout.switch(head, log)?;
        Ok(checkout)
    }
}

pub(super) struct Checkout(TempDir);

impl Checkout {
    pub(super) fn path(&self) -> &Path {
        self.0.path()
    }

    pub(super) fn switch(&self, head: &str, log: &mut Log) -> Result<()> {
        self.run(
            &[
                "switch",
                "--quiet",
                "--detach",
                "--no-recurse-submodules",
                head,
            ],
            log,
        )?;
        self.verify(head)
    }

    pub(super) fn verify(&self, head: &str) -> Result<()> {
        let repo = Repo::open_with(self.path(), &Inherited::default())?;
        if repo.head()?.as_deref() == Some(head)
            && repo.clean_at(head, |path| !fastgate_tree::forbidden(path))?
        {
            return Ok(());
        }
        Err(fault("the postsubmit checkout changed while checks ran"))
    }

    pub(super) fn run(&self, args: &[&str], log: &mut Log) -> Result<()> {
        let cmd = &mut worker::git::command(self.path());
        cmd.env("GIT_AUTHOR_NAME", "Fastgate Landing Queue")
            .env("GIT_COMMITTER_NAME", "Fastgate Landing Queue")
            .env("GIT_AUTHOR_EMAIL", "fastgate@localhost")
            .env("GIT_COMMITTER_EMAIL", "fastgate@localhost");
        if log.run(cmd.args(args)).map_err(io_fault)?.success() {
            return Ok(());
        }
        Err(fault(format!(
            "git {} failed in the postsubmit checkout",
            args[0]
        )))
    }
}

pub(super) fn warm<T>(
    receipt: &Receipt,
    head: &str,
    run: impl FnOnce(&Path) -> Result<T>,
) -> Result<Option<T>> {
    let draft = worker::draft(&receipt.job);
    let branch = &receipt.job.request.branch;
    let Ok(dir) = worker::git_dir(&draft.slot) else {
        return Ok(None);
    };
    let Ok(_lock) = crate::commands::run::ordinary_cache::checkout_lock(&dir, false) else {
        return Ok(None);
    };
    if preflight::validate_source_under_lock(&draft, branch, head).is_err() {
        return Ok(None);
    }
    let checked = run(&draft.slot)?;
    preflight::validate_source_under_lock(&draft, branch, head)?;
    Ok(Some(checked))
}
