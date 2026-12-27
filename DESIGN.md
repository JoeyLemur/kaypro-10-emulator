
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


## CPU validation

The Apple Silicon test run checks opcode fetch and refresh, I/O wait states
and late read data, maskable and non-maskable interrupt entry, and the
prefixed flag-latch correction through kaypro-10-emulator's CPU pins.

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
