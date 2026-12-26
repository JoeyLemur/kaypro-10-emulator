# Third-party notices

The CPU core is a Cargo dependency. Cargo.lock records the exact releases and
registry checksums. The CPU adapter and the timing programs in this repository
were written for Kayproemu.

| Crates | Published license |
| --- | --- |
| `emu198x-zilog-z80` 0.9.4 | MIT OR Apache-2.0 |
| `serde`, `serde_core`, `serde_derive`, `proc-macro2`, `quote`, `syn` | MIT OR Apache-2.0 |
| `unicode-ident` | (MIT OR Apache-2.0) AND Unicode-3.0 |

Kayproemu uses the MIT option for the CPU core. The source revision for the
published crate is `90323c8d63f51eb7af7ba102ec51cd227efbba41`.
[Pinned upstream source and license files](https://github.com/emu198x/zilog-z80/tree/90323c8d63f51eb7af7ba102ec51cd227efbba41)

Collect the applicable license texts and notices from the locked dependency
sources when packaging an emulator release. Treat reference manuals, firmware,
disk images, and conformance fixtures as separate works with their own terms
and provenance.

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
