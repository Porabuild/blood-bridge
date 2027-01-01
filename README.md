<p align="center">
  <img src="docs/assets/hero.svg" alt="blood-bridge — single Blood source driving Blood Native, Rune, and GPUI through C-ABI v2, BWT1, and HostVTable" width="100%" />
</p>

<p align="center">
  <strong>Framework-agnostic Blood-to-native UI &amp; fast-backend FFI runtime, dual-tier GPU/POD renderer, and schema codegen.</strong><br/>
  One <a href="https://github.com/anomalyco/blood">Blood</a> module &bull; Native GPU pixels <em>or</em> POD vectors &bull; Zero runtime deps &bull; macOS, Linux &amp; Windows &bull; Apache-2.0
</p>

<p align="center">
  <a href="https://github.com/Porabuild/blood-bridge/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Porabuild/blood-bridge/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/Porabuild/blood-bridge/releases/latest"><img alt="Latest Release" src="https://img.shields.io/github/v/release/Porabuild/blood-bridge?color=be1835"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-18181b"></a>
  <img alt="Blood 0.0.30" src="https://img.shields.io/badge/Blood-0.0.30-be1835">
  <img alt="Rust 1.101" src="https://img.shields.io/badge/Rust-1.101-18181b">
  <img alt="Zero runtime deps" src="https://img.shields.io/badge/runtime%20deps-0-16a34a">
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-52525b">
</p>

---

## Why `blood-bridge`?

Building the same UI component library, interactive canvas, or high-speed engine separately in Blood, Rune, and GPUI multiplies bugs and maintenance. **`blood-bridge`** keeps **one canonical Blood `ui.App<Msg>` implementation** and embeds it natively inside any host framework over a flat, versioned C-ABI:

- **Single Source of Truth:** Author layout, motion, keyboard/pointer interaction, focus rings, overlays, and accessibility once in Blood `0.0.30`.
- **Two First-Class Modes:**
  - **Mode A (Whole-Module Embed):** Load a compiled Blood `cdylib` directly as a fast backend + UI driver over typed binary RPCs, semantic events, and named `NativeSlot` portals.
  - **Mode B (Binary Widget Tree `BWT1`):** Compose individual typed widgets from Rust via `blood-bindgen`-generated builders committed into Blood over one length-prefixed little-endian arena.
- **Dual-Tier Rendering:**
  - **Tier 1 (`RenderTier::GpuPixels`):** Offscreen Blood GPU surface (`BGRA8` / `RGBA8`) composited in O(1) into Rune `El::pixels` or GPUI `RenderImage`, with overlay portal escape.
  - **Tier 2 (`RenderTier::VectorPod`):** Flat POD display-list planes (`Quad`, `Tri`, `Stroke`, `TextRun`, `ClipRect`, `A11yNode`, `NativeSlot`) drawn natively by the host renderer.
- **Full `HostVTable`:** Push-based `Wakeup` (`Idle` = **0% idle CPU**, `At(deadline_ns)`, `Now`), OS cursor sync, UTF-16-safe OS IME preedit/commit, bidirectional clipboard, and intrinsic base-layer sizing.
- **Accessible:** Screen readers see every control, its state, and plain text in both tiers, and can press, focus, and edit.
- **Errors That Name the Cause:** A host refuses a library built from another schema, and an RPC error says whether the operation is unknown, the request is malformed, or the session was lost to a trap.
- **Zero Bloat:** Both `crates/blood-bridge` (raw `LoadLibraryW` / `dlopen`) and `blood/bindgen` (Blood) ship with **zero external runtime dependencies**.

---

## Architecture

```mermaid
flowchart LR
    B["Blood Module\n(ui.App&lt;Msg&gt; cdylib)"] --> ABI["blood_bridge C-ABI v2\n25 exports · 48-word header"]
    S["schema.json"] --> BG["blood-bindgen\n(Blood, 0 deps)"]
    BG -.->|"protocol_gen.blood, exports_gen.blood"| B
    BG -.->|"protocol_gen.rs"| R["blood-bridge\n(Rust 2024, 0 deps)"]
    ABI --> R
    R --> N["Blood Native / WASM"]
    R --> RN["blood-bridge-rune\nEl::pixels · El::portal"]
    R --> GP["blood-bridge-gpui\nRenderImage · deferred"]
```

---

## Packages & Crates (`v0.3.0`)

| Path | Artifact | Runtime / External Deps | Role |
| --- | --- | --- | --- |
| [`blood/bridge/`](blood/bridge) | `blood_bridge` | Blood `0.0.30` (`ui`, `ui.authority`, `ui.tokens`, `ui.web`) | Generic C-ABI host, `BridgeHost`, `BinReader`/`BinWriter`, `BWT1` decoder |
| [`crates/blood-bridge/`](crates/blood-bridge) | `blood-bridge` | Rust 2024 (`1.101`), **0 deps** | Dynamic loader (`LoadLibraryW` / `dlopen`), `BridgeSession`, `WidgetTree`, `HostVTable` |
| [`crates/blood-bridge-rune/`](crates/blood-bridge-rune) | `blood-bridge-rune` | Rust 2024 (`1.101`), `blood-bridge`, `rune` | Rune Tier 1/2 adapter with anchored `El::portal` & `WakeKey` |
| [`crates/blood-bridge-gpui/`](crates/blood-bridge-gpui) | `blood-bridge-gpui` | Rust 2024 (`1.101`), `blood-bridge`, `gpui = "=0.3.0"` | GPUI Tier 1/2 adapter with `gpui::deferred`, UTF-16 IME, Windows Medium font parity |
| [`crates/blood-bridge-build/`](crates/blood-bridge-build) | `blood-bridge-build` | Rust 2024 (`1.101`), **0 deps** | `build.rs` helper: regenerates bindings and builds the Blood module |
| [`blood/bindgen/`](blood/bindgen) | `blood-bindgen` | Blood `0.0.30`, **0 deps** | Schema-to-Blood + Rust binary codec, builder & C-ABI export generator (`--check` CI drift gate) |
| [`examples/counter/`](examples/counter) | `counter_demo` | Blood + Rust | End-to-end runnable Mode A cdylib + Rust FFI host showcase |

---

## Quick Start

With Blood `0.0.30`, Rust `1.101`, and `blood-bindgen` from the [latest release](https://github.com/Porabuild/blood-bridge/releases/latest):

```sh
blood-bindgen init my_app
cd my_app
cargo run
```

That is a complete project: a Blood module, its schema, and a Rust host whose `build.rs` regenerates the bindings and builds the module. To add blood-bridge to an existing project instead:

### 1. Add Dependencies (`v0.3.0`)

**Blood (`package.blood`):**

```blood
Dep {
    name: "blood_bridge"
    source: .Git { url: "https://github.com/Porabuild/blood-bridge.git", tag: "v0.3.0", path: "blood/bridge" }
    allow_ffi: true
}
```

**Rust (`Cargo.toml`):**

```toml
blood-bridge = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.3.0" }
blood-bridge-rune = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.3.0" }
blood-bridge-gpui = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.3.0" }

[build-dependencies]
blood-bridge-build = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.3.0" }
```

**`blood-bindgen` generator:** download the binary for your platform from the [latest release](https://github.com/Porabuild/blood-bridge/releases/latest), or pin it as a Blood dependency ([setup](blood/bindgen/README.md#use-it-from-a-blood-workspace)):

```blood
Dep {
    name: "blood_bindgen"
    source: .Git { url: "https://github.com/Porabuild/blood-bridge.git", tag: "v0.3.0", path: "blood/bindgen" }
    caps: [.Fs, .Process, .Stdio]
}
```

`blood-bindgen` binaries (Linux x64, macOS arm64, Windows x64) and `blood_bridge.h` are attached to every [GitHub Release](https://github.com/Porabuild/blood-bridge/releases/latest) with `SHA256SUMS.txt`.

### 2. Run the Included Mode A Counter Example

```sh
# Regenerates the bindings, builds the Blood module, then calls typed RPCs, decodes events,
# and inspects the frame from Rust
cargo run -p blood-bridge-counter-example --features live --locked
```

### 3. Mount Inside Any Rust Host

```rust
use blood_bridge::{BridgeSession, RenderTier};

// The generated `load` refuses a library that was built from another version of the schema.
let transport = protocol_gen::load("./counter_demo.dll")?;
let mut session = BridgeSession::open(transport, 360.0, 200.0, 1.0, RenderTier::VectorPod, &[])?;

let frame = session.frame();
println!("quads={}, runs={}, slots={}, wakeup={:?}", frame.quads.len(), frame.runs.len(), frame.slots.len(), session.wakeup());
```

To show it in a window, give the session to `blood_bridge_gpui::BloodBridgeView` or `blood_bridge_rune::RuneBridgeSurface`. In Rune, turn on `with_input_method(true)` and pass `App::on_ime` events to `handle_ime` to get dead keys, CJK, and the emoji picker, and step Blood with `BloodInput::Tick` in the app's `poll` hook to keep its animations going.

The view and the host's own controls work as one page:

- **Tab** goes through Blood's controls and then on to the host's next one, and Shift+Tab comes back the same way. It stays inside an open dialog, and wherever the module binds the key itself.
- **A press outside the view** closes a Blood popup that a press beside it would close, and still does what it does in the host. Dialogs stay open.

Other hosts send `BloodInput::FocusByTab` when Tab brings focus and `BloodInput::PressOutside` for a press elsewhere, and move on when `header().tab_left()` says so.

Screen readers work on macOS, Windows, and Linux in Rune. GPUI 0.3 itself has two limits, which affect its own controls too:

- **macOS:** VoiceOver does not follow the keyboard focus, and its own cursor can stop at the window's first control, because GPUI's window does not tell it where the focus is ([gpui#201](https://github.com/zed-industries/gpui/issues/201)). With that fixed in GPUI, VoiceOver reads every control.
- **Linux:** positions are relative to the window instead of the screen ([gpui#203](https://github.com/zed-industries/gpui/issues/203), [gpui#223](https://github.com/zed-industries/gpui/issues/223)). Reading, focus, and actions are not affected, but tools that point at a control on the screen miss it.

### 4. Slow Work, Restarts, and Hot Reload

- **Slow RPCs:** mark one `"background": true` in the schema and it runs on a worker thread while the UI goes on ([guide](blood/bindgen/README.md#slow-work)).
- **After a trap:** a Blood trap ends only its own session. Calls then fail with `BridgeError::SessionLost` and `session.is_lost()` is true; `session.restart(&[])` starts the module again. In GPUI, observers of the view are notified; in Rune, check in your view function.
- **Hot reload:** `HotReload::load(path)` watches the library, and `session.reload(..)` swaps in each rebuild without restarting the host. The model starts fresh, and old versions stay in memory, so use it only in development.
- **Several modules in one program** work side by side. On macOS each gets its own Objective-C class names, through a temporary copy of the library. A program signed with library validation refuses such copies and loads the library as it is; macOS then warns that classes are "implemented in both", and the modules share them.

---

## C-ABI & Wire Contract

| Contract | Summary |
| --- | --- |
| **C-ABI (`BRIDGE_ABI_VERSION = 2`)** | 25 `blood_bridge_*` exports: lifecycle (`abi_version`, `schema_fingerprint`, `create`, `destroy`, `configure`, `resize`), input/IME (`step`, `edit`, `set_preedit`, `clear_preedit`), clipboard (`set_clipboard`, `take_clipboard`), RPC (`dispatch_rpc`, `read_reply`), POD planes (`read_quads`, `read_tris`, `read_strokes`, `read_clips`, `read_runs`, `read_text`, `read_names`, `read_a11y`, `read_slots`), events (`drain_events`), Tier 1 pixels (`copy_pixels`). Modules with background RPCs add `run_background` and `background_reply`. |
| **48-word `BridgeHeader`** | Primitive counts, push-based `Wakeup` flags & nanosecond deadline, `CursorKind`, focus & IME cursor rect, intrinsic base-layer `(content_w, content_h)`, and monotonic `frame_seq` / `pixel_seq`. |
| **`BWT1` Envelope (`OP_COMMIT_TREE = 0x4257_0001`)** | Little-endian arena with `TREE_FLAG_FORCE_PROPS`, built-in containers (`KIND_STACK`, `KIND_ROW`, `KIND_NATIVE_SLOT`, `KIND_SCROLL`), and bounds-checked widget payloads. |
| **Safety** | Process-pinned module handles keep Blood's per-thread exit hooks mapped; `unsafe` is isolated to `crates/blood-bridge/src/dylib.rs`. All Rust decoders reject truncated or malformed frames without panicking. |

---

## Production Showcase

- **[Porabuild/PoraUI](https://github.com/Porabuild/PoraUI)** — Ships **82/82** Blood-canonical native UI components (plus `Text`, `Heading`, `Code`) across Blood, Rune, and GPUI from a single source of truth powered by `blood-bridge` and `blood-bindgen`.

---

## Verification

```sh
python scripts/check_versions.py
blood pkg fetch && blood load . && blood check && blood lint && blood test --guard
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked -- --test-threads=2
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo check -p blood-bridge --locked --target wasm32-unknown-unknown --lib
```

## Contributing · Security · License

- See [CONTRIBUTING.md](CONTRIBUTING.md), [CHANGELOG.md](CHANGELOG.md), and [SECURITY.md](SECURITY.md).
- Licensed under [Apache-2.0](LICENSE). See [NOTICE](NOTICE).
