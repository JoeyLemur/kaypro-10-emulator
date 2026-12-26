# Kaypro 10 81-180 Winchester interface

The MFM controller is a Western Digital WD1002-HDO behind the 81-212A
host adapter. The mainboard wiring follows drawing 81-181 sheets 2A and
2D in `reference/Kaypro_Schematics.pdf` (PDF pages 4 and 7). The register
addresses are listed in the September 1985 Kaypro Technical Manual,
page 16-15. The adapter decode is documented in Douglas Miller's
81-212A redraw. Controller behavior follows sections 2 and 5–7 of the
Western Digital OEM manual.
[Kaypro schematics](https://retrocmp.de/kaypro/1982_Kaypro_10_83_Schematics_NLS.pdf) · [Kaypro Technical Manual](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf#page=157) · [81-212A adapter drawing archive](https://retrocmp.de/dwnld/k10-wd1002.zip) · [WD1002-05/HDO OEM manual](https://www.bitsavers.org/pdf/westernDigital/WD100x/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf)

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
(`$90`). It implements Restore, Seek, normal Read and Write Sector,
and Format Track for the stock geometry. SDH's drive field `01` selects
the installed drive. The monitor uses `$A8–$AB` to select its four heads
with 512-byte sectors. Reset discards incomplete transfers and keeps the
mounted disk and committed guest writes.

Reads raise DRQ when the entire buffer is ready and can be drained with
two Z80 `INIR` instructions. Writes and formats raise DRQ before accepting
a full buffer and assert BUSY while applying the operation. Multiple-sector
commands advance the sector ID within the selected track and decrement
the count. Zero represents 256 sectors. Format accepts a complete table
of the 17 stock IDs and applies its good/bad block marks. Diagnostics use
a fixed one-second interval from the manual's one-to-two-second range.
Seek uses the programmed step rate. Sector I/O uses a fixed 1 ms media
interval plus any implied seek, and format uses a nominal 3,600 RPM
revolution. This sector-level model abstracts physical interleave,
magnetic encoding, ECC and CRC syndromes, and DMA. Long commands report
an aborted command. [WD1002 command and sector buffer model](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=26)

The [guest diagnostic results](diagnostics.md#diagnostic-results) include
full-drive read and format passes and the Write Long gap exposed by
`HDLOC`.

## Disk image

`--hard-disk FILE` mounts a raw 10,653,696-byte image with 306 cylinders,
four heads, and 17 sectors of 512 bytes each. Store payloads in cylinder,
head, then ascending sector-ID order. Cylinders, heads, and sector IDs
all start at zero. The CLI opens the source image read-only. Sector
writes and format changes affect the mounted copy. Use
`--save-hard-disk NEWFILE` to export the current sector payloads at the
end of the run. The export requires a new path and uses the same raw
layout, which stores sector data only.
[Kaypro 10 drive geometry and system cylinders](https://www.bitsavers.org/pdf/kaypro/Kaypro_10_Users_Guide_1983.pdf#page=51) · [ST-212 sector geometry](https://community.element14.com/members-area/personalblogs/b/blog/posts/kaypro-10-with-mfm-hard-drive-reader-emulator?pifragment-7298=2)

## Monitor boot verification

The [captured trace](traces/81-302-winchester.csv) was recorded at `e8d8341`
and uses the same ROMs and
hashes as the [reset baseline](board-81-180.md#monitor-rom-reset-baseline).
The Winchester image contains only zeroes. The capture verifies
controller initialization and sector transfers. Run with the floppy
drive empty so the monitor takes the
Winchester boot path. The trace keeps Winchester status transitions
and counts I/O data bytes in the footer.

```sh
disk=$(mktemp)
dd if=/dev/zero of="$disk" bs=512 count=20808
cargo run --release --locked -- \
  --boot-rom roms/81-302.u42 \
  --character-rom roms/81-187.u31 \
  --hard-disk "$disk" --t-states 23115000 > /tmp/81-302-winchester.csv
diff -u docs/traces/81-302-winchester.csv /tmp/81-302-winchester.csv
rm "$disk"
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
