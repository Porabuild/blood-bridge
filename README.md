# `blood-bridge` + `blood-bindgen`

Framework-agnostic Blood-to-native UI and fast-backend FFI runtime, `HostVTable`, dual-tier GPU/POD renderer, and schema-driven binary protocol generator (`BWT1`).

## Packages & Crates (`v0.1.1`)

| Path | Artifact | Runtime / Dependencies |
| --- | --- | --- |
| `blood/bridge/` | `blood_bridge` | Blood `0.0.25` (`ui`, `ui.web`) |
| `crates/blood-bridge/` | `blood-bridge` | Rust 2024 (`1.101`), zero external runtime dependencies |
| `crates/blood-bridge-rune/` | `blood-bridge-rune` | Rust 2024 (`1.101`), `blood-bridge`, `rune` |
| `crates/blood-bridge-gpui/` | `blood-bridge-gpui` | Rust 2024 (`1.101`), `blood-bridge`, `gpui = "=0.3.0"` |
| `tools/blood-bindgen/` | `blood-bindgen` | Python 3.11+, zero external runtime dependencies |

## Contracts

- **C-ABI (`BRIDGE_ABI_VERSION = 1`, `--rt-prefix blood_bridge`):** 20 versioned `blood_bridge_*` exports covering lifecycle, input/IME, clipboard, binary RPC, POD frame planes, semantic events, and Tier 1 GPU pixels.
- **48-word `BridgeHeader`:** Primitive counts, push-based `Wakeup` (`Idle` / `At(deadline_ns)` / `Now`), `CursorKind`, focus & IME cursor rect, intrinsic base-layer bounds, and monotonic frame/pixel sequence counters.
- **Binary Widget-Tree Envelope (`BWT1`, `OP_COMMIT_TREE = 0x4257_0001`):** Little-endian arena supporting built-in containers (`KIND_STACK`, `KIND_ROW`, `KIND_NATIVE_SLOT`, `KIND_SCROLL`) and schema-generated widget payloads.

## Usage (`v0.1.1`)

### Blood (`package.blood`)

```blood
Dep { name: "blood_bridge", source: .Git { url: "https://github.com/Porabuild/blood-bridge.git", tag: "v0.1.1", path: "blood/bridge" } }
```

### Rust (`Cargo.toml`)

```toml
blood-bridge = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.1.1" }
blood-bridge-rune = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.1.1" }
blood-bridge-gpui = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.1.1" }
```

### `blood-bindgen` (Python CLI)

```sh
python -m pip install --no-deps "git+https://github.com/Porabuild/blood-bridge.git@v0.1.1#subdirectory=tools/blood-bindgen"
blood-bindgen --help
```

## Verification

```sh
python -m unittest discover -s tools/blood-bindgen/tests -v
blood pkg fetch && blood load . && blood check && blood lint && blood test --guard blood/bridge
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked -- --test-threads=2
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
```

## License

[Apache-2.0](LICENSE).
