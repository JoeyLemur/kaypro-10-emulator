# Kaypro 10 Universal monitor and Disk Exerciser

Use `81-478.u42` with a bootable CP/M 2.2u1 Winchester. Build the headless
release to run the examples from the repository root.
[Command-line build](../BUILD.md#command-line-release) · [Desktop setup](sdl3-frontend.md#install-and-start)

## Universal board

The 8 KiB monitor selects the Universal Kaypro 10 board model. The 2764
at U34 uses A0 through A12, so the selected monitor appears four times
in the lower 32 KiB. System port bit 7 still selects monitor ROM or RAM.
The Universal I/O decoder uses A5 to separate the normal ports from the
optional PIO and real-time clock. The model leaves those optional
devices unpopulated. The Winchester task file remains at `$80–$87`.
[Universal board processor schematic](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf#page=66) · [Kaypro port assignments](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf#page=154)

`81-478.u42` identifies itself as Version 2.01. Use it with a CP/M 2.2u1
Winchester image. The ROM checks the sum stored in the first 128-byte
boot record. It read the 2.2G and 2.2H reload floppies and rejected their
boot records, which have a zero in the checksum field. The 2.2u1
Winchester and the corresponding boot floppy both reached `A0>`.
[Kaypro ROM and CP/M compatibility table](https://bitsavers.trailing-edge.com/pdf/kaypro/1484-F_Kaypro_Technical_Manual_Sep85.pdf#page=25)

## Reference media

Supply your own ROMs and a matching Winchester image. The following
checksums identify the files used for the recorded runs.

| Input | Bytes | SHA-256 |
| --- | ---: | --- |
| `roms/81-478.u42` | 8,192 | `a54e6724d9bf52a2dca290c9e752a8daa85ae669e672b3070817d86c42772045` |
| `roms/81-187.u31` | 4,096 | `36c6fe3b88444b26ce737789037ef3ae3cda0eb2ddf03357485dfea56ee6e1a7` |
| `kaypro10.hd` | 10,653,696 | `6b8570696bbaf1737f3f0278b3261c7af8d3c695084127f3988f266ceb4502c9` |
| `disks/k10udiag.img` | 409,600 | `d3e70ea01ebbd63aa98b14f112c8c6d27daa9562cdbb5ab912645d3f22d16c5d` |

The recorded Winchester used the raw CP/M 2.2u1 image from the izkaypro
system disk collection. `k10udiag.img` is a prepared CP/M diagnostic floppy.
Its 3,328-byte `TEST.COM` matched the file from `k10udiag.zip` byte for
byte, with SHA-256
`f098702a41bc38fe2cc819a7a52c8613c2a69984ea4aba4df8614d86b1c16695`.
[Winchester fixture and companion floppy provenance](https://github.com/eneilson-zz/izkaypro/tree/main/disks/system) · [Diagnostic floppy layout](diagnostics.md#run-hdfmtn-from-k10udiagzip)

## Boot CP/M 2.2u1

Replace `source_disk` with the path to your CP/M 2.2u1 image. Boot with
an empty floppy drive to use the Winchester as A: and B:.

```sh
source_disk=/path/to/kaypro10.hd

kaypro_universal() {
  target/release/kaypro-10-emulator \
    --boot-rom roms/81-478.u42 --character-rom roms/81-187.u31 \
    --hard-disk "$source_disk" "$@"
}

kaypro_universal --t-states 70000000 --screen
```

The Winchester boot reaches `A0>`.

## Run the Disk Exerciser

Use the shell function and `source_disk` value above. The exerciser writes
patterns to A: and B: and restores the original contents after checking
them. Run it against a scratch copy. `-P1` asks for one pass and `-C` puts
the floppy offline for testing. Insert the diagnostic floppy after the
Winchester boot so CP/M assigns it C:.

```sh
scratch=$(mktemp -d)
cp "$source_disk" "$scratch/input.hd"

cpm_keys() {
  printf '%s\r' "$1" | od -An -v -t x1 |
    awk '{ for (i = 1; i <= NF; i++) printf "--keyboard-byte %s ", $i }'
}

source_disk="$scratch/input.hd" kaypro_universal \
  --floppy disks/k10udiag.img --floppy-at 70000000 \
  --keyboard-at 75000000 $(cpm_keys 'C:TEST -P1-C') \
  --t-states 4146000000 --screen --save-hard-disk "$scratch/checked.hd"
cmp "$scratch/input.hd" "$scratch/checked.hd"
```

Disk Exerciser V1.00 showed `Pass completed` for A: and B:, one
completed pass, and `Test Complete`. All error counters were zero.
The Winchester trace recorded no ERR status and covered 20,332 unique
sector addresses with both reads and writes. The exported Winchester
matched the input byte for byte.

The original `81-302.u42` ROM still cold-booted the CP/M 2.2H Winchester
to `A0>`. Its serial initialization and keyboard trace matched the
checked-in capture byte for byte.
[CP/M 2.2H boot instructions](cpm-boot.md) · [81-302 serial trace](serial-81-180.md)
