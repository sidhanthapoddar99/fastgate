//! Calls to this user's systemd manager over the user bus. A process keeps its connections, so a
//! call costs a message, not a client process.

use super::cgroup::manager::manager_runtime;
use super::client::{elapsed, valid_invocation};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;
use std::{fmt, io};
use zbus::message::Type;
use zbus::{DynamicType, Message, Variant};

mod link;
use link::Link;

pub(crate) const ROOT: &str = "/org/freedesktop/systemd1";
pub(crate) const MANAGER: &str = "org.freedesktop.systemd1.Manager";
pub(crate) const UNIT: &str = "org.freedesktop.systemd1.Unit";
const SERVICE: &str = "org.freedesktop.systemd1";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Why a call brought no result.
#[derive(Debug)]
pub enum CallError {
    /// The request never left this process.
    Unsent(io::Error),
    /// The call was answered with this error message. Only a message the caller knows says what
    /// it proves, because the bus can also answer for a manager that went away.
    Refused(String),
    /// The request may have arrived, and no answer did.
    Unanswered(io::Error),
}

impl fmt::Display for CallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsent(why) => write!(f, "the request was not sent: {why}"),
            Self::Refused(why) => write!(f, "refused: {why}"),
            Self::Unanswered(why) => write!(f, "no answer: {why}"),
        }
    }
}

/// One method of one object on the bus.
#[derive(Clone, Copy)]
pub(crate) struct Method<'a> {
    pub(crate) object: &'a str,
    pub(crate) interface: &'a str,
    pub(crate) name: &'a str,
}

/// The connections no call uses now. A call takes one or makes one, and puts it back after its
/// reply, so a process makes as many as it has calls at one time, and no call waits for another.
static IDLE: Mutex<Vec<Link>> = Mutex::new(Vec::new());

fn idle() -> MutexGuard<'static, Vec<Link>> {
    IDLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Calls `method` with `body` on a kept connection, and waits for the answer until `end`.
pub(crate) fn call(
    method: Method<'_>,
    body: &(impl Serialize + DynamicType),
    end: Instant,
) -> Result<Message, CallError> {
    let mut kept = idle().pop();
    // The bus may have gone away since the last call, and another may serve its place now.
    while kept.as_ref().is_some_and(|link| !link.is_open()) {
        kept = idle().pop();
    }
    let link = kept.map_or_else(|| connect(end), Ok)?;
    call_on(link, method, body, end)
}

/// As [`call`], on a new connection. The bus greets a new client only after it took in what
/// earlier clients had sent, so the answer counts every request a client that is now gone sent.
fn call_after_others(
    method: Method<'_>,
    body: &(impl Serialize + DynamicType),
    end: Instant,
) -> Result<Message, CallError> {
    call_on(connect(end)?, method, body, end)
}

fn connect(end: Instant) -> Result<Link, CallError> {
    if end <= Instant::now() {
        return Err(CallError::Unsent(elapsed()));
    }
    Link::open(&manager_runtime().join("bus"), end).map_err(CallError::Unsent)
}

fn call_on(
    mut link: Link,
    method: Method<'_>,
    body: &(impl Serialize + DynamicType),
    end: Instant,
) -> Result<Message, CallError> {
    if end <= Instant::now() {
        return Err(CallError::Unsent(elapsed()));
    }
    let request = Message::method_call(method.object, method.name)
        .destination(SERVICE)
        .interface(method.interface)
        .build(body)
        .map_err(|why| CallError::Unsent(io::Error::other(why)))?;
    let reply = link.call(&request, end)?;
    idle().push(link);
    match reply.message_type() {
        Type::Error => Err(CallError::Refused(error_message(&reply))),
        _ => Ok(reply),
    }
}

/// The message of an error reply, or the error's name when it has none.
fn error_message(reply: &Message) -> String {
    let body = reply.body();
    body.deserialize::<&str>().map_or_else(
        |_| {
            let header = reply.header();
            header
                .error_name()
                .map_or_else(String::new, |name| name.to_string())
        },
        str::to_owned,
    )
}

/// Whether the manager holds a unit named `name`, in any state. The answer counts every start that
/// a client which is now gone had sent.
pub(crate) fn holds(name: &str, end: Instant) -> Result<bool, String> {
    let method = Method {
        object: ROOT,
        interface: MANAGER,
        name: "GetUnit",
    };
    match call_after_others(method, &(name,), end) {
        Ok(_) => Ok(true),
        Err(CallError::Refused(why)) if why == format!("Unit {name} not loaded.") => Ok(false),
        Err(why) => Err(format!(
            "systemd did not say whether it holds {name}: {why}"
        )),
    }
}

/// The properties `names` of `unit`, one `Name=value` line each, all from one answer. A name the
/// manager does not know has no line, and a unit it does not know reads `LoadState=not-found`.
pub(crate) fn properties(unit: &str, names: &[&str], end: Instant) -> Result<String, String> {
    let object = unit_object(unit);
    let method = Method {
        object: &object,
        interface: PROPERTIES,
        name: "GetAll",
    };
    let failed = |why: String| format!("cannot read {unit} from systemd: {why}");
    // An empty interface name asks for the properties of all of the unit's interfaces.
    let reply = call(method, &("",), end).map_err(|why| failed(why.to_string()))?;
    let body = reply.body();
    let all: HashMap<&str, Variant<'_>> =
        body.deserialize().map_err(|why| failed(why.to_string()))?;
    let mut text = String::new();
    for name in names {
        if let Some(value) = all.get(name) {
            let value = plain(name, value)
                .ok_or_else(|| failed(format!("{name} has an unexpected value")))?;
            text.push_str(&format!("{name}={value}\n"));
        }
    }
    Ok(text)
}

/// A property's value as one line of text, or `None` for a type that no caller reads.
fn plain(name: &str, value: &Variant<'_>) -> Option<String> {
    Some(match (name, value) {
        ("InvocationID", Variant::Array(bytes)) => {
            let hex = |byte: &Variant<'_>| match byte {
                Variant::U8(byte) => Some(format!("{byte:02x}")),
                _ => None,
            };
            let id = bytes.iter().map(hex).collect::<Option<String>>()?;
            // A unit that never ran has an empty ID, or one of zeros.
            if valid_invocation(&id) {
                id
            } else if id.bytes().all(|digit| digit == b'0') {
                String::new()
            } else {
                return None;
            }
        }
        // The queued job's number and object. Number 0 means that no job is queued.
        ("Job", Variant::Structure(job)) => match job.fields().first()? {
            Variant::U32(0) => String::new(),
            Variant::U32(id) => id.to_string(),
            _ => return None,
        },
        // A line break would let one value pass for another property.
        (_, Variant::Str(text)) if text.contains('\n') => "[unprintable]".to_owned(),
        (_, Variant::Str(text)) => text.to_string(),
        (_, Variant::U32(number)) => number.to_string(),
        (_, Variant::U64(number)) => number.to_string(),
        _ => return None,
    })
}

/// The object of the unit `name`. Asking it for properties makes the manager load the unit.
fn unit_object(name: &str) -> String {
    format!("{ROOT}/unit/{}", label(name))
}

/// `text` as one label of an object path, the way the manager writes it: a byte that is not a
/// letter or a digit, and a leading digit, becomes `_` and its hex code.
pub(crate) fn label(text: &str) -> String {
    let mut label = String::new();
    for (index, byte) in text.bytes().enumerate() {
        if byte.is_ascii_alphabetic() || (index > 0 && byte.is_ascii_digit()) {
            label.push(char::from(byte));
        } else {
            label.push_str(&format!("_{byte:02x}"));
        }
    }
    label
}

#[cfg(test)]
mod tests;
