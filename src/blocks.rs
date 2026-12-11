//! The shell's output, cut into blocks: one per prompt (the prompt, the
//! command and its output). Blocks are laid out newest first; inside a block
//! the lines keep their order, so everything still reads top to bottom.
//!
//! The newest block is a live terminal (a vt100 parser). Older blocks are
//! frozen into plain rows and their parser is dropped, so a long session
//! costs only the text it holds.

use ratatui::style::{Color, Modifier, Style};
use std::num::NonZeroU16;

/// Lines a running block keeps before the oldest scroll away.
const SCROLLBACK: usize = 10_000;

const OSC_133: &[u8] = b"\x1b]133;";
/// Erase the display (clear, Ctrl+L) and erase the scrollback.
const ERASE_DISPLAY: &[u8] = b"\x1b[2J";
const ERASE_SCROLLBACK: &[u8] = b"\x1b[3J";

/// Answers to the questions programs ask the terminal (where is the cursor,
/// what are you). Without them, a program like Helix waits until it gives
/// up, which makes it slow to start.
#[derive(Default)]
pub struct Replies {
    pub out: Vec<u8>,
}

impl vt100::Callbacks for Replies {
    fn unhandled_csi(&mut self, screen: &mut vt100::Screen, i1: Option<u8>, i2: Option<u8>, params: &[&[u16]], c: char) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let reply = match (i1, i2, c) {
            // Primary device attributes: a VT220 with color.
            (None, None, 'c') if first == 0 => "\x1b[?62;22c".to_string(),
            // Secondary device attributes.
            (Some(b'>'), None, 'c') if first == 0 => "\x1b[>1;10;0c".to_string(),
            // Status report: all good.
            (None, None, 'n') if first == 5 => "\x1b[0n".to_string(),
            // Cursor position report.
            (None, None, 'n') if first == 6 => {
                let (row, col) = screen.cursor_position();
                format!("\x1b[{};{}R", row + 1, col + 1)
            }
            (Some(b'?'), None, 'n') if first == 6 => {
                let (row, col) = screen.cursor_position();
                format!("\x1b[?{};{}R", row + 1, col + 1)
            }
            // Terminal name and version.
            (Some(b'>'), None, 'q') => format!("\x1bP>|eyeline {}\x1b\\", env!("CARGO_PKG_VERSION")),
            // A mode query (DECRQM): "not recognized".
            (Some(b'?'), Some(b'$'), 'p') => format!("\x1b[?{first};0$y"),
            (Some(b'$'), None, 'p') => format!("\x1b[{first};0$y"),
            _ => return,
        };
        self.out.extend_from_slice(reply.as_bytes());
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub symbol: String,
    pub style: Style,
}

pub type Row = Vec<Cell>;

pub struct Block {
    parser: Option<vt100::Parser<Replies>>,
    /// Rows of a finished block.
    frozen: Vec<Row>,
    /// Line where the command's output starts (after the prompt and the
    /// command), when the shell marked it.
    output_start: Option<usize>,
    /// Bytes seen; a block that saw none is replaced, not kept.
    bytes: usize,
}

pub struct Blocks {
    /// Oldest first; the last one is live.
    pub list: Vec<Block>,
    pending: Vec<u8>,
    rows: u16,
    cols: u16,
    /// Answers for the shell's programs, to be written back to them.
    pub replies: Vec<u8>,
    /// Blocks before this index were cleared (clear, Ctrl+L): out of the live
    /// view, below one empty screen, like a terminal's scrollback.
    pub cleared: usize,
}

fn size(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn cell_of(cell: &vt100::Cell) -> Cell {
    let mut style = Style::default().fg(color(cell.fgcolor())).bg(color(cell.bgcolor()));
    let mut add = Modifier::empty();
    for (on, m) in [
        (cell.bold(), Modifier::BOLD),
        (cell.dim(), Modifier::DIM),
        (cell.italic(), Modifier::ITALIC),
        (cell.underline(), Modifier::UNDERLINED),
        (cell.inverse(), Modifier::REVERSED),
    ] {
        if on {
            add |= m;
        }
    }
    style = style.add_modifier(add);
    let symbol = if cell.is_wide_continuation() {
        String::new() // drawn by the wide cell before it
    } else if cell.has_contents() {
        cell.contents().to_string()
    } else {
        " ".to_string()
    };
    Cell { symbol, style }
}

fn blank(cell: &Cell) -> bool {
    cell.symbol.trim().is_empty() && cell.style.bg.is_none_or(|c| c == Color::Reset) && !cell.style.add_modifier.contains(Modifier::REVERSED)
}

/// A row without its trailing blank cells.
fn trimmed(mut row: Row) -> Row {
    while row.last().is_some_and(blank) {
        row.pop();
    }
    row
}

impl Block {
    fn new(rows: u16, cols: u16) -> Self {
        Self { parser: Some(vt100::Parser::new_with_callbacks(size(rows), size(cols), SCROLLBACK, Replies::default())), frozen: Vec::new(), output_start: None, bytes: 0 }
    }

    /// The live screen, while the block is running.
    pub fn screen(&self) -> Option<&vt100::Screen> {
        self.parser.as_ref().map(|p| p.screen())
    }

    /// Lines in the block: scrollback, then the screen down to the cursor or
    /// the last line with text, whichever is lower.
    pub fn len(&mut self) -> usize {
        let Some(parser) = self.parser.as_mut() else { return self.frozen.len() };
        let screen = parser.screen_mut();
        screen.set_scrollback(0);
        let (rows, cols) = screen.size();
        let mut last = screen.cursor_position().0 as usize;
        for r in (0..rows.get()).rev() {
            if r as usize <= last {
                break;
            }
            if (0..cols.get()).any(|c| screen.cell(r, c).is_some_and(|cell| !blank(&cell_of(cell)))) {
                last = r as usize;
                break;
            }
        }
        screen.scrollback_len() + last + 1
    }

    /// One line of the block, counted from its top.
    pub fn line(&mut self, i: usize) -> Row {
        let Some(parser) = self.parser.as_mut() else { return self.frozen.get(i).cloned().unwrap_or_default() };
        let screen = parser.screen_mut();
        let back = screen.scrollback_len();
        // With the view scrolled back by `offset`, screen row r shows line
        // (back - offset) + r.
        let offset = back - i.min(back);
        screen.set_scrollback(offset);
        let r = (i - (back - offset)) as u16;
        let cols = screen.size().1.get();
        let row = (0..cols).map(|c| screen.cell(r, c).map(cell_of).unwrap_or(Cell { symbol: " ".into(), style: Style::default() })).collect();
        screen.set_scrollback(0);
        trimmed(row)
    }

    /// A row of the visible screen (for full-screen programs).
    pub fn screen_row(&self, r: u16) -> Row {
        let Some(screen) = self.screen() else { return Row::new() };
        let cols = screen.size().1.get();
        (0..cols).map(|c| screen.cell(r, c).map(cell_of).unwrap_or(Cell { symbol: " ".into(), style: Style::default() })).collect()
    }

    /// Where the block's cursor is, as a line of the block and a column.
    pub fn cursor(&mut self) -> Option<(usize, u16)> {
        let parser = self.parser.as_mut()?;
        let screen = parser.screen_mut();
        screen.set_scrollback(0);
        let (row, col) = screen.cursor_position();
        Some((screen.scrollback_len() + row as usize, col))
    }

    /// Lines that stay in view at the top of a long block: the prompt and
    /// the command. Without the shell's mark, the first line.
    pub fn head(&self) -> usize {
        self.output_start.unwrap_or(1).max(1)
    }

    fn freeze(&mut self) {
        let n = self.len();
        let mut rows: Vec<Row> = (0..n).map(|i| self.line(i)).collect();
        // The empty lines the cursor waited on are not part of the block; a
        // block of only empty lines (shell startup) is not shown at all.
        while rows.last().is_some_and(|r| r.is_empty()) {
            rows.pop();
        }
        self.frozen = rows;
        self.parser = None;
    }
}

impl Blocks {
    pub fn new(rows: u16, cols: u16) -> Self {
        Self { list: vec![Block::new(rows, cols)], pending: Vec::new(), rows, cols, replies: Vec::new(), cleared: 0 }
    }

    pub fn live(&mut self) -> &mut Block {
        self.list.last_mut().unwrap()
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.rows = rows;
        self.cols = cols;
        if let Some(parser) = self.live().parser.as_mut() {
            parser.set_size(size(rows), size(cols));
        }
    }

    /// Sends output to the live block. Erasing the display on the normal
    /// screen (clear, Ctrl+L) clears the view, not only the live block:
    /// older blocks go out of view. Erasing the scrollback drops them.
    /// Full-screen programs erase their own screen all the time; that is
    /// theirs and changes nothing here.
    fn write(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let next = [ERASE_DISPLAY, ERASE_SCROLLBACK]
                .iter()
                .filter_map(|seq| bytes.windows(seq.len()).position(|w| w == *seq).map(|at| (at + seq.len(), *seq)))
                .min();
            let Some((end, seq)) = next else {
                self.process(bytes);
                return;
            };
            self.process(&bytes[..end]);
            bytes = &bytes[end..];
            let normal_screen = self.live().screen().is_some_and(|s| !s.alternate_screen());
            if normal_screen {
                let live = self.list.len() - 1;
                if seq == ERASE_SCROLLBACK {
                    self.list.drain(..live);
                    self.cleared = 0;
                } else {
                    self.cleared = live;
                }
                if let Some(parser) = self.live().parser.as_mut() {
                    parser.screen_mut().clear_scrollback();
                }
            }
        }
    }

    fn process(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let block = self.live();
        block.bytes += bytes.len();
        let mut answers = Vec::new();
        if let Some(parser) = block.parser.as_mut() {
            parser.process(bytes);
            answers = std::mem::take(&mut parser.callbacks_mut().out);
        }
        self.replies.extend(answers);
    }

    fn mark(&mut self, kind: u8) {
        match kind {
            b'A' => {
                // A new prompt: the block before is done.
                if self.live().bytes == 0 {
                    return;
                }
                self.live().freeze();
                let (rows, cols) = (self.rows, self.cols);
                self.list.push(Block::new(rows, cols));
            }
            b'C' => {
                // The command runs: its output starts on the next line.
                let block = self.live();
                if let Some((line, col)) = block.cursor() {
                    block.output_start = Some(line + usize::from(col > 0));
                }
            }
            _ => {}
        }
    }

    /// Takes output from the shell. Prompt marks (OSC 133) cut it into
    /// blocks; everything else goes to the live block's terminal.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        loop {
            let found = self.pending.windows(OSC_133.len()).position(|w| w == OSC_133);
            let Some(start) = found else {
                // Hold back a tail that may be the start of a mark or of an
                // erase.
                let keep = [OSC_133, ERASE_DISPLAY, ERASE_SCROLLBACK]
                    .iter()
                    .filter_map(|seq| (1..seq.len()).rev().find(|&k| self.pending.ends_with(&seq[..k])))
                    .max()
                    .unwrap_or(0);
                let cut = self.pending.len() - keep;
                let out: Vec<u8> = self.pending.drain(..cut).collect();
                self.write(&out);
                return;
            };
            let body = start + OSC_133.len();
            let end = (body..self.pending.len()).find_map(|i| match self.pending[i] {
                0x07 => Some(i + 1),
                0x1b if self.pending.get(i + 1) == Some(&b'\\') => Some(i + 2),
                _ => None,
            });
            let Some(end) = end else {
                // The mark is not complete yet: wait for more.
                let out: Vec<u8> = self.pending.drain(..start).collect();
                self.write(&out);
                return;
            };
            let kind = self.pending.get(body).copied().unwrap_or(0);
            let out: Vec<u8> = self.pending.drain(..start).collect();
            self.write(&out);
            self.pending.drain(..end - start);
            self.mark(kind);
        }
    }
}

/// One row on screen: a line of a block, the rule between blocks, the fold
/// that stands for the middle of a block too tall for the screen, or an
/// empty row (the cleared screen).
#[derive(Debug, PartialEq)]
pub enum Shown {
    Line { block: usize, line: usize },
    Rule,
    Fold { hidden: usize },
    Blank,
}

/// The rows to draw, newest block first, `height` rows from `offset`.
///
/// Live view (offset 0): a block taller than the room left for it keeps its
/// head (prompt and command) and its last lines, with a fold between them,
/// so the end of every output (the newest text, the summary, the error) is
/// in view. Scrolled (offset > 0), every block is shown whole.
///
/// Cleared blocks come after the rest is padded to one screen height, so
/// after a clear the screen below the prompt is empty, and scrolling down
/// still reaches them.
pub fn layout(blocks: &mut Blocks, height: usize, offset: usize) -> Vec<Shown> {
    let mut out = Vec::new();
    let mut skip = offset;
    let mut virt = 0usize; // rows passed, shown or skipped
    let mut first = true;
    let mut padded = false;
    let cleared = blocks.cleared;
    let mut emit = |row: Shown, out: &mut Vec<Shown>, virt: &mut usize| {
        *virt += 1;
        if skip > 0 {
            skip -= 1;
        } else {
            out.push(row);
        }
    };
    for index in (0..blocks.list.len()).rev() {
        if out.len() >= height {
            break;
        }
        let block = &mut blocks.list[index];
        let len = block.len();
        if len == 0 {
            continue;
        }
        if index < cleared && !padded {
            padded = true;
            while virt < height && out.len() < height {
                emit(Shown::Blank, &mut out, &mut virt);
            }
        }
        if !first {
            emit(Shown::Rule, &mut out, &mut virt);
        }
        first = false;
        let room = height.saturating_sub(out.len());
        let head = block.head().min(len);
        let folded = offset == 0 && len > room && room >= head + 2;
        let rows: Vec<Shown> = if folded {
            let tail = room - head - 1;
            (0..head)
                .map(|line| Shown::Line { block: index, line })
                .chain(std::iter::once(Shown::Fold { hidden: len - head - tail }))
                .chain((len - tail..len).map(|line| Shown::Line { block: index, line }))
                .collect()
        } else {
            (0..len).map(|line| Shown::Line { block: index, line }).collect()
        };
        for row in rows {
            if out.len() >= height {
                break;
            }
            emit(row, &mut out, &mut virt);
        }
    }
    out.truncate(height);
    out
}

/// Rows in the full (scrolled) layout of every block, as `layout` walks it.
pub fn total_rows(blocks: &mut Blocks, height: usize) -> usize {
    let cleared = blocks.cleared;
    let (mut shown, mut hidden) = (Vec::new(), Vec::new());
    for (index, block) in blocks.list.iter_mut().enumerate() {
        let len = block.len();
        if len > 0 {
            if index < cleared { hidden.push(len) } else { shown.push(len) }
        }
    }
    let shown_rows = shown.iter().sum::<usize>() + shown.len().saturating_sub(1);
    if hidden.is_empty() {
        return shown_rows;
    }
    // Padding to one screen, then the cleared blocks, each after a rule
    // (but the first when nothing is above the padding).
    shown_rows.max(height) + hidden.iter().sum::<usize>() + hidden.len() - usize::from(shown.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(row: &Row) -> String {
        row.iter().map(|c| c.symbol.as_str()).collect()
    }

    fn shown_text(blocks: &mut Blocks, height: usize, offset: usize) -> Vec<String> {
        layout(blocks, height, offset)
            .into_iter()
            .map(|s| match s {
                Shown::Rule => "---".to_string(),
                Shown::Fold { hidden } => format!("... {hidden}"),
                Shown::Blank => String::new(),
                Shown::Line { block, line } => text(&blocks.list[block].line(line)),
            })
            .collect()
    }

    #[test]
    fn prompt_marks_cut_blocks_and_newest_is_first() {
        let mut b = Blocks::new(10, 40);
        b.feed(b"\x1b]133;A\x07$ ls\r\n\x1b]133;C\x07a\r\nb\r\n");
        b.feed(b"\x1b]133;A\x07$ echo hi\r\nhi\r\n\x1b]133;A\x07$ ");
        assert_eq!(b.list.len(), 3);
        assert_eq!(shown_text(&mut b, 10, 0), vec!["$", "---", "$ echo hi", "hi", "---", "$ ls", "a", "b"]);
    }

    #[test]
    fn a_mark_split_across_reads_is_found() {
        let mut b = Blocks::new(10, 40);
        b.feed(b"one\r\n\x1b]13");
        b.feed(b"3;A");
        b.feed(b"\x07two");
        assert_eq!(b.list.len(), 2);
        assert_eq!(shown_text(&mut b, 10, 0), vec!["two", "---", "one"]);
    }

    #[test]
    fn st_terminated_marks_and_duplicates() {
        let mut b = Blocks::new(10, 40);
        b.feed(b"\x1b]133;A\x1b\\\x1b]133;A\x07$ x\r\n");
        assert_eq!(b.list.len(), 1, "a mark before any output, or twice in a row, starts no empty block");
    }

    #[test]
    fn long_output_keeps_the_command_and_the_latest_lines() {
        let mut b = Blocks::new(5, 40);
        b.feed(b"\x1b]133;A\x07$ seq 20\r\n\x1b]133;C\x07");
        for i in 1..=20 {
            b.feed(format!("{i}\r\n").as_bytes());
        }
        let shown = shown_text(&mut b, 5, 0);
        // The last line is the cursor's, where the next output goes.
        assert_eq!(shown, vec!["$ seq 20", "... 18", "19", "20", ""]);
        // Scrolled, the whole block reads in order.
        let all = shown_text(&mut b, 30, 1);
        assert_eq!(all[0], "1");
        assert_eq!(all[19], "20");
    }

    #[test]
    fn colors_and_cursor() {
        let mut b = Blocks::new(5, 20);
        b.feed(b"\x1b]133;A\x07\x1b[31mred\x1b[0m ok");
        let row = b.live().line(0);
        assert_eq!(row[0].style.fg, Some(Color::Indexed(1)));
        assert_eq!(text(&row), "red ok");
        assert_eq!(b.live().cursor(), Some((0, 6)));
    }

    #[test]
    fn a_finished_long_block_shows_its_end() {
        let mut b = Blocks::new(5, 40);
        b.feed(b"\x1b]133;A\x07$ tree\r\n\x1b]133;C\x07");
        for i in 1..=20 {
            b.feed(format!("{i}\r\n").as_bytes());
        }
        b.feed(b"\x1b]133;A\x07$ ");
        assert_eq!(shown_text(&mut b, 7, 0), vec!["$", "---", "$ tree", "... 17", "18", "19", "20"]);
    }

    #[test]
    fn terminal_questions_are_answered() {
        let mut b = Blocks::new(5, 40);
        b.feed(b"ab\x1b[6n\x1b[c\x1b[?2026$p");
        assert_eq!(String::from_utf8(std::mem::take(&mut b.replies)).unwrap(), "\x1b[1;3R\x1b[?62;22c\x1b[?2026;0$y");
    }

    #[test]
    fn clear_empties_the_view_and_keeps_old_blocks_below() {
        let mut b = Blocks::new(4, 40);
        b.feed(b"\x1b]133;A\x07$ echo one\r\none\r\n");
        b.feed(b"\x1b]133;A\x07$ ");
        // Ctrl+L at the prompt: zsh erases the display and draws the prompt.
        b.feed(b"\x1b[H\x1b[2J$ ");
        assert_eq!(shown_text(&mut b, 4, 0), vec!["$", "", "", ""]);
        // Scrolling down reaches the old block after one empty screen.
        assert_eq!(total_rows(&mut b, 4), 4 + 1 + 2);
        assert_eq!(shown_text(&mut b, 4, 3), vec!["", "---", "$ echo one", "one"]);
        assert_eq!(layout(&mut b, 4, 3).len(), 4);
    }

    #[test]
    fn clear_split_across_reads_and_erase_scrollback() {
        let mut b = Blocks::new(4, 40);
        b.feed(b"\x1b]133;A\x07$ echo one\r\none\r\n\x1b]133;A\x07$ clear\r\n\x1b[H\x1b[2");
        b.feed(b"J\x1b[3J");
        assert_eq!(b.list.len(), 1, "erasing the scrollback drops the old blocks");
        b.feed(b"\x1b]133;A\x07$ ");
        assert_eq!(shown_text(&mut b, 4, 0), vec!["$"]);
    }

    #[test]
    fn a_full_screen_program_clearing_its_screen_changes_nothing() {
        let mut b = Blocks::new(4, 40);
        b.feed(b"\x1b]133;A\x07$ echo one\r\none\r\n\x1b]133;A\x07$ hx\r\n");
        b.feed(b"\x1b[?1049h\x1b[2J\x1b[3Jediting\x1b[?1049l");
        assert_eq!((b.list.len(), b.cleared), (2, 0));
    }

    #[test]
    fn blank_blocks_are_not_shown() {
        let mut b = Blocks::new(5, 40);
        b.feed(b"\r\n\r\n\x1b]133;A\x07$ ");
        assert_eq!(shown_text(&mut b, 5, 0), vec!["$"]);
        assert_eq!(total_rows(&mut b, 5), 1);
    }

    #[test]
    fn frozen_blocks_keep_their_text() {
        let mut b = Blocks::new(5, 20);
        b.feed(b"\x1b]133;A\x07$ a\r\nout\r\n\x1b]133;A\x07$ ");
        assert!(b.list[0].parser.is_none());
        assert_eq!(text(&b.list[0].line(1)), "out");
    }
}
