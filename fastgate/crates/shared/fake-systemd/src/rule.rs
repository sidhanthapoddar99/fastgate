//! What a test changes: which calls a rule takes, and how the fake answers them.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use zbus::{OwnedVariant, Variant};

/// One method call that reached the fake.
#[derive(Clone, Debug)]
pub struct Call {
    pub member: String,
    pub path: String,
    pub interface: String,
    /// The arguments in GVariant text form, such as `("app.slice", "fail", ...)`.
    pub args: String,
    /// The first argument, when it is a string.
    pub first: Option<String>,
    /// The property a `Get` call reads.
    pub property: Option<String>,
    /// The process ID of the client, as the socket reported it.
    pub client: Option<i32>,
}

impl Call {
    /// Whether the call reads a unit's properties.
    pub fn reads(&self) -> bool {
        matches!(self.member.as_str(), "Get" | "GetAll")
    }
}

type Hook = Box<dyn Fn(&Call) + Send + Sync>;
type Edit = Box<dyn Fn(&Call, &mut Properties) + Send + Sync>;

/// A property's value, for the types tests set.
pub enum Value {
    Text(String),
    Number(u64),
    /// An invocation ID as hex digits, or empty for a unit that never ran.
    Invocation(String),
}

/// The properties in the answer to a `GetAll` call, or the one in the answer to a `Get` call.
#[derive(Default)]
pub struct Properties(pub(crate) HashMap<String, OwnedVariant>);

impl Properties {
    pub fn text(&self, name: &str) -> Option<&str> {
        match &**self.0.get(name)? {
            Variant::Str(text) => Some(text.as_str()),
            _ => None,
        }
    }

    /// Whether the unit has an invocation ID.
    pub fn invoked(&self) -> bool {
        match self.0.get("InvocationID").map(|id| &**id) {
            Some(Variant::Array(id)) => id.iter().any(|byte| *byte != Variant::U8(0)),
            _ => false,
        }
    }

    pub fn set(&mut self, name: &str, value: &Value) {
        let value = match value {
            Value::Text(text) => Variant::from(text.clone()),
            Value::Number(number) => Variant::from(*number),
            Value::Invocation(id) => Variant::from(
                (0..id.len())
                    .step_by(2)
                    .map(|at| u8::from_str_radix(&id[at..at + 2], 16).expect("hex digits"))
                    .collect::<Vec<u8>>(),
            ),
        };
        let value = value.try_into_owned().expect("a value without descriptors");
        self.0.insert(name.to_owned(), value);
    }
}

/// How the fake answers a call.
pub enum Answer {
    /// Send the call to the real manager and pass its reply back.
    Forward,
    /// A reply with no values.
    Empty,
    /// A reply that holds one object path.
    Path(String),
    /// The unit's properties: all of them to a `GetAll` call, and the one asked for to a `Get`
    /// call, which is refused as the manager does when it is not among these.
    Properties(Vec<(&'static str, Value)>),
    /// An error reply. busctl prints it as `Call failed: <message>`.
    Error { name: String, message: String },
    /// Close the connection without a reply, as a lost answer does.
    Drop,
    /// Never reply to this call, and keep serving the client's other calls.
    Hang,
}

impl Answer {
    pub fn error(name: &str, message: impl Into<String>) -> Self {
        Self::Error {
            name: name.to_owned(),
            message: message.into(),
        }
    }
}

/// The calls a rule takes, what runs before and after its answer, and the answer. The first rule
/// that takes a call answers it; a call no rule takes is forwarded.
pub struct Rule {
    when: Box<dyn Fn(&Call) -> bool + Send + Sync>,
    pub(crate) before: Option<Hook>,
    pub(crate) answer: Answer,
    pub(crate) edit: Option<Edit>,
    pub(crate) after: Option<Hook>,
}

impl Rule {
    /// Takes every call of the method `member`.
    pub fn on(member: &'static str) -> Self {
        Self::when(move |call| call.member == member)
    }

    /// Takes every read of a unit's properties.
    pub fn reads() -> Self {
        Self::when(Call::reads)
    }

    /// Takes every call.
    pub fn any() -> Self {
        Self::when(|_| true)
    }

    pub fn when(take: impl Fn(&Call) -> bool + Send + Sync + 'static) -> Self {
        Self {
            when: Box::new(take),
            before: None,
            answer: Answer::Forward,
            edit: None,
            after: None,
        }
    }

    /// Takes only the calls `take` also accepts.
    pub fn and(self, take: impl Fn(&Call) -> bool + Send + Sync + 'static) -> Self {
        let first = self.when;
        Self {
            when: Box::new(move |call| first(call) && take(call)),
            ..self
        }
    }

    pub fn answer(self, answer: Answer) -> Self {
        Self { answer, ..self }
    }

    /// Changes the real manager's answer to a forwarded read of properties.
    pub fn edit(self, edit: impl Fn(&Call, &mut Properties) + Send + Sync + 'static) -> Self {
        Self {
            edit: Some(Box::new(edit)),
            ..self
        }
    }

    /// Runs before the answer, and can block to hold the call.
    pub fn before(self, hook: impl Fn(&Call) + Send + Sync + 'static) -> Self {
        Self {
            before: Some(Box::new(hook)),
            ..self
        }
    }

    /// Runs after a forwarded call was carried out and before its reply goes back, and can block
    /// to hold the reply.
    pub fn after(self, hook: impl Fn(&Call) + Send + Sync + 'static) -> Self {
        Self {
            after: Some(Box::new(hook)),
            ..self
        }
    }

    pub(crate) fn takes(&self, call: &Call) -> bool {
        (self.when)(call)
    }
}

/// A one-way signal between a test and a rule's hook: once opened, it stays open.
#[derive(Clone, Default)]
pub struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self) {
        let (open, changed) = &*self.0;
        *open.lock().unwrap_or_else(|e| e.into_inner()) = true;
        changed.notify_all();
    }

    /// Waits until the gate opens.
    pub fn wait(&self) {
        while !self.wait_for(Duration::from_secs(3600)) {}
    }

    /// Waits until the gate opens or `limit` passes, and says whether it opened.
    pub fn wait_for(&self, limit: Duration) -> bool {
        let (open, changed) = &*self.0;
        let guard = open.lock().unwrap_or_else(|e| e.into_inner());
        let (guard, _) = changed
            .wait_timeout_while(guard, limit, |open| !*open)
            .unwrap_or_else(|e| e.into_inner());
        *guard
    }
}
