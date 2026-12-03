//! What the test-code reports share: Studio's test files read through the library, each with
//! where its code comes from.

use fastgate_parity::runtime::test_threads;
use fastgate_parity::studio::Studio;
use fastgate_testcode::Lang;

/// Where a file's code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Own,
    Vendored,
    Generated,
}

pub fn origin(path: &str, text: &str) -> Origin {
    let vendored = ["vendor", "vendored", "third_party", "third-party"];
    if path.split('/').any(|part| vendored.contains(&part)) {
        return Origin::Vendored;
    }
    let head = text
        .lines()
        .take(5)
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    let marks = [
        "@generated",
        "do not edit",
        "auto-generated",
        "automatically generated",
    ];
    if path.contains(".gen.") || marks.iter().any(|m| head.contains(m)) {
        return Origin::Generated;
    }
    Origin::Own
}

/// One file's results.
pub struct File<T> {
    pub path: String,
    pub lang: Lang,
    pub origin: Origin,
    pub analysis: T,
}

/// Every test file read, and those that could not be read, with why.
pub struct Inventory<T> {
    pub files: Vec<File<T>>,
    pub unread: Vec<(String, String)>,
}

impl<T> Inventory<T> {
    /// The report's line on its coverage: complete, or the files left out and why.
    pub fn coverage(&self) -> String {
        if self.unread.is_empty() {
            return "Coverage: every test file was read.\n\n".to_owned();
        }
        let mut out = format!(
            "**Coverage incomplete**: {} test file(s) could not be read and are counted nowhere below.\n\n",
            self.unread.len()
        );
        for (path, why) in &self.unread {
            out.push_str(&format!("- `{path}`: {why}\n"));
        }
        out.push('\n');
        out
    }
}

/// What reading one candidate gave.
enum Read<T> {
    Kept(File<T>),
    Empty,
    Unread(String, String),
}

pub fn read_findings<T: Send>(
    studio: &Studio,
    analyze: impl Fn(&str, Lang, &str) -> Result<Vec<T>, String> + Sync,
) -> Inventory<Vec<T>> {
    read_all(studio, |path, lang, text| {
        let found = analyze(path, lang, text)?;
        Ok((!found.is_empty()).then_some(found))
    })
}

pub fn read_all<T: Send>(
    studio: &Studio,
    analyze: impl Fn(&str, Lang, &str) -> Result<Option<T>, String> + Sync,
) -> Inventory<T> {
    let candidates: Vec<(String, Lang)> = studio
        .tracked()
        .into_iter()
        .filter_map(|f| Lang::of(&f).filter(|l| l.is_test_code(&f)).map(|l| (f, l)))
        .collect();
    let chunks: Vec<_> = candidates
        .chunks(candidates.len().div_ceil(test_threads()).max(1))
        .collect();
    let read: Vec<Read<T>> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                s.spawn(|| {
                    chunk
                        .iter()
                        .map(|(path, lang)| one(studio, path, *lang, &analyze))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a reader"))
            .collect()
    });
    let mut inventory = Inventory {
        files: Vec::new(),
        unread: Vec::new(),
    };
    for r in read {
        match r {
            Read::Kept(f) => inventory.files.push(f),
            Read::Unread(path, why) => inventory.unread.push((path, why)),
            Read::Empty => {}
        }
    }
    inventory
}

fn one<T>(
    studio: &Studio,
    path: &str,
    lang: Lang,
    analyze: &impl Fn(&str, Lang, &str) -> Result<Option<T>, String>,
) -> Read<T> {
    let bytes = match std::fs::read(studio.root.join(path)) {
        Ok(b) => b,
        Err(e) => return Read::Unread(path.to_owned(), e.to_string()),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Read::Unread(path.to_owned(), "not UTF-8 text".to_owned());
    };
    match analyze(path, lang, &text) {
        Ok(Some(analysis)) => Read::Kept(File {
            path: path.to_owned(),
            lang,
            origin: origin(path, &text),
            analysis,
        }),
        Ok(None) => Read::Empty,
        Err(why) => Read::Unread(path.to_owned(), why),
    }
}

/// Writes a report under the harness's `target/parity/`.
pub fn write_report(name: &str, report: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    std::fs::create_dir_all(&dir).expect("report folder");
    std::fs::write(dir.join(name), report).expect("report");
}
