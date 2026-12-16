# myfan Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A ratatui TUI that watches and drives the two fans of an M5 Pro MacBook Pro, with smooth motion and fail-safe return to automatic control.

**Architecture:** A hardware thread owns an SMC connection (or a simulator), polls fans at 4 Hz and temps at 1 Hz, and runs a pure control policy (re-apply, thermal guard, restore). The UI thread runs a 30 fps loop: keys become commands, snapshots feed springs, widgets draw, tachyonfx post-processes the buffer.

**Tech Stack:** Rust 2024 (1.94), ratatui 0.30.2 (crossterm via `ratatui::crossterm`), tachyonfx 0.25.3, clap 4, signal-hook 0.4, libc 0.2, anyhow 1. IOKit through hand-written FFI.

**Spec:** `docs/design.md`

## Global Constraints

- Edition 2024: FFI blocks are `unsafe extern "C"`.
- `tachyonfx = { version = "0.25.3", default-features = false, features = ["std"] }` (no DSL).
- No SMC crates; IOKit via FFI, `#[link(name = "IOKit", kind = "framework")]`.
- SMC struct is 80 bytes; selector 2; commands: read bytes 5, write bytes 6, read index 8, read key info 9.
- Fan keys per fan `n`: `FnAc`, `FnMn`, `FnMx`, `FnTg` (`flt `, little-endian f32), `Fnmd` (`ui8`, 0 auto, 1 manual); `FnMd` accepted as fallback mode key. `FNum` (`ui8`) is the fan count.
- Every target rpm is clamped to the fan's `[Mn, Mx]` before writing.
- Every exit path returns all fans to auto when running as root on real hardware. Demo mode never touches the SMC.
- Fans are numbered from 1 in all user-facing text ("Fan 1"); 0-based internally.
- Thermal guard defaults: on ≥ 100 °C sustained 3 s, off < 90 °C sustained 10 s; `--guard 0` disables.
- Polling: fans 4 Hz, temps 1 Hz. History: 60 s.
- Commits: short, plain, spoken-language messages; no co-author trailer.

## Review Focus

- Tiny or resized terminals (e.g. 40×12, 20×6): rendering must degrade (drop rotor, then big digits), never panic on area math. Test: Task 7 renders at 120×40, 80×24, 40×12, 20×6.
- Hardware read errors mid-session: the worker keeps running, keeps the last good readings and reports a notice instead of crashing. Test: Task 4 `worker_survives_read_errors`.
- Key auto-repeat floods and range edges: holding ↑ at the top never exceeds max; holding ↓ never goes below min. Test: Task 6 `up_clamps_at_max`, `down_clamps_at_min`.
- Bad readings (max ≤ min, zero, NaN): fractions must stay finite in [0, 1]. Test: Task 5 `fraction_is_safe`.
- Missing temperature sensors: temps show "—", guard never fires. Test: Task 4 `guard_ignores_missing_temps`.

---

### Task 1: SMC layer

**Files:**
- Create: `Cargo.toml`, `.gitignore`, `src/main.rs` (stub), `src/smc.rs`

**Interfaces:**
- Produces:
  - `pub type FourCC = u32`; `pub const fn fourcc(s: &[u8; 4]) -> FourCC`; `pub fn fourcc_to_string(k: FourCC) -> String`
  - `pub struct KeyInfo { pub size: u32, pub data_type: FourCC, pub attributes: u8 }`
  - `pub enum SmcError { ServiceNotFound, Open(i32), NotPrivileged, KeyNotFound(FourCC), Call(i32), Status(u8), Type { key: FourCC, found: FourCC } }` (+ `Display`, `std::error::Error`)
  - `pub struct Smc` with `open()`, `key_info(key)`, `read_raw(key) -> (KeyInfo, [u8; 32])`, `read_f32`, `read_u8`, `write_f32(key, f32)`, `write_u8(key, u8)`, `key_count()`, `key_at(index) -> FourCC`; `Drop` closes the connection.
  - `pub fn decode_number(data_type: FourCC, bytes: &[u8]) -> Option<f64>` for `flt `, `ui8 `, `ui16`, `ui32`, `sp78`, `fpe2`, `flag`.

- [ ] **Step 1: Write failing tests** in `src/smc.rs`:
  - `param_struct_is_80_bytes`: `size_of::<SmcParam>() == 80`
  - `fourcc_round_trip`: `fourcc_to_string(fourcc(b"F0Ac")) == "F0Ac"`, `fourcc(b"#KEY") == 0x234B4559`
  - `decodes_flt_little_endian`: `decode_number(fourcc(b"flt "), &2320.0f32.to_le_bytes()) == Some(2320.0)`
  - `decodes_big_endian_ints`: `ui16 [0x96,0x00] → 38400`, `ui32 [0,0,0x0E,0x1B] → 3611`, `sp78 [0x1A,0x80] → 26.5`, `fpe2 [0x1F,0x40] → 2000.0`
  - `reads_fan_count_live` (`#[ignore]`, needs the Mac): `Smc::open()?.read_u8(fourcc(b"FNum"))? >= 1`
- [ ] **Step 2:** `cargo test` → fails to compile (items missing).
- [ ] **Step 3: Implement** `src/smc.rs`. Map `kr == 0xE00002C1u32 as i32` to `NotPrivileged`, SMC status `0x84` to `KeyNotFound`. Cache `KeyInfo` per key. `write_*` check the key's type/size first.
- [ ] **Step 4:** `cargo test` passes; `cargo test -- --ignored reads_fan_count_live` passes on the Mac.
- [ ] **Step 5: Commit** — `git commit -m "talk to the SMC"`

### Task 2: Hardware backends

**Files:**
- Create: `src/hw/mod.rs`, `src/hw/smc_hw.rs`, `src/hw/sim.rs`

**Interfaces:**
- Consumes: `Smc`, `fourcc`, `decode_number` (Task 1)
- Produces:
  - `pub enum FanMode { Auto, Manual }`
  - `pub struct FanReading { pub actual: f32, pub min: f32, pub max: f32, pub target: f32, pub mode: FanMode }`
  - `pub struct Temps { pub cpu: Option<f32>, pub gpu: Option<f32> }` (`Default`, `Copy`)
  - `pub trait Hardware: Send { fn fan_count(&self) -> usize; fn read_fan(&mut self, fan: usize) -> anyhow::Result<FanReading>; fn read_temps(&mut self) -> anyhow::Result<Temps>; fn set_manual(&mut self, fan: usize, rpm: f32) -> anyhow::Result<()>; fn set_auto(&mut self, fan: usize) -> anyhow::Result<()>; fn can_write(&self) -> bool; fn label(&self) -> String; }`
  - `pub fn is_root() -> bool`
  - `SmcHardware::open() -> anyhow::Result<SmcHardware>`; `can_write` = root and every fan has a mode key and `flt ` target. Temps: on first `read_temps`, enumerate all keys once and keep `Tp*` / `Tg*` keys of type `flt `; CPU = max, GPU = mean, values outside (5, 130) °C ignored. Label from sysctl `machdep.cpu.brand_string` and `hw.model`: `"Apple M5 Pro · Mac17,9"`.
  - `SimHardware::new(seed: u64) -> SimHardware`, `pub fn step(&mut self, dt: f32)`. Two fans, range 2317–7826; spin-up lag τ 1.5 s (down 2.5 s), ±6 rpm noise; auto target follows simulated CPU temp (55 °C → min, 95 °C → max); random-walk load drives temps. Label `"Simulated fans"`.

- [ ] **Step 1: Write failing tests** in `src/hw/sim.rs`:
  - `sim_spins_up_toward_target`: `set_manual(0, 5000)`, `step(0.1)` ×60 → `|actual − 5000| < 150`
  - `sim_clamps_manual_target`: `set_manual(0, 99_999)` → `read_fan(0).target == 7826`
  - `sim_auto_returns_control`: manual then `set_auto(0)` → `mode == Auto`
  - in `src/hw/smc_hw.rs`, `#[ignore]` `reads_real_fans`: `fan_count() == 2`, `min > 0`, `max > min`, temps `cpu.is_some()`
- [ ] **Step 2:** `cargo test` fails.
- [ ] **Step 3: Implement** the trait, `SmcHardware` and `SimHardware`.
- [ ] **Step 4:** `cargo test` passes; ignored live test passes without sudo.
- [ ] **Step 5: Commit** — `git commit -m "read the fans and temps, add simulated fans"`

### Task 3: CLI, status, reset, selftest, safety

**Files:**
- Create: `src/cli.rs`, `src/safety.rs`, `src/selftest.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `Hardware`, `SmcHardware`, `is_root` (Task 2)
- Produces:
  - `cli::Cli { cmd: Option<Cmd>, demo: bool, fps: u16 (default 30, clamp 5..=120), no_anim: bool, guard: f32 (default 100.0) }`; `Cmd::{Status, Reset, Selftest { fan: usize = 1, rpm: f32 = 4000.0, seconds: u32 = 10 }}`
  - `safety::restore_all_auto() -> anyhow::Result<usize>` (fresh `SmcHardware`, `set_auto` on every fan)
  - `safety::install_panic_hook()` (restores fans then chains the previous hook; installed only for real hardware as root)
  - `safety::shutdown_flag() -> anyhow::Result<Arc<AtomicBool>>` (SIGINT, SIGTERM, SIGHUP)
- Copy:
  - not root for `reset`/`selftest`: `"<cmd> needs root. Run: sudo myfan <cmd>"`
  - reset success: `"Fan 1 and Fan 2 are back on automatic control."` (generalize for N)
  - selftest result lines: `"Manual control works."`, `"The SMC accepted the writes but the fan did not follow."`, `"macOS switched the fan back to auto after Ns."`, `"Write rejected: <error>"`

- [ ] **Step 1: Write failing test** `cli_parses_defaults` in `src/cli.rs`: `Cli::parse_from(["myfan"])` → `fps == 30`, `guard == 100.0`, `cmd.is_none()`; `["myfan","selftest","--rpm","5000"]` → `rpm == 5000.0`.
- [ ] **Step 2:** fails. **Step 3:** implement. Selftest prints a row per second (`mode`, `target`, `actual`), restores auto on completion, on Ctrl-C (signal flag) and on unwind (drop guard), then a verdict: works if final actual within 15% of the request.
- [ ] **Step 4:** `cargo test` passes; `cargo run -- status` shows both fans and temps; `cargo run -- reset` without sudo prints the root message and exits 1.
- [ ] **Step 5: Commit** — `git commit -m "add status, reset and selftest commands"`

### Task 4: Control policy and hardware thread

**Files:**
- Create: `src/control.rs`, `src/worker.rs`

**Interfaces:**
- Consumes: `FanReading`, `FanMode`, `Temps`, `Hardware` (Task 2)
- Produces:
  - `pub enum Desired { Auto, Manual(f32) }`
  - `pub enum Action { SetManual { fan: usize, rpm: f32 }, SetAuto { fan: usize } }`
  - `pub enum Notice { LeftoverReset { fan: usize }, GuardOn, GuardOff, Overridden { fan: usize }, ReadFailed(String), WriteFailed(String) }`
  - `pub struct GuardConfig { pub on_celsius: f32, pub off_celsius: f32, pub on_after: Duration, pub off_after: Duration }` + `GuardConfig::with_threshold(c: f32)` (0 → disabled)
  - `Controller::new(fans: usize, guard: GuardConfig)`, `startup(&mut self, &[FanReading]) -> (Vec<Action>, Vec<Notice>)`, `request(&mut self, fan, Desired, now) -> Vec<Action>`, `on_fans(&mut self, &[FanReading], now) -> (Vec<Action>, Vec<Notice>)`, `on_temps(&mut self, Temps, now) -> (Vec<Action>, Vec<Notice>)`, `shutdown(&self) -> Vec<Action>`, `desired(&self, fan) -> Desired`, `guard_active(&self) -> bool`
  - `worker::Command::Set { fans: Vec<usize>, desired: Desired }`
  - `worker::Snapshot { fans: Vec<Option<FanReading>>, desired: Vec<Desired>, temps: Option<Temps>, notices: Vec<Notice>, guard_active: bool }`
  - `Worker::spawn(hw: Box<dyn Hardware>, guard: GuardConfig) -> Worker`, `send(&self, Command)`, `drain(&self) -> Vec<Snapshot>`, `shutdown(self)`; `Drop` shuts down and joins. The thread owns the hardware in a guard whose `Drop` sets every fan to auto when `can_write()`.
- Rules: re-apply when desired is manual and the reading shows auto or a target more than 50 rpm off, at least 1 s after our last write; 3 re-applies within 30 s → one `Overridden` notice. Guard targets the fan's `max` while active, for manual fans only. Commands are drained and coalesced before writing.

- [ ] **Step 1: Write failing tests** in `src/control.rs` (synthetic `Instant`s):
  - `startup_resets_leftover_manual`: reading mode Manual → `[SetAuto{fan}]` + `LeftoverReset`
  - `request_manual_writes_clamped`: `request(0, Manual(9000))` with max 7826 → `SetManual{rpm: 7826}`
  - `reapplies_when_overridden`: desired manual, reading Auto 2 s later → `SetManual`; third time in 30 s also yields `Overridden`
  - `no_reapply_within_grace`: reading Auto 0.5 s after write → no action
  - `guard_engages_after_sustained_heat`: 101 °C at t=0 and t=3.1 s → `SetManual{rpm: max}` + `GuardOn`; auto fans untouched
  - `guard_releases_after_cooldown`: then 85 °C for 10.1 s → `SetManual{rpm: user's}` + `GuardOff`
  - `guard_ignores_missing_temps`: `Temps::default()` forever → no actions
  - `shutdown_sets_all_auto`: 2 fans → two `SetAuto`
  - in `src/worker.rs`: `worker_applies_commands` (SimHardware, `Set{[0], Manual(5000)}`, within 2 s a snapshot shows `target == 5000`), `worker_survives_read_errors` (a test `Hardware` failing every other read keeps producing snapshots with `ReadFailed` notices), `worker_restores_on_shutdown` (test hardware records `set_auto` calls for every fan after `shutdown()`)
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** `cargo test` passes.
- [ ] **Step 5: Commit** — `git commit -m "add the hardware thread and thermal guard"`

### Task 5: Motion math and colors

**Files:**
- Create: `src/anim.rs`, `src/ui/mod.rs` (module root), `src/ui/theme.rs`

**Interfaces:**
- Produces:
  - `Spring { pos, vel, target }`: `new(pos: f32, omega: f32)`, `set_target(f32)`, `snap(f32)`, `step(dt: f32)`, `settled() -> bool`. Exact critically damped update: `x(t) = (x0 + (v0 + ωx0)t)e^(−ωt)`.
  - `pub fn fraction(rpm: f32, min: f32, max: f32) -> f32` (finite, clamped to [0, 1]; 0 when `max <= min` or inputs are not finite)
  - `pub fn rotor_speed(frac: f32, actual: f32) -> f32` rev/s: 0 when `actual < 50`, else `0.35 + 1.65·frac`
  - `theme::heat(frac: f32) -> (u8, u8, u8)`: OKLab interpolation through teal `#2DD4BF` → amber `#F59E0B` → red `#EF4444`
  - `theme::rgb_to_ansi256(r, g, b) -> u8`; `Theme { truecolor: bool }` with `Theme::detect()` (`COLORTERM` contains `truecolor`/`24bit`) and `color(rgb) -> Color`
  - Palette: text `#D8DEE9`, dim `#8A93A6`, faint `#3B4252`, border `#434C5E`, border active `#E5E9F0`, manual `#F59E0B`, warn `#EF4444`

- [ ] **Step 1: Write failing tests**: `spring_converges` (|pos−target| < 0.01 after 2 s at ω=12), `spring_no_overshoot_from_rest`, `spring_stable_with_big_dt` (dt=1.0 stays finite), `fraction_is_safe` (max≤min → 0, NaN → 0, >max → 1), `heat_endpoints` (0 → teal, 0.5 → amber, 1 → red, ±1 per channel), `ansi256_maps_pure_colors` (`(255,0,0) → 196`, `(0,0,0) → 16`, `(128,128,128) → 244`).
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** passes.
- [ ] **Step 5: Commit** — `git commit -m "add springs and the heat colors"`

### Task 6: App state and keys

**Files:**
- Create: `src/app.rs`

**Interfaces:**
- Consumes: `Command`, `Snapshot`, `Desired`, `Notice` (Task 4); `Spring`, `fraction`, `rotor_speed` (Task 5)
- Produces:
  - `FanView { reading: Option<FanReading>, desired: Desired, history: VecDeque<f32> (240), rpm: Spring, fill: Spring, tick: Spring, phase: f32 }`
  - `App { label, fans: Vec<FanView>, selected: usize, linked: bool, writable: bool, demo: bool, animate: bool, temps: Temps, cpu_history, gpu_history: VecDeque<f32> (60), guard_active: bool, help: bool, toast: Option<Toast>, quit: bool, events: Vec<UiEvent> }`
  - `App::new(label: String, fans: usize, writable: bool, demo: bool, animate: bool)`, `on_key(&mut self, KeyEvent) -> Vec<Command>`, `on_snapshot(&mut self, Snapshot, now: Instant)`, `tick(&mut self, dt: f32)`, `targets(&self) -> Vec<usize>`
  - `UiEvent::{SelectionChanged, ModeChanged(usize), HelpOpened, Toast}`; `Toast { text: String, at: Instant }`
- Keys and copy as in the spec. Read-only toast: `"Read-only. Run with sudo to change fan speeds."`. Notice toasts: `"Fan N was left in manual by an earlier session. Back on auto."`, `"Thermal guard: fans at max until things cool down."`, `"Thermal guard off. Back to your setting."`, `"macOS keeps taking Fan N back."`.
- ↑/↓ from auto start at the actual rpm rounded to the nearest 100. Linked mode uses the selected fan's base and sends one rpm for all fans. Commands update `desired` optimistically.

- [ ] **Step 1: Write failing tests**: `level_keys_map_evenly` (`'1'` → 2317, `'3'` → 5071.5, `'5'` → 7826), `up_from_auto_starts_at_actual` (actual 2499 → Manual(2600)), `up_clamps_at_max` (100× Up from 7700 → 7826), `down_clamps_at_min`, `zero_sets_auto`, `linked_sends_both_fans`, `arrows_move_selection_and_unlink`, `read_only_sends_nothing_and_toasts`, `esc_closes_help_before_quitting`, `snapshot_updates_history_and_toasts_notices`.
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** passes.
- [ ] **Step 5: Commit** — `git commit -m "handle keys and app state"`

### Task 7: Dashboard and main loop

**Files:**
- Create: `src/ui/header.rs`, `src/ui/card.rs`, `src/ui/gauge.rs`, `src/ui/digits.rs`, `src/ui/help.rs`, `src/tui.rs`
- Modify: `src/ui/mod.rs`, `src/main.rs`

**Interfaces:**
- Consumes: `App` (Task 6), `Theme` (Task 5), `Worker` (Task 4), `safety` (Task 3)
- Produces:
  - `ui::draw(frame: &mut Frame, app: &App, theme: &Theme) -> Layout` where `ui::Layout { header: Rect, cards: Vec<Rect>, footer: Rect, help: Option<Rect> }` (effects need the rects)
  - `digits::render(n: u32, x: u16, y: u16, buf: &mut Buffer, style: Style)` 3-row box-drawing digits with thousands gap; `digits::width(n: u32) -> u16`
  - `gauge::FanGauge { fill: f32, tick: Option<f32>, theme }` (`Widget`): heavy line `━` colored by heat per cell, light `─` empty in faint, `┃` tick in text color
  - `tui::run(cli: &Cli) -> anyhow::Result<()>`: picks `SimHardware` (`--demo`) or `SmcHardware`, installs panic hook (real + root), registers shutdown flag, spawns worker, loop at `fps`: poll keys with frame timeout, apply commands, drain snapshots, `tick`, draw. On quit or signal: send shutdown, join worker, restore terminal.
- Layout: header 1 row, blank row, cards, footer 1 row. Cards side by side when width ≥ 72, stacked otherwise. Card inner: stats block 7 rows (digits 3, gauge 1, labels 1, history 2); rotor gets the rest when ≥ 5 rows (cap 12, width = 2×height); plain one-line rpm when inner width < 28 or height < 7; just the rpm line when height < 3.

- [ ] **Step 1: Write failing tests** in `src/ui/mod.rs` using `TestBackend`: `renders_at_common_sizes` (120×40 and 80×24 contain `"FAN 1"`, `"FAN 2"`, `"rpm"`, `"AUTO"`), `renders_tiny_without_panic` (40×12, 20×6, 1×1), `read_only_banner_shows` (`writable=false` → `"READ-ONLY"` in header), `digits_width_matches_render`.
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** `cargo test` passes; `cargo run -- --demo` shows the dashboard and responds to keys.
- [ ] **Step 5: Commit** — `git commit -m "draw the dashboard"`

### Task 8: Rotor and transitions

**Files:**
- Create: `src/ui/rotor.rs`, `src/ui/fx.rs`
- Modify: `src/ui/card.rs`, `src/tui.rs`

**Interfaces:**
- Consumes: `App.fans[i].phase`, `ui::Layout` (Task 7)
- Produces:
  - `rotor::rasterize(cols: u16, rows: u16, phase: f32, speed: f32) -> Vec<RotorCell>` where `RotorCell { bits: u8, intensity: f32 }`, row-major; 5 swept blades, hub, faint shroud ring; trail behind each blade scales with `speed`. Braille bits: (0,0)=0x01 (0,1)=0x02 (0,2)=0x04 (1,0)=0x08 (1,1)=0x10 (1,2)=0x20 (0,3)=0x40 (1,3)=0x80.
  - `rotor::Rotor { phase, speed, frac, theme }` (`Widget`): cell char `U+2800 + bits`, color = heat(frac) scaled by intensity.
  - `fx::Fx`: `new(enabled: bool)`, `startup(area)`, `selection(card: Rect)`, `mode(card: Rect)`, `help(area: Rect)`, `toast(footer: Rect)`, `quit(area)`, `process(dt: Duration, buf, area)`, `running() -> bool`. Unique keys per slot so repeats replace instead of stacking. Startup: coalesce + fade from black 700 ms; selection: border fade from white 400 ms (`CellFilter::Outer(Margin::new(1, 1))`); mode: fade from heat color 500 ms; help: sweep in from top 280 ms; toast: fade in 250 ms; quit: fade to black 400 ms, then exit.
  - `--no-anim`: springs snap, phase frozen, `Fx` disabled, redraw only on input or snapshots.

- [ ] **Step 1: Write failing tests** in `src/ui/rotor.rs`: `braille_bit_layout` (single dot at each of the 8 positions maps to the listed bit), `rotor_has_hub_and_blades` (8×4 cells at phase 0 → center cell non-empty, ≥ 30% cells non-empty), `rotor_rotates` (phase 0 vs phase 0.3 rad differ), `trail_grows_with_speed` (sum of intensity at speed 2.0 > speed 0.4).
- [ ] **Step 2:** fails. **Step 3:** implement. **Step 4:** passes; `cargo run -- --demo` spins.
- [ ] **Step 5: Commit** — `git commit -m "spin the rotors and add transitions"`

### Task 9: Verify and document

**Files:**
- Create: `README.md`

- [ ] **Step 1:** `cargo build --release`, `cargo test`, `cargo clippy -- -D warnings`.
- [ ] **Step 2:** In a separate tmux server (`tmux -L myfan-check`), run `--demo` at 120×40 and 80×24: capture panes, send keys (`→ b 3 ↑ 0 ? q`), confirm layout, toasts, quit. Measure CPU with `ps -o %cpu` over 10 s (target ≈1% of a core at 30 fps; tune if far off).
- [ ] **Step 3:** Run the real binary without sudo in the same way: real rpm and temps, READ-ONLY banner, control keys toast.
- [ ] **Step 4:** README: what it is, build, `sudo myfan`, keys, safety, `reset`, `selftest`, demo.
- [ ] **Step 5: Commit** — `git commit -m "add a readme"`
- [ ] **Step 6:** Hand over: the owner runs `sudo ./target/release/myfan selftest`, then `sudo ./target/release/myfan`.
