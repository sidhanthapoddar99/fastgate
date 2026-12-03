//! The token of a closed launch, the only proof a recorder accepts that a workload holds no
//! inherited descriptor.

/// Proof that the workload after a launch prefix starts with empty stdin from `/dev/null` or
/// a pipe, fastgate's own pipes on stdout and stderr, and no other descriptor. The startup shell closes every inherited
/// descriptor above stderr and checks the table through `/proc` before it writes its readiness
/// marker, and exits 125 when the check fails, so the workload never starts unclosed. Such a
/// process cannot read a byte of any file without opening it first, so a recorder may leave reads,
/// mappings and `fstat` untraced only with this token. Only this crate makes one, and only for a
/// launch that closes its descriptors. It is not `Clone`, so one token serves one recorder.
///
/// A caller outside the crate can hold and pass a token:
///
/// ```
/// fn record(_launch: fastgate_process::ClosedLaunch) {}
/// ```
///
/// but cannot build one:
///
/// ```compile_fail
/// let _ = fastgate_process::ClosedLaunch { _sealed: () };
/// ```
///
/// ```compile_fail
/// let _ = fastgate_process::ClosedLaunch::issue();
/// ```
#[derive(Debug)]
#[must_use = "a recorder needs the token to trust the launch"]
pub struct ClosedLaunch {
    _sealed: (),
}

impl ClosedLaunch {
    /// Only a launch path that puts the closed startup in front of the workload calls this.
    pub(crate) fn issue() -> Self {
        Self { _sealed: () }
    }
}

/// A launch prefix whose workload starts closed, and its token.
#[derive(Debug)]
pub struct ClosedPrefix {
    pub argv: Vec<String>,
    pub launch: ClosedLaunch,
}
