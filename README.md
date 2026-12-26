# Kaypro 10 emulator

A Rust emulator for the Kaypro 10. The desktop frontend will use SDL3, with
Apple Silicon macOS as the initial development host and Intel macOS, Windows,
and Linux as additional targets. [SDL3 platform support](https://wiki.libsdl.org/SDL3/README-platforms)

## Run the headless boot trace

Choose both ROM images at launch. Each file must be a raw 4 KiB image for
the 81-180 board. Change the two paths to use another compatible ROM pair.

```sh
cargo run --release --locked -- \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31
```

The current machine executes the monitor up to its first read from an
unmodeled peripheral. The supplied pair reaches the 6545 status read at
port `$1C`. See the [81-180 board notes](docs/board-81-180.md) and the
[captured boot trace](docs/traces/81-302-reset.csv).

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

The headless library cross-builds below were verified from Apple Silicon
macOS. A rustup-managed toolchain supplies the target standard libraries.
The future SDL3 application will also need the target platform's linker,
SDK, and SDL3 build or library.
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

## Machine roadmap

1. Implement the 6545 video subsystem and its wait states so the monitor can
   complete display initialization.
2. Implement keyboard and serial I/O, then the floppy and
   hard disk interfaces. Verify a CP/M boot with the corresponding images.
3. Add the SDL3 frontend and verify native desktop builds on macOS, Windows,
   and Linux.

Keep firmware, disk images and reference scans local unless their terms
permit redistribution. See [third-party notices](THIRD_PARTY.md).
