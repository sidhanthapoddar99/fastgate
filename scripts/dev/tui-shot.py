#!/usr/bin/env python3
"""Draw the live view as two SVG pictures, dark and light, for the README.

    scripts/dev/tui-shot.py --out assets/tui-now --cwd <project> --keys "sleep=3 down down"

It starts the real `fastgate tui` in a terminal of its own, presses the keys, and draws the last screen
twice: <out>-dark.svg and <out>-light.svg. Nothing is drawn that the view did not print, except for
`--hide old=new`, which replaces a private name such as the host's.

The view runs in its theme `terminal`, which paints no ground and takes the 16 colours of its terminal.
DARK and LIGHT below are those colours.
The view reads FASTGATE_HOME, so point that at a home that holds only runs you want to show.

Keys, with a space between: a letter or digit as it is, or enter, esc, tab, up, down, left, right, space,
pageup, pagedown, and sleep=<seconds>. Each picture's text is printed, so you can read it for private names.
"""

import argparse
import contextlib
import fcntl
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import sys
import termios
import time
from html import escape

CELL_W, CELL_H, FONT, PAD = 8.4, 19, 14, 18
KEYS = {"enter": "\r", "esc": "\x1b", "tab": "\t", "space": " ", "up": "\x1b[A", "down": "\x1b[B",
        "right": "\x1b[C", "left": "\x1b[D", "pageup": "\x1b[5~", "pagedown": "\x1b[6~"}
# Each a ground, the edge around it, the usual ink, and the 16 colours of a terminal.
DARK = {"bg": "#0a0a0a", "edge": "#2b2b2b", "text": "#e4e4e4", "ansi": [
    "#0a0a0a", "#f47067", "#6bcf8e", "#e5c07b", "#4c9df3", "#4c9df3", "#5cb3ff", "#a0a0a0",
    "#6e6e6e", "#f47067", "#6bcf8e", "#e5c07b", "#7ab8f7", "#9ccbfa", "#7cc4ff", "#ffffff"]}
LIGHT = {"bg": "#ffffff", "edge": "#d0d7de", "text": "#1f2328", "ansi": [
    "#1f2328", "#c21c2c", "#1a7f37", "#8a5a00", "#1f6feb", "#0a4a9c", "#3d90ee", "#6e7781",
    "#8c959f", "#cf222e", "#1a7f37", "#9a6700", "#4a94ea", "#8fc1f7", "#4a94ea", "#57606a"]}
PLAIN = {"fg": None, "bg": None, "bold": False, "dim": False, "italic": False, "under": False, "reverse": False}
ESCAPE = re.compile(r"\x1b\[([?>=]?)([\d;:]*)([ -/]*)([@-~])|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][A-Z0-9]|\x1b[=>78cM]")


class Screen:
    """The part of a terminal that ratatui uses: move, colour, print and clear."""

    def __init__(self, cols, rows):
        self.cols, self.rows = cols, rows
        self.x = self.y = 0
        self.pen = dict(PLAIN)
        self.clear()

    def clear(self):
        self.cells = [[(" ", dict(PLAIN)) for _ in range(self.cols)] for _ in range(self.rows)]

    def feed(self, text):
        """Takes what it can, and gives back an escape sequence whose end has not come yet."""
        at = 0
        while at < len(text):
            char = text[at]
            if char == "\x1b":
                found = ESCAPE.match(text, at)
                if not found:
                    if len(text) - at < 64:
                        return text[at:]
                    at += 1
                    continue
                if found.group(4):
                    self.control(*found.group(1, 2, 4))
                at = found.end()
                continue
            at += 1
            if char == "\r":
                self.x = 0
            elif char == "\n":
                self.y = min(self.y + 1, self.rows - 1)
            elif char >= " " and self.x < self.cols and self.y < self.rows:
                self.cells[self.y][self.x] = (char, dict(self.pen))
                self.x += 1
        return ""

    def control(self, private, numbers, name):
        args = [int(n) if n else 0 for n in re.split("[;:]", numbers)] if numbers else []
        first = args[0] if args else 0
        if private:
            if name == "h" and first == 1049:
                self.clear()
        elif name in "Hf":
            self.y = max(first, 1) - 1
            self.x = max(args[1] if len(args) > 1 else 1, 1) - 1
        elif name == "C":
            self.x += max(first, 1)
        elif name == "G":
            self.x = max(first, 1) - 1
        elif name == "J" and first in (2, 3):
            self.clear()
        elif name == "K":
            start, end = (self.x, self.cols) if first == 0 else (0, self.cols)
            for x in range(start, end):
                self.cells[self.y][x] = (" ", dict(self.pen))
        elif name == "m":
            self.colour(args or [0])

    def colour(self, args):
        pen, at = self.pen, 0
        flags = {1: ("bold", True), 2: ("dim", True), 3: ("italic", True), 4: ("under", True), 7: ("reverse", True),
                 23: ("italic", False), 24: ("under", False), 27: ("reverse", False)}
        while at < len(args):
            code = args[at]
            if code == 0:
                pen.update(PLAIN)
            elif code == 22:
                pen.update(bold=False, dim=False)
            elif code in flags:
                pen[flags[code][0]] = flags[code][1]
            elif code in (38, 48):
                side = "fg" if code == 38 else "bg"
                if args[at + 1] == 2:
                    pen[side] = "#%02x%02x%02x" % tuple(args[at + 2:at + 5])
                    at += 4
                else:
                    pen[side] = args[at + 2]
                    at += 2
            elif code in (39, 49):
                pen["fg" if code == 39 else "bg"] = None
            elif 30 <= code <= 37 or 90 <= code <= 97:
                pen["fg"] = code - 30 if code < 90 else code - 82
            elif 40 <= code <= 47 or 100 <= code <= 107:
                pen["bg"] = code - 40 if code < 100 else code - 92
            at += 1

    def text(self):
        return "\n".join("".join(c for c, _ in row).rstrip() for row in self.cells)


def indexed(number, palette):
    if number < 16:
        return palette["ansi"][number]
    if number >= 232:
        return "#" + "%02x" % (8 + (number - 232) * 10) * 3
    number -= 16
    steps = (0, 95, 135, 175, 215, 255)
    return "#%02x%02x%02x" % (steps[number // 36], steps[number // 6 % 6], steps[number % 6])


def look(style, palette):
    """The ink, the ground and the opacity of one cell."""
    def shade(value, default):
        return default if value is None else indexed(value, palette) if isinstance(value, int) else value
    ink, ground = shade(style["fg"], palette["text"]), shade(style["bg"], palette["bg"])
    if style["reverse"]:
        ink, ground = ground, ink
    return ink, ground, 0.6 if style["dim"] else 1


def block(char):
    """A block or line character as (x, y, width, height, opacity) within its cell, so bars have no seams."""
    code = ord(char)
    if 0x2581 <= code <= 0x2588:
        part = (code - 0x2580) / 8
        return 0, 1 - part, 1, part, 1
    if 0x2589 <= code <= 0x258F:
        return 0, 0, (0x2590 - code) / 8, 1, 1
    special = {"▀": (0, 0, 1, 0.5, 1), "▐": (0.5, 0, 0.5, 1, 1), "░": (0, 0, 1, 1, 0.3), "▒": (0, 0, 1, 1, 0.5),
               "▓": (0, 0, 1, 1, 0.72), "─": (0, 0.47, 1, 0.06, 1), "━": (0, 0.44, 1, 0.12, 1), "│": (0.45, 0, 0.1, 1, 1)}
    return special.get(char)


def svg(screen, palette, label):
    width, height = screen.cols * CELL_W + 2 * PAD, screen.rows * CELL_H + 2 * PAD
    back, marks, words, classes = [], [], [], {}

    def rect(into, x, y, w, h, fill, opacity=1):
        faded = f' opacity="{opacity}"' if opacity != 1 else ""
        into.append(f'<rect x="{x:.1f}" y="{y:.1f}" width="{w:.1f}" height="{h:.1f}" fill="{fill}"{faded}/>')

    for y, row in enumerate(screen.cells):
        top, x = PAD + y * CELL_H, 0
        while x < screen.cols:
            char, style = row[x]
            ink, ground, opacity = look(style, palette)
            end = x + 1
            while end < screen.cols and look(row[end][1], palette)[1] == ground:
                end += 1
            if ground != palette["bg"]:
                rect(back, PAD + x * CELL_W, top, (end - x) * CELL_W, CELL_H, ground)
            x = end
        x = 0
        while x < screen.cols:
            char, style = row[x]
            ink, _, opacity = look(style, palette)
            shape, end = block(char), x + 1
            if shape:
                left, up, w, h, strength = shape
                if w == 1:
                    while end < screen.cols and row[end][0] == char and look(row[end][1], palette)[0] == ink:
                        end += 1
                # A low bar starts at the bottom of its cell. Full ones keep a gap between the rows.
                gap = 3 if h == 1 and char != "│" and char != "▌" else 0
                # The last, narrower part of a bar begins a little earlier, or a thin seam shows.
                if x and left == 0 and h == 1 and row[x - 1][0] == "█":
                    left, w = -0.1, w + 0.1
                rect(marks, PAD + (x + left) * CELL_W, top + up * CELL_H + gap / 2,
                     (end - x if w == 1 else w) * CELL_W, h * CELL_H - gap, ink, round(strength * opacity, 2))
            elif char != " ":
                # A sign may come from another font with another width, so it is a text of its own.
                if char.isascii():
                    while end < screen.cols and row[end][0].isascii() and row[end][1] == style \
                            and (row[end][0] != " " or end + 1 < screen.cols and row[end + 1][0] not in " "
                                 and row[end + 1][0].isascii() and row[end + 1][1] == style):
                        end += 1
                text = "".join(c for c, _ in row[x:end])
                kind = (ink, style["bold"], style["italic"], style["under"], opacity)
                name = classes.setdefault(kind, f"c{len(classes)}")
                words.append(f'<text class="{name}" x="{PAD + x * CELL_W:.1f}" y="{top + CELL_H * 0.74:.1f}" '
                             f'textLength="{len(text) * CELL_W:.1f}">{escape(text)}</text>')
            x = end
    rules = [f"text{{font:{FONT}px ui-monospace,SFMono-Regular,Menlo,Consolas,'DejaVu Sans Mono',monospace;"
             "white-space:pre}"]
    for (ink, bold, italic, under, opacity), name in classes.items():
        rules.append(f".{name}{{fill:{ink}" + (";font-weight:700" if bold else "") + (";font-style:italic" if italic else "")
                     + (";text-decoration:underline" if under else "") + (f";opacity:{opacity}" if opacity != 1 else "") + "}")
    return "\n".join([
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width:.0f} {height:.0f}" width="{width:.0f}" '
        f'height="{height:.0f}" role="img" aria-label="{escape(label, quote=True)}">',
        f"<style>{''.join(rules)}</style>",
        f'<rect x="0.5" y="0.5" width="{width - 1:.0f}" height="{height - 1:.0f}" rx="10" fill="{palette["bg"]}" '
        f'stroke="{palette["edge"]}"/>', *back, *marks, *words, "</svg>", ""])


@contextlib.contextmanager
def terminal_theme():
    """Saves the theme `terminal` in the home, and puts back what was there."""
    path = Path(os.environ["FASTGATE_HOME"]) / "tui.toml"
    before = path.read_bytes() if path.exists() else None
    path.write_text('theme = "terminal"\n')
    try:
        yield
    finally:
        if before is None:
            path.unlink(missing_ok=True)
        else:
            path.write_bytes(before)


def play(args):
    """Runs the view in a terminal of its own, presses the keys and gives back the last screen."""
    screen = Screen(args.cols, args.rows)
    command = [args.fastgate, "tui"]
    env = {**os.environ, "TERM": "xterm-256color", "COLORTERM": "truecolor"}
    env.pop("NO_COLOR", None)
    pid, fd = pty.fork()
    if pid == 0:
        os.chdir(args.cwd)
        os.execvpe(command[0], command, env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", args.rows, args.cols, 0, 0))
    rest, pending = "", b""

    def read_for(seconds):
        nonlocal rest, pending
        until = time.monotonic() + seconds
        while (left := until - time.monotonic()) > 0:
            if not select.select([fd], [], [], left)[0]:
                continue
            try:
                pending += os.read(fd, 65536)
            except OSError:     # the view has ended
                return
            try:
                text, pending = pending.decode(), b""
            except UnicodeDecodeError as cut:      # a character whose last bytes have not come yet
                text, pending = pending[:cut.start].decode(), pending[cut.start:]
            rest = screen.feed(rest + text)

    read_for(args.first)
    for key in args.keys.split():
        if key.startswith("sleep="):
            read_for(float(key[6:]))
        else:
            os.write(fd, KEYS.get(key, key).encode())
            read_for(0.4)
    os.kill(pid, signal.SIGTERM)
    os.close(fd)
    os.waitpid(pid, 0)
    return screen


def hide(screen, pairs):
    for row in screen.cells:
        for old, new in pairs:
            line = "".join(c for c, _ in row)
            at = line.find(old)
            while at >= 0:
                for n, char in enumerate(new.ljust(len(old))[:len(old)]):
                    row[at + n] = (char, row[at + n][1])
                at = line.find(old, at + len(old))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", required=True, help="the path without -dark.svg and -light.svg")
    parser.add_argument("--fastgate", default="fastgate")
    parser.add_argument("--cwd", default=".")
    parser.add_argument("--keys", default="")
    parser.add_argument("--first", type=float, default=4, help="seconds before the first key")
    parser.add_argument("--cols", type=int, default=120)
    parser.add_argument("--rows", type=int, default=34)
    parser.add_argument("--label", default="The live view of fastgate")
    parser.add_argument("--hide", action="append", default=[], metavar="OLD=NEW")
    args = parser.parse_args()
    if "FASTGATE_HOME" not in os.environ:
        sys.exit("set FASTGATE_HOME to a home that holds only runs you want to show")
    with terminal_theme():
        screen = play(args)
    hide(screen, [pair.split("=", 1) for pair in args.hide])
    for name, palette in (("dark", DARK), ("light", LIGHT)):
        path = Path(f"{args.out}-{name}.svg")
        path.write_text(svg(screen, palette, args.label))
        print(f"{path}, {path.stat().st_size // 1024} KB")
    print(screen.text())


if __name__ == "__main__":
    main()
