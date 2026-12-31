//! Resolve generated names once at preparation. Only local cgroup counters are read thereafter.
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub fn service_containers(names: &[&str]) -> Vec<String> {
    let names: Vec<_> = names
        .iter()
        .copied()
        .filter(|n| {
            n.starts_with("fastgate-") && n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    lookup(&names).unwrap_or_default()
}

fn lookup(names: &[&str]) -> Option<Vec<String>> {
    let mut socket = UnixStream::connect("/var/run/docker.sock").ok()?;
    let timeout = Some(Duration::from_millis(100));
    socket.set_read_timeout(timeout).ok()?;
    socket.set_write_timeout(timeout).ok()?;
    let filter = names.join("%22%2C%22");
    let query = format!("%7B%22name%22%3A%5B%22{filter}%22%5D%7D");
    write!(
        socket,
        "GET /containers/json?filters={query} HTTP/1.0\r\nHost: localhost\r\n\r\n"
    )
    .ok()?;
    let mut bytes = Vec::new();
    socket.take(1 << 20).read_to_end(&mut bytes).ok()?;
    let (header, body) = std::str::from_utf8(&bytes).ok()?.split_once("\r\n\r\n")?;
    header
        .lines()
        .next()?
        .contains(" 200 ")
        .then(|| matching(body.as_bytes(), names))
}

fn matching(json: &[u8], names: &[&str]) -> Vec<String> {
    let Ok(rows) = serde_json::from_slice::<Vec<serde_json::Value>>(json) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let id = row["Id"].as_str()?;
            let compose = row["Labels"]["com.docker.compose.project"]
                .as_str()
                .is_some_and(|s| names.contains(&s));
            let direct = row["Names"]
                .as_array()?
                .iter()
                .filter_map(|n| n.as_str()?.strip_prefix('/'))
                .any(|n| names.contains(&n));
            (id.len() == 64 && id.bytes().all(|c| c.is_ascii_hexdigit()) && (compose || direct))
                .then(|| id.to_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_discovery_accepts_only_exact_names_or_project_labels() {
        let id = |letter: &str| letter.repeat(64);
        let response = serde_json::json!([
         {"Id":id("a"),"Names":["/fastgate-x"]},
         {"Id":id("b"),"Names":["/fastgate-x-1"],"Labels":{"com.docker.compose.project":"fastgate-x"}},
         {"Id":id("c"),"Names":["/fastgate-xy"]},
         {"Id":"../../other","Names":["/fastgate-x"]}
        ]);
        assert_eq!(
            matching(response.to_string().as_bytes(), &["fastgate-x"]),
            [id("a"), id("b")]
        );
    }
}
