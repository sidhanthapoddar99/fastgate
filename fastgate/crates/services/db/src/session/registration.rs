//! Write the run's durable admission and cleanup record.

use super::*;

/// The run's file, beside its cases folder, which it makes. Returns the file and its path.
pub(super) fn write_run_file(
    server: &server::Server,
    db: &Database,
    template: &str,
    (row, within): (&RunRow, Option<&crate::target::Within>),
    options: &SessionOptions,
    grant: crate::capacity::Grant,
    (worker, worker_scope): (Option<Worker>, Option<fastgate_base::RunId>),
) -> fastgate_diag::Result<(RunFile, std::path::PathBuf)> {
    let runs = server.dir.join("runs");
    let cases_dir = runs.join(&row.run);
    std::fs::create_dir_all(&cases_dir)
        .map_err(|e| server::state_error(&cases_dir, "created", &e))?;
    if options.handout_timings {
        let timings = cases_dir.join(crate::timing::HANDOUT_DIR);
        let _ = fastgate_base::fs::atomic::create_dir(&timings)?;
    }
    let (launch, withheld, unwritable) = match within {
        Some(within) => {
            let recorded = within.env.recorded(std::env::vars_os());
            let proofs = crate::withheld::proofs(&server.dir, &recorded.withheld)?;
            (Some(recorded.launch), proofs, recorded.unwritable)
        }
        None => Default::default(),
    };
    let file = RunFile {
        format: FORMAT,
        run: row.run.clone(),
        queue_run: row.queue_run.clone(),
        database: db.name.clone(),
        project_root: db.project_root.clone(),
        identity: server.identity.to_string(),
        user: server::USER.into(),
        password: server.password.clone(),
        ports: server.record.shards.iter().map(|s| s.port).collect(),
        containers: (server.record.shards.iter())
            .map(|s| s.container_id.clone())
            .collect(),
        template: template.to_owned(),
        schemas: db.schemas.clone(),
        env: db.env.clone(),
        before_rename: db.before_rename.clone(),
        after_copy: db.after_copy.clone(),
        before_drop: db.before_drop.clone(),
        capacity: options.capacity,
        connection_limit: grant.limit,
        active_width: grant.width,
        shared_shards: usize::from(db.server.shards),
        createdb_cases: options.createdb_cases.clone(),
        handout_timings: options.handout_timings,
        pool_copies: (options.pool_copies != 0).then_some(options.pool_copies),
        hook_socket: worker,
        worker_scope,
        within: None,
        launch,
        withheld,
        unwritable,
        cases_dir,
    };
    let path = runs.join(format!("{}.json", row.run));
    file.write(&path)?;
    Ok((file, path))
}

pub(super) fn remove_run_file(run: &RunFile) -> fastgate_diag::Result<()> {
    let path = run.closing_path();
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(server::state_error(&path, "removed", &e)),
    }
    let parent = path.parent().expect("run records have a parent directory");
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| server::state_error(parent, "flushed", &e))
}

/// The databases on `shard` named as copies of the run of `rf` that it holds no lease for.
pub(super) fn unleased(rf: &RunFile, shard: usize) -> fastgate_diag::Result<Vec<String>> {
    let mut mgmt = rf
        .management(shard)
        .map_err(|e| sql_error("reach the management database", &e))?;
    let rows = mgmt
        .query(&format!(
            "SELECT datname FROM pg_database WHERE starts_with(datname, {})",
            literal(&ident::run_prefix(&rf.run))
        ))
        .map_err(|e| sql_error("list the run's copies", &e))?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r[0].clone())
        // Only a name the broker makes is a copy that lost its lease. A database a case made
        // with the run's prefix, such as `<copy>_gw0`, is no copy: its owner role keeps the copy's
        // drop from passing on a shared server, and a dedicated one goes whole.
        .filter(|n| ident::run_of_copy(n) == Some(rf.run.as_str()))
        .filter(|n| !crate::lifecycle::leased(rf, n))
        .collect())
}

/// Record the run on every shard before any copy is made, so every copy has a recorded owner.
/// `room` is what the run reserves on each shard, and what one of its cases may hold when its
/// cases reserve their own.
///
/// The management connections come before the admissions lock, as they do for every case that
/// reserves its room: the other order lets a run hold the lock while it waits for a connection
/// that cases hold while they wait for the lock. A failure is undone after both are let go.
pub(super) fn record(
    server: &Server,
    row: &RunRow,
    room: (u32, Option<u32>),
    until: Option<std::time::Instant>,
) -> fastgate_diag::Result<()> {
    let mut connections = (0..server.record.shards.len())
        .map(|shard| {
            server
                .management_until(shard, until)
                .map_err(|e| sql_error("reach the management database", &e))
        })
        .collect::<fastgate_diag::Result<Vec<_>>>()?;
    // The shard whose step failed, after those before it were recorded.
    let mut recorded = || -> Result<(), (usize, Box<fastgate_diag::Diagnostic>)> {
        let _held = crate::capacity::lock_admissions(&server.dir).map_err(|e| (0, e))?;
        for (shard, mgmt) in connections.iter_mut().enumerate() {
            record_shard(mgmt, row, room).map_err(|e| (shard, e))?;
        }
        Ok(())
    };
    let recorded = recorded();
    drop(connections);
    recorded.map_err(|(shard, e)| undo_record(server, &row.run, shard, e))
}

fn record_shard(
    mgmt: &mut crate::wire::Conn,
    row: &RunRow,
    (connections, first_case): (u32, Option<u32>),
) -> fastgate_diag::Result<()> {
    records::check_format(mgmt).map_err(|e| sql_error("read the broker's record format", &e))?;
    crate::capacity::check(mgmt, connections, first_case)?;
    records::reserve_run(mgmt, row, connections).map_err(|e| sql_error("record the run", &e))
}

pub(super) fn undo_record(
    server: &Server,
    run: &str,
    shards: usize,
    mut error: Box<fastgate_diag::Diagnostic>,
) -> Box<fastgate_diag::Diagnostic> {
    for shard in 0..shards {
        if let Err(e) = server
            .management(shard)
            .and_then(|mut m| records::forget_run(&mut m, run))
        {
            error = (*error)
                .note(format!(
                    "could not release shard {shard}'s reservation: {e}"
                ))
                .boxed();
        }
    }
    error
}
