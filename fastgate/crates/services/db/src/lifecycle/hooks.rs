//! Run a copy hook locally or send its bound arguments and environment to the worker.
use super::*;

pub(super) fn run_hook(
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &mut Lease,
    argv: &[String],
    which: &str,
    stop: Option<&AtomicBool>,
) -> fastgate_diag::Result<()> {
    let failure = |why: &str| hook_error(which, urls, vec![why.to_owned()]);
    if stop.is_some_and(|stop| stop.load(Ordering::Acquire)) {
        return Err(failure("the fixture exchange was cancelled"));
    }
    // Recovery must still clean the original borrower's resources after it has exited.
    if which != "before-drop" && !lease.owned_by(lease.owner_pid) {
        return Err(failure("the copy owner is no longer verifiably live"));
    }
    if let Some(socket) = &rf.hook_socket {
        lease.hook_in_flight = true;
        lease.write(&rf.cases_dir)?;
        let call = invoke_socket(socket, rf, urls, bound, lease, (which, argv), stop);
        if call.as_ref().is_none_or(|reply| reply.finished) {
            lease.hook_in_flight = false;
            lease.write(&rf.cases_dir)?;
        }
        if let Some(reply) = call {
            return reply.result.map_err(|notes| hook_error(which, urls, notes));
        }
    }
    run_hook_command(rf, urls, bound, lease, argv, which)
}

fn invoke_socket(
    socket: &crate::hook_worker::Worker,
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &Lease,
    (which, argv): (&str, &[String]),
    stop: Option<&AtomicBool>,
) -> Option<crate::hook_worker::Call> {
    let log = rf.cases_dir.join(format!("{}.log", urls.database));
    let mut environment = bound.set.clone();
    environment.extend(owner_variables(lease).map(|(key, value)| (key.to_owned(), value)));
    let request = crate::hook_worker::Request {
        phase: which,
        arguments: argv,
        case: lease.case.as_deref(),
        name: &lease.name,
        owner_pid: lease.owner_pid,
        schemas: &urls.schemas,
        urls: (0..urls.schemas.len())
            .filter_map(|i| urls.schema_url(i))
            .collect(),
        environment: &environment,
    };
    let copy = lease.copy(rf);
    socket.call(&request, &log, &[&rf.password, &copy.password], stop)
}

fn owner_variables(lease: &Lease) -> [(&'static str, String); 2] {
    [
        (env::DB_WRAPPER_PID_ENV, lease.owner_pid.to_string()),
        (
            env::DB_WRAPPER_BIRTH_ENV,
            lease.owner_birth.clone().unwrap_or_default(),
        ),
    ]
}

fn run_hook_command(
    rf: &RunFile,
    urls: &Urls,
    bound: &Bound,
    lease: &Lease,
    argv: &[String],
    which: &str,
) -> fastgate_diag::Result<()> {
    let log = rf.cases_dir.join(format!("{}.log", urls.database));
    let [pid, birth] = owner_variables(lease);
    let extra = [
        (env::DB_CASE_ENV, lease.case.clone().unwrap_or_default()),
        pid,
        birth,
        (env::DB_HOOK_ENV, which.to_owned()),
        (env::DB_RUN_ENV, rf.run.clone()),
    ];
    let copy = lease.copy(rf);
    let run = crate::hook::Run {
        argv,
        cwd: &rf.project_root,
        env: &std::collections::BTreeMap::new(),
        urls,
        extra: &extra,
        log: &log,
        base: match rf.launch_env() {
            Some(launch) => crate::hook::Base::Launch(bound, launch),
            None => crate::hook::Base::Bound(bound),
        },
        secrets: &[&rf.password, &copy.password],
        until: None,
    };
    crate::hook::run(&run).map_err(|notes| hook_error(which, urls, notes))
}

pub(super) fn hook_error(which: &str, urls: &Urls, notes: Vec<String>) -> Box<Diagnostic> {
    let diagnostic = Diagnostic::error(
        &code::HOOK_FAILED,
        format!("the {which} hook failed for copy {}", urls.database),
    );
    notes.into_iter().fold(diagnostic, Diagnostic::note).boxed()
}
