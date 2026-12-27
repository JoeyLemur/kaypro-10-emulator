# Boot Kaypro 10 CP/M 2.2H

Use your copy of `k10hload.td0` to install CP/M 2.2H for the original
`81-302.u42` monitor. The installation writes a bootable Winchester image.
Build the headless release and run the examples from the repository root.
[Command-line build](../BUILD.md#command-line-release) · [Example media paths](README.md#running-the-examples)

`disks/k10hload.td0` is the CP/M 2.2H System Load disk. Its TeleDisk
2.1 archive uses advanced compression and contains 800 addressable
512-byte sectors. The loader preserves their interleave and the head ID
of zero recorded on both physical sides. Four additional records have
data fields with fabricated IDs, which the loader skips. The 800 sector
payloads matched an independent expansion with `retrocompressor` 1.0.1.
[TeleDisk decoder notes](floppy-81-180.md#supported-disk-images) · [Independent decoder](https://docs.rs/retrocompressor/1.0.1/retrocompressor/td0/index.html)

The floppy boots into Kaypro's reload program. The program installs CP/M
on the Winchester and copies utilities from diskette 1. At floppy boot
the drives are A: for the floppy and B: and C: for the Winchester. With
the floppy drive empty at reset, the Winchester becomes A: and B:.
[Kaypro 10 User Guide, boot drive assignments](https://bitsavers.trailing-edge.com/pdf/kaypro/Kaypro_10_Users_Guide_1983.pdf#page=47)

## Reproduce the boot

Use `roms/81-302.u42` and `roms/81-187.u31` from the
[monitor baseline](board-81-180.md#monitor-rom-reset-baseline). The
verified `k10hload.td0` SHA-256 is
`b99d54f5bd9762733dae8d8119d1f18becd2f8d9d3187b304320abb40479049d`.

Create a scratch Winchester. The `$E5` fill gives CP/M empty directory
entries. The headless run sends Return after the reload program reaches
its first prompt, then writes the resulting raw Winchester to a new file.
`--screen` advances through the full T-state budget and displays the final
character cells using the CRTC's display address.

```sh
work=$(mktemp -d)
target/release/kaypro-10-emulator create-hard-disk "$work/blank.hd"

target/release/kaypro-10-emulator \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31 \
  --floppy disks/k10hload.td0 \
  --hard-disk "$work/blank.hd" \
  --keyboard-at 42800000 --keyboard-byte 0d \
  --t-states 1400000000 --screen \
  --save-hard-disk "$work/cpm2h.hd"
```

The run completes the diskette 1 reload and waits for diskette 2. The
bootable `cpm2h.hd` is in the directory named by `$work`.

### Cold boot the saved Winchester

Use the same shell to launch a run with the saved Winchester and an empty
floppy drive.

```sh
target/release/kaypro-10-emulator \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31 \
  --hard-disk "$work/cpm2h.hd" --t-states 65000000 --screen
```

```text
KAYPRO 60K CP/M Version 2.2H

MASMENU?

A0>
```

`MASMENU?` is the startup command's lookup failure on this diskette 1
reload. CP/M then accepts commands at `A0>`. Rerunning the Winchester
boot with `--t-states 80000000` and
`--keyboard-at 65000000 --keyboard-byte 44 --keyboard-byte 49 --keyboard-byte 52 --keyboard-byte 0d`
ran `DIR`, listed the installed utilities, and returned to `A0>`.

To use the image in the desktop frontend, select `cpm2h.hd` from the
Winchester menu with the same ROM pair. [Desktop setup](sdl3-frontend.md#install-and-start)
