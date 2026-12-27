# SDL3 frontend on macOS

Install SDL3 and pkgconf with Homebrew. The Cargo `gui` feature builds
the frontend against system SDL3. Use a release build to run the
emulated 4 MHz clock at full speed.

```sh
brew install sdl3 pkgconf
pkg-config --modversion sdl3
cargo build --release --locked --features gui
```

The frontend renders the active 6545 raster from the character EPROM,
display address and video attributes. The 80-column monitor modes use
a 640×400 raster. SDL scales it with linear filtering and preserves its
aspect ratio as the window changes size. On a Retina display SDL uses
the full backing resolution. The GUI menus and status labels use
antialiased Inter at the drawable resolution. The 6545 text uses the
selected character ROM. The status bar retains its size in window
points. Its drive lights hold each data-port read or write for 250 ms
so brief transfers are visible. Polling controller status does not
light the indicators. [SDL3 high-DPI behavior](https://wiki.libsdl.org/SDL3/README-highdpi)

## Keyboard

Click the emulator window to focus it. Printable ASCII uses the host
keyboard layout. Return, Backspace, Tab, Escape, Delete and Control
combinations become their terminal bytes. The arrow keys send control
codes H, J, K and L for left, down, up and right. The frontend queues
every byte on the emulated serial keyboard, so the guest receives it
at the Kaypro keyboard's baud rate. Close the window or press Command-Q
to quit. [Serial keyboard details](serial-81-180.md)

## Dial a TCP BBS

Use the **Modem** control to enable **Raw TCP** or **Telnet** on the Serial
Data/Modem port. In a CP/M terminal, use `ATDThost:port` to dial. The GUI
shows the call state and offers **Hang Up**.
[Virtual modem setup and commands](virtual-modem.md)

## Configure the emulator in the window

Launch with `target/release/kayproemu --gui` to choose media in the window.
After opening a menu, use Up and Down to highlight an enabled item and
Return to select it. Press Escape or click outside the menu to close it.

- **Machine** contains **Boot ROM…** for a raw 4 KiB or 8 KiB monitor image
  and **Character ROM…** for a raw 4 KiB character-generator image.
- **Floppy** contains **Mount image…** for raw 400 KiB Kaypro, ImageDisk
  (`.imd`), and TeleDisk (`.td0`) files. **Eject** removes the diskette.
  After changing disks at the CP/M prompt, press Control-C so CP/M logs in
  the new medium. **New blank image…** creates and mounts an empty 400 KiB
  data disk. **Save as…** writes a new image and keeps it mounted for this
  session. Use `.img`, `.raw`, or `.dsk` for a raw Kaypro disk with normal
  sector marks and ascending sector IDs. Use `.imd` for ImageDisk and
  TeleDisk sources or to retain deleted sector marks and custom interleave.
  ImageDisk preserves each track's density, sector
  order, IDs, sizes, and data marks. A filename without an extension gets
  the suggested format's extension. [Floppy image formats](floppy-81-180.md)
- **Winchester** contains **Select image…** for a raw 10 MiB Kaypro hard
  disk or an emulator export with sector metadata. Choose the image that
  matches the monitor ROM. **New blank image…** creates an empty Winchester
  and selects it for the next reset or startup. **Save as…** writes the
  mounted Winchester, including its sector metadata, to a new file. The
  saved copy becomes the selected image and clears any staged Winchester
  change. [CP/M Winchester reload](cpm-boot.md)
- **Start** boots after both ROMs are selected. **Reset** restarts the
  running machine and preserves RAM. When the button reads **Apply reset**,
  it loads the staged ROM or Winchester changes and clears RAM. The monitor
  may boot from the floppy if a bootable diskette is inserted.

The menus show the selected filenames. The status bar shows mounted media,
drive activity, and active printer captures. An amber drive indicator marks
unsaved changes while the drive is idle. Both blank-image actions write to
new filenames using raw Kaypro geometry and the CP/M empty directory byte
(`E5`). Both blank formats are also available from
the [command line](../README.md#create-blank-disk-images).
The GUI saves all three ROM and Winchester paths as soon as their selections
are accepted. On macOS they are stored in
`~/Library/Application Support/Kayproemu/Kaypro 10/settings.json`. Launching
again with `--gui` restores the selections and boots automatically when both
ROMs are available. If a saved file has moved, the GUI reports the missing
media and lets you select a replacement. `--boot-rom`, `--character-rom`, and
`--hard-disk` override saved paths for a single launch. Floppy selections are
per session. If the settings directory or file is unwritable, selections
still apply to the running session and the GUI reports the persistence
failure. A successful Winchester Save As keeps its exported image and
adopts that copy even if saving the preference fails.
[SDL preference path](https://wiki.libsdl.org/SDL3/SDL_GetPrefPath)

Guest writes modify the disk copies in memory. Save to a new filename to
keep the source image intact. Ejecting a modified floppy offers **Save As
and Eject**, **Discard and Eject**, or **Cancel**. Replacing a modified floppy
offers the same choices for the outgoing image. Closing the window or pressing
Command-Q with unsaved disk changes offers **Save As and Quit**,
**Discard and Quit**, or **Cancel**. If both disks have unsaved changes,
**Save As and Quit** opens a floppy save panel followed by a Winchester
save panel. Canceling a panel or encountering a save error leaves the
session open and the mounted disks available. [SDL3 native save dialog](https://wiki.libsdl.org/SDL3/SDL_ShowSaveFileDialog)

Launching the GUI with `--save-hard-disk NEWFILE` requests an automatic
Winchester export on quit. If the export fails, choose **Save As and Quit**
for a different filename, keep the export pending for the next quit, or
disable it for this session. The automatic export leaves the remembered
image path as selected in the window.

On SDL render-device reset the frontend rebuilds the display and label
textures. If the renderer fails, the frontend tries a software renderer
with the same emulated session. If that also fails, the machine pauses
and the window offers the usual save-and-quit flow, including any requested
automatic Winchester export. If you cancel, close the window again to
reopen the save-and-quit flow. [SDL render events](https://wiki.libsdl.org/SDL3/SDL_EventType)

## Capture printer output

Open **Capture** and choose **Capture parallel printer…** or
**Capture serial printer…**. Both offer **New File**, **Append**, and
**Overwrite**. **Append** adds bytes to an existing file. **Overwrite** asks
for confirmation before replacing the selected file's contents. On macOS,
Linux, and Windows, the emulator compares the identity of the open files
before appending or truncating. Alternate names and hard links to an active
capture are rejected. Use separate files to capture both printers at the
same time. The menu shows each active destination under
**Stop parallel capture** or **Stop serial capture**.
Captures stay active across an emulator reset and close on normal quit.

Both printer endpoints stay ready when capture is off. The files contain
the guest's printer bytes, including line endings and printer control codes.
Serial capture records each completed frame at the baud rate and framing
configured by the guest. In CP/M, use `STAT LST:=TTY:` for the Serial Printer
or `STAT LST:=LPT:` for the parallel printer. Print a text file with a command
such as `PIP LST:=A:REPORT.TXT`.
[Serial port assignments](serial-81-180.md#board-decode-and-clocks) · [Parallel printer signals](board-81-180.md#parallel-printer)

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

## Boot either monitor

Choose the matching Winchester image and copy it to a scratch path.
Use the 2.2H copy with `81-302.u42` or the 2.2u1 copy with
`81-478.u42`. Both use `81-187.u31` for the character ROM.
[Prepare a CP/M 2.2H image](cpm-boot.md) · [CP/M 2.2u1 fixture](universal-boot.md)

```sh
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

## macOS verification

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
