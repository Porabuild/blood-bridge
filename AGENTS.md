# `blood-bridge` contributor guide

`blood-bridge` is a framework-agnostic Blood-to-native UI & fast-backend FFI runtime, dual-tier GPU/POD renderer, `HostVTable`, and schema code generator (`blood-bindgen`):

- `blood/bridge/` — Blood `0.0.30` package `blood_bridge` (ABI v2, `BinReader`/`BinWriter`, `BWT1`, `BridgeHost`).
- `crates/blood-bridge/` — Zero-dep Rust 2024 loader, `BridgeSession`, `WidgetTree`, and `HostVTable`.
- `crates/blood-bridge-build/` — Zero-dep `build.rs` helper: runs the generator from its own checkout and builds the Blood module.
- `crates/blood-bridge-rune/` — Generic Rune adapter.
- `crates/blood-bridge-gpui/` — Generic GPUI `=0.3.0` adapter.
- `blood/bindgen/` — Zero-dep Blood code generator library (`blood_bindgen`); `blood/bindgen_cli/` is its program and `blood/bindgen_fixture/` its generated-code tests. Keep `main` out of `blood/bindgen`: projects that fetch a package cannot use one that provides `std.sys.Host`.
- `examples/counter/` — Minimal runnable Mode A schema + Blood cdylib + Rust FFI host.

## Guardrails

- Keep zero design-system or consumer-library references in this repository.
- Keep `crates/blood-bridge`, `crates/blood-bridge-build`, and `blood/bindgen` at zero external runtime dependencies.
- The project that `blood-bindgen init` writes lives in `blood/bindgen/init.blood`; CI builds and runs it.
- Run `python scripts/check_versions.py` whenever changing manifests or install snippets.
- Never alter `abi.blood`, `codec.blood`, or `tree.blood` without updating the matching Rust modules and `blood/bindgen_fixture` tests.
- Cap local concurrency (`--test-threads=2`, `BLOOD_JOBS=2 BLOOD_THREADS=2`).
