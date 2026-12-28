# kaypro-10-emulator usage

Run the shell commands from the repository root after building the app or
command-line executable. [Build instructions](BUILD.md)

## Run the SDL3 frontend on macOS

Open `target/macos/Kaypro 10.app` in Finder, or launch it from Terminal.

```sh
open "target/macos/Kaypro 10.app"
```

For daily use, move **Kaypro 10.app** to Applications in Finder. To pin it,
Control-click the running app's Dock icon and choose **Options → Keep in
Dock**.

If you built the standalone GUI executable, launch it with
`target/release/kaypro-10-emulator --gui`. Both launch methods use the same saved ROM
and Winchester selections. [Select ROMs and boot CP/M](docs/sdl3-frontend.md#install-and-start)

## Run the SDL3 frontend on Debian Linux

**Untested procedure.** From a terminal in your desktop session, start the
Debian GUI build. [Debian build instructions](BUILD.md#debian-linux-gui-build)

```sh
./target/release/kaypro-10-emulator --gui
```

The settings file defaults to `~/.local/share/kaypro-10-emulator/Kaypro 10/settings.json`.
When `XDG_DATA_HOME` is set, SDL uses it as the base directory.
[SDL preference directory on Linux](https://github.com/libsdl-org/SDL/blob/release-3.2.10/src/filesystem/unix/SDL_sysfilesystem.c#L242-L289)

## Run the SDL3 frontend on Windows

**Untested procedure.** Start the Windows x64 GUI build from PowerShell.
Keep `SDL3.dll` in the same directory as `kaypro-10-emulator.exe`.
[Windows build instructions](BUILD.md#windows-x64-gui-build) · [Windows DLL search order](https://learn.microsoft.com/en-us/windows/win32/dlls/dynamic-link-library-search-order#standard-search-order-for-unpackaged-apps)

```powershell
.\target\x86_64-pc-windows-msvc\release\kaypro-10-emulator.exe --gui
```

The settings file is `%APPDATA%\kaypro-10-emulator\Kaypro 10\settings.json`.
[SDL preference directory on Windows](https://github.com/libsdl-org/SDL/blob/release-3.4.22/src/filesystem/windows/SDL_sysfilesystem.c#L67-L136)

The PowerShell examples below use the same GUI executable. You can also run
the command-line examples with `.\target\release\kaypro-10-emulator.exe` if you built
the default command-line release. [Command-line build instructions](BUILD.md#command-line-release)

## First launch on Debian or Windows

1. Select your ROMs with **Machine → Boot ROM…** and **Machine → Character ROM…**.
   Use `81-187.u31` as the character ROM with either monitor ROM below.
2. Choose **Winchester → Select image…** and select an image with CP/M 2.2H
   for `81-302.u42` or CP/M 2.2u1 for `81-478.u42`.
3. Leave the floppy drive empty and click **Start** to boot to `A0>`.

The GUI remembers your ROM and Winchester selections. Guest writes update
the mounted image during emulation. Choose **Save as…** from the drive
menu to make and mount a copy. [Disk writes and copies](docs/sdl3-frontend.md#disk-writes-and-copies)

## Create blank disk images

Choose **New blank image…** in the **Floppy** or **Winchester** menu, or
create a file from the command line without loading ROMs.

```sh
target/release/kaypro-10-emulator create-floppy blank.img
target/release/kaypro-10-emulator create-hard-disk blank.hd
```

In PowerShell, run the same commands with the Windows executable.

```powershell
.\target\x86_64-pc-windows-msvc\release\kaypro-10-emulator.exe create-floppy blank.img
.\target\x86_64-pc-windows-msvc\release\kaypro-10-emulator.exe create-hard-disk blank.hd
```

The commands create raw images at new paths. The 400 KiB floppy is ready
to use as a CP/M data disk. The 10,653,696-byte Winchester needs a system
installation for booting. [CP/M Winchester reload](docs/cpm-boot.md)

## Run the headless boot trace

Choose both raw ROM images at launch. A 4 KiB boot image selects the
original 81-180 board. An 8 KiB boot image such as `81-478.u42` selects
the Universal board. Both use a 4 KiB character ROM.

```sh
target/release/kaypro-10-emulator \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31
```

Use this form in PowerShell.

```powershell
.\target\x86_64-pc-windows-msvc\release\kaypro-10-emulator.exe `
    --boot-rom .\roms\81-302.u42 `
    --character-rom .\roms\81-187.u31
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

Headless runs update writable mounted images during emulation. Use a copy
of any image you want to keep as a baseline. TeleDisk floppies are
write-protected. `--save-hard-disk NEWFILE` exports an additional copy.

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
