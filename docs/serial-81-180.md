# Kaypro 10 81-180 serial I/O

The serial wiring follows drawing 81-181, sheets 2A and 2E (PDF pages 4
and 8). The September 1985 Kaypro Technical Manual covers the keyboard
cable in section 13 and the I/O ports in section 16. The SIO register
behavior follows the Serial Input/Output chapter of Zilog's Z80 CPU
Peripherals manual.
[Kaypro schematics](https://retrocmp.de/kaypro/1982_Kaypro_10_83_Schematics_NLS.pdf) · [Kaypro Technical Manual](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf) · [Zilog Z80 CPU Peripherals](https://computers.baffa.tec.br/pages/datasheet/zilog_z80_family.pdf#page=245)

## Board decode and clocks

| Circuit | Base ports | Clock or connector |
| --- | --- | --- |
| U23 SIO1 A | `$04` data, `$06` control | J3 modem, U16 BAUDA |
| U23 SIO1 B | `$05` data, `$07` control | J5 TTL keyboard, fixed U53/U59 clock |
| U27 SIO2 A | `$0C` data, `$0E` control | J4 serial printer, U16 BAUDB |
| U27 SIO2 B | `$0D` data, `$0F` control | Expansion pads, external clock at E8 |
| U16 WD1943/COM8116 | `$00–$03` BAUDA, `$08–$0B` BAUDB | Write-only rate latches use D3–D0 and a 5.0688 MHz crystal |

U19 decodes A7 and A4–A2, so each block also appears at offsets
`$20`, `$40`, and `$60`. On the 81-180, A0 selects channel A or B on both
chips, and A1 selects data or control. Serial I/O adds zero external
CPU wait states. U27 has priority over U23 on the interrupt daisy chain.
Within each controller, channel A precedes B, and receive precedes
transmit and external/status. The board drives `/INT`, supplies the
SIO vector for an `/M1` and `/IORQ` acknowledge, and passes RETI opcode
fetches to the daisy chain.
[Kaypro 10 Theory of Operation, I/O and baud clocks](https://retrocmp.de/kaypro/1984_Kaypro_10_Theory-of-Operation_OCR.pdf#page=9) · [Zilog SIO interrupt priorities and vectors](https://computers.baffa.tec.br/pages/datasheet/zilog_z80_family.pdf#page=248)

J5 pin 2 carries keyboard-to-computer data and pin 4 carries the reverse
direction. U23 B's active-low CTS and DCD inputs are tied low. U53 divides
1 MHz by 13, and U59 divides that output by 16. The resulting
4,807.692 Hz SIO clock and WR4's ×16 setting give 300.481 baud.
The keyboard uses eight data bits, no parity, and one stop bit. One
character takes 266,240 CPU edges in the frame timing model.
[Kaypro 10 Theory of Operation, keyboard clock](https://retrocmp.de/kaypro/1984_Kaypro_10_Theory-of-Operation_OCR.pdf#page=3)

## Expansion channel clock

SIO2 channel B uses the same data and control ports on both boards. On the
81-180, pad E8 is the combined receive and transmit clock input on U27
pin 27. It has no onboard clock source. The Universal board routes U29's
nominal 4,800 Hz keyboard clock to both U11 B and U17 B. The emulator
uses its existing keyboard clock rate for that shared source. The exact
Universal rate awaits measurement.
[81-180 serial schematic, sheet 2E](https://retrocmp.de/kaypro/1982_Kaypro_10_83_Schematics_NLS.pdf) · [Universal serial schematic, sheet 2E](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf#page=70) · [Universal clock description](https://retrocmp.de/kaypro/1984_Kaypro_II-4_84_Theory-of-Operation.pdf#page=8)

Pass `--expansion-clock HZ` at launch to override the SIO2 B input for
that session, including when using `--gui`. The value is the input
frequency. WR4 still selects its clock divisor. For example,
`--expansion-clock 19200` gives 1,200 baud with the guest's ×16 setting.
Use `--expansion-clock 0` to disconnect the clock. An override survives
an emulator reset. The headless trace reports the channel's programmed
rate and frame counts when its clock is connected.

Embedded frontends can call `SerialPorts::set_expansion_clock` and use
`SerialPort::Expansion` with the existing byte endpoints. A clock change
applies to frames started after the change. This models the SIO clock
and asynchronous serial transfers.

A Z80 firmware probe programmed WR4 for ×16 and wrote a byte at `$0D`.
The Universal default completed the frame at the modeled keyboard rate,
and the 19,200 Hz override completed it at 1,200 baud on both boards.
Both production monitors still booted to CP/M with their board defaults.

## Serial model and host input

The two SIOs model asynchronous WR0–WR7 programming, RR0–RR2, a three-byte
receive FIFO, a transmit holding register, and a separate transmit shift
register. The board tracks receive, transmit, and modem-status interrupt
requests, including the WR1 status-vector option and in-service priority.
A WR0 Channel A reset also releases in-service interrupts on Channel B of
the same SIO.
In Interrupt on First Character mode, a framing error or receive overrun
holds the affected FIFO entry and its status until WR0 Error Reset. CTS
and DCD changes latch RR0 regardless of WR1. The external/status
interrupt request requires an enabled transition. Reset External/Status
can expose a later change and generate a new request.
[Zilog SIO interrupt behavior](https://computers.baffa.tec.br/pages/datasheet/zilog_z80_family.pdf#page=314)

Host endpoints exchange bytes at emulated frame boundaries. Keyboard
input uses fixed 8N1 framing and samples it with the guest's SIO divisor.
Other endpoints accept bytes using the programmed asynchronous format.
For receive words under eight data bits, the FIFO keeps the parity bit
when enabled and fills unused high bits with ones. In transmit
five-or-less mode, a leading-one marker in the written byte selects
the number of data bits sent.
[Zilog Z80 CPU Peripherals, WR0 and WR3–WR5](https://computers.baffa.tec.br/pages/datasheet/zilog_z80_family.pdf#page=295)

Synchronous protocols, hardware DMA and WAIT/READY, and keyboard matrix
scanning are outside the byte-level model. The SDL keyboard endpoint sounds
the bell after a serial frame completes. The stock 81-302 and 81-478 monitor
ROMs translate console BEL (`$07`) to the long-bell command (`$04`).
[Kaypro 10 console control codes](https://retronik.silicium.org/DOCUMENTS/Info/Kaypro/NLS%20Kaypro%2010%20User%20Guide%20%28NLS%201983.05%29.pdf#page=93)

| Sound | Enable keyclick | Disable keyclick | Duration |
| --- | --- | --- | --- |
| Short bell | `$02` | `$0A` | 80 ms |
| Long bell | `$04` | `$0C` | 204.8 ms |
| Keyclick setting only | `$00` | `$08` | |

Both bells and the 8 ms keyclick use the same nominal 625 Hz square wave.
Playback timing was measured by running the archived `3-Z0300-08049.bin`
keyboard ROM at 6 MHz in MAME and counting 100, 256, and 10 half-cycles,
respectively, at 0.8 ms each. SDL synthesizes the tones from these timings.
[Kaypro keyboard command table](https://www.jaysage.org/tcj/tcj_71_OCR.pdf#page=40) · [Archived keyboard firmware](https://www.bitsavers.org/pdf/kaypro/firmware/keyboard/) · [MAME keyboard implementation](https://github.com/mamedev/mame/blob/master/src/devices/bus/keytronic/kay_kbd.cpp)

Frontend code can queue input with
`machine.serial_mut().queue_receive(SerialPort::Keyboard, byte)` and collect
completed output with `take_transmitted`. The GUI asserts CTS on the Serial
Printer channel and drains its completed transmit frames to the capture file
when capture is active. The GUI can attach a TCP modem endpoint to the
Serial Data/Modem channel. The modem uses `take_transmitted_frame` and
`transmit_start_edge` to measure wire silence using emulated frame
boundaries. Incoming TCP bytes still pass through the SIO's guest-programmed
serial timing.
[Printer capture controls](sdl3-frontend.md#capture-printer-output) · [TCP modem](virtual-modem.md)

Host endpoints can limit the number of completed transmit frames retained
per port. The GUI sets a limit for the modem so a guest that ignores CTS
cannot accumulate an unbounded backlog. The endpoint is notified on
overflow. Guest shift timing and transmitted-frame counters retain their
normal behavior.

The CLI accepts repeatable
`--keyboard-byte HEX` options. Queued input waits for the receiver to be
enabled, then arrives at the programmed frame boundaries. By default the
bytes are queued at reset. `--keyboard-at COUNT` sets the T-state when
subsequent bytes enter the queue.

## Monitor boot verification

The [captured trace](traces/81-302-serial.csv) uses the
[baseline ROM pair](board-81-180.md#monitor-rom-reset-baseline) and a
synthetic Winchester image. The probe boot code calls the monitor's
console input entry at `$002D`. After receiving `$41`, it calls the
monitor's keyboard output routine at `$0030` with `$04` in C. The trace
records the serial data-port strobes and complete frames. The example uses
Python 3 to write the probe into a scratch image.
[Example setup](README.md#running-the-examples)

```sh
work=$(mktemp -d)
disk="$work/probe.hd"
python3 - "$disk" <<'PY'
import struct
import sys

sector = bytearray(512)
# Monitor boot header: load at 9000h, enter at 9000h, load one 128-byte record.
struct.pack_into("<HHH", sector, 2, 0x9000, 0x9000, 1)
probe = bytes([
    0xcd, 0x2d, 0x00,  # Call monitor console input.
    0xfe, 0x41,        # Compare the returned byte with 'A'.
    0x20, 0x05,        # Skip keyboard output on mismatch.
    0x0e, 0x04,        # Load the keyboard command into C.
    0xcd, 0x30, 0x00,  # Call monitor keyboard output.
    0x76, 0x18, 0xfd,  # HALT and return to HALT.
])
sector[128:128 + len(probe)] = probe
with open(sys.argv[1], "wb") as image:
    image.truncate(10_653_696)
    image.write(sector)
PY
target/release/kaypro-10-emulator \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31 \
  --hard-disk "$disk" --keyboard-byte 41 --t-states 23200000 > "$work/boot.csv"
diff -u docs/traces/81-302-serial.csv "$work/boot.csv"
```

| CPU edge | Observation |
| ---: | --- |
| 1,604,416–1,604,752 | The monitor resets SIO1 B at `$07` and writes WR4=`$44`, WR3=`$C1`, WR5=`$E8`, and WR1=`$00`. This enables 8-bit receive and transmit, 1 stop bit, and polling. |
| 1,604,852–1,605,188 | The same configuration goes to SIO2 A at `$0E`. The printer baud latch is still unset at the end of the trace. |
| 1,870,825 | The queued keyboard frame reaches the SIO receive FIFO. |
| 46,119,940–46,120,048 | The ROM's console code reads RR0=`$6D` and drains the keyboard data port at `$05`. |
| 46,121,070–46,121,128 | The ROM reads RR0=`$6C` with TX room and writes the keyboard data port. The synthetic probe calls this path only after its input comparison succeeds. |
| 46,387,369 | The keyboard transmit frame finishes. The capture reports one received frame and one transmitted frame. |

A separate synthetic firmware test uses the actual Z80 pins to receive
two keyboard bytes in interrupt mode 2, with RETI releasing the SIO
between them.
