//! The names of the themes.

/// The themes on offer, in the order Enter steps through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Violet,
    Blue,
    Green,
    Dark,
    Grey,
    Onyx,
    Abyss,
    Ember,
    Terminal,
}

impl Scheme {
    pub const ALL: [Scheme; 9] = [
        Self::Violet,
        Self::Blue,
        Self::Green,
        Self::Dark,
        Self::Grey,
        Self::Onyx,
        Self::Abyss,
        Self::Ember,
        Self::Terminal,
    ];

    /// The name the view's settings and `fastgate tui theme` use.
    pub fn name(self) -> &'static str {
        match self {
            Self::Violet => "violet",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Dark => "dark",
            Self::Grey => "grey",
            Self::Onyx => "onyx",
            Self::Abyss => "abyss",
            Self::Ember => "ember",
            Self::Terminal => "terminal",
        }
    }

    /// What it looks like, in a few words.
    pub fn blurb(self) -> &'static str {
        match self {
            Self::Violet => "violet on blue-black",
            Self::Blue => "blue on navy",
            Self::Green => "green on dark teal",
            Self::Dark => "amber on true black",
            Self::Grey => "greyscale, no colour at all",
            Self::Onyx => "silver on pure black",
            Self::Abyss => "cyan on pure black",
            Self::Ember => "orange on pure black",
            Self::Terminal => "your terminal's own 16 colours",
        }
    }

    /// The theme with this exact name.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name.trim())
    }

    /// The one after it, and the first after the last.
    pub(crate) fn next(self) -> Self {
        let at = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[(at + 1) % Self::ALL.len()]
    }
}
