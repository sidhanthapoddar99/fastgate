//! A disk that loses its power. Every write, sync and rename of a thread is recorded, and from any
//! step on the files can be built as a disk may hold them then: what was synced is there, and of
//! the rest any sector may be new or old.

use crate::format::disk::Touch;
use crate::tests::play::dice::Dice;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

/// The files of a folder by their names.
pub(super) type Files = BTreeMap<String, Vec<u8>>;

const SECTOR: usize = 512;
const PAGE: usize = 4096;

enum Step {
    Create(String),
    /// The place of the file in `Record::files`.
    Write(usize, usize, Vec<u8>),
    Sync(usize),
    Rename(String, String),
    Remove(String),
    FlushFolder,
}

/// All that was done to a folder since it held `start`.
#[derive(Default)]
pub(super) struct Record {
    start: Files,
    /// Which file each path meant last. A file that lost its name can still be written.
    paths: BTreeMap<String, usize>,
    files: usize,
    steps: Vec<Step>,
}

fn name(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str());
    name.expect("a name").to_owned()
}

impl Record {
    fn new(start: Files) -> Self {
        let paths = start.keys().cloned().zip(0..).collect();
        Self {
            files: start.len(),
            paths,
            start,
            steps: Vec::new(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.steps.len()
    }

    /// What was done, for a message.
    pub(super) fn steps(&self) -> String {
        let tell = |step: &Step| match step {
            Step::Create(name) => format!("create {name}"),
            Step::Write(file, at, bytes) => format!("write {file} {at}+{}", bytes.len()),
            Step::Sync(file) => format!("sync {file}"),
            Step::Rename(from, to) => format!("rename {from} {to}"),
            Step::Remove(name) => format!("remove {name}"),
            Step::FlushFolder => "flush".to_owned(),
        };
        let start = format!("{:?}: ", self.start.keys());
        start + &self.steps.iter().map(tell).collect::<Vec<_>>().join(", ")
    }

    fn take(&mut self, touch: &Touch<'_>) {
        let step = match *touch {
            Touch::Create(path) => {
                self.paths.insert(name(path), self.files);
                self.files += 1;
                Step::Create(name(path))
            }
            Touch::Write(path, at, bytes) => {
                Step::Write(self.paths[&name(path)], at as usize, bytes.to_vec())
            }
            Touch::Sync(path) => Step::Sync(self.paths[&name(path)]),
            Touch::Rename(from, to) => {
                let file = self.paths[&name(from)];
                self.paths.insert(name(to), file);
                Step::Rename(name(from), name(to))
            }
            Touch::Remove(path) => Step::Remove(name(path)),
            Touch::FlushFolder => Step::FlushFolder,
        };
        self.steps.push(step);
    }

    /// What the disk may hold when the power goes after `steps` steps.
    pub(super) fn cut(&self, steps: usize, dice: &mut Dice) -> Files {
        let steps = &self.steps[..steps];
        let mut contents: Vec<Vec<u8>> = self.start.values().cloned().collect();
        contents.resize(self.files, Vec::new());
        for (file, content) in contents.iter_mut().enumerate() {
            let synced = |step: &Step| matches!(step, Step::Sync(f) if *f == file);
            let safe = steps.iter().rposition(synced).unwrap_or(0);
            for step in &steps[..safe] {
                write(content, step, file, |_| true);
            }
            let open: Vec<&Step> = steps[safe..]
                .iter()
                .filter(|s| matches!(s, Step::Write(f, ..) if *f == file))
                .collect();
            // Each sector has seen some of the writes, in their order.
            let mut seen: BTreeMap<usize, u64> = BTreeMap::new();
            let all = dice.below(4);
            for (i, step) in open.iter().enumerate() {
                write(content, step, file, |sector| {
                    let seen = seen.entry(sector).or_insert_with(|| match all {
                        0 => 0,
                        1 => u64::MAX,
                        _ => dice.below(open.len() as u64 + 1),
                    });
                    (i as u64) < *seen
                });
            }
        }
        self.names(steps, dice)
            .into_iter()
            .map(|(name, file)| (name, contents[file].clone()))
            .collect()
    }

    /// What the next process finds when this one was killed after `steps` steps, or in the middle
    /// of the write that would have come next. The system still has all that was written, and it
    /// stops a write only between two pages.
    pub(super) fn killed(&self, steps: usize, dice: &mut Dice) -> Files {
        let done = &self.steps[..steps];
        let mut contents: Vec<Vec<u8>> = self.start.values().cloned().collect();
        contents.resize(self.files, Vec::new());
        for (file, content) in contents.iter_mut().enumerate() {
            done.iter()
                .for_each(|step| write(content, step, file, |_| true));
            if let Some(Step::Write(f, at, bytes)) = self.steps.get(steps) {
                let pages = (at % PAGE + bytes.len()) / PAGE;
                let part = dice.below(pages as u64 + 1) as usize * PAGE;
                let part = bytes[..part.saturating_sub(at % PAGE)].to_vec();
                write(content, &Step::Write(*f, *at, part), file, |_| true);
            }
        }
        let names = self.names_after(done);
        let file = |(name, file): (String, usize)| (name, contents[file].clone());
        names.into_iter().map(file).collect()
    }

    /// The names that a disk may hold: those that were flushed, and a part of what came after, in
    /// order.
    fn names(&self, steps: &[Step], dice: &mut Dice) -> BTreeMap<String, usize> {
        let flushed = steps.iter().rposition(|s| matches!(s, Step::FlushFolder));
        let flushed = flushed.unwrap_or(0);
        let until = flushed + dice.below((steps.len() - flushed) as u64 + 1) as usize;
        self.names_after(&steps[..until])
    }

    fn names_after(&self, steps: &[Step]) -> BTreeMap<String, usize> {
        let mut names: BTreeMap<String, usize> = self.start.keys().cloned().zip(0..).collect();
        let mut files = self.start.len();
        for step in steps {
            match step {
                Step::Create(name) => {
                    names.insert(name.clone(), files);
                    files += 1;
                }
                Step::Rename(from, to) => {
                    let file = names.remove(from).expect("a file to rename");
                    names.insert(to.clone(), file);
                }
                Step::Remove(name) => {
                    names.remove(name);
                }
                Step::Write(..) | Step::Sync(_) | Step::FlushFolder => {}
            }
        }
        names
    }
}

fn write(content: &mut Vec<u8>, step: &Step, file: usize, mut there: impl FnMut(usize) -> bool) {
    let Step::Write(f, at, bytes) = step else {
        return;
    };
    if *f != file {
        return;
    }
    let mut from = 0;
    while from < bytes.len() {
        let sector = (at + from) / SECTOR;
        let to = ((sector + 1) * SECTOR - at).min(bytes.len());
        if there(sector) {
            let end = at + to;
            if content.len() < end {
                content.resize(end, 0);
            }
            content[at + from..end].copy_from_slice(&bytes[from..to]);
        }
        from = to;
    }
}

/// Records what this thread does to the files of a folder until it is dropped.
pub(super) struct Recorder(Rc<RefCell<Record>>);

impl Recorder {
    /// Puts `files` into `folder` and records from there on.
    pub(super) fn start(folder: &Path, files: Files) -> Self {
        for (name, content) in &files {
            std::fs::write(folder.join(name), content).expect("a file");
        }
        let record = Rc::new(RefCell::new(Record::new(files)));
        let into = Rc::clone(&record);
        crate::tests::hook(Some(Box::new(move |touch| {
            into.borrow_mut().take(touch);
            Ok(())
        })));
        Self(record)
    }

    pub(super) fn record(&self) -> std::cell::Ref<'_, Record> {
        self.0.borrow()
    }

    /// Counts the steps so far, also from within a fold.
    pub(super) fn counter(&self) -> impl Fn() -> usize + Clone + use<> {
        let record = Rc::clone(&self.0);
        move || record.borrow().len()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        crate::tests::hook(None);
    }
}
