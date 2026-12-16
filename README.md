# myfan

A terminal dashboard for watching and driving a MacBook Pro's fans, built with
[ratatui](https://ratatui.rs) and [tachyonfx](https://github.com/junkdog/tachyonfx).

![myfan watching the two fans of an M5 Pro MacBook Pro](docs/screenshot.png)

The rotors spin with the real rpm, numbers and bars glide instead of jumping, and the colors
run teal → amber → red with fan speed. Built and tested on a MacBook Pro with an M5 Pro
(Mac17,9) on macOS 27.

## Install

Needs macOS and Rust ([rustup](https://rustup.rs)).

```sh
cargo install --locked --git https://github.com/y4hyya/myfan
```

From a clone of this repo, `cargo install --locked --path .` does the same (the `.` is the repo
folder). Either way `myfan` lands in `~/.cargo/bin`, which rustup already put on your PATH.

## Run

```sh
myfan              # watch only (no sudo needed)
sudo myfan         # watch and drive the fans
myfan --demo       # simulated fans, try the UI anywhere
myfan --help
```

Changing fan speed needs root; reading doesn't. Without sudo the dashboard says `READ-ONLY`.

`sudo myfan` works because sudo on macOS keeps your PATH. If yours answers `command not found`,
run `sudo "$(which myfan)"`, or put a root-owned copy where sudo looks (re-run after updates):
`sudo install -m 755 ~/.cargo/bin/myfan /usr/local/bin/myfan`.

To update, run the install command again (add `--force` if it says it's already installed).
To remove: `cargo uninstall myfan`.

| Command | What it does |
|---|---|
| `myfan status` | print fans and temperatures |
| `sudo myfan reset` | hand every fan back to macOS |
| `sudo myfan selftest` | fan 1 to 4,000 rpm for 10 s, logged each second, then back to auto |

Options: `--fps <5–120>` (default 30), `--no-anim`, `--guard <°C>` (default 100, `0` turns it off).

## Keys

| Key | |
|---|---|
| `←` `→` / `h` `l` / `Tab` | pick a fan |
| `b` | both fans together |
| `↑` `↓` / `k` `j` | 100 rpm up or down (from auto, starts at the current speed) |
| `1`–`5` | speed levels, evenly spaced from min to max |
| `0` / `a` | back to auto |
| `?` | help |
| `q` / `Esc` / `Ctrl-C` | quit, fans go back to auto |

## Safety

- Speeds stay inside each fan's own range from the SMC (2,317–7,826 rpm on an M5 Pro); a fan
  never runs below Apple's minimum. A low manual level under load does run slower than macOS
  would choose, which is what the thermal guard is for.
- Every way out hands the fans back to macOS: `q`, `Ctrl-C`, closing the terminal or tmux pane,
  `kill`, a crash. Hand-backs are retried and checked; if one still fails, myfan says so on exit.
  `kill -9` can't be caught; `sudo myfan reset` covers it, and the next start resets any fan
  left in manual mode.
- Thermal guard: if the CPU or GPU stays at 100 °C for 3 s while you hold a fan in manual, that
  fan goes to max until things are below 90 °C for 10 s, then returns to your setting.
- If a write fails, the card says `WRITE FAILED`, a half-done change is rolled back to auto, and
  retries back off (2 s up to 30 s) instead of hammering the SMC.
- If macOS keeps taking a fan back, the app re-applies your setting and tells you.
- `--demo` never touches the real fans, and the top-level options can't be combined with a
  subcommand.

## How it works

- The SMC is read and written through IOKit's `AppleSMC` user client. Per fan `n`: `FnAc`
  actual, `FnMn` / `FnMx` range, `FnTg` target, `Fnmd` mode (0 auto, 1 manual). Earlier Apple
  Silicon needed an `Ftst` unlock key; the M5 Pro has none.
- Temperatures: CPU is the hottest `Tp*` sensor, GPU the mean of `Tg*`. Apple doesn't document
  these names, so treat them as a good guess.
- A hardware thread owns the SMC, polls fans at 4 Hz and temperatures at 1 Hz, and runs the
  control policy (re-apply, thermal guard, restore). The UI thread draws at 30 fps, about 1.5% of
  one core.

## Develop

```sh
cargo test                  # unit and render tests
cargo test -- --ignored     # also read the real SMC (no sudo needed)
```

Design and plan: [`docs/design.md`](docs/design.md), [`docs/plan.md`](docs/plan.md).
