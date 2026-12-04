//! The output locations declared by one complete pinned compiler exec.

use crate::trace::{fields, question::plain};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Outputs {
    dep_info: Option<PathBuf>,
    metadata: Option<PathBuf>,
    link: Option<PathBuf>,
}

impl Outputs {
    pub fn decode(list: &str) -> Option<Self> {
        let fields = fields::split(list.strip_prefix('[')?.strip_suffix(']')?)?;
        let mut words = fields.into_iter().map(fields::quoted);
        words.next()??;
        let mut args = Args::default();
        while let Some(word) = words.next() {
            args.read(&word?, || words.next().flatten())?;
        }
        args.outputs()
    }

    pub fn contains(&self, path: &Path) -> bool {
        [&self.dep_info, &self.metadata, &self.link]
            .into_iter()
            .any(|declared| declared.as_deref() == Some(path))
    }
}

#[derive(Default)]
struct Args {
    name: Option<String>,
    out: Option<PathBuf>,
    emit: Option<String>,
    extra: Option<String>,
    library: bool,
}

impl Args {
    fn read(&mut self, word: &str, next: impl FnOnce() -> Option<String>) -> Option<()> {
        if word.starts_with('@') || word.starts_with("-o") || word == "--" {
            return None;
        }
        let (flag, value) = match word.strip_prefix("-C").filter(|rest| !rest.is_empty()) {
            Some(codegen) => ("-C", Some(codegen.to_owned())),
            None => match word.split_once('=') {
                Some((flag, value)) => (flag, Some(value.to_owned())),
                None => (word, None),
            },
        };
        let value = || value.or_else(next);
        match flag {
            "--crate-name" => once(&mut self.name, value()?),
            "--out-dir" => once(&mut self.out, PathBuf::from(value()?)),
            "--emit" => once(&mut self.emit, value()?),
            "--crate-type" => self.crate_type(&value()?),
            "-C" | "--codegen" => match value()?.strip_prefix("extra-filename=") {
                Some(extra) => once(&mut self.extra, extra.to_owned()),
                None => Some(()),
            },
            _ => Some(()),
        }
    }

    fn crate_type(&mut self, types: &str) -> Option<()> {
        if types.split(',').any(|kind| kind == "proc-macro") {
            return None;
        }
        self.library |= types.split(',').any(|kind| matches!(kind, "lib" | "rlib"));
        Some(())
    }

    fn outputs(self) -> Option<Outputs> {
        let (name, out, emit, extra) = (self.name?, self.out?, self.emit?, self.extra?);
        if !out.is_absolute() || !plain(&out) || !safe(&name) || !safe(extra.strip_prefix('-')?) {
            return None;
        }
        if emit
            .split(',')
            .any(|kind| kind.is_empty() || kind.contains('='))
        {
            return None;
        }
        let emits = |wanted| emit.split(',').any(|kind| kind == wanted);
        Some(Outputs {
            dep_info: emits("dep-info").then(|| out.join(format!("{name}{extra}.d"))),
            metadata: emits("metadata").then(|| out.join(format!("lib{name}{extra}.rmeta"))),
            link: (self.library && emits("link"))
                .then(|| out.join(format!("lib{name}{extra}.rlib"))),
        })
    }
}

fn once<T>(place: &mut Option<T>, value: T) -> Option<()> {
    if place.is_some() {
        return None;
    }
    *place = Some(value);
    Some(())
}

fn safe(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
