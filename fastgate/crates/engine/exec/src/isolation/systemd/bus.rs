//! Calls to this user's systemd manager over the user bus. A process keeps its connections, so a
//! call costs a message, not a client process.

use super::cgroup::manager::manager_runtime;
use super::client::{elapsed, valid_invocation};
use serde::Serialize;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;
use std::{fmt, io};
use zbus::message::Type;
use zbus::{DynamicType, Message, Variant};

mod link;
use link::{Calls, Link};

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
    let reply = call_all(&[request(method, body)?], end)?.pop();
    accepted(reply.expect("one reply for each request"))
}

/// Sends `requests` at once on a kept connection, and waits until `end` for the answer to each,
/// which can be an error reply.
fn call_all(requests: &[Message], end: Instant) -> Result<Vec<Message>, CallError> {
    let Sent {
        mut link,
        mut calls,
    } = send_all(requests, end)?;
    link.hear(&mut calls, end).map_err(CallError::Unanswered)?;
    idle().push(link);
    Ok(calls.replies())
}

/// Sends `requests` at once on a kept connection.
fn send_all(requests: &[Message], end: Instant) -> Result<Sent, CallError> {
    let kept = idle().pop();
    if let Some(mut link) = kept {
        match link.send(requests, end) {
            // The bus went away since the last call, and another may serve its place now. Nothing
            // was sent, so the call can go out again.
            Err(CallError::Unsent(_)) => idle().clear(),
            calls => return calls.map(|calls| Sent { link, calls }),
        }
    }
    let mut link = connect(end)?;
    let calls = link.send(requests, end)?;
    Ok(Sent { link, calls })
}

/// Requests whose answers nobody has heard yet, on the connection they went out on. The manager need
/// not act on a request whose sender is gone, so one that still wants the change keeps this.
#[derive(Debug)]
pub(crate) struct Sent {
    link: Link,
    calls: Calls,
}

/// Why requests are not known to be accepted.
pub(crate) enum Unheard {
    /// They were refused, or no answer can come any more.
    Failed,
    /// An answer is still missing.
    Late(Sent),
}

impl Sent {
    /// Waits until `end` for the answer to each request.
    pub(crate) fn accepted(mut self, end: Instant) -> Result<(), Unheard> {
        match self.link.hear(&mut self.calls, end) {
            Ok(()) => {
                idle().push(self.link);
                let mut replies = self.calls.replies().into_iter();
                let refused = replies.try_for_each(|reply| accepted(reply).map(drop));
                refused.map_err(|_| Unheard::Failed)
            }
            Err(why) if why.kind() == io::ErrorKind::TimedOut => Err(Unheard::Late(self)),
            Err(_) => Err(Unheard::Failed),
        }
    }
}

fn connect(end: Instant) -> Result<Link, CallError> {
    if end <= Instant::now() {
        return Err(CallError::Unsent(elapsed()));
    }
    Link::open(&manager_runtime().join("bus"), end).map_err(CallError::Unsent)
}

fn request(
    method: Method<'_>,
    body: &(impl Serialize + DynamicType),
) -> Result<Message, CallError> {
    Message::method_call(method.object, method.name)
        .destination(SERVICE)
        .interface(method.interface)
        .build(body)
        .map_err(|why| CallError::Unsent(io::Error::other(why)))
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

#[cfg(test)]
thread_local! {
    /// The units that this thread asked for, each with the moment until which it waits.
    pub(super) static ASKED: std::cell::RefCell<Vec<(String, Instant)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Starts the transient unit `name` with `properties`, in one call.
pub(crate) fn start_unit(
    name: &str,
    properties: Properties<'_>,
    end: Instant,
) -> Result<(), CallError> {
    start(submission(name, properties), end)
}

/// Submit a transient unit and its optional companions in one manager call.
pub(super) fn start(units: Submission<'_>, end: Instant) -> Result<(), CallError> {
    let method = Method {
        object: ROOT,
        interface: MANAGER,
        name: "StartTransientUnit",
    };
    #[cfg(test)]
    ASKED.with_borrow_mut(|asked| asked.push((units.0.to_owned(), end)));
    call(method, &units, end).map(drop)
}

/// Asks to change the properties of live `units`, for as long as each lives. The requests go out
/// together, so a slow answer about one unit does not keep the next from being asked for.
pub(crate) fn set_properties<const N: usize>(
    units: [(&str, Properties<'_>); N],
    end: Instant,
) -> Result<Sent, CallError> {
    let method = Method {
        object: ROOT,
        interface: MANAGER,
        name: "SetUnitProperties",
    };
    let requests = units
        .into_iter()
        .map(|(name, properties)| request(method, &(name, true, properties)))
        .collect::<Result<Vec<_>, _>>()?;
    send_all(&requests, end)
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
        .and_then(|mut link| link.call(&[request(method, &(name,))?], end))
        .and_then(|mut replies| accepted(replies.pop().expect("one reply for the request")));
    match asked {
        Ok(_) => Ok(true),
        Err(CallError::Refused(why)) if why == format!("Unit {name} not loaded.") => Ok(false),
        Err(why) => Err(format!(
            "systemd did not say whether it holds {name}: {why}"
        )),
    }
}

/// The properties `names` of `unit`, one `Name=value` line each. A name the manager does not know
/// has no line, and a unit it does not know reads `LoadState=not-found`.
///
/// It asks for each value alone, because the manager computes every value it is asked for, and
/// some of the hundred it has for a unit take it a walk through the unit files or the cgroup. The
/// values can then come from different moments. When `InvocationID` is one of them, it is the first
/// and the last value asked for, and all are read again when it changed in between, so they all
/// belong to one activation of the unit, or to none.
pub(crate) fn properties(unit: &str, names: &[&str], end: Instant) -> Result<String, String> {
    let failed = |why: String| format!("cannot read {unit} from systemd: {why}");
    let mut asked = names.to_vec();
    let activation = names.len() > 1 && names.contains(&INVOCATION);
    if activation {
        asked.retain(|name| *name != INVOCATION);
        asked.insert(0, INVOCATION);
        asked.push(INVOCATION);
    }
    let requests = asked
        .iter()
        .map(|name| property_request(unit, name))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|why| failed(why.to_string()))?;
    loop {
        let replies = call_all(&requests, end).map_err(|why| failed(why.to_string()))?;
        let values = asked
            .iter()
            .zip(&replies)
            .map(|(name, reply)| property_line(name, reply))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        if activation && values.first() != values.last() {
            continue;
        }
        return Ok(names
            .iter()
            .filter_map(|name| values[asked.iter().position(|asked| asked == name)?].as_deref())
            .collect());
    }
}

const INVOCATION: &str = "InvocationID";

/// The properties that every kind of unit has. The others belong to the unit's own kind.
const COMMON: [&str; 5] = ["Description", "LoadState", "ActiveState", "Job", INVOCATION];

fn property_request(unit: &str, name: &str) -> Result<Message, CallError> {
    let interface = if COMMON.contains(&name) {
        UNIT.to_owned()
    } else {
        kind_interface(unit)
    };
    let method = Method {
        object: &unit_object(unit),
        interface: PROPERTIES,
        name: "Get",
    };
    request(method, &(interface, name))
}

/// The interface of the unit's own kind: `org.freedesktop.systemd1.Slice` for `a.slice`.
fn kind_interface(unit: &str) -> String {
    let kind = unit.rsplit('.').next().unwrap_or_default();
    let (first, rest) = kind.split_at(usize::from(kind.is_char_boundary(1)));
    format!("{SERVICE}.{}{rest}", first.to_ascii_uppercase())
}

/// The line of property `name` from the answer to its request, or `None` when the manager has no
/// such property.
fn property_line(name: &str, reply: &Message) -> Result<Option<String>, String> {
    if reply.message_type() == Type::Error {
        let header = reply.header();
        return match header.error_name().map(|error| error.as_str()) {
            Some("org.freedesktop.DBus.Error.UnknownProperty") => Ok(None),
            _ => Err(CallError::Refused(error_message(reply)).to_string()),
        };
    }
    let body = reply.body();
    let value: Variant<'_> = body.deserialize().map_err(|why| why.to_string())?;
    let value = plain(name, &value).ok_or_else(|| format!("{name} has an unexpected value"))?;
    Ok(Some(format!("{name}={value}\n")))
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
