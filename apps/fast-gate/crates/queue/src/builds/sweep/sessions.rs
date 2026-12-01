use super::{Options, Report, files};
use crate::builds::prune::parse_session;
use fast_gate_home::flock::FileLock;
use rustix::fd::OwnedFd;
use std::io;
use std::path::Path;

pub(super) fn sweep(
    incremental: &OwnedFd,
    path: &Path,
    options: Options,
    report: &mut Report,
) -> io::Result<()> {
    for name in files::directories(incremental)? {
        let location = path.join(&name);
        let result =
            files::open_dir(incremental, &name).and_then(|krate| older(&krate, options, report));
        if let Err(error) = result {
            report.skip(&location, error);
        }
    }
    Ok(())
}

fn older(krate: &OwnedFd, options: Options, report: &mut Report) -> io::Result<()> {
    let mut sessions: Vec<_> = files::directories(krate)?
        .into_iter()
        .filter_map(|name| {
            let (stamp, lock) = parse_session(name.to_str()?)?;
            Some((stamp, name, lock))
        })
        .collect();
    sessions.sort_by_key(|(stamp, _, _)| *stamp);
    let Some((newest, name, lock)) = sessions.pop() else {
        return Ok(());
    };
    let current = files::open_dir(krate, &name)?;
    if files::file(&current, "dep-graph.bin").is_err()
        || files::file(&current, "work-products.bin").is_err()
    {
        return Ok(());
    }
    let _current = session_lock(krate, &lock)?;
    for (stamp, name, lock) in sessions {
        if stamp < newest {
            let _old = session_lock(krate, &lock)?;
            let dir = files::open_dir(krate, &name)?;
            report.candidate(krate, &name, &dir, options)?;
        }
    }
    Ok(())
}

fn session_lock(krate: &OwnedFd, lock: &str) -> io::Result<FileLock> {
    Ok(FileLock::try_exclusive(files::file(krate, lock)?.into())?)
}

/// The time of the newest completed rustc session, in the compiler's timestamp units.
pub(super) fn last_built(incremental: &OwnedFd) -> io::Result<Option<u64>> {
    let mut last = None;
    for name in files::directories(incremental)? {
        let krate = files::open_dir(incremental, &name)?;
        for name in files::directories(&krate)? {
            if let Some((stamp, _)) = name.to_str().and_then(parse_session) {
                let session = files::open_dir(&krate, &name)?;
                if files::file(&session, "dep-graph.bin").is_ok()
                    && files::file(&session, "work-products.bin").is_ok()
                {
                    last = last.max(Some(stamp));
                }
            }
        }
    }
    Ok(last)
}
