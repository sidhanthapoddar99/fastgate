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
    lookup(&names, fetch).unwrap_or_default()
}

fn lookup(names: &[&str], fetch: impl Fn(&str) -> Option<Vec<u8>>) -> Option<Vec<String>> {
    let filter = names.join("%22%2C%22");
    let query = format!("%7B%22name%22%3A%5B%22{filter}%22%5D%7D");
    let mut ids = matching(&fetch(&query)?, names)?;
    // Compose may give just some of its containers explicit names. Docker ANDs
    // different label filters, so ask once for each project and merge the IDs.
    for name in names {
        let query = format!("%7B%22label%22%3A%5B%22com.docker.compose.project%3D{name}%22%5D%7D");
        ids.extend(matching(&fetch(&query)?, &[name])?);
    }
    ids.sort_unstable();
    ids.dedup();
    Some(ids)
}

fn fetch(query: &str) -> Option<Vec<u8>> {
    let mut socket = UnixStream::connect("/var/run/docker.sock").ok()?;
    let timeout = Some(Duration::from_millis(100));
    socket.set_read_timeout(timeout).ok()?;
    socket.set_write_timeout(timeout).ok()?;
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
        .then(|| body.as_bytes().to_vec())
}

fn matching(json: &[u8], names: &[&str]) -> Option<Vec<String>> {
    let rows = serde_json::from_slice::<Vec<serde_json::Value>>(json).ok()?;
    Some(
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
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_compose_label_finds_custom_names_even_beside_a_default_name() {
        let id = "a".repeat(64);
        let other = "b".repeat(64);
        for mixed in [false, true] {
            let row = |id: &str, name: &str| {
                serde_json::json!({
                "Id":id,"Names":[name],"Labels":{"com.docker.compose.project":"fastgate-x"}})
            };
            let result = lookup(&["fastgate-x"], |query| {
                let mut rows = vec![];
                if mixed {
                    rows.push(row(&id, "/fastgate-x-app-1"));
                }
                if query.contains("%22label%22")
                    && query.contains("com.docker.compose.project%3Dfastgate-x")
                {
                    rows.push(row(&other, "/custom-name"));
                }
                serde_json::to_vec(&rows).ok()
            })
            .unwrap();
            assert_eq!(
                result,
                if mixed {
                    vec![id.clone(), other.clone()]
                } else {
                    vec![other.clone()]
                }
            );
        }
    }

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
            matching(response.to_string().as_bytes(), &["fastgate-x"]).unwrap(),
            [id("a"), id("b")]
        );
    }
}
