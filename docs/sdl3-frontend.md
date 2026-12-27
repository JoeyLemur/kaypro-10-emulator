# Kaypro 10 desktop guide

## Install and start

Follow the launch instructions for your platform. The desktop frontend
has been exercised on macOS. The Debian and Windows GUI procedures are
untested. [Build guide](../BUILD.md) · [Launch instructions](../USAGE.md)

On first launch, select your local ROMs and disk images.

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
for the current session. On macOS, the file is at
`~/Library/Application Support/kaypro-10-emulator/Kaypro 10/settings.json`.
[Debian settings path](../USAGE.md#run-the-sdl3-frontend-on-debian-linux) · [Windows settings path](../USAGE.md#run-the-sdl3-frontend-on-windows)

After upgrading, the GUI loads settings from the previous directory if the
new file is absent. The next settings change saves to the new location. Your
ROM and disk image files stay at their existing paths.

Use `--boot-rom FILE`, `--character-rom FILE`, and `--hard-disk FILE` with
`--gui` to override saved paths for one launch. Floppy mounts last for the
current session.

## Keyboard and display

Click the window to focus it. Typing uses your host keyboard layout for
printable ASCII. The arrow keys send Control-H, Control-J, Control-K, and
Control-L for Left, Down, Up, and Right. In an open menu, use Up and Down to
highlight an item, Return to select it, and Escape to close the menu.
Close the window to quit. On macOS, Command-Q also quits.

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
[Floppy formats](floppy-81-180.md#supported-disk-images) · [Create images from the command line](../USAGE.md#create-blank-disk-images)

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

The recorded checks cover app launch, both monitor ROMs, display scaling,
disk saves, and printer capture. [Desktop verification](verification.md#desktop-results)
