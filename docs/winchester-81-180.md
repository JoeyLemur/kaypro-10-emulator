# Kaypro 10 81-180 Winchester interface

The MFM controller is a Western Digital WD1002-HDO behind the 81-212A
host adapter. The mainboard wiring follows drawing 81-181, sheets 2A and
2D (PDF pages 4 and 7). The register
addresses are listed in the September 1985 Kaypro Technical Manual,
page 16-15. The adapter decode is documented in Douglas Miller's
81-212A redraw. Controller behavior follows sections 2 and 5–7 of the
Western Digital OEM manual.
[Kaypro schematics](https://retrocmp.de/kaypro/1982_Kaypro_10_83_Schematics_NLS.pdf) · [Kaypro Technical Manual](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf#page=157) · [81-212A adapter drawing archive](https://retrocmp.de/dwnld/k10-wd1002.zip) · [WD1002-05/HDO OEM manual](https://bitsavers.trailing-edge.com/pdf/westernDigital/WD100x/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf)

## Board wiring and task file

U38 and U39 provide the buffered low address byte and data bus at J9.
Adapter U2 selects the WD1002 when A7 is high and A6–A3 are low. A2–A0
select the register. Adapter U1 qualifies read and write strobes with
I/O request. J9 pin 45 carries U11 bit 1 through the adapter's inverter
to the controller's active-low master reset. The adapter pulls the
line high while U11 is disabled. The `81-302.u42` monitor releases the
controller by clearing latch bit 1.

The adapter leaves the controller's INTRQ and DRQ outputs disconnected
from the Z80. The monitor polls status and moves bytes through the data
port. Winchester transfers add zero external CPU wait states.
[WD1002 host connector and signals](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=11) · [WD1002 host timing](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=20)

| Port | Read | Write |
| --- | --- | --- |
| `$80` | Drain the sector buffer | Fill the sector buffer |
| `$81` | Error register | Write precompensation |
| `$82` | Sector count | Sector count |
| `$83` | Sector ID | Sector ID |
| `$84` | Cylinder low | Cylinder low |
| `$85` | Cylinder high, bits 9–8 | Cylinder high, bits 9–8 |
| `$86` | Size/drive/head (SDH) | Size/drive/head (SDH) |
| `$87` | Status | Command |

The WD1002 model runs diagnostics on reset release and on Test
(`$90`). A successful self-test returns `$01` in the error register with
`ERR` clear. The model implements Restore, Seek, Read and Write Sector,
Read and Write Long, and Format Track. SDH's drive field `01` selects
the installed drive. The monitor uses `$A8–$AB` to select its four heads
with 512-byte sectors. Reset discards incomplete transfers and keeps the
mounted disk and committed guest writes. [WD1002 diagnostic codes](https://www.tiffe.de/Robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=23)

Reads raise DRQ when the entire buffer is ready. The WD1002 requires
the DMA command bit for a multiple-sector read. The Kaypro adapter
performs programmed I/O and leaves both request lines disconnected
from the CPU. Two Z80 `INIR` instructions drain a 512-byte sector.
Writes and formats raise DRQ before accepting a full buffer and assert
BUSY while applying the operation. Write Sector and Write Long accept the full buffer before
reporting a missing or marked ID, including during a multiple-sector
write. Multiple-sector commands advance the sector ID within the
selected track and decrement the count. Zero represents 256 sectors.
Format accepts 17 IDs for a 512-byte track or 32 IDs for a 256-byte
track and applies the supplied good/bad block marks. `HDFMTN` uses both
layouts during certification.
[WD1002-05 DMA read and interrupt selection](https://bitsavers.trailing-edge.com/pdf/westernDigital/WD100x/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=28)

Diagnostics use a fixed one-second interval from the manual's
one-to-two-second range. Seek uses the programmed step rate. Sector I/O
uses a fixed 1 ms media interval plus any implied seek. The seek moves
the head before the ID search, so a missing or marked sector on a valid
cylinder leaves the head there for the next command. Format uses
a nominal 3,600 RPM revolution. [WD1002 command and sector buffer model](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=26)

Long commands transfer a sector followed by its four ECC bytes. Read
Long returns the recorded data and check bytes without correction.
Write Long commits the host's check bytes after the full transfer.
With ECC enabled in SDH, Read Sector can correct a single burst of up
to five bits in the buffer and raises `CORR` (`$04`) in status. A read
with an uncorrectable remainder sets `ERR` and error `$40`, with the
uncorrected payload in the buffer. The bad ID mark from Format Track
raises Bad Block Detect (`$80`). A normal write or format regenerates
the sector's check bytes.
The controller accepts the odd sector command encodings used by
Kaypro's `HDLOC`. [WD1002 error register](https://bitsavers.trailing-edge.com/pdf/westernDigital/WD100x/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=22) · [WD1014 check bytes and burst correction](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=37) · [Read Long](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=38)

The model uses a fixed sector I/O interval and applies ECC correction
in the controller's read buffer. Physical retries, interleave timing,
magnetic encoding, and DMA transfers remain outside this model.
[Guest diagnostic results](diagnostics.md#diagnostic-results)

## Disk image

`--hard-disk FILE` mounts a raw image or a Kaypro saved image. The raw
layout uses 306 cylinders, four heads, and 17 sectors of 512 bytes each.
Payloads are in cylinder, head, then ascending sector-ID order, all
starting at zero. The GUI and CLI write completed sector writes and format
changes to the mounted file during emulation. The emulator upgrades a raw
image to a metadata-bearing layout at the same path when a command adds
bad-block marks, explicit ECC, or 256-byte tracks.
[Kaypro 10 drive geometry and system cylinders](https://bitsavers.trailing-edge.com/pdf/kaypro/Kaypro_10_Users_Guide_1983.pdf#page=51) · [ST-212 sector geometry](https://community.element14.com/members-area/personalblogs/b/blog/posts/kaypro-10-with-mfm-hard-drive-reader-emulator?pifragment-7298=2)

Use `--save-hard-disk NEWFILE` or the GUI's Winchester **Save as…** to
export a copy of the mounted disk. Both use the same writer, which syncs the
complete image before publishing it to a new filename. A disk with only
512-byte tracks and default metadata exports as the original
10,653,696-byte raw image. With bad ID marks or explicit ECC bytes, the
same geometry uses this version 1 layout. Use `--hard-disk` to remount
either layout. [Export verification](verification.md#desktop-results)

| Field | Size | Contents |
| --- | ---: | --- |
| Header | 8 bytes | ASCII `K10HDD`, a zero byte, and the version byte `$01`. |
| Payloads | 10,653,696 bytes | The raw layout. |
| Sector metadata | 104,040 bytes | One five-byte record per sector in payload order. Flag bit 0 is the bad ID mark. Bit 1 indicates an explicit ECC value. The next four bytes hold the check bytes in host transfer order or zero when the flag is clear. The remaining flag bits are zero. |

An export containing any 256-byte track uses header version `$02` with
the same payload area. Each track still occupies 8,704 payload bytes.
A 256-byte track uses its first 8,192 bytes in sector-ID order. The
version 2 metadata has 1,224 track records of 161 bytes each. A record
starts with a layout byte (`$00` for 512-byte sectors or `$01` for
256-byte sectors), followed by 32 of the same five-byte sector records.
The last 15 records in a 512-byte track are zero.

## Monitor boot verification

The [captured trace](traces/81-302-winchester.csv) was recorded at `e8d8341`
and uses the same ROMs and
hashes as the [reset baseline](board-81-180.md#monitor-rom-reset-baseline).
The Winchester image contains only zeroes. The capture verifies
controller initialization and sector transfers. Run with the floppy
drive empty so the monitor takes the Winchester boot path. Compare
the Winchester rows and data-port counters when reproducing the trace
with later device implementations.
[Example setup](README.md#running-the-examples)

```sh
scratch=$(mktemp -d)
dd if=/dev/zero of="$scratch/blank.hd" bs=512 count=20808
target/release/kaypro-10-emulator \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31 \
  --hard-disk "$scratch/blank.hd" --t-states 23115000 > "$scratch/boot.csv"
winchester_trace() {
  awk -F, '$5 == "winchester" || /^# Winchester data port:/' "$1"
}
winchester_trace docs/traces/81-302-winchester.csv > "$scratch/expected.csv"
winchester_trace "$scratch/boot.csv" > "$scratch/actual.csv"
diff -u "$scratch/expected.csv" "$scratch/actual.csv"
```

| CPU edge | Observation |
| ---: | --- |
| 4,467,132 | The system-latch write `$CF` holds controller reset asserted. |
| 37,833,068 | The latch changes to `$CD`, releasing master reset. |
| 45,593,972 | The monitor reads Winchester status `$80` and polls BUSY. |
| 45,833,072 | The next reported status is `$00`, with diagnostics complete and the drive still deselected. |
| 45,833,156–45,833,212 | The firmware selects the disk with SDH `$A8` and sees READY and SEEK COMPLETE (`$50`). |
| 45,834,100 | The first Read Sector command (`$20`) addresses cylinder 0, head 2, sector 0. |
| 45,842,116–45,863,670 | Status changes from `$58` to `$50` as the monitor drains the buffer. |
| 46,230,000 | The capture ends after seven successful 512-byte reads. The monitor read sectors 0–3 on head 2 and sectors 0–2 on head 0, all on cylinder 0. |

Running with the disk unmounted yields status `$00` after selection. The
monitor continues polling READY and SEEK COMPLETE and transfers zero
Winchester data bytes.
