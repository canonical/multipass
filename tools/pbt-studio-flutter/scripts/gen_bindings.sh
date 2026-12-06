#!/usr/bin/env bash
# Regenerates (or checks staleness of) flutter_rust_bridge bindings for tools/pbt-studio-ffi.
# Pinned generator version: flutter_rust_bridge_codegen = 2.11.1
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FLUTTER_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
FFI_DIR="$(cd "$FLUTTER_DIR/../pbt-studio-ffi" && pwd)"
FRB_BIN="${FRB_CODEGEN:-$(command -v flutter_rust_bridge_codegen || true)}"
if [[ -z "$FRB_BIN" && -x "$HOME/.local/bin/flutter_rust_bridge_codegen" ]]; then
  FRB_BIN="$HOME/.local/bin/flutter_rust_bridge_codegen"
elif [[ -z "$FRB_BIN" && -x "$HOME/.cargo/bin/flutter_rust_bridge_codegen" ]]; then
  FRB_BIN="$HOME/.cargo/bin/flutter_rust_bridge_codegen"
fi

if [[ ! -x "$FRB_BIN" ]]; then
  echo "error: flutter_rust_bridge_codegen not found at $FRB_BIN" >&2
  echo "install with: cargo install flutter_rust_bridge_codegen --version 2.11.1 --locked" >&2
  exit 1
fi

run_codegen() {
  local rust_out="$1"
  local dart_out="$2"
  (
    cd "$FLUTTER_DIR"
    PATH="$(cd "$FLUTTER_DIR/../../3rd-party/flutter/bin" && pwd):$PATH" \
      "$FRB_BIN" generate \
      --rust-input "crate::api" \
      --rust-root "$FFI_DIR" \
      --rust-output "$rust_out" \
      --dart-output "$dart_out" \
      --no-dart-format
  )
  local cargo_bin
  cargo_bin="$(command -v cargo || true)"
  if [[ -z "$cargo_bin" && -x /snap/bin/cargo ]]; then
    cargo_bin="/snap/bin/cargo"
  fi
  if [[ -n "$cargo_bin" ]]; then
    "$cargo_bin" fmt --manifest-path "$FFI_DIR/Cargo.toml" -- "$rust_out"
  fi
}

if [[ "${1:-}" == "--check" ]]; then
  TMP_DIR="$(mktemp -d)"
  cp "$FFI_DIR/src/frb_generated.rs" "$TMP_DIR/frb_generated.rs"
  cp -a "$FLUTTER_DIR/lib/src/rust" "$TMP_DIR/dart"
  restore() {
    cp "$TMP_DIR/frb_generated.rs" "$FFI_DIR/src/frb_generated.rs"
    rm -rf "$FLUTTER_DIR/lib/src/rust"
    cp -a "$TMP_DIR/dart" "$FLUTTER_DIR/lib/src/rust"
    rm -rf "$TMP_DIR"
  }
  trap restore EXIT
  run_codegen "$FFI_DIR/src/frb_generated.rs" "$FLUTTER_DIR/lib/src/rust"
  diff -u "$TMP_DIR/frb_generated.rs" "$FFI_DIR/src/frb_generated.rs"
  diff -ru "$TMP_DIR/dart" "$FLUTTER_DIR/lib/src/rust"
  echo "OK: generated flutter_rust_bridge bindings are up to date."
else
  run_codegen "$FFI_DIR/src/frb_generated.rs" "$FLUTTER_DIR/lib/src/rust"
fi
