//! Resolve only the local images Docker already has. No pull or service operation here.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How long Docker may take to answer. It answers in milliseconds, but not while it removes a
/// container from a disk that is behind.
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Default, Serialize, PartialEq, Clone)]
pub struct Image {
    engine: String,
    endpoint: String,
    platform: String,
    pub id: String,
}

pub fn client() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|_| "unknown Docker client directory")?;
    let search = std::env::var_os("PATH").unwrap_or_default();
    fastgate_base::executable::which(&cwd, &search, "docker")
        .ok_or_else(|| "Docker client unavailable".to_owned())
}

type Images = BTreeMap<String, Image>;

pub(crate) fn ask(client: &Path, args: &[&str]) -> Result<(bool, String), String> {
    ask_for(client, args, LIMIT)
}

pub(crate) fn ask_for(
    client: &Path,
    args: &[&str],
    limit_time: Duration,
) -> Result<(bool, String), String> {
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
    let (status, bytes) = fastgate_base::launch::bounded(&mut command, limit, limit_time)
        .map_err(|_| "Docker inspection did not complete")?;
    if status.code().is_none() {
        return Err("Docker client was interrupted".into());
    }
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

pub fn local_engine(client: &Path) -> Result<(String, String), String> {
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
    Ok((host, engine))
}

pub fn inspect(client: &Path, names: &BTreeSet<&str>) -> Result<Images, String> {
    let (host, engine) = local_engine(client)?;
    inspect_at(client, names, &host, &engine)
}

pub(crate) fn inspect_at(
    client: &Path,
    names: &BTreeSet<&str>,
    host: &str,
    engine: &str,
) -> Result<Images, String> {
    let mut args = vec![
        "--host",
        host,
        "image",
        "inspect",
        "--format",
        "{{.Id}}\t{{.Os}}\t{{.Architecture}}\t{{json .RepoTags}}\t{{json .RepoDigests}}",
    ];
    args.extend(names);
    let (ok, answer) = ask(client, &args)?;
    let mut images = rows(names, ok, &answer)?;
    for image in images.values_mut() {
        engine.clone_into(&mut image.engine);
        host.clone_into(&mut image.endpoint);
    }
    Ok(images)
}

fn rows(names: &BTreeSet<&str>, ok: bool, answer: &str) -> Result<Images, String> {
    let mut images = Images::new();
    let mut requested = names.iter();
    for row in answer.lines() {
        // Docker emits an empty line for an unresolved name in some versions.
        if !ok && row.is_empty() {
            continue;
        }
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

pub fn supported() -> bool {
    cfg!(target_os = "linux")
}
