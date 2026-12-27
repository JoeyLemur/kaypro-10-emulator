# kaypro-10-emulator documentation

Start with the top-level guides to build kaypro-10-emulator and launch it on your
platform. The desktop frontend has been exercised on macOS. The Debian
and Windows GUI instructions are untested.
[Build guide](../BUILD.md) · [Usage guide](../USAGE.md)

## Use the emulator

- Choose ROMs, mount and save disks, and capture printer output. [Desktop guide](sdl3-frontend.md)
- Install CP/M 2.2H from the System Load disk for `81-302.u42`. [CP/M 2.2H setup](cpm-boot.md)
- Boot CP/M 2.2u1 with `81-478.u42` and run the Disk Exerciser. [Universal monitor guide](universal-boot.md)
- Connect a CP/M terminal to a TCP BBS. [Virtual modem guide](virtual-modem.md)

## Hardware reference and verification

- Review the original board's reset, memory map, and parallel printer. [81-180 board](board-81-180.md)
- See the controller details and their archived boot traces. [Video](video-81-180.md) · [Floppy](floppy-81-180.md) · [Winchester](winchester-81-180.md) · [Serial](serial-81-180.md)
- Read the recorded desktop and modem results or reproduce the guest disk checks. [Desktop and modem verification](verification.md) · [Winchester diagnostics](diagnostics.md)

## Running the examples

Run the shell examples from the repository root after building the release
executable. The examples use Unix shell syntax and common tools such as
`awk`, `dd`, and `mktemp`. The usage guide gives PowerShell equivalents for
basic launches, blank images, and boot traces.
[Command-line build](../BUILD.md#command-line-release) · [PowerShell usage](../USAGE.md#run-the-sdl3-frontend-on-windows)

Supply your own ROMs and CP/M media. Paths under `roms/` and `disks/` identify
the local files used in the examples. Use the listed checksums when matching
a reference capture. Run diagnostics against scratch copies of your images.
[ROM filenames and checksums](board-81-180.md#monitor-rom-reset-baseline) · [Third-party notices](../THIRD_PARTY.md)
