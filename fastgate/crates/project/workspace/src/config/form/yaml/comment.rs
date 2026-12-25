//! The comment of one setting.

/// The comment of one setting, without the `#`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Comment {
    pub above: Vec<String>,
    pub beside: Option<String>,
}

impl Comment {
    pub fn is_empty(&self) -> bool {
        self.above.is_empty() && self.beside.is_none()
    }

    /// Adds the comment of another setting that went into the same one.
    pub fn join(&mut self, other: Self) {
        for line in other.above {
            if !self.above.contains(&line) {
                self.above.push(line);
            }
        }
        match (&self.beside, other.beside) {
            (None, beside) => self.beside = beside,
            (Some(own), Some(beside)) if *own != beside => self.above.push(beside),
            _ => {}
        }
    }

    /// Every line, for a setting that is split or moved and has no line of its own.
    pub fn all_above(mut self) -> Self {
        self.above.extend(self.beside.take());
        self
    }
}

impl From<Option<String>> for Comment {
    fn from(beside: Option<String>) -> Self {
        Self {
            above: Vec::new(),
            beside,
        }
    }
}
