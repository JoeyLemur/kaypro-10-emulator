# Kaypro 10 Winchester diagnostics

The examples use a local CP/M 2.2H Winchester and a prepared diagnostic
floppy. If you start with `k10hdiag.zip`, put its eight files in CP/M user
area 0 on a raw Kaypro data diskette. The reference `disks/k10hdiag.img`
is 409,600 bytes with one 5,120-byte reserved track, 2 KiB allocation
blocks, and 64 directory entries. Its extracted payloads matched the ZIP.
The five-byte `K10CPM-2.2H` marker is padded with `$1A` to one CP/M record.
[Kaypro floppy geometry](floppy-81-180.md#supported-disk-images) · [CP/M filesystem format](https://manpages.debian.org/testing/cpmtools/cpm.5.en.html)

SHA-256 of the generated image is
`8d72715bfad11a6b570a46eea79a8f89ce6911a868e94da691470c830216c64d`.

## Access the diskette from CP/M

Build the headless release. Set `cpm_disk` to your CP/M 2.2H Winchester and
set `diag_floppy` if your diagnostic diskette is at another path.
`--floppy-at 65000000` leaves the floppy drive empty at reset and inserts
the data diskette after the Winchester boots. CP/M assigns the floppy C:.
[Command-line build](../BUILD.md#command-line-release) · [CP/M 2.2H setup](cpm-boot.md)

```sh
cpm_disk=/path/to/cpm2h.hd

cpm_keys() {
  printf '%s\r' "$1" | od -An -v -t x1 |
    awk '{ for (i = 1; i <= NF; i++) printf "--keyboard-byte %s ", $i }'
}

kaypro_diag() {
  target/release/kaypro-10-emulator \
    --boot-rom roms/81-302.u42 \
    --character-rom roms/81-187.u31 \
    --hard-disk "$cpm_disk" \
    --floppy "${diag_floppy:-disks/k10hdiag.img}" --floppy-at 65000000 "$@"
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

These runs used the baseline ROM pair, CP/M 2.2H, and scratch copies
of the diskette 1 reload Winchester. The floppy was inserted after the
Winchester boot. `K10CPM-2.2H` is the version marker.

| Program | Input and result |
| --- | --- |
| `CHECK.COM` | **Passed.** [Full-drive read check](#run-the-winchester-read-check). |
| `D.COM` | **Passed.** `C:D C:` listed eight files occupying 74 KiB and reported 316 KiB free and 56 unused directory entries. |
| `BADLIM.COM` | **Passed.** Drive `B:` reported zero bad allocation blocks on clean media and three after remounting the track marked by `HDLOC`. `BADLIM` wrote a lockout directory entry in user area 15. |
| `FORMAT.COM` | **Passed.** `C:FORMAT` reached the next-pass prompt after [full certification](#run-full-certification-on-a-scratch-copy). |
| `HDLOC.COM` | **Passed.** `C:HDLOC` marked cylinder 200, head 2 using 17 completed Write Long (`$32`) commands of 516 bytes each. After export and remount, `CHECK` reported an uncorrectable error for every sector on that track. |
| `PUTSYS.COM` | **Passed.** `C:PUTSYS` wrote 34 sectors on cylinder 0, heads 0 and 1, and returned to the CP/M prompt. Its payloads matched the existing system sectors. |
| `PUTOVL.COM` | **Passed.** `C:PUTOVL` wrote 34 sectors on cylinder 0, heads 2 and 3, and returned to the prompt. A cold boot of the image exported after running `PUTSYS` and `PUTOVL` reached `A0>`. |

## Verify that sector errors survive remount

Use the `cpm_keys` and `kaypro_diag` functions above. `200,2` selects a
data track on the CP/M `B:` volume. Start with a fresh scratch copy and
remount the file produced by `--save-hard-disk`.

```sh
scratch=$(mktemp -d)
cp "$cpm_disk" "$scratch/clean.hd"
cpm_disk="$scratch/clean.hd" kaypro_diag \
  --keyboard-at 66000000 $(cpm_keys 'C:HDLOC') \
  --keyboard-at 95000000 $(cpm_keys '200,2') \
  --keyboard-at 112000000 $(cpm_keys '') \
  --t-states 155000000 --screen --save-hard-disk "$scratch/marked.hd"

cpm_disk="$scratch/marked.hd" kaypro_diag \
  --keyboard-at 66000000 $(cpm_keys 'C:CHECK') \
  --keyboard-at 86000000 $(cpm_keys '1,1') \
  --keyboard-at 92000000 $(cpm_keys '2,2') \
  --keyboard-at 98000000 $(cpm_keys '200,200') \
  --t-states 125000000 --screen

cpm_disk="$scratch/marked.hd" kaypro_diag \
  --keyboard-at 66000000 $(cpm_keys 'C:BADLIM') \
  --keyboard-at 95000000 $(cpm_keys 'B') \
  --keyboard-at 104000000 $(cpm_keys '') \
  --keyboard-at 112000000 $(cpm_keys '') \
  --t-states 720000000 --screen --save-hard-disk "$scratch/locked.hd"
```

`HDLOC` wrote check bytes `$00 $01 $01 $01` on each sector. On remount,
`CHECK` retried every read and reported `(unc)` for sectors 0 through 16.
`BADLIM` reported three bad CP/M allocation blocks and no damaged files.
Repeating `CHECK` on `locked.hd` found the same 17 sector errors. The
lockout allocation and the check bytes survived the second export.

A separate test used Format Track (`$50`) to set the bad ID mark on
cylinder 200, head 2, sector 5. After export and remount, `CHECK` reported
`(bbd)` on that sector. Format Track marks and Write Long check bytes both
survive in the [saved image](winchester-81-180.md#disk-image).

With a five-bit burst seeded in the payload of that sector and its
original ECC bytes retained, `CHECK` reported `(cor)`. The status trace
showed `CORR` and no `ERR` on the corrected read. A Read Long regression
test verifies that the stored bytes remain available for diagnosis.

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

## Run `HDFMTN` from `k10udiag.zip`

The reference `disks/k10udiag.img` is a Kaypro data floppy with all 15 files
from `k10udiag.zip` in CP/M user area 0. Its SHA-256 is
`d3e70ea01ebbd63aa98b14f112c8c6d27daa9562cdbb5ab912645d3f22d16c5d`.
Use a separate scratch Winchester. A full `HDFMTN` format overwrites its
system area and data.

```sh
scratch=$(mktemp -d)
cp "$cpm_disk" "$scratch/format.hd"
diag_floppy=disks/k10udiag.img cpm_disk="$scratch/format.hd" kaypro_diag \
  --keyboard-at 66000000 $(cpm_keys 'C:HDFMTN -M-F-A-Q-E') \
  --t-states 6500000000 --screen \
  --save-hard-disk "$scratch/formatted.hd"
```

Quick format reached cylinder 305, head 3 with status `0000` and zero
defects. It formatted all 1,224 tracks in the standard 512-byte layout
and wrote the defect map. The [CP/M 2.2H reload](cpm-boot.md) completed
diskette 1 onto the exported image. The restored Winchester cold-booted
to `A0>`.

Run one surface certification pass on a fresh scratch copy. The
certifier tests 32 sectors of 256 bytes per track before restoring the
17-sector layout.

```sh
scratch=$(mktemp -d)
cp "$cpm_disk" "$scratch/format.hd"
diag_floppy=disks/k10udiag.img cpm_disk="$scratch/format.hd" kaypro_diag \
  --keyboard-at 66000000 $(cpm_keys 'C:HDFMTN -M-F-A-R1-E') \
  --t-states 26200000000 --screen \
  --save-hard-disk "$scratch/certified.hd"
```

The full pass reached cylinder 305, head 3 and returned status `0000`
with zero defects and 24 spares remaining. The task-file trace recorded
format operations in both layouts on all 1,224 tracks and successful
reads and writes at all 39,168 temporary 256-byte sector addresses
and all 20,808 standard 512-byte sector addresses. It recorded zero
ERR responses. The certified export matched the quick-format export
byte for byte and cold-booted to `A0>` after the CP/M diskette 1 reload.

The same archive's Disk Exerciser (`TEST.COM`) checks for monitor
version 2.00 or later. The [Universal monitor procedure](universal-boot.md#run-the-disk-exerciser)
uses the unmodified program to test Winchester volumes A: and B:.
