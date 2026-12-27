# Build Kayproemu

Run these commands from the repository root. Use stable Rust and Cargo.
Development has been verified with Rust 1.100.1.

## Command-line release

Build the machine library and headless executable.

```sh
cargo build --release --locked
```

The executable is `target/release/kayproemu` on macOS and Linux and
`target/release/kayproemu.exe` on Windows. [Command-line usage](USAGE.md)

## macOS GUI builds

Both macOS GUI builds use the Apple command-line developer tools, SDL3, and
pkg-config. Install the library and pkg-config implementation with Homebrew.

```sh
brew install sdl3 pkgconf
```

Choose the standalone executable for a Terminal launch or the app bundle
for Finder and the Dock.

### Standalone macOS GUI

Build the release executable with the `gui` feature.

```sh
cargo build --release --locked --features gui
```

The executable is `target/release/kayproemu`. [Launch the standalone GUI](USAGE.md#run-the-sdl3-frontend-on-macos)

### macOS app bundle

Run the Python 3 packager. It builds its own GUI executable for the Rust
toolchain's host architecture.

```sh
python3 scripts/package-macos.py
```

The default output is `target/macos/Kaypro 10.app`. The packager bundles
SDL3, the icon, and the license notices and uses ad hoc signing for local
use. Each run needs a new output path. To keep an existing bundle, pass
another path to the script.

```sh
python3 scripts/package-macos.py "target/macos/Kaypro 10 Test.app"
```

[Launch the macOS app](USAGE.md#run-the-sdl3-frontend-on-macos)

## Cross-compile the headless library

These headless library builds were verified from Apple Silicon macOS. Use the
same rustup-managed toolchain to install the target standard libraries and
run Cargo. A native GUI build needs the target platform's linker, SDK, and
SDL3.
[Rust target support](https://doc.rust-lang.org/rustc/platform-support.html) · [Rust SDL3 bindings](https://docs.rs/sdl3/)

```sh
rustup target add --toolchain stable \
  x86_64-apple-darwin x86_64-pc-windows-msvc x86_64-unknown-linux-gnu
rustup run stable cargo build --locked --lib --target x86_64-apple-darwin
rustup run stable cargo build --locked --lib --target x86_64-pc-windows-msvc
rustup run stable cargo build --locked --lib --target x86_64-unknown-linux-gnu
```

## Build checks and tests

Run the headless checks and generate the Rust API documentation.

```sh
cargo test --locked
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo doc --locked --no-deps
```

With SDL3 installed, run the full test suite. The modem tests require
permission to bind local loopback TCP sockets.

```sh
cargo test --locked --features gui -- --include-ignored
```

### CPU validation

The Apple Silicon test run checks opcode fetch and refresh, I/O wait states
and late read data, maskable and non-maskable interrupt entry, and the
prefixed flag-latch correction through Kayproemu's CPU pins.

The upstream 0.9.4 tests passed all 218 default cases and all 67 checkpoints
in each of ZEXDOC and ZEXALL. [ZEX fixture revision](https://github.com/agn453/ZEXALL/tree/8f71d418bae69a476a5a0e5c6e122c8801b8d9f4)

On the public SingleStepTests Z80 corpus at commit `ebe1875d`, upstream 0.9.4
disagreed on 885 prefixed SCF/CCF cases. With the adapter correction applied to
a temporary copy of the upstream core, all 1,604,000 cases matched in both the
final-state and T-state bus-trace suites. The corpus samples whole T-states.
The pin tests exercise half-cycle edges, interrupts, and wait states separately.
[SingleStepTests fixture revision](https://github.com/SingleStepTests/z80/tree/ebe1875d48f374bcfd4b505d8eb8ee751568b5f7)
