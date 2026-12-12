# Roadmap

Current release: **0.1.2**.

## Done

### 0.1.0: first prototype

- Runs the shell on a pseudo-terminal inside any terminal (Ghostty, the Linux
  console).
- Blocks cut at zsh prompt marks (OSC 133;A), newest first; a long running
  block keeps its prompt and command on top (OSC 133;C) and shows its
  latest lines.
- Full-screen programs drawn as they are (alternate screen).
- Long blocks folded: prompt and command on top, the last lines below.
- Scrollback with the mouse wheel and Alt+PgUp/PgDn; the view holds still
  while new output arrives. The mouse goes to programs that ask for it.
- Answers terminal queries (Helix opened in 0.2 s in a test).
- Input modes mirrored to the outer terminal (cursor keys, keypad, bracketed
  paste).
- Tested in a pseudo-terminal: three commands, `seq`, `tree`, `less`, `hx`,
  `exit`.

### 0.1.1: clear

- Ctrl+L and `clear` clear the view; Ctrl+L keeps older blocks below one
  empty screen, `clear` erases them.

### 0.1.2: the Linux console

- Alt+PgUp/PgDn in the console's form, a plain fold, padding (2 columns,
  1 row) so text does not touch the screen edge.

## Next

1. **Daily use in Ghostty**: find what breaks (prompts, completion menus,
   colors, wide characters, Ctrl+L, programs that move the cursor up).
2. **The Linux console**: Alt+PgUp/PgDn and a plain fold are in; check
   colors, the rule character and the cursor on a real TTY.
3. **Text selection stays with the terminal** (decided 2026-12-11): Shift+drag
   in Ghostty. eyeline takes the mouse for the wheel; rebuilding selection
   inside eyeline would only move the trade-off (tried as 0.2.0, parked on
   the `selection` branch). The real fix is the native fork below.
4. **Color queries** (OSC 10/11, background color): not answered yet; a
   program that waits for them starts slowly.
5. **Window title, bell, cursor shape** passed through to the outer terminal.
6. **Bash** prompt marks (PROMPT_COMMAND), and fish.
7. **Resize**: older blocks keep the width they were made at; long lines are
   cut, not rewrapped.
8. A block longer than 10,000 lines loses its oldest lines.

## Later

- **Its own window, natively**: a fork of **Rio** with this layout built in,
  so selection, scrolling, links and images work the way the terminal does
  them. Spec: `~/coding/projects/eyeline-rio` (blocks.rs and its tests carry
  over as the view map's rules). Waiting on daily use of stock Rio.
- **libghostty-vt as the parser**, in place of the `vt100` crate: Ghostty's
  terminal core as a library (Rust binding `libghostty-vt-sys`). More programs
  would draw correctly, and its answers to terminal queries would replace
  eyeline's own (the Helix fix). Wait until its API is stable.
- **Its own console** on the TTYs, in place of the kernel's (a kmscon-like
  userspace console), so the framebuffer gets it without logging in first.
