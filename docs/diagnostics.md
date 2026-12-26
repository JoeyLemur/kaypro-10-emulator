# Kaypro 10 diagnostic floppy

The local `disks/k10hdiag.img` contains all eight members of `k10hdiag.zip`
in CP/M user area 0. It is a 409,600-byte raw Kaypro data diskette with
one 5,120-byte reserved track, 2 KiB allocation blocks, and 64 directory
entries. Extracted payloads matched the ZIP byte for byte. The five-byte
`K10CPM-2.2H` marker is padded with `$1A` to one CP/M record.
[Kaypro floppy geometry](floppy-81-180.md#supported-disk-images) · [CP/M filesystem format](https://manpages.debian.org/testing/cpmtools/cpm.5.en.html)

SHA-256 of the generated image is
`8d72715bfad11a6b570a46eea79a8f89ce6911a868e94da691470c830216c64d`.

## Access the diskette from CP/M

Use the Winchester image made by the [CP/M boot procedure](cpm-boot.md).
Keep the floppy drive empty at reset so CP/M boots from the Winchester
and assigns the floppy drive C:. `--floppy-at 65000000` inserts the data
diskette after the `81-302.u42` boot has reached `A0>`.

```sh
cpm_disk="$work/cpm2h.hd"

cpm_keys() {
  printf '%s\r' "$1" | od -An -v -t x1 |
    awk '{ for (i = 1; i <= NF; i++) printf "--keyboard-byte %s ", $i }'
}

kaypro_diag() {
  cargo run --release --locked -- \
    --boot-rom roms/81-302.u42 \
    --character-rom roms/81-187.u31 \
    --hard-disk "$cpm_disk" \
    --floppy disks/k10hdiag.img --floppy-at 65000000 "$@"
}

kaypro_diag --keyboard-at 66000000 $(cpm_keys 'DIR C:') \
  --t-states 80000000 --screen
```

`DIR C:` lists `BADLIM.COM`, `CHECK.COM`, `D.COM`, `FORMAT.COM`,
`HDLOC.COM`, `K10CPM-2.2H`, `PUTOVL.COM`, and `PUTSYS.COM`.
`PIP B:=C:*.*[OV]` copied all eight files to a scratch Winchester with
read-back verification.

## Run the Winchester read check

Run `C:CHECK` with drive range `1,1`, head range `0,3`, and cylinder range
`0,305`. `CHECK` numbers the physical Winchester as drive 1.
[Kaypro 10 User Guide, CHECK](https://retronik.silicium.org/DOCUMENTS/Info/Kaypro/NLS%20Kaypro%2010%20User%20Guide%20%28NLS%201983.05%29.pdf#page=119)

```sh
kaypro_diag --keyboard-at 66000000 $(cpm_keys 'C:CHECK') \
  --keyboard-at 86000000 $(cpm_keys '1,1') \
  --keyboard-at 92000000 $(cpm_keys '0,3') \
  --keyboard-at 98000000 $(cpm_keys '0,305') \
  --t-states 400000000 --screen
```

The program reached its prompt for another pass after cylinder 305,
head 3. The task-file trace recorded one Read Sector command (`$20`)
for each of the 20,808 cylinder, head, and sector combinations. All
completed without ERR. The guest used the commands for read validation
and polled controller status. The data port was idle during the scan,
and the exported Winchester payloads matched the input image exactly.

## Diagnostic results

These runs used emulator revision `eaa024c`, the baseline ROM pair,
CP/M 2.2H, and a fresh copy of the diskette 1 reload Winchester for each
program. The floppy was inserted after the Winchester boot.
`K10CPM-2.2H` is the version marker.

| Program | Input and result |
| --- | --- |
| `CHECK.COM` | **Passed.** [Full-drive read check](#run-the-winchester-read-check). |
| `D.COM` | **Passed.** `C:D C:` listed eight files occupying 74 KiB and reported 316 KiB free and 56 unused directory entries. |
| `BADLIM.COM` | **Passed on clean media and with a seeded fault.** `C:BADLIM` on drive `B` with one soft-error pass reported zero bad blocks on clean media and wrote a lockout directory entry in user area 15 on the seeded copy. |
| `FORMAT.COM` | **Passed.** `C:FORMAT` reached the next-pass prompt after [full certification](#run-full-certification-on-a-scratch-copy). |
| `HDLOC.COM` | **Failed to mark a track.** `C:HDLOC` accepted `305,3` and displayed `Marked bad`. The controller returned ERR on all 17 Write Long (`$32`) commands. A subsequent `CHECK` of the same track in the same emulator run read all 17 sectors without errors. |
| `PUTSYS.COM` | **Passed.** `C:PUTSYS` wrote 34 sectors on cylinder 0, heads 0 and 1, and returned to the CP/M prompt. Its payloads matched the existing system sectors. |
| `PUTOVL.COM` | **Passed.** `C:PUTOVL` wrote 34 sectors on cylinder 0, heads 2 and 3, and returned to the prompt. A cold boot of the image exported after running `PUTSYS` and `PUTOVL` reached `A0>`. |

For `BADLIM`, send `B` at T-state 95,000,000, then Return at 104,000,000
and 112,000,000 after launching the program at 66,000,000. The first
Return selects one pass and the second starts the scan. For `HDLOC`,
send `305,3` at 95,000,000 and an empty line at 112,000,000 to exit.
Run these programs on scratch media. `HDLOC`, `FORMAT`, `PUTSYS`, and
`PUTOVL` can change disk contents.

The `BADLIM` fault was seeded through Format Track (`$50`) on a separate
scratch disk. The descriptor for cylinder 200, head 2, sector 5 carried
the `$80` bad-block flag. During the scan, that sector returned ERR and
`BADLIM` reported one bad allocation block with no damaged files. The
clean run left the Winchester payloads unchanged.
[WD1002-HDO format descriptors](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=32)

## Run full certification on a scratch copy

`FORMAT` overwrites the Winchester system area and data. Copy the
bootable image before launching it. Use the same drive, head, and
cylinder ranges as `CHECK` and allow more time for its test patterns.

```sh
scratch=$(mktemp -d)
cp "$cpm_disk" "$scratch/format.hd"
cpm_disk="$scratch/format.hd" kaypro_diag \
  --keyboard-at 66000000 $(cpm_keys 'C:FORMAT') \
  --keyboard-at 86000000 $(cpm_keys '1,1') \
  --keyboard-at 92000000 $(cpm_keys '0,3') \
  --keyboard-at 98000000 $(cpm_keys '0,305') \
  --t-states 5300000000 --screen \
  --save-hard-disk "$scratch/certified.hd"
```

The certification run formatted all 1,224 tracks and issued 11 Write
Sector and 11 Read Sector commands per sector. Each of the 228,888
writes transferred 512 bytes. The read checks polled controller status.
The trace had zero ERR responses, and the exported scratch image was
filled with `$E5`.

## Remaining Winchester work

`HDLOC` uses a 516-byte transfer containing a 512-byte payload and four
host-supplied ECC bytes. Implement the WD1002-HDO Long transfer and its
effect on ensuing reads. Treat the controller status and a follow-up
read as the test for `HDLOC`; its console message alone indicates only
that the utility finished issuing commands.
[WD1002-HDO command table](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=26) · [Write Long and ECC](https://www.tiffe.de/robotron/sonstiges/Winchester-HD/61-031050-0030_WD1002-05_HDO_OEM_Manual_Jul83.pdf#page=37)

The raw export contains sector payloads only. After export and remount,
`CHECK` read all 17 sectors of the seeded track successfully, including
the sector that reported ERR before export. The CP/M lockout directory
entry survived as sector data. Preserving controller bad-sector marks
and future ECC fields across reloads needs a representation for that
metadata. Diagnostic passes cover the sector-level model. Physical
interleave, magnetic timing, and ECC correction remain outside that
coverage.
