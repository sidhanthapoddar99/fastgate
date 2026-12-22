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
/// reply, so a process keeps as many as it had calls at one time, and no call waits for another.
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
    let kept = idle().pop();
    if let Some(mut link) = kept {
        match exchange(&mut link, method, body, end) {
            // The bus went away since the last call, and another may serve its place now. Nothing
            // was sent, so the call can go out again.
            Err(CallError::Unsent(_)) => idle().clear(),
            reply => return kept_open(link, reply?),
        }
    }
    let mut link = connect(end)?;
    let reply = exchange(&mut link, method, body, end)?;
    kept_open(link, reply)
}

fn kept_open(link: Link, reply: Message) -> Result<Message, CallError> {
    idle().push(link);
    accepted(reply)
}

fn connect(end: Instant) -> Result<Link, CallError> {
    if end <= Instant::now() {
        return Err(CallError::Unsent(elapsed()));
    }
    Link::open(&manager_runtime().join("bus"), end).map_err(CallError::Unsent)
}

/// Sends the call on `link` and takes its reply, which can be an error reply.
fn exchange(
    link: &mut Link,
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
    link.call(&request, end)
}

fn accepted(reply: Message) -> Result<Message, CallError> {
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

/// A unit's properties, as a start call takes them.
pub(crate) type Properties<'a> = Vec<(&'static str, Variant<'a>)>;

/// The arguments of StartTransientUnit: the unit, how it treats a queued job, the unit's
/// properties, and the units to make beside it.
type Submission<'a> = (
    &'a str,
    &'static str,
    Properties<'a>,
    Vec<(&'a str, Properties<'a>)>,
);

/// What starts the transient unit `name` with all of its properties at once. It fails rather than
/// replace a unit, leaves no drop-in file behind, and the unit goes away when it stops.
pub(crate) fn submission<'a>(name: &'a str, properties: Properties<'a>) -> Submission<'a> {
    (name, "fail", properties, Vec::new())
}

/// Starts the transient unit `name` with `properties`, in one call.
pub(crate) fn start_unit(
    name: &str,
    properties: Properties<'_>,
    end: Instant,
) -> Result<(), CallError> {
    let method = Method {
        object: ROOT,
        interface: MANAGER,
        name: "StartTransientUnit",
    };
    call(method, &submission(name, properties), end).map(drop)
}

/// Whether the manager holds a unit named `name`, in any state. The question goes on a connection
/// of its own, which closes with the answer, as one from a new client process does. That the
/// answer counts what a client that is now gone had sent rests on the bus serving the older client
/// first, which D-Bus does not promise.
pub(crate) fn holds(name: &str, end: Instant) -> Result<bool, String> {
    let method = Method {
        object: ROOT,
        interface: MANAGER,
        name: "GetUnit",
    };
    let asked = connect(end)
        .and_then(|mut link| exchange(&mut link, method, &(name,), end))
        .and_then(accepted);
    match asked {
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

/// A property's value as one line of text, or `None` when it has not the type systemd gives it.
fn plain(name: &str, value: &Variant<'_>) -> Option<String> {
    Some(match (name, value) {
        ("InvocationID", Variant::Array(bytes)) => {
            let hex = |byte: &Variant<'_>| match byte {
                Variant::U8(byte) => Some(format!("{byte:02x}")),
                _ => None,
            };
            let id = bytes.iter().map(hex).collect::<Option<String>>()?;
            // A unit that never ran has an empty ID, or one of zeros.
            match bytes.len() {
                16 if valid_invocation(&id) => id,
                0 | 16 if id.bytes().all(|digit| digit == b'0') => String::new(),
                _ => return None,
            }
        }
        // The queued job's number and object. Number 0 means that no job is queued.
        ("Job", Variant::Structure(job)) => match job.fields() {
            [Variant::U32(0), Variant::ObjectPath(_)] => String::new(),
            [Variant::U32(id), Variant::ObjectPath(_)] => id.to_string(),
            _ => return None,
        },
        ("ControlGroupId", Variant::U64(number)) => number.to_string(),
        ("ManagedOOMMemoryPressureLimit", Variant::U32(number)) => number.to_string(),
        ("InvocationID" | "Job" | "ControlGroupId" | "ManagedOOMMemoryPressureLimit", _) => {
            return None;
        }
        // A line break would let one value pass for another property.
        (_, Variant::Str(text)) if text.contains('\n') => "[unprintable]".to_owned(),
        (_, Variant::Str(text)) => text.to_string(),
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
