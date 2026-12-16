# myfan — design

Approved 2026-12-16.

## Intent

A terminal UI for watching and driving the two fans of a MacBook Pro (M5 Pro), built with
[ratatui](https://ratatui.rs). It is a for-fun project with no specific workload behind it, so polish and
motion matter as much as function.

## Goals

- Pick a fan (or both), set its speed in fine rpm steps or five levels, hand it back to macOS.
- A clean, animated UI: a rotor that spins with the real rpm, numbers and bars that glide, transitions.
- Never leave the fans in a bad state.

## Non-goals (v1)

- Temperature curves and a background service (approach B below). Possible later.
- Other Macs (Intel, other Apple Silicon key layouts). The app refuses cleanly instead of guessing.
- Running a fan below Apple's minimum.

## Anti-goals

- A fan tool that heats the Mac: target about 1% of one core while animating.
- Fans stuck in manual mode after the app exits.

## Constraints (read-only SMC probe, 2026-12-16)

- Mac17,9, Apple M5 Pro, macOS 27.0.1. Rust 1.94. tmux with truecolor.
- `FNum` = 2. Per fan `n`:
  - `FnAc` `flt` actual rpm, `FnMn` / `FnMx` `flt` min/max (2317 / 7826)
  - `FnTg` `flt` target rpm, writable
  - `Fnmd` `ui8` mode, writable, 0 = auto
- `flt` is a little-endian f32. Integer types are big-endian.
- No `Ftst` unlock key (some earlier Apple Silicon Macs needed one). The write path stays unverified
  until `sudo myfan selftest` runs on the machine.
- Reads work without root; writes need root.
- About 250 readable `T*` temperature keys. CPU = hottest `Tp*`, GPU = mean of `Tg*`. Apple does not
  document these names, so this is a heuristic.

## Approaches

- **A — `sudo myfan` (chosen).** The TUI talks to the SMC directly and hands the fans back to macOS on
  every exit path. Without root it runs read-only. One binary, nothing installed, nothing left running.
- **B — background helper (deferred).** A root launchd service owns the fans; an unprivileged TUI
  connects over a Unix socket; settings survive closing the TUI. About twice the work plus an
  install step. The `Hardware` trait is the seam where B would plug in later.

## Screen

```
 myfan   MacBook Pro · M5 Pro                CPU 74°C ▃▅▆   GPU 64°C ▂▂▃
╭─ ● FAN 1 ────────────────────────╮╭─ ○ FAN 2 ────────────────────────╮
│              ╲ │ ╱               ││              ╲ │ ╱               │
│            ──  ◉  ──             ││            ──  ◉  ──             │
│              ╱ │ ╲               ││              ╱ │ ╲               │
│  4,180 rpm               MANUAL  ││  2,506 rpm                 AUTO  │
│  ━━━━━━━━━━──┃─────────────────  ││  ━─────────────────────────────  │
│  2,317     target 4,600   7,826  ││  2,317                    7,826  │
│  ▁▁▁▁▁▁▁▁▁▁▁▁▁▂▃▄▅▅▆▆▆▆▆▆▆▆▆▆▆▆  ││  ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁  │
╰──────────────────────────────────╯╰──────────────────────────────────╯
 ←→ fan  b both  ↑↓ ±100 rpm  1-5 level  0 auto  ? help  q quit
```

- The rotor is a braille drawing. The rpm is shown in large digits when there is room.
- The selected card gets the accent border; with `b` both cards light up and move together.
- Cards stack in narrow terminals; the rotor and large digits drop out when there is no room.
- A read-only banner shows when not running as root. Short notices (toasts) appear in the footer.

## Keys

| Key | Action |
|---|---|
| `←` `→` / `h` `l` / `Tab` | select fan (leaves "both") |
| `b` | toggle both fans together |
| `↑` `↓` / `k` `j` | ±100 rpm; from auto it starts at the current speed |
| `1`–`5` | levels, evenly spaced from min to max |
| `0` / `a` | back to auto |
| `?` | help |
| `q` / `Esc` / `Ctrl-C` | quit (fans return to auto) |

Changes apply immediately and are always clamped to the fan's own min/max.

## Motion

- Rotor spins at a visual speed proportional to the fan's real rpm, with a motion trail. 30 fps.
- The rpm readout, gauge fill and target tick follow critically damped springs, so 4 Hz samples look
  continuous.
- After a change the fill visibly chases the target tick as the real fan spins up.
- One heat ramp (teal → amber → red by fraction of max), interpolated in OKLab, shared by rotor,
  gauge and history. 256-color fallback when the terminal lacks truecolor.
- tachyonfx: fade-in on launch, a sweep on fan switch, a flash on AUTO↔MANUAL, help overlay
  transition, fade-out on quit.
- `--fps <n>` (default 30) and `--no-anim`.

## Safety

- Targets are clamped to the fan's `Mn`/`Mx`.
- Every exit returns fans to auto: `q`, `Ctrl-C`, SIGINT/SIGTERM/SIGHUP (closing the pane), panic.
  Three layers: the hardware thread restores on shutdown and on unwind; the panic hook restores
  through a fresh SMC connection.
- `kill -9` cannot be caught: `sudo myfan reset` exists for it, and at startup fans left in manual
  mode are returned to auto with a notice.
- Thermal guard: if CPU or GPU stays at or above 100 °C (`--guard`) for 3 s while a fan is held in
  manual, that fan goes to max until temps fall below 90 °C for 10 s, then returns to the user's
  setting. It only ever adds cooling.
- If macOS takes a fan back while the user holds it in manual, the app re-applies the setting and
  warns when that keeps happening.
- Added after the final review: a closed terminal can wedge crossterm's input reader, so the
  hardware thread watches the shutdown flag itself and a watchdog thread ends the process once the
  fans are handed back. Hand-backs retry three times and confirm by reading the mode; a failure is
  reported on exit with the `sudo myfan reset` hint. A failed target write rolls the fan back to
  auto, retries back off (2–30 s) without counting as a macOS override, and the card shows
  `WRITE FAILED`. `--demo` cannot be combined with a subcommand.

## Architecture

Single Rust crate, binary `myfan`. ratatui 0.30, crossterm (via ratatui), tachyonfx 0.25, clap,
signal-hook, libc.

- `smc` — thin IOKit FFI to the AppleSMC user client; key info cache; value codecs. No SMC crate.
- `hw` — `Hardware` trait; `SmcHardware` (real) and `SimHardware` (simulated fans with spin-up lag
  and a simulated thermal load, used by `--demo` and tests).
- `control` — pure policy: desired state per fan, re-apply on override, thermal guard. Unit-tested
  with synthetic time.
- `worker` — the hardware thread. Owns the `Hardware`, polls fans at 4 Hz and temps at 1 Hz, applies
  UI commands, runs `control`, sends snapshots. The UI never blocks on hardware.
- `app` — UI state and key handling, returning commands. Unit-tested.
- `anim` — springs, rotor phase.
- `ui` — layout, header, fan card, rotor, gauge, big digits, help, theme, effects.
- `safety` — signal flags, panic hook, `restore_all_auto`.

## CLI

```
myfan                 TUI (read-only without sudo)
myfan --demo          TUI with simulated fans
myfan status          print fans and temperatures
sudo myfan reset      hand every fan back to auto
sudo myfan selftest   fan 1 → 4,000 rpm for 10 s, log each second, restore auto
```

## Verification

- Unit tests for codecs, springs, ramp, rotor raster, control policy, key handling.
- Render tests with ratatui's `TestBackend` at several sizes.
- Demo and read-only runs inside a detached tmux session: screen captures, key input, CPU usage.
- Hardware writes need root, so the final check is the owner running `sudo myfan selftest` and
  `sudo myfan`.
