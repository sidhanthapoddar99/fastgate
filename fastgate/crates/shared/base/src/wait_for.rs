//! What a run waits for before it starts, and what one of its targets waits for inside it: one word
//! for each, as the reports and the store keep it, and one text for a person.

/// One thing that is waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitFor {
    Memory,
    Threads,
    Lock,
    Slot,
    /// That no other run holds anything, because it runs alone.
    Alone,
    /// An older waiter, or a run that runs alone.
    InLine,
    Disk,
    /// One of the build folders that the project's checkouts share.
    Lane,
    /// The build of another run, or of another target of its run, in the same folder.
    Build,
    /// Its own run, which prepares its first targets.
    Setup,
    /// The target before it, in a run that runs one after another.
    Serial,
    /// One of the copies that a kept service allows.
    Copies,
}

impl WaitFor {
    /// What the word of a report or of the store means. The queue has several words for memory, for
    /// threads and for the disk, each with its own numbers. `None`: the word says nothing to a
    /// person, or a newer fastgate made it.
    pub fn of(word: &str) -> Option<Self> {
        Some(match word {
            "memory" | "floor" | "cgroup" | "share-memory" | "pressure" => Self::Memory,
            "threads" | "share-threads" | "narrow" => Self::Threads,
            "lock" => Self::Lock,
            "slot" => Self::Slot,
            "runs-alone" => Self::Alone,
            "behind-lock" | "behind-starved" | "behind-alone" => Self::InLine,
            "disk-floor" | "disk-impossible" | "disk-unknown" | "disk-paths" => Self::Disk,
            "lane" => Self::Lane,
            "builds" => Self::Build,
            "setup" => Self::Setup,
            "serial" => Self::Serial,
            "copies" => Self::Copies,
            _ => return None,
        })
    }

    /// The word a target's report has for it.
    pub fn word(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Threads => "threads",
            Self::Lock => "lock",
            Self::Slot => "slot",
            Self::Alone => "runs-alone",
            Self::InLine => "behind-starved",
            Self::Disk => "disk-floor",
            Self::Lane => "lane",
            Self::Build => "builds",
            Self::Setup => "setup",
            Self::Serial => "serial",
            Self::Copies => "copies",
        }
    }

    /// To say after a time: `18s for memory`.
    pub fn text(self) -> &'static str {
        match self {
            Self::Memory => "for memory",
            Self::Threads => "for threads",
            Self::Lock => "for a lock",
            Self::Slot => "for a slot",
            Self::Alone => "to run alone",
            Self::InLine => "in line",
            Self::Disk => "for disk",
            Self::Lane => "for a build folder",
            Self::Build => "for a build",
            Self::Setup => "for the run to get ready",
            Self::Serial => "for the target before it",
            Self::Copies => "for a copy of a service",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_means_what_it_was_written_for() {
        use WaitFor::*;
        let all = [
            Memory, Threads, Lock, Slot, Alone, InLine, Disk, Lane, Build, Setup, Serial, Copies,
        ];
        for one in all {
            assert_eq!(WaitFor::of(one.word()), Some(one));
        }
        let mut texts = all.map(WaitFor::text);
        texts.sort_unstable();
        assert!(texts.windows(2).all(|two| two[0] != two[1]), "{texts:?}");
        assert_eq!(WaitFor::of("stalled"), None);
    }
}
