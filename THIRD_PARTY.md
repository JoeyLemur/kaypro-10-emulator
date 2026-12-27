# Third-party notices

kaypro-10-emulator uses Cargo dependencies for the CPU core, temporary files, and the
optional SDL3 bindings, GUI settings, and font rasterization. `Cargo.lock`
records the exact releases and registry checksums.
The CPU adapter, timing programs and SDL3 frontend were written for kaypro-10-emulator.

| Crates | Published license |
| --- | --- |
| `emu198x-zilog-z80` 0.9.4 | MIT OR Apache-2.0 |
| `serde`, `serde_core`, `serde_derive`, `proc-macro2`, `quote`, `syn` | MIT OR Apache-2.0 |
| `unicode-ident` | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `sdl3` 0.24.0 | MIT |
| `sdl3-sys` and system SDL3 | Zlib |
| `fontdue` 0.9.5 | MIT OR Apache-2.0 OR Zlib |
| `ttf-parser` | MIT OR Apache-2.0 |
| `core_maths`, `libm` | MIT |
| `bitflags`, `libc`, `pkg-config`, `vcpkg` | MIT OR Apache-2.0 |
| `serde_json`, `tempfile`, `cfg-if`, `errno`, `fastrand`, `getrandom`, `itoa`, `once_cell`, `windows-link`, `windows-sys` | MIT OR Apache-2.0 |
| `rustix`, `linux-raw-sys` | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `r-efi` | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| `memchr` | Unlicense OR MIT |
| `zmij` | MIT |

kaypro-10-emulator uses the MIT option for the CPU core. The source revision for the
published crate is `90323c8d63f51eb7af7ba102ec51cd227efbba41`.
[Pinned upstream source and license files](https://github.com/emu198x/zilog-z80/tree/90323c8d63f51eb7af7ba102ec51cd227efbba41)

The macOS frontend links to the SDL3 installation reported by pkg-config.
[Rust SDL3 binding license](https://docs.rs/crate/sdl3/0.24.0) · [SDL license](https://www.libsdl.org/license.php)

The Windows GUI uses `windows-sys` 0.61.2 to identify open printer capture
files by volume and file ID before applying **Append** or **Overwrite**.
[Windows file identity](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_id_info)

The GUI bundles Inter Regular and Inter Medium from the official Inter 4.1
release. The Inter Project Authors distribute these fonts under the SIL Open
Font License 1.1.
[Inter 4.1 release](https://github.com/rsms/inter/releases/tag/v4.1) · [Bundled font license](assets/fonts/Inter-OFL.txt)

The macOS packager copies the SDL3, Inter, and locked macOS Cargo dependency
notices into the app's `Contents/Resources/Licenses` directory. Treat
reference manuals, firmware, disk images, and conformance fixtures as
separate works with their own terms and provenance.

The built-in imagegen tool revised the [macOS icon artwork](assets/macos/kaypro-icon.png)
using the supplied hardware photo as a visual reference.

> Revise the Kaypro 10 macOS Dock icon. The first image is the icon to edit.
> Keep its dark teal rounded-square tile, transparent corners, and polished
> icon rendering. The second image is the user's Kaypro 10 hardware reference.
> Match its wide, boxy sheet-metal case with sharp black edges, gray lid, side
> latches, and dark blue-gray striped faceplate. Recess a curved CRT in a deep
> black bezel on the left. Show a few crisp green terminal marks on dark glass.
> On the right, put a red power light and a dim drive light above the horizontal
> stripes. Set the single black floppy drive vertically near the far right
> edge, with its latch midway down. Include the separate matching keyboard
> below, with black keys and a distinct right-hand numeric pad. Center the
> system, large enough to read in the Dock. Use the photo for hardware shape
> and proportions. Render a new illustration with no table, cables, loose
> disks, logos, or small labels. Preserve genuine alpha outside the teal tile.

A follow-up edit used this prompt.

> Edit only the single light blue keycap near the upper-right of the main
> keyboard, below the raised key cluster and left of the numerical keypad.
> Recolor that keycap to the same satin charcoal black as its neighbors,
> including its top and sides. Keep its exact shape, position, and highlights.
> Preserve the rest of the Kaypro 10 icon as shown, including the other keys,
> striped faceplate, green CRT terminal marks, lights, vertical floppy drive,
> framing, teal tile, and transparent corners. Change nothing else.

## Emu198x Z80 MIT notice

```text
MIT License

Copyright (c) 2026 The 198x project authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
