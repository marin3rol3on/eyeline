# eyeline

A terminal with the newest output on top: the line you are reading and
typing stays at the top of the screen, at eye level and near the camera,
instead of at the bottom.

Terminals put new text at the bottom because paper teletypes did. eyeline
doesn't follow that.

## How it works

eyeline runs your shell and draws its output, the way tmux does. It works
inside any terminal: Ghostty, the Linux framebuffer console, or anything
else.

- The shell marks every prompt (OSC 133, the same mark Ghostty and kitty
  use; eyeline sets this up for zsh by itself). Each prompt starts a
  **block**: the prompt, the command and its output.
- Blocks are drawn **newest first**. Inside a block the lines keep their
  order, so everything still reads top to bottom.
- A block taller than the room it has keeps its prompt and command on top
  and shows its last lines, with "⋯ N more lines" between them, so the end
  of every output (the newest text, a summary, an error) stays in view.
- Full-screen programs (vim, less, htop) are drawn as they draw themselves.
- **Ctrl+L** leaves the prompt on an empty screen; older blocks wait below
  it, one screen down. **`clear`** also erases them, as in any terminal.
- Older blocks are kept as plain text and their terminal state is dropped,
  so a long session costs only the text it holds.

## Use

```sh
nix develop -c cargo build --release
target/release/eyeline
```

- Everything you type goes to the shell.
- **Mouse wheel**, or **Alt+PgUp / Alt+PgDn**, scrolls. Older blocks are
  below, so down goes back in time. Scrolled back, blocks are shown whole,
  and new output does not move what you are reading. Typing goes back to
  the live view. (Ghostty keeps Shift+PgUp/PgDn for itself.)
- Programs that use the mouse (Helix, vim) get it. To select text with the
  mouse in Ghostty, hold Shift while dragging.
- eyeline answers the questions programs ask a terminal (cursor position,
  device attributes, version, mode queries), so they start without waiting.
- `exit` leaves.
- On the Linux console there is no mouse wheel: scroll with Alt+PgUp /
  Alt+PgDn.
- **Padding**: on the Linux console, eyeline keeps 2 columns free on the
  left and right and 1 row at the top and bottom, so text does not touch
  the edge of the screen. `EYELINE_PADDING=x,y` (or one number for both)
  sets it, anywhere; `EYELINE_PADDING=0` turns it off.

The shell is `$SHELL`. The prompt marks are set up for zsh: eyeline points
`ZDOTDIR` at two small files (`shell/zshenv`, `shell/zshrc`) that read your
own `.zshenv` and `.zshrc` first and then add the marks. Other shells run
without marks, as one block.

## Status

0.1.0, a first prototype. See `ROADMAP.md`.
