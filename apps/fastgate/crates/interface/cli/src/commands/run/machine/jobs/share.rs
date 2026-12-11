//! A target's share of the lease's width, from funding to its return. The width goes back to the
//! lease only once the target's processes are shown retired; a target whose retirement could not
//! be shown keeps its width for the rest of the run, so no new target starts on top of a tree that
//! may still run. A target whose threads fund another target's build keeps its width after it
//! retires, until no such build can still count it: for a group's one build, until every member
//! of the pool has retired; for an output folder's builds, as its ledger says.

/// Where one target's share of the width is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TargetShare {
    /// Ready to run, holding no width.
    Ready,
    /// Given `width` threads, its worker not yet started.
    Funded { width: u32 },
    /// Its worker runs on `width` threads.
    Started { width: u32 },
    /// Its worker exited; whether its processes are gone is not yet known.
    Exited { width: u32 },
    /// Its processes are shown gone; the width is about to go back.
    Retired { width: u32 },
    /// Its processes are shown gone, but its width funds a build another target may still run,
    /// so it stays held until no such build can count it.
    Pooled { width: u32 },
    /// The width went back to the lease.
    Returned,
    /// Its processes could not be shown gone, so it keeps its width.
    Stranded { width: u32, why: String },
}

/// One thing that happens to a share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ShareMove {
    Fund(u32),
    /// The worker could not be started, so nothing ran on the width.
    Unlaunched,
    Start,
    Exit,
    Retire,
    /// A retired member keeps funding a build another target may run.
    Pool,
    Strand(String),
    Return,
}

/// A move the share does not allow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Illegal {
    from: &'static str,
    event: &'static str,
}

impl std::fmt::Display for Illegal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "a target share at {} cannot take {}",
            self.from, self.event
        )
    }
}

impl TargetShare {
    /// The width this share holds against the lease: every share but a ready or returned one.
    pub(super) fn held(&self) -> Option<u32> {
        match self {
            Self::Ready | Self::Returned => None,
            Self::Funded { width }
            | Self::Started { width }
            | Self::Exited { width }
            | Self::Retired { width }
            | Self::Pooled { width }
            | Self::Stranded { width, .. } => Some(*width),
        }
    }

    /// Why the share kept its width, when it did.
    pub(super) fn stranded(&self) -> Option<&str> {
        match self {
            Self::Stranded { why, .. } => Some(why),
            _ => None,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Funded { .. } => "funded",
            Self::Started { .. } => "started",
            Self::Exited { .. } => "exited",
            Self::Retired { .. } => "retired",
            Self::Pooled { .. } => "pooled",
            Self::Returned => "returned",
            Self::Stranded { .. } => "stranded",
        }
    }

    /// The share after `step`, when it allows it.
    pub(super) fn advance(self, step: ShareMove) -> Result<Self, Illegal> {
        let illegal = Illegal {
            from: self.name(),
            event: step.name(),
        };
        Ok(match (self, step) {
            (Self::Ready, ShareMove::Fund(width)) => Self::Funded { width },
            (Self::Funded { .. }, ShareMove::Unlaunched) => Self::Returned,
            (Self::Funded { width }, ShareMove::Start) => Self::Started { width },
            (Self::Started { width }, ShareMove::Exit) => Self::Exited { width },
            (Self::Exited { width }, ShareMove::Retire) => Self::Retired { width },
            (Self::Exited { width }, ShareMove::Strand(why)) => Self::Stranded { width, why },
            (Self::Retired { .. } | Self::Pooled { .. }, ShareMove::Return) => Self::Returned,
            (Self::Retired { width }, ShareMove::Pool) => Self::Pooled { width },
            _ => return Err(illegal),
        })
    }
}

impl ShareMove {
    fn name(&self) -> &'static str {
        match self {
            Self::Fund(_) => "fund",
            Self::Unlaunched => "unlaunched",
            Self::Start => "start",
            Self::Exit => "exit",
            Self::Retire => "retire",
            Self::Pool => "pool",
            Self::Strand(_) => "strand",
            Self::Return => "return",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ShareMove, TargetShare};

    fn shares() -> [TargetShare; 8] {
        [
            TargetShare::Ready,
            TargetShare::Funded { width: 2 },
            TargetShare::Started { width: 2 },
            TargetShare::Exited { width: 2 },
            TargetShare::Retired { width: 2 },
            TargetShare::Pooled { width: 2 },
            TargetShare::Returned,
            TargetShare::Stranded {
                width: 2,
                why: "unproved".into(),
            },
        ]
    }

    fn moves() -> [ShareMove; 8] {
        [
            ShareMove::Fund(2),
            ShareMove::Unlaunched,
            ShareMove::Start,
            ShareMove::Exit,
            ShareMove::Retire,
            ShareMove::Pool,
            ShareMove::Strand("unproved".into()),
            ShareMove::Return,
        ]
    }

    /// The whole table: every share against every move, and where each legal one leads.
    #[test]
    fn every_move_is_allowed_exactly_where_the_table_says() {
        let stranded = || TargetShare::Stranded {
            width: 2,
            why: "unproved".into(),
        };
        let funded = Some(TargetShare::Funded { width: 2 });
        let started = Some(TargetShare::Started { width: 2 });
        let exited = Some(TargetShare::Exited { width: 2 });
        let retired = Some(TargetShare::Retired { width: 2 });
        let pooled = Some(TargetShare::Pooled { width: 2 });
        let returned = Some(TargetShare::Returned);
        #[rustfmt::skip]
        let table: [[Option<TargetShare>; 8]; 8] = [
            //             fund     unlaunched        start    exit    retire   pool    strand            return
            /* ready */    [funded, None,             None,    None,   None,    None,   None,             None],
            /* funded */   [None,   returned.clone(), started, None,   None,    None,   None,             None],
            /* started */  [None,   None,             None,    exited, None,    None,   None,             None],
            /* exited */   [None,   None,             None,    None,   retired, None,   Some(stranded()), None],
            /* retired */  [None,   None,             None,    None,   None,    pooled, None,             returned.clone()],
            /* pooled */   [None,   None,             None,    None,   None,    None,   None,             returned],
            /* returned */ [None,   None,             None,    None,   None,    None,   None,             None],
            /* stranded */ [None,   None,             None,    None,   None,    None,   None,             None],
        ];
        for (share, row) in shares().into_iter().zip(table) {
            for (step, expected) in moves().into_iter().zip(row) {
                let label = format!("{share:?} + {step:?}");
                match (share.clone().advance(step), expected) {
                    (Ok(after), Some(expected)) => assert_eq!(after, expected, "{label}"),
                    (Err(_), None) => {}
                    (got, expected) => panic!("{label}: got {got:?}, expected {expected:?}"),
                }
            }
        }
    }

    /// Only a returned share gives its width back; a stranded one keeps it for good.
    #[test]
    fn width_returns_only_after_retirement() {
        let held: Vec<_> = shares().iter().map(TargetShare::held).collect();
        assert_eq!(
            held,
            [
                None,
                Some(2),
                Some(2),
                Some(2),
                Some(2),
                Some(2),
                None,
                Some(2)
            ]
        );
        let kept = TargetShare::Ready
            .advance(ShareMove::Fund(3))
            .and_then(|s| s.advance(ShareMove::Start))
            .and_then(|s| s.advance(ShareMove::Exit))
            .and_then(|s| s.advance(ShareMove::Strand("unproved".into())))
            .expect("legal");
        assert_eq!(kept.held(), Some(3));
        assert_eq!(kept.stranded(), Some("unproved"));
        assert!(kept.advance(ShareMove::Return).is_err());
    }
}
