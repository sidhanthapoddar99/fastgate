use crate::Question;
use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ObservedCall {
    name: &'static str,
    trace_byte: u64,
    pid: u32,
    flags: String,
    errno: Option<String>,
}

impl ObservedCall {
    pub(crate) fn of(call: &Question) -> Self {
        Self {
            name: call.call,
            // Projection sees the raw stream position before question orders are compacted.
            trace_byte: call.order,
            pid: call.pid,
            flags: call.flags.clone(),
            errno: call.outcome.errno().map(str::to_owned),
        }
    }
}

impl fmt::Display for ObservedCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at trace byte {} (pid {}",
            self.name, self.trace_byte, self.pid
        )?;
        if !self.flags.is_empty() {
            write!(f, ", {}", self.flags)?;
        }
        if let Some(errno) = &self.errno {
            write!(f, ", {errno}")?;
        }
        f.write_str(")")
    }
}

pub(super) fn suffix(observed: Option<&ObservedCall>) -> String {
    observed.map_or_else(
        || "; no observed call on this path".into(),
        |observed| format!("; last observed {observed}"),
    )
}
