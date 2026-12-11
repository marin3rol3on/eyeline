//! eyeline: runs your shell and shows its output newest first, so the line you
//! are reading and typing stays at the top of the screen, near the camera.
//!
//! It runs inside any terminal (Ghostty, the Linux console), the way tmux does:
//! the shell gets a pseudo-terminal, its output is cut into blocks at each
//! prompt (see blocks.rs), and the blocks are drawn newest on top. Full-screen
//! programs (vim, htop, less) are drawn as they are.
//!
//! Scrolling: the mouse wheel, or Alt+PgUp / Alt+PgDn (Shift+PgUp / PgDn
//! too, where the outer terminal lets them through). Older blocks are below,
//! so down goes back in time. Any key returns to the live view. Programs that
//! use the mouse themselves (Helix, vim) get it. Shift+drag selects text in
//! Ghostty while eyeline has the mouse.

mod blocks;

use anyhow::{Context, Result};
use blocks::{layout, total_rows, Blocks, Shown};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

const ZSHENV: &str = include_str!("../shell/zshenv");
const ZSHRC: &str = include_str!("../shell/zshrc");

enum Msg {
    Output(Vec<u8>),
    Input(Vec<u8>),
    Closed,
}

/// Writes the zsh integration files and returns their directory.
fn zsh_integration() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("eyeline-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(".zshenv"), ZSHENV)?;
    std::fs::write(dir.join(".zshrc"), ZSHRC)?;
    Ok(dir)
}

/// What the input holds besides keys for the shell.
#[derive(Debug, Default, PartialEq)]
struct Input {
    /// Rows to scroll: positive goes down, back to older blocks.
    scroll: isize,
    /// Bytes for the shell.
    rest: Vec<u8>,
    /// Keys were typed (not only scrolling or mouse).
    typed: bool,
}

/// A mouse report in SGR form, "ESC [ < b ; x ; y M" (or m for a release):
/// (b, x, y, press, length).
fn sgr_mouse(bytes: &[u8]) -> Option<(u16, u16, u16, bool, usize)> {
    let body = bytes.strip_prefix(b"\x1b[<")?;
    let end = body.iter().position(|&c| c == b'M' || c == b'm')?;
    let text = std::str::from_utf8(&body[..end]).ok()?;
    let mut parts = text.split(';').map(|p| p.parse::<u16>().ok());
    let (b, x, y) = (parts.next()??, parts.next()??, parts.next()??);
    Some((b, x, y, body[end] == b'M', 3 + end + 1))
}

/// A mouse report in the encoding the program asked for.
fn encode_mouse(b: u16, x: u16, y: u16, press: bool, encoding: vt100::MouseProtocolEncoding) -> Vec<u8> {
    match encoding {
        vt100::MouseProtocolEncoding::Sgr => format!("\x1b[<{b};{x};{y}{}", if press { 'M' } else { 'm' }).into_bytes(),
        _ => {
            // The old form: one byte each, release is button 3.
            let b = if press { b } else { (b & !3) | 3 };
            let byte = |v: u16| (v.min(223) + 32) as u8;
            vec![0x1b, b'[', b'M', byte(b), byte(x), byte(y)]
        }
    }
}

/// Splits the input: scroll keys and the wheel scroll the view; the mouse
/// goes to the program when it asked for it; the rest goes to the shell.
/// `origin`: where eyeline's area starts on the screen (the padding);
/// mouse positions given to programs are counted from there.
fn read_input(input: &[u8], page: isize, mouse: Option<vt100::MouseProtocolEncoding>, origin: (u16, u16)) -> Input {
    // (key, +1 = down, back to older blocks)
    // Shift or Alt with PgUp/PgDn as xterm-like terminals send them, and Alt
    // as the Linux console sends it (ESC before the key).
    const KEYS: [(&[u8], isize); 6] = [
        (b"\x1b[5;2~", -1),
        (b"\x1b[6;2~", 1),
        (b"\x1b[5;3~", -1),
        (b"\x1b[6;3~", 1),
        (b"\x1b\x1b[5~", -1),
        (b"\x1b\x1b[6~", 1),
    ];
    let mut out = Input::default();
    let mut i = 0;
    'outer: while i < input.len() {
        for (key, dir) in KEYS {
            if input[i..].starts_with(key) {
                out.scroll += dir * page;
                i += key.len();
                continue 'outer;
            }
        }
        if let Some((b, x, y, press, len)) = sgr_mouse(&input[i..]) {
            i += len;
            match mouse {
                Some(encoding) => {
                    // Clicks in the padding go nowhere.
                    if x > origin.0 && y > origin.1 {
                        out.rest.extend(encode_mouse(b, x - origin.0, y - origin.1, press, encoding));
                    }
                }
                None if b & !0b11100 == 64 => out.scroll -= 3, // wheel up: newer
                None if b & !0b11100 == 65 => out.scroll += 3, // wheel down: older
                None => {}
            }
            continue;
        }
        out.rest.push(input[i]);
        out.typed = true;
        i += 1;
    }
    out
}

/// Empty columns left and right, rows top and bottom, around everything
/// eyeline draws. `EYELINE_PADDING` sets it ("2,1" or one number for
/// both); the default is 2,1 on the Linux console (whose text otherwise
/// runs to the edge of the screen) and none elsewhere.
fn padding(console: bool) -> (u16, u16) {
    let parsed = std::env::var("EYELINE_PADDING").ok().and_then(|v| {
        let mut parts = v.split(',').map(|p| p.trim().parse::<u16>().ok());
        let x = parts.next()??;
        let y = parts.next().map_or(Some(x), |p| p)?;
        Some((x, y))
    });
    parsed.unwrap_or(if console { (2, 1) } else { (0, 0) })
}

/// The area inside the padding, shrinking the padding on a tiny screen.
fn inner(width: u16, height: u16, (px, py): (u16, u16)) -> Rect {
    let px = px.min(width.saturating_sub(1) / 2);
    let py = py.min(height.saturating_sub(1) / 2);
    Rect::new(px, py, width - 2 * px, height - 2 * py)
}

fn main() -> Result<()> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut terminal = ratatui::init();
    let result = run(&mut terminal, &shell);
    ratatui::restore();
    // Undo the input modes mirrored from the shell's programs.
    print!("\x1b[?1l\x1b>\x1b[?2004l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1006l");
    let _ = std::io::stdout().flush();
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).or_else(|| Some(std::env::temp_dir())) {
        let _ = std::fs::remove_dir_all(dir.join(format!("eyeline-{}", std::process::id())));
    }
    result
}

fn run(terminal: &mut ratatui::DefaultTerminal, shell: &str) -> Result<()> {
    let console = std::env::var("TERM").is_ok_and(|t| t == "linux");
    let pad = padding(console);
    let size = terminal.size()?;
    let mut outer = (size.width, size.height);
    let mut area = inner(outer.0, outer.1, pad);
    let (mut cols, mut rows) = (area.width, area.height);
    let pty = native_pty_system()
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .context("opening a pseudo-terminal")?;
    let mut command = CommandBuilder::new(shell);
    command.env("TERM", "xterm-256color");
    command.env("EYELINE", "1");
    if let Ok(dir) = std::env::current_dir() {
        command.cwd(dir);
    }
    if shell.ends_with("zsh") {
        let dir = zsh_integration()?;
        if let Some(user) = std::env::var_os("ZDOTDIR") {
            command.env("EYELINE_USER_ZDOTDIR", user);
        }
        command.env("ZDOTDIR", dir);
    }
    let mut child = pty.slave.spawn_command(command).context("starting the shell")?;
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader()?;
    let mut writer = pty.master.take_writer()?;

    let (tx, rx) = mpsc::channel();
    let out_tx = tx.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16384];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = out_tx.send(Msg::Closed);
                    return;
                }
                Ok(n) => {
                    if out_tx.send(Msg::Output(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
            }
        }
    });
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || tx.send(Msg::Input(buf[..n].to_vec())).is_err() {
                return;
            }
        }
    });

    let mut blocks = Blocks::new(rows, cols);
    let mut offset = 0usize; // rows scrolled back; 0 is the live view
    let mut last_total = 0usize;
    let mut modes = (false, false, false); // application cursor, keypad, bracketed paste
    let mut motion = None::<bool>; // outer mouse reporting: also plain motion?
    let mut dirty = true;
    loop {
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(msg) => {
                let mut pending = vec![msg];
                pending.extend(rx.try_iter());
                for msg in pending {
                    match msg {
                        Msg::Output(bytes) => {
                            blocks.feed(&bytes);
                            dirty = true;
                        }
                        Msg::Input(bytes) => {
                            let mouse = blocks
                                .live()
                                .screen()
                                .filter(|s| s.mouse_protocol_mode() != vt100::MouseProtocolMode::None)
                                .map(|s| s.mouse_protocol_encoding());
                            let input = read_input(&bytes, rows.saturating_sub(2).max(1) as isize, mouse, (area.x, area.y));
                            if input.scroll != 0 {
                                offset = (offset as isize + input.scroll).max(0) as usize;
                                dirty = true;
                            }
                            if input.typed && offset != 0 {
                                offset = 0;
                                dirty = true;
                            }
                            if !input.rest.is_empty() {
                                writer.write_all(&input.rest)?;
                                writer.flush()?;
                            }
                        }
                        Msg::Closed => return Ok(()),
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if !blocks.replies.is_empty() {
            writer.write_all(&std::mem::take(&mut blocks.replies))?;
            writer.flush()?;
        }
        if let Ok(Some(_)) = child.try_wait() {
            return Ok(());
        }
        let size = terminal.size()?;
        if (size.width, size.height) != outer {
            outer = (size.width, size.height);
            area = inner(outer.0, outer.1, pad);
            (cols, rows) = (area.width, area.height);
            pty.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })?;
            blocks.resize(rows, cols);
            dirty = true;
        }

        // Mirror the input modes the shell's programs asked for, so keys
        // reach them the way they expect.
        if let Some(screen) = blocks.live().screen() {
            let now = (screen.application_cursor(), screen.application_keypad(), screen.bracketed_paste());
            if now != modes {
                let mut out = std::io::stdout();
                write!(out, "{}", if now.0 { "\x1b[?1h" } else { "\x1b[?1l" })?;
                write!(out, "{}", if now.1 { "\x1b=" } else { "\x1b>" })?;
                write!(out, "{}", if now.2 { "\x1b[?2004h" } else { "\x1b[?2004l" })?;
                out.flush()?;
                modes = now;
            }
            // eyeline always takes the mouse (for the wheel); plain motion
            // only when a program asked for it.
            let any = screen.mouse_protocol_mode() == vt100::MouseProtocolMode::AnyMotion;
            if motion != Some(any) {
                let mut out = std::io::stdout();
                // The mouse modes are one setting in the terminal: turning
                // any of them off turns reporting off. So switch plain motion
                // off first, then turn button reporting (and the wheel) on.
                let modes = if any { "\x1b[?1000h\x1b[?1002h\x1b[?1003h" } else { "\x1b[?1003l\x1b[?1000h\x1b[?1002h" };
                write!(out, "{modes}\x1b[?1006h")?;
                out.flush()?;
                motion = Some(any);
            }
        }
        if !dirty {
            continue;
        }
        dirty = false;

        // While scrolled back, new output on top must not move the text
        // being read.
        let total = total_rows(&mut blocks, rows as usize);
        if offset > 0 && total > last_total {
            offset += total - last_total;
        }
        last_total = total;
        offset = offset.min(total.saturating_sub(rows as usize));
        draw(terminal, &mut blocks, offset, console, pad)?;
    }
}

/// `console`: running on the Linux console (TERM=linux), where the font may
/// lack "⋯" and there is no mouse wheel.
fn draw(terminal: &mut ratatui::DefaultTerminal, blocks: &mut Blocks, offset: usize, console: bool, pad: (u16, u16)) -> Result<()> {
    terminal.draw(|frame| {
        let full = frame.area();
        let area = inner(full.width, full.height, pad);
        let width = area.width;
        let (x0, y0) = (area.x, area.y);
        let alternate = blocks.live().screen().is_some_and(|s| s.alternate_screen());
        if alternate && offset == 0 {
            // A full-screen program: drawn exactly as it draws itself.
            let live = blocks.live();
            let rows: Vec<_> = (0..area.height).map(|r| live.screen_row(r)).collect();
            for (y, row) in rows.iter().enumerate() {
                put_row(frame.buffer_mut(), x0, y0 + y as u16, width, row);
            }
            let screen = blocks.live().screen().unwrap();
            if !screen.hide_cursor() {
                let (r, c) = screen.cursor_position();
                frame.set_cursor_position(Position::new(x0 + c.min(width.saturating_sub(1)), y0 + r.min(area.height.saturating_sub(1))));
            }
            return;
        }
        let shown = layout(blocks, area.height as usize, offset);
        let live_index = blocks.list.len() - 1;
        let live_cursor = blocks.live().cursor();
        let hide = blocks.live().screen().is_some_and(|s| s.hide_cursor());
        let mut cursor = None;
        for (y, item) in shown.iter().enumerate() {
            let y = y0 + y as u16;
            match item {
                Shown::Rule => {
                    frame.buffer_mut().set_string(x0, y, "─".repeat(width as usize), Style::default().fg(Color::DarkGray));
                }
                Shown::Blank => {}
                Shown::Fold { hidden } => {
                    let text = if console {
                        format!("  ... {hidden} more lines (Alt+PgDn) ...")
                    } else {
                        format!("  ⋯ {hidden} more lines (wheel or Alt+PgDn) ⋯")
                    };
                    let text: String = text.chars().take(width as usize).collect();
                    frame.buffer_mut().set_string(x0, y, text, Style::default().fg(Color::DarkGray));
                }
                Shown::Line { block, line } => {
                    let row = blocks.list[*block].line(*line);
                    put_row(frame.buffer_mut(), x0, y, width, &row);
                    if *block == live_index && live_cursor.is_some_and(|(l, _)| l == *line) {
                        cursor = live_cursor.map(|(_, c)| Position::new(x0 + c.min(width.saturating_sub(1)), y));
                    }
                }
            }
        }
        if let (Some(pos), false) = (cursor, hide) {
            frame.set_cursor_position(pos);
        }
    })?;
    Ok(())
}

fn put_row(buf: &mut ratatui::buffer::Buffer, x0: u16, y: u16, width: u16, row: &blocks::Row) {
    for (x, cell) in row.iter().enumerate().take(width as usize) {
        // An empty symbol is the second half of a wide character.
        if !cell.symbol.is_empty() {
            buf[(x0 + x as u16, y)].set_symbol(&cell.symbol).set_style(cell.style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_moves_the_area_and_the_mouse() {
        assert_eq!(inner(80, 24, (2, 1)), Rect::new(2, 1, 76, 22));
        assert_eq!(inner(3, 2, (2, 1)), Rect::new(1, 0, 1, 2), "a tiny screen keeps at least one cell");
        let input = read_input(b"\x1b[<0;10;5M", 10, Some(vt100::MouseProtocolEncoding::Sgr), (2, 1));
        assert_eq!(input.rest, b"\x1b[<0;8;4M", "the click is counted from the area's corner");
        let input = read_input(b"\x1b[<0;1;5M", 10, Some(vt100::MouseProtocolEncoding::Sgr), (2, 1));
        assert!(input.rest.is_empty(), "a click in the padding goes nowhere");
    }

    #[test]
    fn scroll_keys_are_taken_out() {
        let input = read_input(b"a\x1b[6;2~b", 10, None, (0, 0));
        assert_eq!(input.scroll, 10, "PgDn goes down, back to older blocks");
        assert_eq!(input.rest, b"ab");
        let input = read_input(b"\x1b[5;3~", 10, None, (0, 0));
        assert_eq!((input.scroll, input.typed), (-10, false));
        let input = read_input(b"\x1b\x1b[6~", 10, None, (0, 0));
        assert_eq!((input.scroll, input.typed), (10, false), "Alt+PgDn on the Linux console");
        let input = read_input(b"\x1b[5~", 10, None, (0, 0));
        assert_eq!(input.rest, b"\x1b[5~", "plain PgUp goes to the shell");
    }

    #[test]
    fn wheel_scrolls_unless_the_program_wants_the_mouse() {
        let wheel_down = b"\x1b[<65;10;5M";
        let input = read_input(wheel_down, 10, None, (0, 0));
        assert_eq!((input.scroll, input.rest.len(), input.typed), (3, 0, false));
        let input = read_input(wheel_down, 10, Some(vt100::MouseProtocolEncoding::Sgr), (0, 0));
        assert_eq!((input.scroll, input.rest.as_slice()), (0, wheel_down.as_slice()));
        let input = read_input(b"\x1b[<0;10;5m", 10, Some(vt100::MouseProtocolEncoding::Default), (0, 0));
        assert_eq!(input.rest, vec![0x1b, b'[', b'M', 32 + 3, 32 + 10, 32 + 5], "release in the old form");
    }
}
