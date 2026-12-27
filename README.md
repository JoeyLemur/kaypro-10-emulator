# Kaypro 10 emulator

A Rust emulator for the Kaypro 10. The SDL3 frontend runs on macOS.
Windows and Linux are additional target platforms.
[SDL3 platform support](https://wiki.libsdl.org/SDL3/README-platforms)

- [Usage](USAGE.md) covers the macOS app, disk images, and headless boot traces.
- [Build](BUILD.md) covers macOS packaging, tests, and headless cross-builds.

## Features

- 4 MHz Z80A emulation at half-T-state resolution, with Kaypro ROM/RAM
  banking and 6545 video wait states.
- Boot CP/M 2.2H with the original `81-302.u42` monitor or CP/M 2.2u1
  with the Universal `81-478.u42` monitor.
- Resizable SDL3 display with serial keyboard input, drive activity
  indicators, and saved ROM and Winchester selections.
- WD1793 floppy controller with raw, ImageDisk (`.imd`), and TeleDisk
  (`.td0`) image support. Save floppy changes as raw or ImageDisk.
- WD1002-HDO Winchester emulation with persistent sector error metadata.
  Create blank images for either drive and save changes to new files.
- Parallel and serial printer capture with append and overwrite options.
- Hayes-compatible virtual modem for dialing BBSes over raw TCP or Telnet.
- Headless boot traces with screen dumps and scripted keyboard input.

## License

The emulator source code and project documentation are available under the
[MIT License](LICENSE.md). See [third-party notices](THIRD_PARTY.md) for the
licenses that apply to dependencies, bundled fonts, and other third-party
material.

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

[CPU validation results](BUILD.md#cpu-validation)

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
