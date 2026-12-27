# Kaypro 10 emulator

A Rust emulator for the Kaypro 10. The SDL3 frontend runs on macOS.
Windows and Linux are additional target platforms.
[SDL3 platform support](https://wiki.libsdl.org/SDL3/README-platforms)

## Run the SDL3 frontend on macOS

Build a native app bundle with Rust, Python 3, and Homebrew. Open it in
Finder or drag it to Applications for regular use.
[Kaypro 10 user guide](docs/sdl3-frontend.md)

```sh
brew install sdl3 pkgconf
python3 scripts/package-macos.py
open "target/macos/Kaypro 10.app"
```

## Create blank disk images

Choose **New blank image…** in the **Floppy** or **Winchester** menu, or
create a file from the command line without loading ROMs.

```sh
cargo run --release --locked -- create-floppy blank.img
cargo run --release --locked -- create-hard-disk blank.hd
```

The commands create raw images at new paths. The 400 KiB floppy is ready
to use as a CP/M data disk. The 10,653,696-byte Winchester needs a system
installation for booting. [CP/M Winchester reload](docs/cpm-boot.md)

## Run the headless boot trace

Choose both raw ROM images at launch. A 4 KiB boot image selects the
original 81-180 board. An 8 KiB boot image such as `81-478.u42` selects
the Universal board. Both use a 4 KiB character ROM.

```sh
cargo run --release --locked -- \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31
```

The trace runs until its T-state budget expires or the monitor reads an
unmodeled peripheral. The supplied ROMs initialize the 6545 at 80×25
characters and clear both video RAM planes. The headless video model
provides a digital raster and counts the external wait states.
Headless runs discard serial and parallel printer payloads while preserving
the bus trace and serial frame counts.
[Video notes](docs/video-81-180.md) · [Captured boot trace](docs/traces/81-302-video.csv)

The WD1793 serves one floppy drive and sends DRQ and INTRQ through the
Z80's HALT-gated NMI circuit. Use `--floppy FILE` to mount TeleDisk (`.td0`),
ImageDisk (`.imd`), or raw 400 KiB double-sided Kaypro media. Use
`--t-states 21832000` with the synthetic image described in the floppy notes
to trace the monitor through Read Address.
[Floppy notes](docs/floppy-81-180.md) · [Floppy initialization trace](docs/traces/81-302-floppy.csv)

Use `--hard-disk FILE` to mount a raw or metadata-bearing Kaypro 10
Winchester image. The WD1002-HDO serves the monitor through the buffered
task file at ports `$80–$87`. The Winchester notes include the raw geometry and a
reproducible monitor run with a synthetic disk.
[Winchester notes](docs/winchester-81-180.md) · [Winchester initialization trace](docs/traces/81-302-winchester.csv)

The two Z80 SIOs provide asynchronous serial I/O and the J5 keyboard
interface. Use `--keyboard-byte HEX` to queue a keyboard byte in a headless
run. Repeat the option for additional bytes. Use `--keyboard-at COUNT`
to schedule subsequent bytes at a particular T-state after reset.
Use `--expansion-clock HZ` to override the SIO2 channel B clock.
[Serial notes](docs/serial-81-180.md) · [Serial initialization trace](docs/traces/81-302-serial.csv)

The Kaypro 10 CP/M 2.2H System Load disk boots from `disks/k10hload.td0`.
The [CP/M boot procedure](docs/cpm-boot.md) shows how to reload a scratch
Winchester and reach `A0>` using `--screen`.
Use the [diagnostic floppy procedure](docs/diagnostics.md) to mount
`k10hdiag.img` as C: after the Winchester boots.
Use the [Universal monitor procedure](docs/universal-boot.md) to boot
CP/M 2.2u1 and run the Disk Exerciser.

## CPU core

The Z80A runs at 4 MHz on the Kaypro 10. The CPU library advances one clock
edge per tick, or twice per 250 ns T-state. The board drives the pins and
owns emulated time. The video circuit needs this granularity because it
asserts `/WAIT` during CPU access. [Kaypro 10 Theory of Operation](https://retrocmp.de/kaypro/1984_Kaypro_10_Theory-of-Operation_OCR.pdf)

The CPU uses Emu198x Z80 0.9.4, a Rust core with separate memory, I/O, refresh,
and interrupt-acknowledge signals. It samples `/WAIT` on the relevant falling
edge and inserts complete T-states. The pin interface lets the Kaypro devices
drive the live wait signal and settle data during the stall.
[Emu198x Z80](https://github.com/emu198x/zilog-z80)

The [CPU interface](src/cpu.rs) uses `true` for asserted active-low pins.
Before each tick, drive read data and input levels from the previous CPU
outputs. Use strobe transitions for one-shot device effects. The
[timing tests](tests/cpu_timing.rs) show a small bus wired this way.

The adapter clears the NMOS flag latch on DD and FD prefixes. This corrects
undocumented flag bits 3 and 5 for prefixed SCF and CCF in upstream 0.9.4.
[Hardware observations](https://github.com/hoglet67/Z80Decoder/wiki/Undocumented-Flags) · [Die-level comparison](https://github.com/rejunity/z80-from-schematics/blob/main/docs/known-differences.md)

## Build and test

Use stable Rust and Cargo. Development has been verified with Rust 1.100.1.
The machine library, boot trace binary, and tests run headlessly.

```sh
cargo build --locked
cargo test --locked
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo doc --locked --no-deps
```

With SDL3 installed, run the full suite with
`cargo test --locked --features gui -- --include-ignored`. The modem
tests require permission to bind local loopback TCP sockets.

The headless library cross-builds below were verified from Apple Silicon
macOS. A rustup-managed toolchain supplies the target standard libraries.
A native GUI build needs the target platform's linker, SDK, and SDL3.
[Rust target support](https://doc.rust-lang.org/rustc/platform-support.html) · [Rust SDL3 bindings](https://docs.rs/sdl3/)

```sh
rustup target add x86_64-apple-darwin x86_64-pc-windows-msvc x86_64-unknown-linux-gnu
cargo build --locked --lib --target x86_64-apple-darwin
cargo build --locked --lib --target x86_64-pc-windows-msvc
cargo build --locked --lib --target x86_64-unknown-linux-gnu
```

## CPU validation

The Apple Silicon test run checks opcode fetch and refresh, I/O wait states
and late read data, maskable and non-maskable interrupt entry, and the
prefixed flag-latch correction through Kayproemu's CPU pins.

The upstream 0.9.4 tests passed all 218 default cases and all 67 checkpoints
in each of ZEXDOC and ZEXALL. [ZEX fixture revision](https://github.com/agn453/ZEXALL/tree/8f71d418bae69a476a5a0e5c6e122c8801b8d9f4)

On the public SingleStepTests Z80 corpus at commit `ebe1875d`, upstream 0.9.4
disagreed on 885 prefixed SCF/CCF cases. With the adapter correction applied to
a temporary copy of the upstream core, all 1,604,000 cases matched in both the
final-state and T-state bus-trace suites. The corpus samples whole T-states.
The pin tests exercise half-cycle edges, interrupts, and wait states separately.
[SingleStepTests fixture revision](https://github.com/SingleStepTests/z80/tree/ebe1875d48f374bcfd4b505d8eb8ee751568b5f7)

## Hardware verification

| Check | Result |
| --- | --- |
| Z80A and board bus tests | Opcode fetch, refresh, wait sampling, interrupt entry, ROM banking, and HALT-gated floppy NMI verified with synthetic programs. |
| Original monitor `81-302.u42` | The video and floppy trace rows matched their archived baselines. The serial trace matched byte for byte. The `k10hload.td0` reload produced a Winchester that cold-booted to the CP/M 2.2H prompt. |
| Original Winchester diagnostics | `CHECK` validated all 20,808 sectors with no controller errors. On a separate scratch image, `CHECK` found all 17 sector errors injected by `HDLOC` after export and remount, and `BADLIM` reported three bad allocation blocks. |
| Universal monitor `81-478.u42` | CP/M 2.2u1 reached its prompt. The unmodified Disk Exerciser completed one pass on A: and B: with zero errors and restored the image byte for byte. |

The headless boot check runs `DIR` with each monitor and its matching
Winchester image, then verifies the return to `A0>`. The code review reran
both checks and confirmed that each `--save-hard-disk` export matched its
scratch input byte for byte and the `81-302.u42` serial trace matched the
archived capture.

The model uses generated floppy tracks, fixed Winchester media delays,
frame-level serial I/O, and digital video timing. The optional Universal
RTC and onboard modem remain outside the model.
[Original board and reset](docs/board-81-180.md) ·
[Video timing](docs/video-81-180.md) · [Floppy timing](docs/floppy-81-180.md) ·
[Serial I/O](docs/serial-81-180.md) · [Winchester diagnostics](docs/diagnostics.md) ·
[Universal boot and Disk Exerciser](docs/universal-boot.md)

### Future work on physical hardware

Capture a cold boot on a physical Kaypro 10 for each available board
revision. Record the board revision, monitor ROM, and drive configuration,
then compare the captures with emulator runs using matching inputs.
Prioritize reset and ROM banking, video `/WAIT` and transparent RAM access
on the Universal gate array, floppy DRQ and INTRQ relative to HALT and
`/NMI`, Winchester seek and sector timing, and serial frame timing.
Record observed differences alongside the emulator traces.

Keep firmware, disk images and reference scans local unless their terms
permit redistribution. See [third-party notices](THIRD_PARTY.md).
