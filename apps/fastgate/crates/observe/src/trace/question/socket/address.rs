//! Socket addresses as strace prints them, and which bound address a message reaches.

use crate::trace::fields;
use std::{
    collections::BTreeSet,
    net::{Ipv4Addr, Ipv6Addr},
    path::PathBuf,
};

/// An address a socket can be bound to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::trace::question) enum Address {
    /// A socket file, by its absolute path.
    File(PathBuf),
    /// A name in the abstract namespace, as strace printed it.
    Abstract(String),
    Ip {
        version6: bool,
        host: String,
        port: u16,
    },
}

/// Whether a message to `to` reaches a socket the tree bound.
pub(super) fn reaches(bound: &BTreeSet<Address>, to: &Address) -> bool {
    match to {
        Address::Ip { port: 0, .. } => false,
        Address::Ip {
            version6,
            host,
            port,
        } => {
            bound.contains(to)
                || loopback(host, *version6)
                    && bound.contains(&Address::Ip {
                        version6: *version6,
                        host: if *version6 { "::" } else { "0.0.0.0" }.into(),
                        port: *port,
                    })
        }
        _ => bound.contains(to),
    }
}

fn loopback(host: &str, version6: bool) -> bool {
    if version6 {
        host.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback())
    } else {
        host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
    }
}

/// What a socket address argument names.
pub(super) enum Socket {
    At(Address),
    /// A Unix socket with no name, as an autobind asks for.
    Unnamed,
    /// An address of another family, or one strace did not decode.
    Unknown,
}

/// Reads strace's socket address, or `None` when the text cannot be read. A Unix socket file's
/// path is kept as spelled.
pub(super) fn parse(text: &str) -> Option<Socket> {
    let Some(inner) = text
        .strip_prefix('{')
        .and_then(|text| text.strip_suffix('}'))
    else {
        return Some(Socket::Unknown);
    };
    let fields = fields::split(inner)?;
    let value = |key: &str| {
        fields
            .iter()
            .find_map(|field| field.strip_prefix(key)?.strip_prefix('='))
    };
    let address = match value("sa_family") {
        Some("AF_UNIX") => match value("sun_path") {
            Some(path) => unix(path),
            None => return Some(Socket::Unnamed),
        },
        Some("AF_INET") => ip(false, value("sin_port"), value("sin_addr")),
        Some("AF_INET6") => {
            let host = fields.iter().find_map(|field| {
                field
                    .strip_prefix("inet_pton(AF_INET6, ")?
                    .strip_suffix(", &sin6_addr)")
            });
            let scope = value("sin6_scope_id").filter(|scope| *scope != "0");
            ip(true, value("sin6_port"), host).map(|address| scoped(address, scope))
        }
        _ => None,
    };
    Some(address.map_or(Socket::Unknown, Socket::At))
}

fn unix(path: &str) -> Option<Address> {
    if let Some(name) = path.strip_prefix('@') {
        return Some(Address::Abstract(name.to_owned()));
    }
    let path = PathBuf::from(fields::quoted(path)?);
    (!path.as_os_str().is_empty()).then_some(Address::File(path))
}

fn ip(version6: bool, port: Option<&str>, host: Option<&str>) -> Option<Address> {
    let port = port?
        .strip_prefix("htons(")?
        .strip_suffix(')')?
        .parse()
        .ok()?;
    let host = host?;
    let host = host
        .strip_prefix("inet_addr(")
        .and_then(|host| host.strip_suffix(')'))
        .unwrap_or(host);
    Some(Address::Ip {
        version6,
        host: fields::quoted(host)?,
        port,
    })
}

fn scoped(address: Address, scope: Option<&str>) -> Address {
    match (address, scope) {
        (
            Address::Ip {
                version6,
                host,
                port,
            },
            Some(scope),
        ) => Address::Ip {
            version6,
            host: format!("{host}%{scope}"),
            port,
        },
        (address, _) => address,
    }
}
