# Kaypro 10 user guide for macOS

## Install and start

From the repository root, run these commands with Rust, Python 3, and
Homebrew installed. The packager uses the macOS command-line developer
tools and builds for the native Rust architecture.

```sh
brew install sdl3 pkgconf
python3 scripts/package-macos.py
```

In Finder, move **Kaypro 10.app** from `target/macos/` to Applications,
then double-click it. To pin it, Control-click the running app's Dock icon
and choose **Options → Keep in Dock**. The bundle includes SDL3 and uses ad
hoc signing for local use. You can pass a new `.app` path to the packager
when building another copy.

For a Terminal launch from the repository, use
`cargo run --release --locked --features gui -- --gui`. Both launch methods
use the same settings file.

On first launch, select the ROMs and disk images you have on the Mac.

1. Open **Machine → Boot ROM…** and select your monitor ROM.
2. Open **Machine → Character ROM…** and select `81-187.u31` (4 KiB).
3. Open **Winchester → Select image…** and choose a hard disk image with
   the matching CP/M version.

   | Boot ROM | CP/M on the Winchester |
   | --- | --- |
   | `81-302.u42` (4 KiB) | [CP/M 2.2H](cpm-boot.md) |
   | `81-478.u42` (8 KiB) | [CP/M 2.2u1](universal-boot.md) |

4. Leave the floppy drive empty and click **Start**. CP/M boots to `A0>`.
   A bootable floppy in the drive can take precedence at startup.

The emulator remembers both ROM paths and the Winchester path. It restores
them and starts automatically on the next launch once both ROMs are available.
If a saved file has moved, select it again in the window. If the settings
file is unwritable, the GUI reports the error and uses your selections
for the current session. The file is at
`~/Library/Application Support/Kayproemu/Kaypro 10/settings.json`.

Use `--boot-rom FILE`, `--character-rom FILE`, and `--hard-disk FILE` with
`--gui` to override saved paths for one launch. Floppy mounts last for the
current session.

## Keyboard and display

Click the window to focus it. Typing uses your host keyboard layout for
printable ASCII. The arrow keys send Control-H, Control-J, Control-K, and
Control-L for Left, Down, Up, and Right. In an open menu, use Up and Down to
highlight an item, Return to select it, and Escape to close the menu.
Command-Q quits.

Resize the window to scale the display. The status bar shows mounted media,
disk reads and writes, and active printer captures. An idle amber drive
indicator means the disk has unsaved changes.

If the default renderer fails at startup or during a session, the frontend
tries SDL's software renderer. If that also fails, emulation pauses and the
save and quit dialogs remain available.

## Mount or create a disk

| Task | Choose |
| --- | --- |
| Insert a floppy | **Floppy → Mount image…**. Accepts 400 KiB raw Kaypro images, ImageDisk (`.imd`), and TeleDisk (`.td0`). |
| Remove a floppy | **Floppy → Eject**. |
| Create a floppy | **Floppy → New blank image…**. Creates and mounts a 400 KiB CP/M data disk. |
| Replace the Winchester | **Winchester → Select image…**. Accepts 10,653,696-byte raw Kaypro images and emulator exports with sector metadata. Click **Apply reset** to mount the selection in a running machine. |
| Create a Winchester | **Winchester → New blank image…**. Creates a raw image and selects it for the next start or reset. Install CP/M before booting from it. |

After swapping a floppy at the CP/M prompt, press Control-C to log in the
new disk. If CP/M booted from the Winchester, use `DIR C:` to list the
floppy. **Reset** preserves guest RAM. **Apply reset** applies a staged ROM
or Winchester change and clears RAM.
[Floppy formats](floppy-81-180.md#supported-disk-images) · [Create images from the command line](../README.md#create-blank-disk-images)

## Save and quit

CP/M writes to the disk copies in memory. Choose **Save as…** from the
drive’s menu and give it a new filename to keep the changes. The mounted
disk stays available. The saved Winchester retains sector metadata and
becomes the startup image. Save any Winchester changes before selecting
a replacement. Saving supersedes any staged Winchester selection, and
applying a replacement over unsaved writes requires confirmation.

For a floppy, use `.img`, `.raw`, or `.dsk` for standard Kaypro geometry
with ascending sector IDs and normal data marks. Use `.imd` to save a
TeleDisk image or to preserve track details such as custom interleave and
deleted sector marks. The save panel suggests an extension.

If you eject or replace a modified floppy, the GUI offers to save, discard,
or cancel. When you quit with unsaved disk changes, choose **Save As and
Quit**, **Discard and Quit**, or **Cancel**. With changes on both drives,
the floppy save panel opens first. Canceling a save panel or encountering
a save error keeps the session open.

For a one-time Winchester export on quit, launch with
`--save-hard-disk NEWFILE`. The GUI keeps the existing startup selection.
If the export fails, you can choose a new path, retry on the next quit, or
disable automatic export for the session.

## Capture printer output

Open **Capture → Capture parallel printer…** or
**Capture → Capture serial printer…**. Choose **New File**, **Append**,
or **Overwrite**. Overwrite requires confirmation. Use a separate file for
each printer. Captures require regular files and store raw printer bytes,
including control codes. Choose **Stop parallel capture** or **Stop serial
capture** to finish. Captures survive an emulator reset and close on quit.

At the CP/M prompt, use `STAT LST:=LPT:` for the parallel printer or
`STAT LST:=TTY:` for the Serial Printer. To print a file, enter
`PIP LST:=A:REPORT.TXT`.

## Dial a TCP BBS

Open **Modem** and choose **Raw TCP** or **Telnet**, as required by the BBS.
In a CP/M communications program, select the Serial Data/Modem port and
start with 1200 baud, 8N1. Enter `ATDThost:port`, substituting the BBS
address. Use **Modem → Hang Up** to end the call.
[Virtual modem setup and Hayes commands](virtual-modem.md)

## macOS verification

On Apple Silicon, macOS Launch Services opened the ad hoc signed app with
no arguments. An instrumented bundle built with the same packager restored
`81-302.u42`, `81-187.u31`, and the saved CP/M 2.2H Winchester. At `A0>`,
`TYPE READY.TXT` read the file from the previous session. The renderer
reported a 2× drawable, and the settings and disk hashes matched before
and after launch. The installed app's icon contains ten Finder and Dock
representations, from 16 to 1024 pixels, with transparent corners.

<details>
<summary>Reproduce the two-ROM boot and save check</summary>

Choose the matching Winchester image and copy it to a scratch path.
Use the ROM and CP/M pairings above.
[Prepare a CP/M 2.2H image](cpm-boot.md) · [CP/M 2.2u1 fixture](universal-boot.md)

```sh
cargo build --release --locked --features gui
scratch=$(mktemp -d)
cp /path/to/cpm2h.hd "$scratch/81-302.hd"
cp /path/to/kaypro10.hd "$scratch/81-478.hd"

target/release/kayproemu --gui \
  --boot-rom roms/81-302.u42 --character-rom roms/81-187.u31 \
  --hard-disk "$scratch/81-302.hd" \
  --floppy disks/k10hdiag.img --floppy-at 65000000 \
  --save-hard-disk "$scratch/81-302-checked.hd"

target/release/kayproemu --gui \
  --boot-rom roms/81-478.u42 --character-rom roms/81-187.u31 \
  --hard-disk "$scratch/81-478.hd" \
  --floppy disks/k10udiag.img --floppy-at 70000000 \
  --save-hard-disk "$scratch/81-478-checked.hd"
```

The timed insertion leaves the floppy empty at reset so CP/M boots
from the Winchester and assigns the floppy C:. At `A0>`, type
`DIR C:`, then `PIP A:SDLTEST.COM=C:D.COM[OV]` to copy and verify a
file on the scratch Winchester. `DIR SDLTEST.COM` lists the new file.
On normal window close, `--save-hard-disk` exports the mounted copy
to a new file. The original image is opened read-only.

</details>

<details>
<summary>Desktop and printer test records</summary>

In the renderer recovery check, both monitor ROMs booted CP/M and wrote a
file to a scratch Winchester. An instrumented native build injected a
frame-rendering error under `81-302.u42` and resumed on the software
renderer. Under `81-478.u42`, it also failed the software renderer and
entered the paused save-and-quit flow. Both automatic exports cold-booted
to `A0>`, and `TYPE RENDTEST.TXT` returned the original text from each
saved copy. The source images matched their originals.

The compact layout was checked at 1040×700 and 668×480 window points on
a Retina display. The smoke test used SDL events and automated dialog
responses to navigate menus, select a character ROM, and open modem
settings. CP/M 2.2H listed `CHECK.COM` from a floppy mounted through the
menu and printed a file to a parallel capture started and stopped there.
The headless `81-302.u42` serial trace still matched the checked-in capture.

The native macOS runs used SDL 3.4.22 with a 2× display scale.
`81-302.u42` reached CP/M 2.2H and `81-478.u42` reached CP/M 2.2u1.
For both ROMs, SDL text and key events exercised Backspace, Return and
Control-C, listed the floppy, copied and verified `SDLTEST.COM` with
`PIP`, and listed the file on the Winchester. The file was present
after closing the window, exporting the disk, and cold-booting the export.

The floppy read indicator and both Winchester activity states appeared
in the rendered frames. Resizing from 1040×700 to 861×537 window points
changed the SDL surface from 2080×1400 to 1722×1074 pixels. The display
retained its aspect ratio and the status bar stayed legible. The
`81-302.u42` headless serial trace matched the checked-in test capture.

A native SDL smoke test opened the macOS file picker. A separate test
used toolbar clicks and automated picker responses to start with no
ROMs specified, then mounted and ejected both diagnostic
floppies. CP/M listed each disk's directory. Reset returned to `A0>`
with each monitor and its matching Winchester. Staging `81-478.u42`
while `81-302.u42` was running left the existing guest active until
Reset, which showed the Version 2.01 banner.

A native smoke test opened the Winchester file dialog. The settings restart
test used native SDL windows, toolbar clicks, and automated picker responses
with isolated preference directories. For each monitor, a second process
launched without any ROM or disk arguments, restored the three paths, and
booted from the selected Winchester to `A0>`. Each restored image exported
byte-for-byte and matched its source scratch image.

To check Winchester writes across a restart, boot CP/M and enter
`PIP ROUNDTRP.TXT=CON:` at `A0>`. Enter a line of text, press Return, then
press Control-Z to finish the file. Save through **Winchester** → **Save as…**
or choose **Save As and Quit** when closing the window. Relaunch with
`--gui` and enter
`TYPE ROUNDTRP.TXT` to read the contents from the saved image.

On macOS, this check used the Winchester toolbar save with `81-302.u42` and
**Save As and Quit** with `81-478.u42`. Each restart restored the saved copy,
and `TYPE ROUNDTRP.TXT` displayed the line written before quitting. Tests used
automated dialog responses to cancel a quit prompt and a save panel before
saving successfully. Both source images still matched their originals. A
separate smoke test opened the native Save As dialog.

In the blank-media check, the **Floppy** menu mounted an empty data disk under
CP/M 2.2H. `DIR C:` reported `NO FILE`, then `PIP` wrote a test file and `TYPE`
read it back. The Winchester creation action staged the blank image and a
reset mounted it.
Both GUI files matched the corresponding command-line creations byte-for-byte.
The test used automated picker responses, and smoke tests opened both native
creation dialogs.

With CP/M booted from the Winchester and the floppy assigned to `C:`,
`PIP C:FLOPSAVE.TXT=A:FLOPSAVE.TXT[OV]` copied a text file to the floppy with
verification. **Save As and Eject** wrote a raw image. After mounting the
saved image and pressing Control-C, `TYPE C:FLOPSAVE.TXT` read back the
original text under `81-302.u42`. Canceling the eject prompt or its save
panel kept the floppy mounted.

Under `81-478.u42`, the floppy save action wrote an ImageDisk copy and kept it mounted.
After more CP/M writes to both drives, **Save As and Quit** saved both images.
After relaunch and floppy remount, CP/M read both files back. The scratch
source images matched their originals. The tests used automated dialog
responses and a separate smoke test opened the native floppy save dialog.

On macOS, CP/M 2.2H and 2.2u1 produced the expected raw bytes in the parallel
capture. Tests verified stopping capture, appending a second print, and
canceling or confirming an overwrite. These tests used automated dialog
responses. Separate smoke tests opened the native new-file and existing-file
pickers.

The serial checks also ran on macOS with CP/M 2.2H and 2.2u1. With both
captures active, jobs sent to `TTY:` and `LPT:` went to separate files.
Stopping, appending, and overwriting the serial capture left the parallel
file intact. The checks used automated dialog responses and opened both
native serial capture pickers separately.

A regression renames an active capture, creates a hard link to it, and
reuses the original path for a different file. The checks reject append
and overwrite through the hard link, leave the captured bytes intact, and
allow the distinct replacement. The capture module and these tests
type-check for Windows x86-64. The regression ran on macOS.

</details>
