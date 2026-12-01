//! Writing a run's lines: with their colours as terminal escapes, as plain text, or as a board
//! redrawn in place. The board moves the cursor up over its own rows and writes over them, with
//! no raw mode and no question to the terminal, so Ctrl-C still reaches the run as a signal.

use ratatui::backend::IntoCrossterm;
use ratatui::crossterm::{
    cursor::MoveToPreviousLine,
    queue,
    style::{ContentStyle, StyledContent},
    terminal::{Clear, ClearType},
};
use ratatui::text::Line;
use std::fmt::Write as _;
use std::io::{self, Write};

/// The lines with their colours as terminal escapes, each ended by a newline.
pub fn ansi(lines: &[Line<'_>]) -> String {
    let mut out = String::new();
    for line in lines {
        styled(&mut out, line);
        out.push('\n');
    }
    out
}

/// The same lines without colour: for `NO_COLOR`, a dumb terminal and the committed screens.
pub fn plain(lines: &[Line<'_>]) -> String {
    let mut out = String::new();
    for line in lines {
        for span in &line.spans {
            out.push_str(&span.content);
        }
        out.push('\n');
    }
    out
}

fn styled(out: &mut String, line: &Line<'_>) {
    for span in &line.spans {
        let style: ContentStyle = line.style.patch(span.style).into_crossterm();
        if style == ContentStyle::default() {
            out.push_str(&span.content);
        } else {
            let _ = write!(out, "{}", StyledContent::new(style, span.content.as_ref()));
        }
    }
}

/// A board drawn at the bottom of the terminal's normal screen, under the lines that stay.
pub struct Painter<W: Write> {
    out: W,
    /// The width of each line of the board now on screen, so the next draw knows how many rows
    /// to go back over.
    drawn: Vec<usize>,
}

impl<W: Write> Painter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            drawn: Vec::new(),
        }
    }

    /// Prints `lines` where the board was; they stay, and the next draw puts the board under them.
    pub fn above(&mut self, lines: &[Line<'_>], width: u16) -> io::Result<()> {
        self.back(width)?;
        for line in lines {
            self.line(line)?;
        }
        queue!(self.out, Clear(ClearType::FromCursorDown))?;
        self.out.flush()
    }

    /// Draws the board over the last one.
    pub fn draw(&mut self, lines: &[Line<'_>], width: u16) -> io::Result<()> {
        self.back(width)?;
        for line in lines {
            self.line(line)?;
            self.drawn.push(line.width());
        }
        queue!(self.out, Clear(ClearType::FromCursorDown))?;
        self.out.flush()
    }

    /// Takes the board away and leaves the cursor where its first row was.
    pub fn clear(&mut self, width: u16) -> io::Result<()> {
        self.back(width)?;
        queue!(self.out, Clear(ClearType::FromCursorDown))?;
        self.out.flush()
    }

    /// Moves to the board's first row. Each line was drawn narrower than the terminal, but one
    /// the terminal has since narrowed under wrapped onto more rows.
    fn back(&mut self, width: u16) -> io::Result<()> {
        let width = usize::from(width.max(1));
        let rows: usize = self.drawn.drain(..).map(|w| w.max(1).div_ceil(width)).sum();
        if rows > 0 {
            let rows = u16::try_from(rows).unwrap_or(u16::MAX);
            queue!(self.out, MoveToPreviousLine(rows))?;
        }
        Ok(())
    }

    fn line(&mut self, line: &Line<'_>) -> io::Result<()> {
        let mut text = String::new();
        styled(&mut text, line);
        self.out.write_all(text.as_bytes())?;
        queue!(self.out, Clear(ClearType::UntilNewLine))?;
        self.out.write_all(b"\n")
    }

    #[cfg(test)]
    pub(super) fn into_inner(self) -> W {
        self.out
    }
}
