# Changelog

Version numbers follow `MAJOR.MINOR.PATCH`: a fix raises PATCH, a new feature
raises MINOR. The current number is in `VERSION`; each release commit is
tagged `vX.Y.Z`.

## 0.1.2 — 2026-12-11

- Linux console: Alt+PgUp / Alt+PgDn scroll (the console sends them as ESC
  before the key); the fold reads "..." instead of "⋯", which console fonts
  may lack.
- Padding around everything eyeline draws: 2 columns left and right and 1
  row top and bottom on the Linux console, none elsewhere;
  `EYELINE_PADDING=x,y` (or one number) sets it anywhere. Programs get the
  smaller size; mouse clicks are counted from the padded corner.

## 0.1.1 — 2026-12-11

- Ctrl+L and `clear` clear the view: the prompt on an empty screen. After
  Ctrl+L the older blocks are below one empty screen, reachable by
  scrolling; `clear` also erases the scrollback (as in other terminals),
  so they are gone. Full-screen programs clearing their own screen change
  nothing.

## 0.1.0 — 2026-12-11

- First prototype: the shell's output in blocks, newest on top, inside any
  terminal. zsh prompt marks set up automatically. Full-screen programs as
  they are. Long blocks folded so their end stays in view. Scrollback with
  the mouse wheel and Alt+PgUp/PgDn. Terminal queries answered, so programs
  like Helix start without waiting.
