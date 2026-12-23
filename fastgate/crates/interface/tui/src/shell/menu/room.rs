//! What a menu of some height has room for besides its entries: the headings, the blank lines
//! between the groups, and the foot.

use super::{GROUPS, here, machine};
use ratatui::layout::Rect;

/// What stands at the foot of the menu, under the entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Foot {
    /// The machine with its bars, then the folder and the project switch.
    Tall,
    /// The machine's numbers alone, then the folder and the switch.
    Short,
    /// The folder and the switch.
    Here,
    Nothing,
}

impl Foot {
    /// The one that says the most first.
    const ALL: [Foot; 4] = [Self::Tall, Self::Short, Self::Here, Self::Nothing];

    /// Its rows, with the blank line that parts it from the entries.
    pub(super) fn rows(self) -> u16 {
        match self {
            Self::Tall => 1 + machine::TALL + here::ROWS,
            Self::Short => 1 + machine::SHORT + here::ROWS,
            Self::Here => here::ROWS,
            Self::Nothing => 0,
        }
    }
}

/// What the menu has room for besides its entries.
pub(super) struct Room {
    /// Whether the headings stand over their groups: all of them or none.
    pub(super) headed: bool,
    /// The groups with a blank line above them.
    pub(super) gaps: [bool; GROUPS.len()],
    pub(super) foot: Foot,
}

/// What a menu of this height has room for, worked out from its groups. The entries come first. A
/// shorter menu gives up the machine's bars, then the blank lines, then the machine, then the
/// folder with its switch, and the headings last. Rows that are left over become blank lines.
pub(super) fn room(inner: Rect) -> Room {
    let count = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    let entries = count(GROUPS.iter().map(|(_, group)| group.len()).sum());
    let heads = count(GROUPS.iter().filter(|(head, _)| head.is_some()).count());
    let free = inner.height.saturating_sub(entries);
    let headed = free >= heads;
    let free = free - if headed { heads } else { 0 };
    let needs = |foot: Foot| match foot {
        // The bars stand only beside every blank line.
        Foot::Tall => foot.rows() + count(GROUPS.len() - 1),
        _ => foot.rows(),
    };
    let fits = |foot: &Foot| needs(*foot) <= free;
    let foot = Foot::ALL.into_iter().find(fits).unwrap_or(Foot::Nothing);
    // A heading already parts its group from the one above, so a group without one is first.
    let (headed_groups, bare): (Vec<usize>, Vec<usize>) =
        (1..GROUPS.len()).partition(|n| GROUPS[*n].0.is_some());
    let mut gaps = [false; GROUPS.len()];
    let left = usize::from(free - foot.rows());
    for n in bare.into_iter().chain(headed_groups).take(left) {
        gaps[n] = true;
    }
    Room { headed, gaps, foot }
}
