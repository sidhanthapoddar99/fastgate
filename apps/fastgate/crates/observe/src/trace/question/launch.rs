//! Projects only proc queries covered by the separately verified recorded launcher.

mod go_startup;

use super::{AccessRequest, Act, Kernel, Question, QuestionLog, plain, target};
use crate::{
    Unkeyable,
    trace::{Parsed, writes},
};
use fastgate_process::process::capture::with_recorded_timer_slack;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Event {
    pid: u32,
    pub(super) order: u64,
    kind: EventKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum EventKind {
    Change,
    AccessContext(AccessChange),
    TimerSlack(u64),
    ProcMetadata,
    Dumpability,
    StartupBoundary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum AccessChange {
    User(u32),
    Group(u32),
    Other,
}

impl AccessChange {
    fn preserves(self, identity: Option<(u32, u32)>) -> bool {
        identity.is_some_and(|(user, group)| match self {
            Self::User(requested) => user == requested,
            Self::Group(requested) => group == requested,
            Self::Other => false,
        })
    }
}

impl QuestionLog {
    /// Confirms that any credential setter preceding an access probe leaves the measured launch
    /// credentials intact. The caller supplies the sampled equal real, effective, saved and
    /// filesystem IDs, or no identity if it could not obtain that evidence.
    pub fn verify_access_context(&self, identity: Option<(u32, u32)>) -> Result<(), Unkeyable> {
        verify_access_context(&self.launch_events, &self.questions, |change| {
            change.preserves(identity)
        })
    }

    /// Attaches a recorded launch sample and projects supported reads of its launch attributes
    /// and resource budget. The caller must have measured the stopped producer itself. A cgroup
    /// path is the absolute membership name in the verified unified cgroup mount.
    pub fn bind_recorded_launch(
        &mut self,
        cgroup: &Path,
        attributes: [u8; 32],
        helper: Option<u32>,
    ) {
        let Ok(relative) = cgroup.strip_prefix("/") else {
            return;
        };
        if !plain(relative) {
            return;
        }
        let scope = Path::new("/sys/fs/cgroup").join(relative);
        let helper_execs = helper.and_then(|pid| helper_execs(&self.questions, pid));
        let Some(attributes) = self.sampled_attributes(attributes, helper.zip(helper_execs)) else {
            return;
        };
        if helper.is_some() && helper_execs.is_none() {
            return;
        }
        let attributes_stayed = self.attributes_stayed(helper.zip(helper_execs));
        let metadata_unproved = self
            .launch_events
            .iter()
            .any(|event| event.kind == EventKind::ProcMetadata)
            && self
                .launch_events
                .iter()
                .any(|event| event.kind == EventKind::Dumpability);
        if metadata_unproved {
            return;
        }
        self.go_startup_probes = go_startup::probes(self, &scope);
        self.questions.retain(|question| {
            let path = target(question);
            if helper == Some(question.pid)
                && helper_execs.is_some_and(|(start, _)| start == question.order)
            {
                return false;
            }
            let covered = resource(question, &path, &scope)
                || own_cgroup(question, &path)
                || (attributes_stayed && attribute(question, &path));
            if covered && question.act == Act::Open && question.outcome.is_ok() {
                self.projected_openings.push(question.clone());
            }
            !covered
        });
        self.launch_payload = helper_execs.map(|(_, payload)| payload);
        self.recorded_launches = Some(super::LaunchSamples::new(vec![attributes]));
    }

    fn sampled_attributes(
        &self,
        attrs: [u8; 32],
        bootstrap: Option<(u32, (u64, u64))>,
    ) -> Option<[u8; 32]> {
        let Some(bootstrap) = bootstrap else {
            return Some(attrs);
        };
        let mut slack = self
            .launch_events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::TimerSlack(value) if inside(*event, bootstrap) => Some(value),
                _ => None,
            });
        let nanos = slack.next()?;
        slack
            .next()
            .is_none()
            .then(|| with_recorded_timer_slack(attrs, nanos))
    }

    fn attributes_stayed(&self, bootstrap: Option<(u32, (u64, u64))>) -> bool {
        // procfs generates bytes when the descriptor is read, which can be after its
        // open and after a later mutation. A narrow log has no read events.
        self.launch_events.iter().all(|event| {
            !matches!(
                event.kind,
                EventKind::Change | EventKind::AccessContext(_) | EventKind::Dumpability
            ) || bootstrap.is_some_and(|range| inside(*event, range))
        })
    }

    /// Whether every producer was measured without a controlling terminal.
    pub fn no_controlling_terminal(&self) -> bool {
        self.recorded_launches
            .as_ref()
            .is_some_and(|samples| samples.no_controlling_terminal && !samples.digests.is_empty())
    }

    /// Carries measured terminal absence with a bound producer or joined log.
    #[must_use]
    pub fn with_no_controlling_terminal(mut self, measured: bool) -> Self {
        if let Some(samples) = &mut self.recorded_launches {
            samples.no_controlling_terminal = measured;
        }
        self
    }

    /// Adds the ordered producer samples to the unit's recipe. A lookup must supply its own
    /// independently measured samples from the same launch path.
    pub fn bind_launch_recipe(
        &self,
        recipe: &mut fastgate_tree::Recipe,
        field: &str,
    ) -> fastgate_tree::Result<()> {
        let launches = self
            .recorded_launches()
            .filter(|values| !values.is_empty())
            .ok_or(fastgate_tree::Error::BadField("recorded launch attributes"))?;
        recipe.set(
            field,
            fastgate_tree::Value::List(launches.iter().map(|digest| digest.to_vec()).collect()),
        )
    }
}

pub(in crate::trace) fn startup_boundary(trace: &mut Parsed, pid: u32) {
    if let Some(asked) = trace.questions.as_mut() {
        asked.launch_events.push(Event {
            pid,
            order: trace.at as u64,
            kind: EventKind::StartupBoundary,
        });
    }
}

fn inside(event: Event, (pid, (start, end)): (u32, (u64, u64))) -> bool {
    event.pid == pid && start < event.order && event.order < end
}

fn helper_execs(questions: &[Question], pid: u32) -> Option<(u64, u64)> {
    let mut execs = questions
        .iter()
        .filter(|q| q.pid == pid && q.act == Act::Exec && q.outcome.is_ok());
    Some((execs.next()?.order, execs.next()?.order))
}

fn resource(question: &Question, path: &Path, scope: &Path) -> bool {
    let root = Path::new("/sys/fs/cgroup");
    let Some(parent) = path.parent() else {
        return false;
    };
    if !plain(path) || !parent.starts_with(root) || !scope.starts_with(parent) {
        return false;
    }
    let known = matches!(
        path.file_name().and_then(|name| name.to_str()),
        Some(
            "cpu.max"
                | "memory.max"
                | "memory.high"
                | "cgroup.controllers"
                | "cpuset.cpus.effective"
                | "cpuset.mems.effective"
        )
    );
    known && resource_access(question, path)
}

fn resource_access(question: &Question, path: &Path) -> bool {
    if question.is_access() && question.access_request() != Some(AccessRequest::Exists) {
        return false;
    }
    match question.act {
        Act::Open if question.outcome.is_ok() => {
            matches!(&question.kernel, Some(Kernel::Path(resolved)) if resolved == path)
        }
        Act::Open => question.outcome.errno() == Some("ENOENT"),
        Act::Stat => question.outcome.is_ok() || question.outcome.errno() == Some("ENOENT"),
        _ => false,
    }
}

fn own_cgroup(question: &Question, path: &Path) -> bool {
    path == Path::new("/proc/self/cgroup")
        && question.outcome.is_ok()
        && (!question.is_access() || question.access_request() == Some(AccessRequest::Exists))
}

fn attribute(question: &Question, path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some(
            "/proc/self/status"
                | "/proc/self/limits"
                | "/proc/self/personality"
                | "/proc/self/timerslack_ns"
        )
    ) && question.act == Act::Open
        && question.outcome.is_ok()
}

pub(super) fn writes_pseudo_target(question: &Question) -> bool {
    question.act == Act::Open
        && writes::opens_for_writing(&question.flags)
        && matches!(&question.kernel, Some(Kernel::Path(path) | Kernel::Deleted(path))
            if path.starts_with("/proc") || path.starts_with("/sys"))
}

/// An observed attempt to replace a launch-bound value makes a later status-file projection
/// unsafe. The producer log itself can still describe unrelated file opens.
pub(super) fn attribute_call(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
) -> bool {
    if matches!(name, "capget" | "capset" | "prlimit64") && !own_attribute_call(name, args, pid) {
        trace.faults.insert(Unkeyable::UnsupportedOperation(
            "a launch-attribute call for another task".into(),
        ));
        return true;
    }
    let access_context = access_context_changed(name, args);
    let states =
        access_context || matches!(name, "umask" | "setrlimit") || option_changed(name, args);
    let kind = if name == "prctl" && args.first() == Some(&"PR_GET_TIMERSLACK") {
        result.parse().ok().map(EventKind::TimerSlack)
    } else if name == "prctl" && args.first() == Some(&"PR_SET_DUMPABLE") {
        Some(EventKind::Dumpability)
    } else if access_context && !result.starts_with("-1 ") {
        Some(EventKind::AccessContext(access_change(name, args)))
    } else {
        states.then_some(EventKind::Change)
    };
    if let Some(kind) = kind
        && let Some(asked) = trace.questions.as_mut()
    {
        asked.launch_events.push(Event {
            pid,
            order: trace.at as u64,
            kind,
        });
    }
    name != "prctl"
        && (states
            || credential_call(name)
            || matches!(
                name,
                "capget"
                    | "getrlimit"
                    | "prlimit64"
                    | "personality"
                    | "rt_sigaction"
                    | "rt_sigprocmask"
                    | "arch_prctl"
            ))
}

pub(super) fn unmeasurable_access_context(
    events: &[Event],
    questions: &[Question],
) -> Result<(), Unkeyable> {
    verify_access_context(events, questions, |change| change != AccessChange::Other)
}

fn verify_access_context(
    events: &[Event],
    questions: &[Question],
    allowed: impl Fn(AccessChange) -> bool,
) -> Result<(), Unkeyable> {
    let last_probe = questions
        .iter()
        .rev()
        .find(|question| question.is_access() || question.is_unchanged_cargo_open());
    if last_probe.is_some_and(|probe| {
        events.iter().any(|event| {
            event.order < probe.order
                && matches!(event.kind, EventKind::AccessContext(change) if !allowed(change))
        })
    }) {
        return Err(Unkeyable::UnsupportedOperation(
            "an access probe under a changed security context".into(),
        ));
    }
    Ok(())
}

fn access_change(name: &str, args: &[&str]) -> AccessChange {
    let number = args.first().and_then(|number| number.parse::<u32>().ok());
    match (name.trim_end_matches("32"), number) {
        ("setuid", Some(id)) => AccessChange::User(id),
        ("setgid", Some(id)) => AccessChange::Group(id),
        _ => AccessChange::Other,
    }
}

fn access_context_changed(name: &str, args: &[&str]) -> bool {
    matches!(name, "capset" | "landlock_restrict_self")
        || name.starts_with("set") && credential_call(name)
        || name == "prctl"
            && matches!(
                args.first(),
                Some(
                    &"PR_SET_SECCOMP"
                        | &"PR_SET_SECUREBITS"
                        | &"PR_SET_KEEPCAPS"
                        | &"PR_CAPBSET_DROP"
                        | &"PR_CAP_AMBIENT"
                )
            )
}

pub(super) fn proc_metadata(trace: &mut Parsed, pid: u32) {
    if let Some(asked) = trace.questions.as_mut() {
        asked.launch_events.push(Event {
            pid,
            order: trace.at as u64,
            kind: EventKind::ProcMetadata,
        });
    }
}

fn own_attribute_call(name: &str, args: &[&str], pid: u32) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let target = if name == "prlimit64" {
        Some(*first)
    } else {
        first
            .strip_suffix('}')
            .and_then(|arg| arg.rsplit_once(", pid=").map(|(_, value)| value.trim()))
    };
    target
        .and_then(|value| value.parse::<u32>().ok())
        .is_some_and(|target| target == 0 || target == pid)
}

fn option_changed(name: &str, args: &[&str]) -> bool {
    match name {
        "prlimit64" => args.get(2) != Some(&"NULL"),
        "personality" => !matches!(args.first(), Some(&"0xffffffff" | &"0xffffffffffffffff")),
        "rt_sigprocmask" => args.get(1) != Some(&"NULL"),
        "rt_sigaction" => args
            .get(1)
            .is_some_and(|action| action.contains("SIG_DFL") || action.contains("SIG_IGN")),
        "arch_prctl" => args.first().is_some_and(|option| {
            option.starts_with("ARCH_SHSTK_") && *option != "ARCH_SHSTK_STATUS"
                || *option == "ARCH_ENABLE_TAGGED_ADDR"
        }),
        "prctl" => args.first().is_some_and(|arg| {
            (arg.starts_with("PR_SET_") && !matches!(*arg, "PR_SET_NAME" | "PR_SET_VMA"))
                || matches!(*arg, "PR_CAP_AMBIENT" | "PR_CAPBSET_DROP")
        }),
        _ => false,
    }
}

fn credential_call(name: &str) -> bool {
    matches!(
        name.trim_end_matches("32"),
        "getuid"
            | "getgid"
            | "geteuid"
            | "getegid"
            | "getresuid"
            | "getresgid"
            | "getgroups"
            | "setuid"
            | "setgid"
            | "setreuid"
            | "setregid"
            | "setresuid"
            | "setresgid"
            | "setfsuid"
            | "setfsgid"
            | "setgroups"
    )
}
