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
`0,0`. `CHECK` numbers the physical Winchester as drive 1.
[Kaypro 10 User Guide, CHECK](https://retronik.silicium.org/DOCUMENTS/Info/Kaypro/NLS%20Kaypro%2010%20User%20Guide%20%28NLS%201983.05%29.pdf#page=119)

```sh
kaypro_diag --keyboard-at 66000000 $(cpm_keys 'C:CHECK') \
  --keyboard-at 86000000 $(cpm_keys '1,1') \
  --keyboard-at 92000000 $(cpm_keys '0,3') \
  --keyboard-at 98000000 $(cpm_keys '0,0') \
  --t-states 115000000 --screen
```

The program reached its prompt for another pass. The bus trace recorded
68 Read Sector commands covering all four heads of cylinder 0 with no
Winchester ERR status reads during the check. Use a scratch Winchester
for utilities that format the disk or write its system area.
