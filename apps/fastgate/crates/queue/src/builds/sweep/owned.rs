use super::{Options, Report, profiles, sweep_profile};
use crate::Store;
use crate::builds::{disk, tree, writer_retired};
use std::io;
use std::path::Path;

pub fn sweep(store: Option<&Store>, options: Options) -> io::Result<Report> {
    let mut report = Report {
        applied: options.apply,
        all_incremental: options.all_incremental,
        ..Report::default()
    };
    let Some(store) = store else {
        return Ok(report);
    };
    let root = disk::path(store);
    if !disk::exists(&root)? {
        return Ok(report);
    }
    let _catalogue = disk::lock_catalogue(&root)?;
    let boot = crate::store::boot_id().map_err(|fault| io::Error::other(fault.cause))?;
    for item in root.read_dir()? {
        let bucket = item?.path();
        if let Err(error) = inspect(store, &bucket, boot, options, &mut report) {
            report.skip(&bucket, error);
        }
    }
    Ok(report)
}

fn inspect(
    store: &Store,
    bucket: &Path,
    boot: &str,
    options: Options,
    report: &mut Report,
) -> io::Result<()> {
    let pin = disk::pin(bucket)?;
    let pinned = tree::Bucket::open(bucket)?;
    disk::verify_pin(&pinned, &pin)?;
    let entry = disk::entry_at(&pinned, bucket, boot)?;
    if !writer_retired(store, &entry) {
        return Err(io::Error::other("the managed build writer has not retired"));
    }
    let target = tree::Target::open(&pinned, entry.payload)?;
    profiles(
        &target.dir,
        &bucket.join(disk::PAYLOAD),
        report,
        true,
        &mut |dir, path, report| sweep_profile(dir, path, options, report),
    )
}
