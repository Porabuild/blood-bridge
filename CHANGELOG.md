# Changelog

All notable changes to `blood-bridge` and `blood-bindgen` are documented here.
This project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
and [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.2.0] - Unreleased

### Changed

- `examples/counter` answers `QueryState` with the current event count instead of the last frame's, and refuses a malformed `QueryState` request. It opens with full motion instead of reduced.
- **Breaking:** `blood-bindgen` is now written in Blood (`blood/bindgen`) and no longer needs Python. Options and generated code are unchanged, apart from the fix below. `blood-bindgen generate` exits `2` (was `1`) on invalid input.
- Releases attach `blood-bindgen` binaries for Linux x64, macOS arm64, and Windows x64 instead of a Python wheel and sdist.

### Added

- `blood-bindgen generate --exports-out` writes all 23 `blood_bridge_*` exports from an optional `module` block in the schema, with hooks for create, configure, step, edit, and custom RPCs, and a `provide` list for host services such as files and network ([guide](blood/bindgen/README.md#generate-the-exports)). `examples/counter` uses it.
- `blood-bindgen init` creates a project with a Blood module and a Rust host that runs with `cargo run`.
- `blood-bridge-build`: a `build.rs` helper that regenerates bindings and builds the Blood module. `cargo run -p blood-bridge-counter-example --features live` uses it.
- RPCs can be marked `"read_only": true`: their handlers cannot change the model, and answering them does not redraw.
- `blood_bridge`: `BridgeHost.invalidate`, `BridgeHost.write_current_header`, `write_reply`, and `RpcOutcome`.
- `blood_bindgen` can be fetched as a Blood package, so projects can pin the generator in `package.lock`.
- `blood/bindgen_fixture`: generated code for a schema covering every generator feature, compiled and round-tripped in both Blood and Rust.

### Fixed

- Generated `RpcClient` methods with short names now pass `cargo fmt --check`.
- Documentation listed 20 C-ABI exports; there are 23.

### Removed

- The Python package `tools/blood-bindgen`.

## [0.1.2] - 2026-12-29

### Added

- Runnable end-to-end `examples/counter/` showcase (schema-driven Mode A Blood `ui.App<Msg>` cdylib + Rust FFI host exercising generated RPCs, semantic events, POD display-list planes, `NativeSlot`, and `Wakeup::Idle`).
- Vector architecture hero graphic (`docs/assets/hero.svg`) and showcase `README.md` with Mermaid architecture diagram, quick start, C-ABI/wire contract reference, and install snippets.
- Cross-platform CI matrix across **Linux x64**, **macOS arm64**, and **Windows x64** for both Blood `0.0.25` (including live `examples/counter` cdylib execution) and Rust `1.101.0` (plus `wasm32-unknown-unknown` check for `blood-bridge`).
- Automated release workflow (`.github/workflows/release.yml`) and `scripts/stage_release.py` publishing `blood_bindgen` wheel/sdist, `blood_bridge.h`, `LICENSE`, `NOTICE`, and `SHA256SUMS.txt`.
- Version consistency guard (`scripts/check_versions.py`), `NOTICE`, `CHANGELOG.md`, `CONTRIBUTING.md`, `SECURITY.md`, `AGENTS.md`, Dependabot config, and issue/PR templates.

## [0.1.1] - 2026-12-29

### Fixed

- Renamed the fetched Blood package and namespace from `blood.bridge` to `blood_bridge` (Blood `0.0.25` reserves the `blood.*` prefix for fetched Git dependencies).
- Fixed two non-Windows `cfg` compiler warnings in `crates/blood-bridge-gpui` (`unused_mut` on `blood_font_for_gpui_in_app` and `dead_code` on `opsz_idx`).

## [0.1.0] - 2026-12-29

### Added

- Initial standalone extraction of `blood_bridge`, `blood-bridge`, `blood-bridge-rune`, `blood-bridge-gpui`, and `blood-bindgen` (Apache-2.0) with full commit history.
- Versioned 20-export `blood_bridge_*` C-ABI (`BRIDGE_ABI_VERSION = 1`), 48-word `BridgeHeader`, dual-tier GPU/POD rendering, `HostVTable`, and `BWT1` binary widget-tree protocol.
- Pip-installable `tools/blood-bindgen` CLI with zero external runtime dependencies.
