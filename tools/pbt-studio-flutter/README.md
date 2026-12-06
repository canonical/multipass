# Multipass PBT Studio (Flutter Linux)

Native Linux desktop workbench for Multipass Property-Based Testing (`tools/pbt/`), styled to match `multipass.gui` and backed by the `egui`-free Rust engine (`tools/pbt-studio/src/engine/`) via generated `flutter_rust_bridge` (v2.11.1) FFI bindings (`tools/pbt-studio-ffi/`).

## Prerequisites

- **Rust toolchain** `1.91+` (`cargo`, `rustc`, `rustfmt`, `clippy`)
- **Vendored Flutter SDK** from this repository (`../../3rd-party/flutter/bin/flutter`) — do not use a system `flutter` from `PATH`
- **Linux desktop build tools**: `cmake`, `ninja-build`, `pkg-config`, `clang` / `g++`, `libgtk-3-dev`
- **Only if editing FFI APIs** (`tools/pbt-studio-ffi/src/api.rs`):
  ```bash
  cargo install flutter_rust_bridge_codegen --version 2.11.1 --locked
  cargo install cargo-expand
  ```

## Build & Run (Flutter Linux App)

All commands below are run from the **repository root** unless noted.

### 1. Fetch Dart dependencies

```bash
cd tools/pbt-studio-flutter
../../3rd-party/flutter/bin/flutter pub get
```

### 2. Build the Linux bundle

CMake (`linux/CMakeLists.txt`) automatically compiles `tools/pbt-studio-ffi` (`libmultipass_pbt_studio_ffi.so`) and installs it beside the executable in `bundle/lib/`.

- **Debug build**:
  ```bash
  cd tools/pbt-studio-flutter
  ../../3rd-party/flutter/bin/flutter build linux --debug
  ```
- **Release build**:
  ```bash
  cd tools/pbt-studio-flutter
  ../../3rd-party/flutter/bin/flutter build linux --release
  ```

### 3. Run the built app

The packaged bundle resolves `libmultipass_pbt_studio_ffi.so` relative to the executable, so it can be launched from any working directory without `LD_LIBRARY_PATH`:

```bash
# Debug bundle
tools/pbt-studio-flutter/build/linux/x64/debug/bundle/pbt_studio_flutter

# Release bundle
tools/pbt-studio-flutter/build/linux/x64/release/bundle/pbt_studio_flutter

# Optionally open a trace JSON directly on startup:
tools/pbt-studio-flutter/build/linux/x64/debug/bundle/pbt_studio_flutter /path/to/trace.json
```

## Building the Companion CLI & `egui` Studio

- **Headless PBT CLI (`tools/pbt/`)**:
  ```bash
  cargo build --manifest-path tools/pbt/Cargo.toml --release
  # Binary: tools/pbt/target/release/multipass-pbt
  ```
- **Legacy `egui` Studio (`tools/pbt-studio/`)**:
  ```bash
  cargo build --manifest-path tools/pbt-studio/Cargo.toml --release
  # Binary: tools/pbt-studio/target/release/multipass-pbt-studio
  ```

## Regenerating FFI Bindings

Whenever you change public structs or methods in `tools/pbt-studio-ffi/src/api.rs`, regenerate the Rust and Dart bindings and verify they are up to date:

```bash
tools/pbt-studio-flutter/scripts/gen_bindings.sh
tools/pbt-studio-flutter/scripts/gen_bindings.sh --check
```

## Validation & Tests

### Rust crates (`pbt`, `pbt-studio`, `pbt-studio-ffi`)

```bash
cargo fmt --manifest-path tools/pbt/Cargo.toml --all -- --check
cargo clippy --manifest-path tools/pbt/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path tools/pbt/Cargo.toml

cargo fmt --manifest-path tools/pbt-studio/Cargo.toml --all -- --check
cargo clippy --manifest-path tools/pbt-studio/Cargo.toml --all-targets -- -D warnings
cargo clippy --manifest-path tools/pbt-studio/Cargo.toml --no-default-features --all-targets -- -D warnings
cargo test --manifest-path tools/pbt-studio/Cargo.toml

cargo fmt --manifest-path tools/pbt-studio-ffi/Cargo.toml --all -- --check
cargo clippy --manifest-path tools/pbt-studio-ffi/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path tools/pbt-studio-ffi/Cargo.toml
```

### Flutter app (`tools/pbt-studio-flutter/`)

```bash
3rd-party/flutter/bin/dart format --output=none --set-exit-if-changed \
  tools/pbt-studio-flutter/lib/client \
  tools/pbt-studio-flutter/lib/screens \
  tools/pbt-studio-flutter/lib/widgets \
  tools/pbt-studio-flutter/lib/main.dart \
  tools/pbt-studio-flutter/lib/theme.dart \
  tools/pbt-studio-flutter/test

(cd tools/pbt-studio-flutter && ../../3rd-party/flutter/bin/flutter analyze)
(cd tools/pbt-studio-flutter && ../../3rd-party/flutter/bin/flutter test)
```

### Packaged-bundle acceptance test

Verifies the built bundle loads its sibling `.so` from outside the repository without `LD_LIBRARY_PATH` and produces a minimized trace accepted by `multipass-pbt replay --expect-same-failure`:

```bash
(cd /tmp && env -i HOME="$HOME" PATH="/usr/bin:/bin" LD_LIBRARY_PATH="" \
  DISPLAY="$DISPLAY" WAYLAND_DISPLAY="$WAYLAND_DISPLAY" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
  "$PWD/tools/pbt-studio-flutter/build/linux/x64/debug/bundle/pbt_studio_flutter" \
  --self-test-m1 /tmp/pbt_flutter_minimized.json)

tools/pbt/target/debug/multipass-pbt replay /tmp/pbt_flutter_minimized.json --expect-same-failure
rm -f /tmp/pbt_flutter_minimized.json
```
