# Kaypro 10 81-180 floppy controller

The board wiring follows drawing 81-181, sheets 2A and 2D (PDF pages 4 and
7). The controller registers, commands, and byte transfers follow the
October 1979 FD179x datasheet. U73 is the WD9216 data separator.
[Kaypro 10 schematics](https://retrocmp.de/kaypro/1982_Kaypro_10_83_Schematics_NLS.pdf) · [WD FD179x datasheet](https://bitsavers.trailing-edge.com/components/westernDigital/FD179X-01_Data_Sheet_Oct1979.pdf) · [WD9216 data separator](https://bitsavers.trailing-edge.com/components/westernDigital/_dataBooks/wd1984storageProducts_01.pdf#page=171)

## Board signals

| Circuit | Behavior |
| --- | --- |
| U12 and U74 | I/O ports `$10–$13` are mirrored at `$30–$33`, `$50–$53`, and `$70–$73`. A1:A0 select status/command, track, sector, and data. The floppy circuit adds zero external CPU wait states. |
| U11 and J8 | D0 low selects the floppy. D2 high selects head 0 and low selects head 1. D4 high turns on the motor through U13. D5 low selects MFM double density. D1 controls Winchester reset. |
| U74 and J8 | READY is strapped high. Index, track zero, and write protect come from the selected drive. A selected empty drive can still report track zero and complete Restore. It produces no index or data pulses. |
| U43 and U40 | U43 NORs the active-high DRQ and INTRQ outputs. U40 ORs that result with physical `/HALT` to drive physical `/NMI`. The resulting NMI is asserted when HALT and either request are asserted. A pending request can assert NMI again if the CPU leaves HALT and later halts again. |
| Master reset | Board reset clears pending requests. Releasing reset loads sector `$01` and starts Restore at the slowest step rate. The mounted disk and physical head position survive warm reset. |

The 1 MHz controller advances once per eight CPU clock edges. The model uses
step intervals of 6, 12, 20, and 30 ms, 30 ms head settling when
requested, and a 200 ms revolution. Byte intervals are 32 µs in MFM and
64 µs in FM. Index starts
at a deterministic phase with a 2 ms pulse. CPU register side effects
occur once per bus strobe. A status read acknowledges ordinary INTRQ and
a data read or write acknowledges DRQ for its respective transfer. The
controller reports Lost Data when a byte deadline is missed and checks
write protect on disk writes. The model starts rotation at nominal
speed, generates decoded bytes in place of the WD9216 signal, and
applies the interrupt gate as a digital level.

A Read Sector must match the ID before starting the data transfer. If the
ID matches and the data mark is missing, the command reports Record Not
Found after 30 FM or 43 MFM byte periods. When data is present, status
and INTRQ reflect completion after both CRC bytes. A bad data CRC stops
a multiple-record read on the failing sector.
[FD179x datasheet, Type II commands](https://bitsavers.trailing-edge.com/components/westernDigital/FD179X-01_Data_Sheet_Oct1979.pdf#page=12)

## Supported disk images

Mount an image with `--floppy FILE`. By default it is inserted at reset.
Use `--floppy-at COUNT` to insert it at the specified T-state, for example
to access a data diskette after a Winchester boot. Ejecting or replacing
mounted media aborts an outstanding media command, including during head
settling. An initial insertion into an empty drive remains available to a
command waiting for media.
[Diagnostic floppy example](diagnostics.md)

| Format | Layout |
| --- | --- |
| TeleDisk (`.td0`, case-insensitive) | Single-volume normal (`TD`) and 2.x advanced (`td`) images. The loader preserves FM/MFM track density, physical sector order, cylinder/head IDs, and unavailable, deleted, and bad-CRC flags. |
| ImageDisk (`.imd`, case-insensitive) | Single- or double-sided images. The loader preserves track density, sector order, mapped cylinder and head IDs, and sector sizes from 128 to 1,024 bytes. It decodes literal and fill-compressed sectors and retains unavailable, deleted, and bad-CRC flags. |
| Raw Kaypro MFM | Exactly 409,600 bytes. Store ten 512-byte sectors per head across 40 cylinders and two heads in cylinder, head, then ascending sector-ID order. Head 0 uses IDs 0–9 and head 1 uses IDs 10–19. The on-disk ID side byte is zero on both heads. |

The GUI can save a floppy to a new raw or ImageDisk file. Raw output keeps
the original raw layout and requires ascending sector IDs and normal data
marks on every track.
ImageDisk output keeps the emulated FM/MFM density, rotational sector order,
mapped IDs, sizes, and unavailable, deleted, and bad-CRC flags. Use `.imd`
when saving a mounted TeleDisk image or a raw disk formatted with custom
interleave. [Saving from the GUI](sdl3-frontend.md#save-and-quit)

ImageDisk modes 2 and 5 use the drive's 250 kbps reference rate. Modes
1 and 4 use the same byte timing, as for a 300 kbps capture of 250 kbps
media on a 360 RPM drive. Mixed sector sizes use the optional size map.
Tracks must fit in one emulated revolution. The file signature also
identifies IMD without its extension when the file length differs from
the fixed raw size. The decoder is implemented from the public-domain
file format specification. [ImageDisk manual, format specification](https://oldcomputers-ddns.org/public/pub/manuals/imd.pdf#page=29) · [ImageDisk manual, rate translation](https://oldcomputers-ddns.org/public/pub/manuals/imd.pdf#page=13)

TeleDisk 2.x advanced compression uses LZSS with adaptive Huffman codes.
Within either archive type, sectors may use literal data, a repeated
byte pair, or mixed runs of literals and patterns. The loader checks the
header, comment, track, and stored data checksums. A sector with a missing
ID field is passed over so it cannot match a WD1793 sector search. The
loader uses per-track FM/MFM flags when explicit FM tracks are present.
It uses the global FM flag for archives without explicit FM track marks.
The Kaypro 10 G reload disk uses MFM data tracks and an extra FM track
despite setting the global FM flag. The same drive rate and sector size
limits apply as for ImageDisk. When a TeleDisk track exceeds one
revolution, identical records are collapsed in first-occurrence order
by comparing sector IDs, data status, and decoded payloads.
Advanced compression requires a single-volume TeleDisk 2.x archive.
The signature also identifies TD0 on files whose length differs from
the fixed raw size.
[TeleDisk format notes](https://old-file-viewer.bobpritchett.com/docs/teledisk-format/) · [Mixed-density discussion in the ImageDisk manual](https://oldcomputers-ddns.org/public/pub/manuals/imd.pdf#page=40) · [Sydex track and sector flags](https://bitsavers.trailing-edge.com/pdf/sydex/Teledisk_1.05_Sep88.pdf#page=17) · [CP/M 2.2H boot](cpm-boot.md)

The raw geometry follows the Kaypro disk layout. The loaders generate
index and address marks and approximate the gaps between sectors.
[Kaypro 10 User Guide, disk geometry](https://retronik.silicium.org/DOCUMENTS/Info/Kaypro/NLS%20Kaypro%2010%20User%20Guide%20%28NLS%201983.05%29.pdf#page=43) · [Kaypro double-sided sector IDs](https://heathkit.garlanger.com/periodicals/Stauncher/1989/Staunch-12.pdf#page=3)

The command model covers Type I positioning and verification, single and
multiple Read/Write Sector, Read Address, Read Track, and Force
Interrupt. Read Track streams the generated layout. Write Track decodes
the MFM format tokens and commits a complete track on raw media if the
result fits the raw Kaypro geometry. Each of the ten expected sector IDs
must occur once and have a complete data field. A malformed or unmatched
ID reports Write Fault and leaves the mounted track intact. A successful
format retains sector ID order for subsequent reads and generates standard
gaps. Sector writes, deleted-data marks, and changes in interleave update
the mounted copy in memory. The CLI opens the input image read-only and
discards changes on exit.

## Monitor boot verification

The [captured trace](traces/81-302-floppy.csv) was recorded at `2fd65d1`
and uses the same ROM hashes as
the [reset baseline](board-81-180.md#monitor-rom-reset-baseline) and a
newly generated all-zero disk image. It collapses consecutive polls of
the same status value at the same instruction. For data-port access it
records only the decoded low port byte and omits the data. Each `nmi-*`
row reports a rising assertion of the gated NMI input.
[Example setup](README.md#running-the-examples)

```sh
work=$(mktemp -d)
dd if=/dev/zero of="$work/blank.img" bs=512 count=800
target/release/kaypro-10-emulator \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31 \
  --floppy "$work/blank.img" --t-states 21832000 > "$work/boot.csv"
floppy_rows() {
  awk -F, '$5 == "floppy" || /^# floppy / || /^# repeated floppy /' "$1"
}
floppy_rows docs/traces/81-302-floppy.csv > "$work/expected.csv"
floppy_rows "$work/boot.csv" > "$work/actual.csv"
diff -u "$work/expected.csv" "$work/actual.csv"
```

| CPU edge | Observation |
| ---: | --- |
| 37,892,752 | The monitor writes Force Interrupt `$D0` to port `$10`. |
| 37,892,930 | The system latch moves from `$CC` to `$DC`, turning the motor on. |
| 41,903,496–41,903,600 | Restore `$00` completes through a HALT-gated INTRQ. Status `$04` reports track zero and BUSY clear. |
| 42,692,992 | The monitor sees index in Type I status `$06`. |
| 43,340,442 | The monitor issues Read Address `$C4` after selecting head 1. |
| 43,660,856–43,662,136 | Six DRQ assertions, each 256 CPU edges apart, wake six HALTs. The monitor reads six ID bytes from port `$13`. |
| 43,662,392–43,662,462 | INTRQ wakes the final HALT and the monitor reads status `$00`. |

In the original run at 25 million T-states with the same synthetic image,
the monitor completed a 512-byte Read Sector from RAM-resident code with
status `$00` at edge 44,472,954. Encoding the same image as an IMD with the same
sector order reproduces both traces byte-for-byte. The `k10hload.td0` image
and its ImageDisk export also produced identical traces through 25 million
T-states. With no image, the first Restore follows the same sequence. The
drive emits no index pulse, so the monitor times out its index poll and
reads Winchester status at port `$87` and edge 45,593,972.
[Winchester initialization trace](winchester-81-180.md#monitor-boot-verification)
