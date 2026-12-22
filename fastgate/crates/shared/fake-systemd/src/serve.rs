//! One thread per client: the fake plays the bus for it and answers or forwards each call.

use crate::rule::{Answer, Call, Properties, Rule};
use futures_core::Stream;
use std::collections::HashMap;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use zbus::message::{Body, Builder, Message, Type};
use zbus::{Connection, DBusError, MessageStream, ObjectPath, OwnedStructure, Variant};

const BUS: &str = "org.freedesktop.DBus";

pub(crate) struct Shared {
    rules: Vec<Rule>,
    calls: Mutex<Vec<Call>>,
    real_bus: PathBuf,
    names: AtomicU32,
    stopped: AtomicBool,
}

impl Shared {
    pub(crate) fn new(rules: Vec<Rule>, real_bus: PathBuf) -> Self {
        Self {
            rules,
            calls: Mutex::new(Vec::new()),
            real_bus,
            names: AtomicU32::new(1),
            stopped: AtomicBool::new(false),
        }
    }

    /// Ends the accept loop at its next client, which the caller then makes.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// How many clients have greeted the bus.
    pub(crate) fn greeted(&self) -> u32 {
        self.names.load(Ordering::Relaxed) - 1
    }

    pub(crate) fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn record(&self, call: &Call) {
        let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        calls.push(call.clone());
    }
}

pub(crate) fn accept(listener: &UnixListener, shared: &Arc<Shared>) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { return };
        if shared.stopped.load(Ordering::Relaxed) {
            return;
        }
        let client = rustix::net::sockopt::socket_peercred(&stream)
            .ok()
            .map(|cred| rustix::process::Pid::as_raw(Some(cred.pid)));
        let shared = Arc::clone(shared);
        // A client whose connection fails sees it closed, which is how a broken bus looks.
        std::thread::spawn(move || zbus::block_on(serve(stream, client, &shared)));
    }
}

async fn serve(stream: UnixStream, client: Option<i32>, shared: &Shared) -> zbus::Result<()> {
    let mut incoming = zbus::connection::Builder::unix_stream(stream)
        .server(zbus::Guid::generate())
        .p2p()
        .build_message_stream()
        .await?;
    let conn = Connection::from(&incoming);
    let mut real = None;
    while let Some(msg) = next(&mut incoming).await {
        let msg = msg?;
        if msg.message_type() != Type::MethodCall {
            continue;
        }
        let call = read(&msg, client)?;
        if msg.header().destination().map(|d| d.as_str()) == Some(BUS) {
            conn.send(&bus_reply(&msg, &call, shared)?).await?;
            continue;
        }
        shared.record(&call);
        let rule = shared.rules.iter().find(|rule| rule.takes(&call));
        if let Some(hook) = rule.and_then(|rule| rule.before.as_ref()) {
            hook(&call);
        }
        let reply = match rule.map_or(&Answer::Forward, |rule| &rule.answer) {
            Answer::Drop => return Ok(()),
            Answer::Hang => continue,
            Answer::Forward => {
                let reply = forward(real_bus(&mut real, shared).await?, &msg).await?;
                match rule.and_then(|rule| rule.edit.as_ref()) {
                    Some(edit) if reply.message_type() == Type::MethodReturn => {
                        let mut properties = match &call.property {
                            Some(name) => {
                                let value = reply.body().deserialize()?;
                                Properties(HashMap::from([(name.clone(), value)]))
                            }
                            None => Properties(reply.body().deserialize()?),
                        };
                        edit(&call, &mut properties);
                        properties_reply(&msg, &call, properties)?
                    }
                    _ => reply,
                }
            }
            canned => canned_reply(&msg, &call, canned)?,
        };
        if let Some(hook) = rule.and_then(|rule| rule.after.as_ref()) {
            hook(&call);
        }
        conn.send(&reply).await?;
    }
    Ok(())
}

async fn next(stream: &mut MessageStream) -> Option<zbus::Result<Message>> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

fn read(msg: &Message, client: Option<i32>) -> zbus::Result<Call> {
    let header = msg.header();
    let text = |part: Option<String>| part.unwrap_or_default();
    let member = text(header.member().map(|m| m.to_string()));
    let (args, [first, second]) = match arguments(&msg.body())? {
        Some(args) => {
            let texts = [0, 1].map(|at| match args.0.fields().get(at) {
                Some(Variant::Str(text)) => Some(text.to_string()),
                _ => None,
            });
            (Variant::from(args.0).to_string(), texts)
        }
        None => ("()".to_owned(), [None, None]),
    };
    Ok(Call {
        property: second.filter(|_| member == "Get"),
        member,
        path: text(header.path().map(|p| p.to_string())),
        interface: text(header.interface().map(|i| i.to_string())),
        args,
        first,
        client,
    })
}

/// A body's values as one structure, or `None` for a body with no values.
fn arguments(body: &Body) -> zbus::Result<Option<OwnedStructure>> {
    if body.signature().to_string().is_empty() {
        return Ok(None);
    }
    body.deserialize().map(Some)
}

fn with_body(builder: Builder<'_>, body: &Body) -> zbus::Result<Message> {
    match arguments(body)? {
        Some(args) => builder.build(&args),
        None => builder.build(&()),
    }
}

/// The bus's own methods: a name for the client and an accepted match rule. Anything else is an
/// error, so a client that needs more fails at once.
fn bus_reply(msg: &Message, call: &Call, shared: &Shared) -> zbus::Result<Message> {
    let header = msg.header();
    match call.member.as_str() {
        "Hello" => {
            let name = format!(":1.{}", shared.names.fetch_add(1, Ordering::Relaxed));
            Message::method_return(&header).build(&(name,))
        }
        "AddMatch" | "RemoveMatch" => Message::method_return(&header).build(&()),
        _ => Message::error(&header, "org.freedesktop.DBus.Error.UnknownMethod")
            .build(&(format!("the fake bus has no method {}", call.member),)),
    }
}

async fn real_bus<'c>(
    real: &'c mut Option<Connection>,
    shared: &Shared,
) -> zbus::Result<&'c Connection> {
    if real.is_none() {
        let address = format!("unix:path={}", shared.real_bus.display());
        *real = Some(
            zbus::connection::Builder::address(address.as_str())
                .build()
                .await?,
        );
    }
    Ok(real.as_ref().expect("connected above"))
}

async fn forward(real: &Connection, msg: &Message) -> zbus::Result<Message> {
    let header = msg.header();
    let (to, interface) = (header.destination(), header.interface());
    let path = header.path().ok_or(zbus::Error::MissingField)?;
    let member = header.member().ok_or(zbus::Error::MissingField)?;
    let reply = match arguments(&msg.body())? {
        Some(args) => real.call_method(to, path, interface, member, &args).await,
        None => real.call_method(to, path, interface, member, &()).await,
    };
    match reply {
        Ok(reply) => with_body(Message::method_return(&header), &reply.body()),
        Err(zbus::Error::MethodError(name, Some(message), _)) => {
            Message::error(&header, name).build(&(message,))
        }
        Err(zbus::Error::MethodError(name, None, _)) => Message::error(&header, name).build(&()),
        // The errors that D-Bus itself defines have a type of their own.
        Err(zbus::Error::FDO(error)) if !matches!(*error, zbus::fdo::Error::ZBus(_)) => {
            Message::error(&header, error.name()).build(&(error.description().unwrap_or_default(),))
        }
        Err(error) => Err(error),
    }
}

/// The value a `Get` call asked for, or all of them.
fn properties_reply(msg: &Message, call: &Call, properties: Properties) -> zbus::Result<Message> {
    let header = msg.header();
    let Some(name) = &call.property else {
        return Message::method_return(&header).build(&(properties.0,));
    };
    match properties.0.get(name) {
        Some(value) => Message::method_return(&header).build(&(value,)),
        None => Message::error(&header, "org.freedesktop.DBus.Error.UnknownProperty")
            .build(&(format!("Unknown interface or property {name}."),)),
    }
}

fn canned_reply(msg: &Message, call: &Call, answer: &Answer) -> zbus::Result<Message> {
    let header = msg.header();
    match answer {
        Answer::Empty => Message::method_return(&header).build(&()),
        Answer::Path(path) => {
            Message::method_return(&header).build(&(ObjectPath::try_from(path.as_str())?,))
        }
        Answer::Properties(values) => {
            let mut properties = Properties::default();
            for (name, value) in values {
                properties.set(name, value);
            }
            properties_reply(msg, call, properties)
        }
        Answer::Error { name, message } => {
            Message::error(&header, name.as_str()).build(&(message.as_str(),))
        }
        Answer::Forward | Answer::Drop | Answer::Hang => {
            unreachable!("handled by the caller")
        }
    }
}
