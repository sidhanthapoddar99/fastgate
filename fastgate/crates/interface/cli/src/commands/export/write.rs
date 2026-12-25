//! The zip itself: each file and each table of the store through the report's scrubber, in part
//! order, then the manifest. JSON is scrubbed value by value before it is written again, so the
//! zip's JSON stays JSON and a value is scrubbed as it reads, not as it is escaped. It is written
//! beside its final place under a hidden name and takes that name only once it is whole, so a
//! failed export leaves no half zip behind.

use super::files::{self, Found, Held, Projects};
use super::place::{PREFIX, ZIP};
use super::{Exported, LeftOut, Part, Place, Step, Sum};
use crate::commands::queue::capture::credentials;
use crate::commands::report::redact::{Redaction, Redactor};
use fastgate_workspace::config::secret::Secrets;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod json;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

/// How often the person hears how far it got.
const EVERY: Duration = Duration::from_millis(100);
/// How much of a table is written at once.
const CHUNK: usize = 1 << 20;
/// The longest file an export reads, so one runaway log cannot fill the memory.
const LONGEST: usize = 256 << 20;
/// What the manifest counts, for values left out that are not files.
const BLOBS: &str = "stored binary values";

/// The zip being written, and what it has said so far.
struct Out<'a> {
    zip: ZipWriter<BufWriter<File>>,
    options: SimpleFileOptions,
    redactor: &'a Redactor,
    home: &'a Held,
    projects: &'a mut Projects,
    /// The number of each failure cause that a table names.
    causes: BTreeMap<String, usize>,
    names: HashSet<String>,
    withheld: BTreeMap<&'static str, u64>,
    redactions: BTreeMap<&'static str, usize>,
    sums: Vec<Sum>,
    left_out: Vec<LeftOut>,
    step: &'a mut dyn FnMut(Step),
    said: Option<Instant>,
    done: u64,
    of: u64,
}

pub(super) fn zip(
    (home, found, redactor, projects): (&Held, Found, &Redactor, &mut Projects),
    place: &Place,
    step: &mut dyn FnMut(Step),
) -> Result<Exported, String> {
    let made = fastgate_analytics::local_time::stamp(now_ms()).map_err(|d| d.cause)?;
    let folder = &place.folder;
    let failed =
        |e: std::io::Error| format!("the zip could not be written in {}: {e}", folder.display());
    let temp = tempfile::Builder::new()
        .prefix(".fastgate-export-")
        .suffix(".part")
        .tempfile_in(folder)
        .map_err(failed)?;
    let file = temp.as_file().try_clone().map_err(failed)?;
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip_time(&made));
    let mut out = Out {
        zip: ZipWriter::new(BufWriter::new(file)),
        options,
        redactor,
        home,
        projects,
        causes: BTreeMap::new(),
        names: HashSet::new(),
        withheld: BTreeMap::from([(BLOBS, 0)]),
        redactions: BTreeMap::new(),
        sums: Part::ALL.map(Sum::of).into(),
        left_out: Vec::new(),
        step,
        said: None,
        done: 0,
        of: found.entries.len() as u64 + 1,
    };
    for (name, why) in &found.left_out {
        out.leave_out(name, why);
    }
    for part in Part::ALL {
        if part == Part::Analytics {
            out.analytics()
                .map_err(|e| format!("the zip could not be written: {e}"))?;
        }
        for entry in found.entries.iter().filter(|e| e.part == part) {
            out.file(part, entry).map_err(failed)?;
        }
    }
    let manifest = out.manifest(&made);
    out.put("manifest.json", manifest.as_bytes())
        .map_err(failed)?;
    let Out {
        zip,
        sums,
        left_out,
        redactions,
        ..
    } = out;
    let mut written = zip.finish().map_err(|e| failed(e.into()))?;
    written.flush().map_err(failed)?;
    drop(written);
    let path = keep(temp, folder, &made)?;
    let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
    Ok(Exported {
        path,
        bytes,
        parts: sums,
        redactions: redactions
            .into_iter()
            .map(|(rule, count)| Redaction { rule, count })
            .collect(),
        left_out,
        note: place.note.clone(),
        read_before_sending: super::READ_FIRST,
    })
}

impl Out<'_> {
    /// One file, scrubbed: settings as their keys, JSON value by value, anything else as text.
    /// A file that cannot be read safely is listed instead, with why.
    fn file(&mut self, part: Part, entry: &files::Entry) -> std::io::Result<()> {
        let name = format!("{}/{}", part.folder(), entry.name);
        match files::read(self.home, &entry.from, LONGEST) {
            Ok(bytes) if part == Part::Settings => {
                match super::settings::rendered(&entry.name, &bytes) {
                    Some(keys) => self.text(part, &format!("{name}.txt"), &keys)?,
                    None => self.leave_out(
                        &name,
                        "settings that could not be read as YAML, TOML or JSON, so no value in \
                         them can be told safe",
                    ),
                }
            }
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let text = if name.ends_with(".json") {
                    self.json_text(&text)
                } else if name.ends_with(".jsonl") {
                    text.lines()
                        .map(|line| self.json_text(line) + "\n")
                        .collect()
                } else {
                    self.scrubbed(&text)
                };
                self.put(&name, text.as_bytes())?;
                self.sums[part as usize].add(text.len());
            }
            Err(why) => self.leave_out(&name, why),
        }
        self.advance(part);
        Ok(())
    }

    fn text(&mut self, part: Part, name: &str, text: &str) -> std::io::Result<()> {
        let text = self.scrubbed(text);
        self.put(name, text.as_bytes())?;
        self.sums[part as usize].add(text.len());
        Ok(())
    }

    /// `text` with these known secrets masked, counted with the other secrets.
    pub(super) fn masked(&mut self, text: &str, secrets: &Secrets) -> String {
        let out = secrets.mask(text);
        let mask = fastgate_base::secret::MASK;
        let count = out
            .matches(mask)
            .count()
            .saturating_sub(text.matches(mask).count());
        if count > 0 {
            *self.redactions.entry("secret").or_default() += count;
        }
        out
    }

    /// Every table of the store, one JSON object per line, in a file per table, read from a
    /// snapshot, so nothing is made or changed beside the store.
    fn analytics(&mut self) -> Result<(), String> {
        let part = Part::Analytics;
        let snapshot =
            fastgate_analytics::timings::snapshot_at(&self.home.root).map_err(|d| d.cause)?;
        if let Some(snapshot) = snapshot {
            let mut table = Table::default();
            let mut each = |name: &str, row: Value| -> Result<(), String> {
                if name != table.name {
                    self.table(&mut table)?;
                    table = Table {
                        name: name.to_owned(),
                        ..Table::default()
                    };
                }
                let row = self.row(row);
                table.rows.push_str(&row.to_string());
                table.rows.push('\n');
                if table.rows.len() >= CHUNK {
                    self.table(&mut table)?;
                }
                Ok(())
            };
            let dumped = snapshot.reader().dump(&mut each)?;
            self.table(&mut table)?;
            *self.withheld.entry(BLOBS).or_default() += dumped.blobs;
        }
        self.advance(part);
        Ok(())
    }

    /// The rows of one table gathered so far, each scrubbed already, into that table's file:
    /// started at its first rows, which come before any other table's.
    fn table(&mut self, table: &mut Table) -> Result<(), String> {
        if table.rows.is_empty() {
            return Ok(());
        }
        let text = std::mem::take(&mut table.rows);
        let written = if table.started {
            self.zip.write_all(text.as_bytes())
        } else {
            let file = format!("{}/{}.jsonl", Part::Analytics.folder(), table.name);
            self.put(&file, text.as_bytes())
        };
        written.map_err(|e| e.to_string())?;
        table.started = true;
        self.sums[Part::Analytics as usize].add(text.len());
        Ok(())
    }

    /// Starts a file under its scrubbed name and writes it. The same name twice takes a number.
    fn put(&mut self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        let plain = self.zip_name(name);
        let mut name = plain.clone();
        for n in 2.. {
            if self.names.insert(name.clone()) {
                break;
            }
            name = format!("{plain}-{n}");
        }
        self.zip
            .start_file(name, self.options)
            .map_err(std::io::Error::other)?;
        self.zip.write_all(bytes)
    }

    pub(super) fn scrubbed(&mut self, text: &str) -> String {
        let (text, done) = self.redactor.apply(text);
        for Redaction { rule, count } in done {
            *self.redactions.entry(rule).or_default() += count;
        }
        text
    }

    fn leave_out(&mut self, name: &str, why: &'static str) {
        let path = self.zip_name(name);
        self.left_out.push(LeftOut { path, why });
    }

    /// A name inside the zip, scrubbed, without the `<` and `>` of a mark such as `<project>`,
    /// which Windows does not allow in a file's name.
    fn zip_name(&self, name: &str) -> String {
        let (scrubbed, _) = self.redactor.apply(name);
        scrubbed
            .chars()
            .filter(|c| !matches!(c, '<' | '>'))
            .collect()
    }

    /// One more done; said at most every [`EVERY`], and at the last.
    fn advance(&mut self, part: Part) {
        self.done += 1;
        let due = self.said.is_none_or(|at| at.elapsed() >= EVERY);
        if due || self.done == self.of {
            self.said = Some(Instant::now());
            (self.step)(Step {
                part: part.folder(),
                done: self.done,
                of: self.of,
            });
        }
    }

    fn manifest(&self, made: &str) -> String {
        let doc = json!({
            "format": 1,
            "fastgate": crate::version::shown(),
            "build": crate::version::BUILD,
            "system": fastgate_status::system(),
            "made": made,
            "parts": Part::ALL.map(|p| json!({
                "folder": p.folder(),
                "holds": p.holds(),
                "files": self.sums[p as usize].files,
                "bytes": self.sums[p as usize].bytes,
            })),
            "redactions": self.redactions,
            "left_out": self.left_out,
            "withheld": self.withheld,
            "read_before_sending": super::READ_FIRST,
        });
        serde_json::to_string_pretty(&doc).unwrap_or_default()
    }
}

/// The secrets a list of words holds when it is a command's, by the rule `queue exec` hides them
/// by in live output, if it holds any.
fn argument_secrets(items: &[Value]) -> Option<Secrets> {
    let words: Vec<&[u8]> = items
        .iter()
        .map_while(Value::as_str)
        .map(str::as_bytes)
        .collect();
    if words.len() != items.len() || words.len() < 2 {
        return None;
    }
    let found = credentials::of_arguments(&words);
    let text = |secret: &Vec<u8>| String::from_utf8_lossy(secret).into_owned();
    (!found.is_empty()).then(|| Secrets::default().with(found.iter().map(text)))
}

/// One table's rows not yet written, and whether its file is started.
#[derive(Default)]
struct Table {
    name: String,
    rows: String,
    started: bool,
}

/// Gives the whole zip its name, `fastgate-export-<date>-<time>.zip`, with a number after it when
/// one of that name is there already, which is never replaced.
fn keep(temp: tempfile::NamedTempFile, folder: &Path, made: &str) -> Result<PathBuf, String> {
    let mut temp = temp;
    for n in 1..=100 {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        let path = folder.join(format!("{PREFIX}{made}{suffix}{ZIP}"));
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => {
                return Err(format!(
                    "the zip could not be named {}: {}",
                    path.display(),
                    e.error
                ));
            }
        }
    }
    Err(format!(
        "{} holds 100 exports of this second already",
        folder.display()
    ))
}

/// `20261219-143207` as the zip's own time of each file.
fn zip_time(made: &str) -> DateTime {
    let n = |range: std::ops::Range<usize>| made.get(range).and_then(|t| t.parse().ok());
    let parts = (n(0..4), n(4..6), n(6..8), n(9..11), n(11..13), n(13..15));
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) = parts else {
        return DateTime::default();
    };
    let year = u16::try_from(y).unwrap_or(1980);
    let at = |v: u32| u8::try_from(v).unwrap_or(0);
    DateTime::from_date_and_time(year, at(mo), at(d), at(h), at(mi), at(s)).unwrap_or_default()
}

fn now_ms() -> i64 {
    i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX)
}
