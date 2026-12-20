//! Resolve only the local images Docker already has. No pull or service operation here.

use super::Image;
use crate::verdict_cache::containers::LIMIT;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

type Images = BTreeMap<String, Image>;

fn ask(client: &Path, args: &[&str]) -> Result<(bool, String), String> {
    let mut command = Command::new(client);
    command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if args.first() == Some(&"--host") {
        command
            .env_remove("DOCKER_CONTEXT")
            .env_remove("DOCKER_HOST");
    }
    let limit = 4 << 20;
    let (status, bytes) = fastgate_base::launch::bounded(&mut command, limit, LIMIT)
        .map_err(|_| "Docker inspection did not complete")?;
    if bytes.len() as u64 > limit {
        return Err("Docker inspection exceeded its output limit".into());
    }
    Ok((
        status.success(),
        String::from_utf8(bytes).map_err(|_| "invalid Docker output")?,
    ))
}

fn required(client: &Path, args: &[&str]) -> Result<String, String> {
    let (ok, answer) = ask(client, args)?;
    let answer = answer.trim();
    if !ok || answer.is_empty() || answer.contains('\n') {
        return Err("Docker could not identify the local engine".into());
    }
    Ok(answer.to_owned())
}

fn endpoint(client: &Path) -> Result<String, String> {
    let explicit = std::env::var_os("DOCKER_HOST").filter(|s| !s.is_empty());
    let host = match explicit {
        Some(host) if std::env::var_os("DOCKER_CONTEXT").is_none_or(|v| v.is_empty()) => {
            host.into_string().map_err(|_| "invalid Docker host")?
        }
        _ => required(
            client,
            &[
                "context",
                "inspect",
                "--format",
                "{{.Endpoints.docker.Host}}",
            ],
        )?,
    };
    if !host.starts_with("unix:///") {
        return Err("container resources require a local Docker socket".into());
    }
    Ok(host)
}

pub(super) fn inspect(client: &Path, names: &BTreeSet<&str>) -> Result<Images, String> {
    let host = endpoint(client)?;
    let engine = required(
        client,
        &[
            "--host",
            &host,
            "info",
            "--format",
            "{{.ID}} {{.OSType}} {{.Architecture}}",
        ],
    )?;
    if engine.split_whitespace().count() != 3 || engine.contains("<no value>") {
        return Err("incomplete Docker engine identity".into());
    }
    let mut args = vec![
        "--host",
        &host,
        "image",
        "inspect",
        "--format",
        "{{.Id}}\t{{.Os}}\t{{.Architecture}}\t{{json .RepoTags}}\t{{json .RepoDigests}}",
    ];
    args.extend(names);
    let (ok, answer) = ask(client, &args)?;
    let mut images = rows(names, ok, &answer)?;
    for image in images.values_mut() {
        image.engine.clone_from(&engine);
        image.endpoint.clone_from(&host);
    }
    Ok(images)
}

fn rows(names: &BTreeSet<&str>, ok: bool, answer: &str) -> Result<Images, String> {
    let mut images = Images::new();
    let mut requested = names.iter();
    for row in answer.lines() {
        let [id, os, arch, tags, digests] = row.split('\t').collect::<Vec<_>>()[..] else {
            return Err("invalid Docker image inspection".into());
        };
        if !id
            .strip_prefix("sha256:")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            || os.is_empty()
            || arch.is_empty()
        {
            return Err("incomplete Docker image identity".into());
        }
        let image = Image {
            id: id.into(),
            platform: format!("{os}/{arch}"),
            ..Default::default()
        };
        if ok {
            let name = requested.next().ok_or("extra Docker image identity")?;
            images.insert(name.to_string(), image);
        } else {
            // A failed batch omits missing tags. Never zip the remaining rows by position.
            for name in aliases(tags, digests, id)? {
                if names.contains(name.as_str())
                    && images
                        .insert(name, image.clone())
                        .is_some_and(|old| old != image)
                {
                    return Err("ambiguous Docker image identity".into());
                }
            }
        }
    }
    if ok && requested.next().is_some() {
        return Err("missing Docker image identity".into());
    }
    Ok(images)
}

fn aliases(tags: &str, digests: &str, id: &str) -> Result<Vec<String>, String> {
    let mut result = vec![id.to_owned()];
    for text in [tags, digests] {
        let refs = serde_json::from_str::<Option<Vec<String>>>(text)
            .map_err(|_| "invalid Docker references")?;
        for name in refs.unwrap_or_default() {
            if let Some(short) = name.strip_suffix(":latest") {
                result.push(short.into());
            }
            result.push(name);
        }
    }
    Ok(result)
}
