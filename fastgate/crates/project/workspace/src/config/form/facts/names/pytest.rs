//! The names in the settings of pytest, which reads the first file of a folder that has some.

use super::{Facts, Said, ending};
use crate::init::tree::join;
use toml::{Table, Value};

/// What the settings say, by key.
type Options = Vec<(&'static str, Vec<String>)>;

const FILES: &str = "python_files";
const FLAGS: &str = "addopts";

impl Facts<'_> {
    /// `None` without settings in the folder.
    pub(super) fn pytest_names(&self, at: &str) -> Option<Said> {
        let toml = |file: &str, tables: &[&[&str]]| {
            let table = self
                .is_file(&join(at, file))
                .then(|| self.toml(&join(at, file)))??;
            let mut tables = tables
                .iter()
                .filter_map(|keys| inner(&table, keys))
                .peekable();
            tables.peek()?;
            Some(tables.flat_map(of_table).collect())
        };
        let ini = |file: &str, section: &str, alone: bool| {
            let text = self
                .is_file(&join(at, file))
                .then(|| self.text(&join(at, file)))??;
            of_ini(&text, section).or_else(|| alone.then(Vec::new))
        };
        let options: Options = toml("pytest.toml", &[&["pytest"]])
            .or_else(|| toml(".pytest.toml", &[&["pytest"]]))
            .or_else(|| ini("pytest.ini", "pytest", true))
            .or_else(|| ini(".pytest.ini", "pytest", true))
            .or_else(|| {
                let tables: [&[&str]; 2] =
                    [&["tool", "pytest", "ini_options"], &["tool", "pytest"]];
                toml("pyproject.toml", &tables)
            })
            .or_else(|| ini("tox.ini", "pytest", false))
            .or_else(|| ini("setup.cfg", "tool:pytest", false))?;
        Some(said(&options))
    }
}

fn said(options: &Options) -> Said {
    let of = |wanted: &'static str| {
        let found = options.iter().filter(move |(key, _)| *key == wanted);
        found.flat_map(|(_, words)| words).map(String::as_str)
    };
    let mut names: Vec<&str> = of(FILES).collect();
    let usual = names.is_empty();
    // A doctest can stand in every file of the code.
    names.extend(
        of(FLAGS)
            .filter(|flag| *flag == "--doctest-modules")
            .map(|_| "*.py"),
    );
    Said {
        usual,
        // A name without a folder is the file's, and one with folders is the end of its path.
        own: names
            .iter()
            .filter_map(|name| ending(name, name.contains('/')))
            .collect(),
        unread: None,
        added: of(FLAGS).map(str::to_owned).collect(),
    }
}

fn inner<'t>(table: &'t Table, keys: &[&str]) -> Option<&'t Table> {
    let step = |table: &'t Table, key: &&str| table.get(*key)?.as_table();
    keys.iter().try_fold(table, step)
}

fn of_table(table: &Table) -> Options {
    let words = |value: &Value| match value {
        Value::Array(all) => all
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        other => other.as_str().map(split).unwrap_or_default(),
    };
    let of = |key: &'static str| Some((key, words(table.get(key)?)));
    [FILES, FLAGS].into_iter().filter_map(of).collect()
}

/// The options in one section of an INI file. A line that is set in goes on with the one before.
fn of_ini(text: &str, section: &str) -> Option<Options> {
    let is_head = |line: &&str| line.trim_end() == format!("[{section}]");
    let mut lines = text.lines();
    lines.by_ref().find(is_head)?;
    let mut options = Options::new();
    let mut open = false;
    for line in lines.take_while(|line| !line.starts_with('[')) {
        if line.trim_start().starts_with(['#', ';']) {
            continue;
        }
        let more = line.starts_with([' ', '\t']);
        let (key, words) = match line.split_once(['=', ':']).filter(|_| !more) {
            Some((key, words)) => (key.trim(), words),
            None => ("", line),
        };
        if !more {
            let known = [FILES, FLAGS].into_iter().find(|known| *known == key);
            open = known.is_some();
            options.extend(known.map(|known| (known, Vec::new())));
        }
        if let Some((_, all)) = options.last_mut().filter(|_| open) {
            all.extend(split(words));
        }
    }
    Some(options)
}

/// The words of a line, as pytest takes them from its settings and from `PYTEST_ADDOPTS`.
pub(crate) fn split(words: &str) -> Vec<String> {
    let words = words.split_whitespace();
    words
        .map(|word| word.trim_matches(['"', '\'']).to_owned())
        .collect()
}
