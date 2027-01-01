# Changelog

All notable changes to `blood-bridge` and `blood-bindgen` are documented here.
This project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
and [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.3.0] - 2027-01-01

### Changed

- **Breaking:** the workspace, `blood-bindgen`, and `blood-bridge-build` now target **Blood `0.0.30`**. Blood no longer switches to older toolchains by itself, so set `toolchain: "0.0.30"` in your `workspace.blood` and run `blood pkg update`.
- **Breaking:** Blood asks for `allow_ffi: true` on every direct `ui.web` dependency. Add it to your module's `package.blood`; `blood-bindgen init` writes it for new projects. The C-ABI is still version 2.

### Added

- Cursors set with Blood's new `ui.View.cursor` reach the host in `BridgeHeader::cursor_kind`, so splitters show a resize cursor, also while a drag goes on outside them. Controls without one keep the inferred cursor.

### Fixed

- Tier 1 GPU frames at scales above 3.2x were smaller than `size × scale` pixels. They are exact up to 4x.

## [0.2.1] - 2026-12-30

### Fixed

- `blood_bridge`: `BridgeHost.step_pod`, `step_gpu`, and `step_gpu_split` now route events and step using a single font-measurement host per tier instead of calling `ui.web.Surface.step_with` (`HostText.headless()` / `ui.OutlineText`) before re-laying out with `PodMeasureTextHost` or `sh.host_text()`. This eliminates `TextMeasureCache` handle thrashing, duplicate per-frame `draw` passes, idle-tick GPU readbacks, and infinite `View.measure_text`-driven spring oscillation (for example, chart gutter springs on Linux/macOS/Windows).
- `blood_bridge`: `step_gpu_split` now measures `draw_pod` in a dedicated scene sharing the GPU window's font host with GPU encoding deferred, leaving `host.surface.win` pinned to `draw_gpu` without clobbering state or alternating text caches.
- `blood_bridge`: `build_header` now derives focus revision, selection/caret, `FLAG_HAS_FOCUS_VALUE`, and `FLAG_MODAL` directly from the active tier's scene (preserving native click caret repositioning on already-focused single-line fields).
- `blood_bindgen`: `--exports-out` now routes `bridge_edit` through `draw_gpu` when a GPU window is active for split-view modules, keeping field IDs aligned with `host.surface.win`.

## [0.2.0] - 2026-12-30

### Changed

- The workspace, `blood-bindgen`, and `blood-bridge-build` now target **Blood `0.0.28`** (declaring `blood_bridge`'s direct `ui.authority` and `ui.tokens` dependencies).
- `examples/counter` answers `QueryState` with the current event count instead of the last frame's, and refuses a malformed `QueryState` request. It opens with full motion instead of reduced.
- **Breaking:** `blood-bindgen` is now written in Blood (`blood/bindgen`) and no longer needs Python. Options are unchanged. Generated code needs `blood-bridge` 0.2 and also has `SCHEMA_FINGERPRINT`, `load`, and methods for background RPCs. Schema names that cannot work in Blood or Rust are refused. `blood-bindgen generate` exits `2` (was `1`) on invalid input.
- **Breaking:** the C-ABI is version 2, so rebuild modules together with their host. Hand-written exports need changes; `--exports-out` writes them for you:
  - `dispatch_rpc` returns a status above `RPC_STATUS_MIN` for an unknown operation, a bad request, or a missing session.
  - New exports `read_reply` and `schema_fingerprint`.
  - `read_a11y` returns the whole accessibility tree, 12 words per node, with ids, positions in sets, and what can be clicked.
  - The header counts dropped events, and GPU frames have exactly `size × scale` pixels at fractional scales.
- **Breaking:** `BridgeTransport::dispatch_rpc` also takes the time, `BridgeError` has more variants, and `BridgeHeader` and `A11yNode` have more public fields.
- **Breaking:** the `A11yNode::flags` constants have other values (see Fixed).
- **Breaking:** `blood_bridge_rune::attach_bridge_input` takes the key of the element.
- Releases attach `blood-bindgen` binaries for Linux x64, macOS arm64, and Windows x64 instead of a Python wheel and sdist.

### Added

- Blood `0.0.28` smooth discrete mouse-wheel scrolling and trackpad gesture phase/momentum forwarding across `blood_bridge`, `blood-bridge` (`keys::WHEEL_*`, `keys::pack_wheel_mods`), `blood-bridge-gpui`, and `blood-bridge-rune`.
- `blood-bindgen generate --exports-out` writes all `blood_bridge_*` exports from an optional `module` block in the schema, with hooks for create, configure, step, edit, and custom RPCs, and a `provide` list for host services such as files and network ([guide](blood/bindgen/README.md#generate-the-exports)). `examples/counter` uses it.
- `blood-bindgen init` creates a project with a Blood module and a Rust host that runs with `cargo run`.
- `blood-bridge-build`: a `build.rs` helper that regenerates bindings and builds the Blood module. `cargo run -p blood-bridge-counter-example --features live` uses it.
- Background RPCs: `"background": true` runs a handler on a worker thread while the UI goes on.
- Schema fingerprints: the generated `load` and `RpcClient` refuse a module built from another schema.
- `HotReload` and `BridgeSession::reload` swap in a rebuilt module while the host runs. `BridgeSession::restart` starts again after a trap.
- `BridgeError::UnknownOp`, `BadRequest`, `SessionLost`, and `SchemaMismatch`.
- `blood-bridge-gpui`: controls and text are visible to screen readers, which can press, focus, and edit them, and follow the caret.
- `blood-bridge-rune`: screen reader actions, the caret of the focused field for screen readers, input method support (`with_input_method`, `handle_ime`), and `with_session`.
- Both adapters: right and middle click, key repeat, and pointer leave.
- Tab leaves the view after Blood's last control and enters it at the first, in both adapters, and a press elsewhere in the host closes an open Blood popup. Other hosts use `BloodInput::FocusByTab`, `BloodInput::PressOutside`, `BridgeHeader::tab_left`, and `BridgeHeader::has_popup`.
- `BridgeSession::set_field_text`, `commit_text`, `requeue_events`, and `dropped_events`.
- `BridgeHeader::scrolled`, `Quad::clipped_bounds`, and `BloodInput::POINTER_AWAY`.
- Live tests that run the Rust crates against a real Blood module on all three platforms.
- RPCs can be marked `"read_only": true`: their handlers cannot change the model, and answering them does not redraw.
- `blood_bridge`: `BridgeHost.invalidate`, `BridgeHost.write_current_header`, `write_reply`, and `RpcOutcome`.
- `blood_bindgen` can be fetched as a Blood package, so projects can pin the generator in `package.lock`.
- `blood/bindgen_fixture`: generated code for a schema covering every generator feature, compiled and round-tripped in both Blood and Rust.

### Fixed

- On Windows, opening and closing Tier 1 GPU sessions concurrently across threads or multiple loaded Blood modules could crash in Direct3D 12's process-wide adapter singleton teardown.
- Tier 2 POD `TextRun` font sizes now use `TextRun.size_pt()` (matching Blood `0.0.26`+'s `1/64 pt` `size_milli`) instead of dividing by `16.0` (which inflated font sizes 4×).
- Pointer-only `on_input_masked` controls no longer hold `Tab` at the end of a view (`tab_plan` checks `ui.engine.member_wants_input` masked to `ui.InputMask.of(.Key)`).
- RPC replies over 64 KB were lost after the operation had already run.
- Events over the outbox limit disappeared without a trace. The limits are higher, and the host can read the count.
- A checked switch was announced as disabled, and other accessibility states were mixed up, because Rust read the wrong bits.
- Screen readers missed plain text, and in Rune heard every text field as empty.
- Text went to the start of a field after a click when it came from an input method, and compositions replaced the wrong characters.
- A press that the system or another gesture took over still counted as a click.
- Option (macOS) and AltGr characters did nothing in Rune, and ran shortcuts in GPUI.
- In GPUI, keys were lost to the input method when no text field had the keyboard.
- Setting a field to empty text did nothing.
- The view took every wheel event and shortcut, so a page around it could not scroll and the host's own shortcuts did not work. It now leaves the ones Blood does not use to the host.
- In GPUI, hover stayed after the pointer left a popup, and releasing one mouse button ended a drag with another.
- In GPUI, borders without a fill were not drawn.
- A surface resized to nothing, as when a window is minimized, stayed empty afterwards.
- `measure()` in GPU mode was about a pixel too small, which cut off text.
- Content of a region closed to zero height was drawn without a clip.
- Generated code did not compile for docs and defaults with quotes, `$`, or control characters, or for some names; those that cannot work are now refused.
- A corrupt length in a reply could reserve gigabytes of memory.
- Generated `RpcClient` methods with short names now pass `cargo fmt --check`.
- Documentation listed 20 C-ABI exports; there were 23, and are 25 now.
- Tab went round inside a Blood view and never reached the host's own controls again.
- In Rune, a control of the host inside a `NativeSlot` never got its own keys. Blood took them.
- In GPUI, text that an input method had not finished moved to the next field, or was lost, when the focus moved.
- After the GPU was lost, hosts went on showing the last picture.
- In GPUI, a Blood control that got the keyboard with the view showed no focus, and screen readers did not name it, until the next input.
- On macOS, two Blood modules in one program, or one reloaded, shared Objective-C classes, and macOS warned that they were "implemented in both".

### Removed

- The Python package `tools/blood-bindgen`.
- `BridgeHost.copy_rpc_reply`; use `read_reply`.
- In Rune, `RuneBridgeSurface::rpc_with_tx` (use `with_session`), `handle_pointer` (use `dispatch_input`), and `last_clipboard_write`.
- `Frame::overlay_bounds`; use `Frame::popup_at`.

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
