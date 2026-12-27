# Kaypro 10 emulator

A Rust emulator for the Kaypro 10 with SDL3 frontend.  Developed on macOS, with (untested) Windows and Linux support.

- [Usage](USAGE.md) covers the macOS app, disk images, and headless boot traces.
- [Build](BUILD.md) covers macOS packaging, tests, and headless cross-builds.
- [Design](DESIGN.md) covers the design and validation.
- [Third Party](THIRD_PARTY.md) covers third-party code usage and licenses.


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

## AI Notice

I built this emulator for my own use by directing ChatGPT 6.2 Sol. It does what I needed, and I’m sharing it in case it’s useful to others. If you don't like it, you have my full permission and blessing to write your own, or use something else.

