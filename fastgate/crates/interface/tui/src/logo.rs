//! The logo as terminal text: one drawing, scaled to the terminal it is shown in.

/// The bird as a raw PBM picture, where a set bit is a drawn dot. It is `assets/logo-light.svg`
/// trimmed to its edges, 240 dots wide.
const PICTURE: &[u8] = include_bytes!("logo/eagle.pbm");
/// The drawing's columns: wider hides the words under it, narrower is no longer a bird.
const WIDEST: usize = 56;
const NARROWEST: usize = 16;
/// Rows left free for the text under the drawing.
const WORDS: usize = 8;
/// The share of a dot's area, in percent, that must be drawn for the dot to show.
const FILLED: usize = 45;

/// What the terminal says about itself, as far as the drawing needs it.
pub struct Terminal<'a> {
    pub columns: u16,
    pub rows: u16,
    /// `TERM`, or empty.
    pub term: &'a str,
    /// The locale that names the character set, or empty when none is set.
    pub locale: &'a str,
}

impl Terminal<'_> {
    /// Whether the terminal shows Braille dots: not the kernel's console, whose font has none, and
    /// not under a locale that names another character set than UTF-8.
    fn shows_dots(&self) -> bool {
        let locale = self.locale.to_ascii_lowercase();
        !matches!(self.term, "dumb" | "linux")
            && (locale.is_empty() || locale.contains("utf-8") || locale.contains("utf8"))
    }
}

/// The drawing as large as the terminal allows, or `None` where it cannot be shown well.
pub fn drawn(terminal: &Terminal) -> Option<String> {
    let columns = usize::from(terminal.columns).saturating_sub(1);
    let rows = usize::from(terminal.rows).saturating_sub(WORDS);
    terminal.fitted(columns, rows)
}

impl Terminal<'_> {
    /// The drawing as large as fits in `columns` by `rows`, or `None` where it cannot be shown well.
    pub fn fitted(&self, columns: usize, rows: usize) -> Option<String> {
        let picture = Picture::read(PICTURE)?;
        (NARROWEST..=columns.min(WIDEST))
            .rev()
            .find(|&columns| picture.rows(columns) <= rows)
            .filter(|_| self.shows_dots())
            .map(|columns| picture.draw(columns))
    }
}

struct Picture<'a> {
    width: usize,
    height: usize,
    bits: &'a [u8],
}

impl<'a> Picture<'a> {
    fn read(file: &'a [u8]) -> Option<Self> {
        let mut parts = file.splitn(3, |&b| b == b'\n');
        let (magic, size, bits) = (parts.next()?, parts.next()?, parts.next()?);
        let (width, height) = std::str::from_utf8(size).ok()?.split_once(' ')?;
        let (width, height) = (width.parse().ok()?, height.parse().ok()?);
        let whole = magic == b"P4" && bits.len() == usize::div_ceil(width, 8) * height;
        whole.then_some(Self {
            width,
            height,
            bits,
        })
    }

    /// The text rows a drawing of this many columns takes. A character holds 2 by 4 dots.
    fn rows(&self, columns: usize) -> usize {
        self.dots_high(columns).div_ceil(4)
    }

    fn dots_high(&self, columns: usize) -> usize {
        (columns * 2 * self.height).div_ceil(self.width)
    }

    fn set(&self, x: usize, y: usize) -> bool {
        self.bits[y * self.width.div_ceil(8) + x / 8] & (0x80 >> (x % 8)) != 0
    }

    fn draw(&self, columns: usize) -> String {
        let (wide, high) = (columns * 2, self.dots_high(columns));
        let dot = |x: usize, y: usize| {
            if y >= high {
                return false;
            }
            let across = x * self.width / wide..(x + 1) * self.width / wide;
            let down = y * self.height / high..(y + 1) * self.height / high;
            let area = across.len() * down.len();
            let filled = down
                .flat_map(|y| across.clone().map(move |x| (x, y)))
                .filter(|&(x, y)| self.set(x, y))
                .count();
            filled * 100 > area * FILLED
        };
        let mut out = String::new();
        for row in 0..self.rows(columns) {
            let line: String = (0..columns)
                .map(|column| character(|x, y| dot(column * 2 + x, row * 4 + y)))
                .collect();
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

/// The Braille character with these dots, or a space for none, so a line's end can be trimmed.
fn character(dot: impl Fn(usize, usize) -> bool) -> char {
    const BITS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
    let mut bits = 0;
    for (y, row) in BITS.iter().enumerate() {
        for (x, bit) in row.iter().enumerate() {
            if dot(x, y) {
                bits |= bit;
            }
        }
    }
    match bits {
        0 => ' ',
        _ => char::from_u32(0x2800 + bits).unwrap_or(' '),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(columns: u16, rows: u16) -> Option<String> {
        drawn(&Terminal {
            columns,
            rows,
            term: "xterm-256color",
            locale: "en_GB.UTF-8",
        })
    }

    #[test]
    fn it_fits_every_terminal_and_grows_with_it() {
        let mut last = 0;
        for columns in 1..=200 {
            let Some(art) = at(columns, 60) else {
                assert!(usize::from(columns) <= NARROWEST, "{columns}");
                continue;
            };
            let widest = art.lines().map(|l| l.chars().count()).max().unwrap_or(0);
            assert!(widest < usize::from(columns), "{columns}: {widest}");
            assert!(widest >= last, "{columns}: {widest} after {last}");
            last = widest;
        }
        assert!(last > WIDEST - 4, "{last}");
    }

    #[test]
    fn a_low_terminal_gets_a_smaller_one_and_a_tiny_one_gets_none() {
        for rows in 1..=60 {
            if let Some(art) = at(200, rows) {
                assert!(art.lines().count() + WORDS <= usize::from(rows), "{rows}");
            }
        }
        assert!(at(200, 24).is_some());
        assert!(at(200, 12).is_none());
    }

    #[test]
    fn a_terminal_without_the_characters_gets_none() {
        for (term, locale, shown) in [
            ("xterm", "", true),
            ("xterm", "C.utf8", true),
            ("xterm", "C", false),
            ("xterm", "de_DE.ISO-8859-1", false),
            ("linux", "en_GB.UTF-8", false),
            ("dumb", "en_GB.UTF-8", false),
        ] {
            let terminal = Terminal {
                columns: 80,
                rows: 40,
                term,
                locale,
            };
            assert_eq!(drawn(&terminal).is_some(), shown, "{term} {locale}");
        }
    }
}
