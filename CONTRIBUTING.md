# Contributing to `blood-bridge`

Thank you for helping improve `blood-bridge` and `blood-bindgen`.

## Design Rules

- **Framework-agnostic & design-system-agnostic:** Keep `blood/bridge/`, `crates/blood-bridge*`, and `tools/blood-bindgen/` completely free of app- or component-library-specific logic.
- **Zero unnecessary dependencies:** `crates/blood-bridge` and `tools/blood-bindgen` have **zero** external runtime dependencies; keep them that way.
- **Single version across artifacts:** Bump `blood/bridge/package.blood`, `examples/counter/blood/package.blood`, `tools/blood-bindgen/pyproject.toml`, all `Cargo.toml` manifests, `README.md`, and `CHANGELOG.md` together. `python scripts/check_versions.py` enforces parity in CI.
- **Wire & C-ABI compatibility:** Changes to `abi.blood`, `codec.blood`, `tree.blood`, or `crates/blood-bridge/src/{abi,codec,tree}.rs` must preserve byte-for-byte parity and include round-trip + truncation tests.

## Prerequisites

- **Blood** `0.0.25` (with Xcode Command Line Tools on macOS, Visual Studio Build Tools + LLVM on Windows, or `clang-19`/`lld-19`/`wgpu-native 29.0.1.1` on Linux)
- **Rust** `1.101.0` with `rustfmt` and `clippy` (pinned in `rust-toolchain.toml`)
- **Python** `3.11+`

## Local Verification

```sh
# 1. Version parity & codegen tests
python scripts/check_versions.py
python -m unittest discover -s tools/blood-bindgen/tests -v
PYTHONPATH=tools/blood-bindgen python -m blood_bindgen generate \
  --schema examples/counter/schema.json \
  --blood-out examples/counter/blood/protocol_gen.blood \
  --rust-out examples/counter/rust/src/protocol_gen.rs \
  --check

# 2. Blood packages & live cdylib example
blood pkg fetch
blood load .
blood check
blood --json lint blood/bridge examples/counter/blood
blood test --guard blood/bridge examples/counter/blood
blood build counter_demo --emit cdylib --release --rt-prefix blood_bridge -o counter_demo.dll  # .so / .dylib on Unix

# 3. Rust workspace & live counter host
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked -- --test-threads=2
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo check -p blood-bridge --locked --target wasm32-unknown-unknown --lib
COUNTER_BRIDGE_LIB=./counter_demo.dll cargo run -p blood-bridge-counter-example --locked
```

## Pull Requests

1. Open focused PRs against `main`.
2. Ensure all CI jobs (`bindgen`, `blood`, `rust` across Linux, macOS, and Windows) pass.
3. Never force-push or bypass hooks with `--no-verify`.
