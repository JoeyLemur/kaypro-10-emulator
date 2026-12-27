# Build Kayproemu

Run these commands from the repository root. Use stable Rust and Cargo.
Development has been verified with Rust 1.100.1.

## Command-line release

Build the machine library and headless executable.

```sh
cargo build --release --locked
```

The executable is `target/release/kayproemu`. [Command-line usage](USAGE.md)

## macOS app bundle

Use Rust, Python 3, Homebrew, and the macOS command-line developer tools.

```sh
brew install sdl3 pkgconf
python3 scripts/package-macos.py
```

The packager builds for the native Rust architecture, bundles SDL3 and the
license notices, and uses ad hoc signing for local use. It writes
`target/macos/Kaypro 10.app` by default. Pass a new `.app` path to build
another copy. [Launch the macOS app](USAGE.md#run-the-sdl3-frontend-on-macos)

## Standalone macOS GUI

With SDL3 and pkgconf installed, build a GUI-enabled release executable.

```sh
cargo build --release --locked --features gui
```

## Build checks and tests

```sh
cargo test --locked
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo doc --locked --no-deps
```

With SDL3 installed, run the full suite with
`cargo test --locked --features gui -- --include-ignored`. The modem
tests require permission to bind local loopback TCP sockets.

## Cross-compile the headless library

The headless library cross-builds below were verified from Apple Silicon
macOS. A rustup-managed toolchain supplies the target standard libraries.
A native GUI build needs the target platform's linker, SDK, and SDL3.
[Rust target support](https://doc.rust-lang.org/rustc/platform-support.html) · [Rust SDL3 bindings](https://docs.rs/sdl3/)

```sh
rustup target add x86_64-apple-darwin x86_64-pc-windows-msvc x86_64-unknown-linux-gnu
cargo build --locked --lib --target x86_64-apple-darwin
cargo build --locked --lib --target x86_64-pc-windows-msvc
cargo build --locked --lib --target x86_64-unknown-linux-gnu
```

## CPU validation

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
