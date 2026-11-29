//! Fixed ports: a literal port of 1024 or more that a call binds, as an address string, a
//! `(host, port)` pair or a `port` key anywhere in its arguments, or JavaScript's
//! `listen(port)`; or that a call connects to, as its first argument. A port below 1024 is left alone: a test cannot bind one without privileges,
//! so a test that names one relies on the connection being refused. A database URL belongs to
//! the database rule.

use super::{Act, Hit, args, call_parts, last_name, under};
use crate::find::{literal, text};
use crate::lang::Lang;
use crate::policy::Rule;
use tree_sitter::Node;

const BINDS: [&str; 13] = [
    "bind",
    "serve",
    "listen",
    "createServer",
    "HTTPServer",
    "ThreadingHTTPServer",
    "TCPServer",
    "ThreadingTCPServer",
    "UDPServer",
    "make_server",
    "start_server",
    "create_server",
    "TCPSite",
];
const CONNECTS: [&str; 13] = [
    "connect",
    "connect_async",
    "create_connection",
    "createConnection",
    "urlopen",
    "fetch",
    "get",
    "post",
    "put",
    "patch",
    "request",
    "WebSocket",
    "EventSource",
];

pub(super) fn detect<'t>(node: Node<'t>, lang: Lang, src: &[u8]) -> Option<Hit<'t>> {
    let (callee, list) = call_parts(node, src)?;
    let name = last_name(callee);
    let act = if BINDS.contains(&name) {
        Act::Takes
    } else if CONNECTS.contains(&name) {
        Act::Reaches
    } else if name == "run" {
        Act::Takes
    } else {
        return None;
    };
    let listen_arg = |a: &Node<'_>| {
        (lang.is_js() && name == "listen")
            .then(|| int(*a, src))
            .flatten()
    };
    let first = args(list).first().copied();
    // A connection reaches the address it is given first; one further in, such as an `origin`
    // query parameter, is data it sends. A bind may name its port anywhere in its options.
    let port = match act {
        Act::Reaches => first.and_then(|a| port_of(a, src))?,
        _ => first
            .as_ref()
            .and_then(listen_arg)
            .or_else(|| under(list).into_iter().find_map(|n| port_of(n, src)))?,
    };
    // `run` binds only when it names a port by key, as `app.run(port=5000)` does.
    if name == "run" && !text(list, src).contains("port") {
        return None;
    }
    Some(Hit {
        rule: Rule::TestFixedPort,
        act,
        what: format!("port {port}"),
        place: None,
        call: super::callee_shape(node, src),
        node,
    })
}

/// The port one node spells: an address string, a `(host, port)` pair or a `port` key.
fn port_of(node: Node<'_>, src: &[u8]) -> Option<u16> {
    match node.kind() {
        "string_literal" | "string" | "template_string" => address(&literal(node, src)?),
        "tuple_expression" | "tuple" | "array" | "array_expression" => {
            let parts = args(node);
            let host = parts.first().is_some_and(|h| {
                h.kind() == "array_expression" || literal(*h, src).is_some_and(|h| local(&h))
            });
            parts.get(1).filter(|_| host).and_then(|p| int(*p, src))
        }
        "keyword_argument" | "pair" | "shorthand_property_identifier" => {
            let key = node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("key"))?;
            (text(key, src).trim_matches(['"', '\'']) == "port")
                .then(|| node.child_by_field_name("value").and_then(|v| int(v, src)))
                .flatten()
        }
        _ => None,
    }
}

/// A literal port that a test could bind.
fn int(node: Node<'_>, src: &[u8]) -> Option<u16> {
    let ok = matches!(node.kind(), "integer_literal" | "integer" | "number");
    let n: u16 = text(node, src)
        .replace('_', "")
        .parse()
        .ok()
        .filter(|_| ok)?;
    (n >= 1024).then_some(n)
}

/// Whether a host is this machine.
fn local(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']);
    host.is_empty()
        || host == "localhost"
        || host.starts_with("127.")
        || matches!(host, "0.0.0.0" | "::1" | "::")
}

/// The port of a local address or URL, as `127.0.0.1:8420` or `http://localhost:5290/x`.
pub(super) fn address(s: &str) -> Option<u16> {
    let lower = s.to_ascii_lowercase();
    if ["postgres://", "postgresql://", "mysql://"]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return None;
    }
    let rest = s.split_once("://").map_or(s, |(_, r)| r);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains(char::is_whitespace) {
        return None;
    }
    let (host, port) = authority.rsplit_once(':')?;
    let n: u16 = port.parse().ok()?;
    (local(host) && n >= 1024).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::address;

    #[test]
    fn an_address_is_a_local_host_and_a_port_a_test_could_bind() {
        assert_eq!(address("127.0.0.1:8420"), Some(8420));
        assert_eq!(address("http://localhost:5290/api?x=1"), Some(5290));
        assert_eq!(address("ws://u:p@[::1]:9000/s"), Some(9000));
        assert_eq!(address(":8080"), Some(8080));
        assert_eq!(address("127.0.0.1:0"), None);
        assert_eq!(address("127.0.0.1:9"), None);
        assert_eq!(address("example.com:8080"), None);
        assert_eq!(address("postgres://u@127.0.0.1:5439/db"), None);
        assert_eq!(address("a: 8080"), None);
    }
}
