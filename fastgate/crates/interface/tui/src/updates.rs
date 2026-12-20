//! What the program says of a newer fastgate, and how far the view is with it: the Updates rows
//! of Global and the head bar read this.

/// The version in use and the newest one known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Updates {
    /// The version in use.
    pub have: String,
    /// A newer release this system can install. `None` when none is known.
    pub newer: Option<String>,
    /// Why this copy cannot be updated from here, such as a development build.
    pub cannot: Option<String>,
}

impl Updates {
    /// The version an install would put in place.
    fn offer(&self) -> Option<&str> {
        self.newer.as_deref().filter(|_| self.cannot.is_none())
    }
}

/// A newer fastgate in this program's place, which the view does not run yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPlace {
    /// The version the view runs.
    pub have: String,
    /// The version in its place.
    pub version: String,
}

/// Whether the view starts the program in its place in its own stead, in the same terminal.
const RESTARTS: bool = fastgate_base::own_program::RESTARTS;

/// What the program is asked to do. Each may go over the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Errand {
    /// What is known, with a look of its own when a day has passed.
    Read,
    /// A look now.
    Look,
    Install,
}

/// How far the view is. At most one errand is under way.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Upgrade {
    #[default]
    NotAsked,
    /// What is known is being read.
    Asked,
    Known(Updates),
    /// A look is under way. What was known before it stays.
    Looking(Updates),
    /// This version is being put in place.
    Installing {
        known: Updates,
        version: String,
    },
    /// This version is in place, and the view still runs the one before.
    Installed {
        have: String,
        version: String,
    },
}

/// What the person asked for or the program answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpgradeMove {
    Ask,
    Told(Updates),
    Look,
    Looked(Result<Updates, String>),
    Install,
    Installed(Result<String, String>),
    /// The program's file was replaced since the view started, by a newer fastgate.
    Replaced(InPlace),
}

impl Upgrade {
    /// The one way from a state to another. `false`: the move does not fit the state, which
    /// stays as it is.
    pub(crate) fn advance(&mut self, step: UpgradeMove) -> bool {
        let next = match (&*self, step) {
            (Self::NotAsked, UpgradeMove::Ask) => Self::Asked,
            (Self::Asked, UpgradeMove::Told(told)) => Self::Known(told),
            (Self::Known(known), UpgradeMove::Look) => Self::Looking(known.clone()),
            (Self::Looking(_), UpgradeMove::Looked(Ok(found))) => Self::Known(found),
            (Self::Looking(known), UpgradeMove::Looked(Err(_)))
            | (Self::Installing { known, .. }, UpgradeMove::Installed(Err(_))) => {
                Self::Known(known.clone())
            }
            (Self::Known(known), UpgradeMove::Install) => {
                let Some(version) = known.offer().map(str::to_owned) else {
                    return false;
                };
                let known = known.clone();
                Self::Installing { known, version }
            }
            (Self::Installing { known, .. }, UpgradeMove::Installed(Ok(version))) => {
                let have = known.have.clone();
                Self::Installed { have, version }
            }
            // The install's own answer comes, and says what is in place then.
            (Self::Installing { .. }, UpgradeMove::Replaced(_)) => return false,
            (Self::Installed { version, .. }, UpgradeMove::Replaced(found))
                if *version == found.version =>
            {
                return false;
            }
            (_, UpgradeMove::Replaced(InPlace { have, version })) => {
                Self::Installed { have, version }
            }
            _ => return false,
        };
        *self = next;
        true
    }

    /// What the program last said. `None` before its first answer and after an install.
    pub(crate) fn known(&self) -> Option<&Updates> {
        match self {
            Self::NotAsked | Self::Asked | Self::Installed { .. } => None,
            Self::Known(known) | Self::Looking(known) | Self::Installing { known, .. } => {
                Some(known)
            }
        }
    }

    /// The newer version that is out and not in place yet.
    pub(crate) fn newer(&self) -> Option<&str> {
        self.known()?.newer.as_deref()
    }

    /// The version an install would put in place now.
    pub(crate) fn offer(&self) -> Option<&str> {
        match self {
            Self::Known(known) => known.offer(),
            _ => None,
        }
    }

    /// Whether the person may restart the view into the version in its place now, or why not.
    pub(crate) fn restart(&self) -> Result<(), String> {
        match self {
            Self::Installed { .. } if RESTARTS => Ok(()),
            Self::Installed { version, .. } => Err(in_place(version)),
            _ => Err(
                "No newer fastgate is in this one's place, so the view does not restart."
                    .to_owned(),
            ),
        }
    }

    /// What the view says while it runs an older version than the one in its place.
    pub(crate) fn waiting(&self) -> Option<String> {
        match self {
            Self::Installed { version, .. } => Some(in_place(version)),
            _ => None,
        }
    }

    /// Why a look or an install does not start now, as a person reads it.
    pub(crate) fn refusal(&self) -> String {
        match self {
            Self::NotAsked | Self::Asked | Self::Looking(_) => {
                "fastgate is already looking for a newer version.".to_owned()
            }
            Self::Installing { version, .. } => {
                format!("fastgate {version} is already being installed.")
            }
            Self::Installed { version, .. } => in_place(version),
            Self::Known(known) => match &known.cannot {
                Some(why) => cannot(why),
                None => format!(
                    "No newer fastgate is known. You have {}. Check for updates now looks for one.",
                    known.have
                ),
            },
        }
    }
}

/// What a look found.
pub(crate) fn found(updates: &Updates) -> String {
    let have = &updates.have;
    let said = match &updates.newer {
        Some(version) => format!("fastgate {version} is out. You have {have}."),
        None => format!("No newer fastgate was found. You have {have}."),
    };
    match (&updates.cannot, &updates.newer) {
        (Some(why), _) => format!("{said} {}", cannot(why)),
        (None, Some(_)) => format!("{said} Install update puts it in place."),
        (None, None) => said,
    }
}

/// What to do once a version is in place.
pub(crate) fn in_place(version: &str) -> String {
    match RESTARTS {
        true => format!("fastgate {version} is installed; press R to restart."),
        false => format!("fastgate {version} is installed; quit and open the view again."),
    }
}

fn cannot(why: &str) -> String {
    format!(
        "fastgate cannot update this copy: {}.",
        why.trim_end_matches('.')
    )
}

#[cfg(test)]
mod tests;
