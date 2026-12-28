# Desktop and modem verification

The desktop runs used Apple Silicon macOS and SDL 3.4.22. Native smoke
tests opened the file dialogs, and tests with automated dialog responses
exercised selections and saves. The Linux and Windows GUI procedures
remain untested. Compare emulated timing with physical Kaypro pin captures
as a separate hardware verification step.
[Desktop guide](sdl3-frontend.md) · [Build guide](../BUILD.md)

## Desktop results

| Check | Recorded result |
| --- | --- |
| Packaged launch | Launch Services opened the ad hoc signed app with no arguments. An instrumented bundle restored `81-302.u42`, `81-187.u31`, and the saved Winchester. CP/M 2.2H read `READY.TXT` from the previous session. Settings and disk hashes matched before and after launch. The packaged icon contained all ten Finder and Dock representations. |
| Display and keyboard | Both monitor ROMs reached `A0>`. SDL key and text events exercised Backspace, Return, and Control-C. Both disk activity indicators appeared, and resizing the Retina window preserved the guest raster's aspect ratio. Menus were also checked at 668×480 window points. |
| ROM and disk selection | First-run ROM selection, mounting and ejecting both diagnostic floppies, reset, and applying a staged Universal ROM were exercised. A fresh process restored both ROM paths and the matching Winchester for each monitor. |
| Media creation and persistence | GUI-created blank images matched the CLI images. With write-back enabled, CP/M 2.2H updated a raw floppy and a Winchester before process exit, then listed the copied file on each drive in fresh runs. The SDL regression checks the mounted Winchester before requesting the optional quit export. |
| Renderer recovery | An injected rendering failure under `81-302.u42` resumed on the software renderer. Failure of both renderers under `81-478.u42` paused emulation. The exported Winchesters both cold-booted and contained `RENDTEST.TXT`. |
| Printer capture | CP/M 2.2H and 2.2u1 sent the expected bytes to separate `LPT:` and `TTY:` files. Start, stop, append, overwrite, and cancel paths were exercised. A macOS regression rejected append and overwrite through a hard link to an active capture after the original path was replaced. The capture module and its tests also type-checked for Windows x86-64. |
| Image export failure | A 2 MiB file-size limit forced a headless export error before the destination could be published. A later export at that path matched the source bytes. |

## Reproduce the two-ROM boot and save check

Build the standalone macOS GUI and supply the matching Winchester and
diagnostic floppy images. Replace the example Winchester paths below.
The commands create scratch copies and export to new filenames.
[Standalone GUI build](../BUILD.md#standalone-macos-gui) · [CP/M 2.2H setup](cpm-boot.md) · [CP/M 2.2u1 fixture](universal-boot.md) · [Diagnostic media](diagnostics.md)

```sh
work=$(mktemp -d)
cp /path/to/cpm2h.hd "$work/81-302.hd"
cp /path/to/kaypro10.hd "$work/81-478.hd"

target/release/kaypro-10-emulator --gui \
  --boot-rom roms/81-302.u42 --character-rom roms/81-187.u31 \
  --hard-disk "$work/81-302.hd" \
  --floppy disks/k10hdiag.img --floppy-at 65000000 \
  --save-hard-disk "$work/81-302-checked.hd"

target/release/kaypro-10-emulator --gui \
  --boot-rom roms/81-478.u42 --character-rom roms/81-187.u31 \
  --hard-disk "$work/81-478.hd" \
  --floppy disks/k10udiag.img --floppy-at 70000000 \
  --save-hard-disk "$work/81-478-checked.hd"
```

In each run, enter `DIR C:` at `A0>`, then enter
`PIP A:SDLTEST.COM=C:D.COM[OV]` and `DIR SDLTEST.COM`. Close the window and
reopen the mounted Winchester with the same ROM pair. Enter
`DIR SDLTEST.COM` to check write-back. The optional quit export provides
another image you can check the same way.

## Virtual modem results

A CP/M polling terminal at 1200 baud, 8N1 dialed a loopback TCP server under
`81-302.u42` in Raw TCP mode and under `81-478.u42` in Telnet mode. Both
sessions received a welcome message, exchanged data, entered command mode
with `+++`, resumed with `ATO`, and closed with `ATH`. The Telnet server
received the expected option replies. The GUI restored the saved modem mode.

When the loopback server shut down its sending side, both guests could
resume with `ATO` and send another message before hanging up.
[Modem usage](virtual-modem.md) · [Full test suite](../BUILD.md#build-checks-and-tests)
