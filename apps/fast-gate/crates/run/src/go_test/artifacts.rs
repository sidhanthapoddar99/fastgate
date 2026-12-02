//! Retain bounded copies of the exact Go-built test executables before they run.

use crate::{contract::RunCtx, folder::Folder};
use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    os::unix::{fs::MetadataExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const COMMAND: &str = "__fastgate-go-test-exec";
const MAX_PROGRAMS: usize = 16;
const MAX_BYTES: u64 = 32 << 20;

pub(super) struct Capture {
    folder: Folder,
    flag: String,
}

impl Capture {
    pub fn start(ctx: &RunCtx<'_>, count: usize) -> Option<Self> {
        if !ctx.launcher.captures_artifacts() || count == 0 || count > MAX_PROGRAMS {
            return None;
        }
        let folder = ctx.folder.claim_child("go-executables").ok()?;
        let tool = std::env::current_exe().ok()?;
        let flag = [quote(&tool)?, COMMAND.to_owned(), quote(folder.path())?].join(" ");
        Some(Self {
            folder,
            flag: format!("-exec={flag}"),
        })
    }

    pub fn flag(&self) -> &str {
        &self.flag
    }

    pub fn paths(&self, expected: usize) -> Option<BTreeSet<PathBuf>> {
        let paths: BTreeSet<PathBuf> = std::fs::read_dir(self.folder.path())
            .ok()?
            .take(MAX_PROGRAMS + 1)
            .map(|entry| entry.ok().map(|entry| entry.path()))
            .collect::<Option<_>>()?;
        (paths.len() == expected).then_some(paths)
    }
}

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != COMMAND {
        return None;
    }
    let (Some(directory), Some(executable)) = (args.next(), args.next()) else {
        return Some(ExitCode::from(125));
    };
    let path = Path::new(&executable);
    if let Ok(folder) = Folder::open_private(Path::new(&directory)) {
        let _ = retain(&folder, path);
    }
    let error = Command::new(path).args(args).exec();
    eprintln!("fast-gate Go test launcher: {error}");
    Some(ExitCode::from(125))
}

fn retain(folder: &Folder, path: &Path) -> Option<()> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    if !path.is_absolute() || fast_gate_observe::forbidden(path) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    if fast_gate_observe::forbidden(&real) {
        return None;
    }
    let fd = openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let before = file.metadata().ok()?;
    if !before.is_file() || before.len() > MAX_BYTES || before.mode() & 0o111 == 0 {
        return None;
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    let after = file.metadata().ok()?;
    if bytes.len() as u64 != before.len()
        || (
            before.len(),
            before.mtime(),
            before.mtime_nsec(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (
            after.len(),
            after.mtime(),
            after.mtime_nsec(),
            after.ctime(),
            after.ctime_nsec(),
        )
    {
        return None;
    }
    folder
        .replace_executable(&format!("{}.test", std::process::id()), &bytes)
        .ok()
}

fn quote(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    (!text.contains('\'')).then(|| format!("'{text}'"))
}
