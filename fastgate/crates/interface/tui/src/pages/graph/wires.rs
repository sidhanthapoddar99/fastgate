//! The lines that join a script to what needs it. Each script has one upright line; what needs
//! it is joined to that by a level one. A level line that only passes an upright one is broken
//! there, so that no two lines look joined that are not.

/// How a line is drawn. The heavy one is of what set the end of the run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Weight {
    #[default]
    None,
    Light,
    Heavy,
}

impl Weight {
    pub(super) fn of(heavy: bool) -> Self {
        if heavy { Self::Heavy } else { Self::Light }
    }

    /// A level piece of it.
    pub(super) fn level(self) -> &'static str {
        match self {
            Self::None => " ",
            Self::Light => "─",
            Self::Heavy => "━",
        }
    }
}

/// What leaves a cell on each side.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Cell {
    pub(super) up: Weight,
    pub(super) down: Weight,
    pub(super) left: Weight,
    pub(super) right: Weight,
}

/// Every way in which light and heavy lines meet in a cell: by what goes up, then down, then
/// left, then right, each none, light or heavy.
const SIGNS: [&str; 3] = [
    " ╶╺╴─╼╸╾━╷┌┍┐┬┮┑┭┯╻┎┏┒┰┲┓┱┳",
    "╵└┕┘┴┶┙┵┷│├┝┤┼┾┥┽┿╽┟┢┧╁╆┪╅╈",
    "╹┖┗┚┸┺┛┹┻╿┞┡┦╀╄┩╃╇┃┠┣┨╂╊┫╉╋",
];

impl Cell {
    pub(super) fn sign(self) -> char {
        let at = (self.down as usize * 3 + self.left as usize) * 3 + self.right as usize;
        SIGNS[self.up as usize].chars().nth(at).unwrap_or(' ')
    }

    /// Whether an upright line goes through it.
    fn is_passed(self) -> bool {
        self.up != Weight::None || self.down != Weight::None
    }

    pub(super) fn heavy(self) -> bool {
        [self.up, self.down, self.left, self.right].contains(&Weight::Heavy)
    }
}

/// The lines between the column of the scripts and the rest, a row for each row of the picture.
pub(super) struct Wires {
    rows: Vec<Vec<Cell>>,
    /// What leads into each row from its script, and out of it to what stands there.
    ends: Vec<(Weight, Weight)>,
}

/// Cells between two upright lines.
const APART: usize = 2;

/// The cells that the lines of so many scripts take.
pub(super) fn width(scripts: usize) -> usize {
    (scripts * APART).saturating_sub(1)
}

impl Wires {
    pub(super) fn new(rows: usize, scripts: usize) -> Self {
        Self {
            rows: vec![vec![Cell::default(); width(scripts)]; rows],
            ends: vec![Default::default(); rows],
        }
    }

    fn width(&self) -> usize {
        self.rows.first().map_or(0, Vec::len)
    }

    /// The upright line of a script. That of the first script stands furthest right, so that the
    /// rows of the later ones do not cross it.
    fn place(&self, script: usize) -> usize {
        self.width().saturating_sub(1 + script * APART)
    }

    /// The upright line of the script in row `from` past everything that needs it, in the rows
    /// `to`. `heavy`: the row of what it let set the end of the run. All of them are drawn before
    /// any level line, which breaks where it passes one.
    pub(super) fn upright(
        &mut self,
        (script, from): (usize, usize),
        to: &[usize],
        heavy: Option<usize>,
    ) {
        let x = self.place(script);
        let (first, last) = to
            .iter()
            .fold((from, from), |(a, b), row| (a.min(*row), b.max(*row)));
        for row in first..last {
            // The heavy piece goes from the script's row to the row of the end alone.
            let on = heavy.is_some_and(|end| (from.min(end)..from.max(end)).contains(&row));
            self.rows[row][x].down = Weight::of(on);
            self.rows[row + 1][x].up = Weight::of(on);
        }
    }

    /// The level line in `row` from the script itself to its upright one.
    pub(super) fn own(&mut self, script: usize, row: usize, heavy: bool) {
        let (x, weight) = (self.place(script), Weight::of(heavy));
        for cell in &mut self.rows[row][..x] {
            if !cell.is_passed() {
                (cell.left, cell.right) = (weight, weight);
            }
        }
        self.rows[row][x].left = weight;
        self.ends[row].0 = weight;
    }

    /// The level line in `row` to what needs these scripts, from the furthest of them on.
    /// `heavy`: the script that let it start.
    pub(super) fn lead(&mut self, row: usize, scripts: &[usize], heavy: Option<usize>) {
        let joined: Vec<usize> = scripts.iter().map(|script| self.place(*script)).collect();
        let Some(first) = joined.iter().min().copied() else {
            return;
        };
        let heavy = heavy.map(|script| self.place(script));
        for x in first..self.width() {
            let right = Weight::of(heavy.is_some_and(|from| x >= from));
            let left = match x {
                _ if x == first => Weight::None,
                _ => Weight::of(heavy.is_some_and(|from| x > from)),
            };
            let cell = &mut self.rows[row][x];
            if cell.is_passed() && !joined.contains(&x) {
                continue;
            }
            cell.right = cell.right.max(right);
            cell.left = cell.left.max(left);
        }
        self.ends[row].1 = Weight::of(heavy.is_some());
    }

    pub(super) fn row(&self, row: usize) -> (&[Cell], (Weight, Weight)) {
        (&self.rows[row], self.ends[row])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(wires: &Wires) -> Vec<String> {
        let row = |row: &Vec<Cell>| row.iter().map(|cell| cell.sign()).collect();
        wires.rows.iter().map(row).collect()
    }

    #[test]
    fn a_line_joins_only_what_needs_the_script_and_breaks_where_it_passes_another() {
        // Script 0 in row 0 for rows 0, 1 and 3; script 1 in row 1 for rows 1 and 2.
        let mut wires = Wires::new(4, 2);
        wires.upright((0, 0), &[0, 1, 3], None);
        wires.upright((1, 1), &[1, 2], None);
        wires.own(0, 0, false);
        wires.own(1, 1, false);
        for (row, scripts) in [(0, vec![0]), (1, vec![0, 1]), (2, vec![1]), (3, vec![0])] {
            wires.lead(row, &scripts, None);
        }
        assert_eq!(text(&wires), ["──┬", "┬─┼", "└─│", "  └"]);
        let ends = |row| wires.row(row).1;
        assert_eq!(ends(1), (Weight::Light, Weight::Light));
        assert_eq!(
            ends(2),
            (Weight::None, Weight::Light),
            "past the broken one too"
        );
    }

    #[test]
    fn the_line_to_the_end_is_heavy_and_no_other_is() {
        let mut wires = Wires::new(3, 1);
        wires.upright((0, 0), &[0, 1, 2], Some(1));
        wires.own(0, 0, true);
        wires.lead(0, &[0], None);
        wires.lead(1, &[0], Some(0));
        wires.lead(2, &[0], None);
        assert_eq!(text(&wires), ["┱", "┡", "└"]);
        assert_eq!(wires.row(1).1, (Weight::None, Weight::Heavy));
    }

    #[test]
    fn a_script_below_what_needs_it_is_joined_upwards() {
        let mut wires = Wires::new(2, 1);
        wires.upright((0, 1), &[0], None);
        wires.own(0, 1, false);
        wires.lead(0, &[0], None);
        assert_eq!(text(&wires), ["┌", "┘"]);
    }

    #[test]
    fn every_meeting_has_its_own_sign() {
        let all: Vec<char> = SIGNS.iter().flat_map(|row| row.chars()).collect();
        let set: std::collections::BTreeSet<&char> = all.iter().collect();
        assert_eq!((all.len(), set.len()), (81, 81));
    }
}
