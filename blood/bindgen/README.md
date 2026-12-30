# `blood-bindgen`

Generates matching Blood and Rust code from one JSON schema, for use with `blood-bridge`:

- **Mode A (whole-module embed):** typed RPC requests and replies, events, enums, and records, plus a Rust `RpcClient`.
- **Mode B (`BWT1` widget trees):** typed widget properties, fluent Rust builders, and Blood payload decoders. Widget docs and signatures can come from `blood --json map --sig --docs`.

Names appear in both languages as the schema writes them. For lowercase enum variants, put `#[allow(non_camel_case_types)]` on the Rust module.

For either mode it can also write the module's `blood_bridge_*` C-ABI exports.

It is written in Blood and has no dependencies.

| Package | Contents |
| --- | --- |
| `blood/bindgen` | `blood_bindgen` library: schema loader, emitters, and `run(args)` |
| `blood/bindgen_cli` | The `blood-bindgen` program |
| `blood/bindgen_fixture` | Generated code for a schema that uses every feature, with tests |

## Start a new project

```sh
blood-bindgen init my_app
cd my_app
cargo run
```

This writes a Blood module, its schema, and a Rust host that builds and calls it. `init` never overwrites files.

## Use it from a Rust build

A Rust host can regenerate the bindings and build the module from `build.rs`, with nothing else to install but Blood:

```toml
[build-dependencies]
blood-bridge-build = { git = "https://github.com/Porabuild/blood-bridge.git", tag = "v0.2.0" }
```

```rust
// build.rs
use blood_bridge_build::{Bindgen, Module};

fn main() {
    Module::new("my_module")
        .bindgen(
            Bindgen::new("module/schema.json")
                .blood_out("module/protocol_gen.blood")
                .exports_out("module/exports_gen.blood")
                .rust_out("src/protocol_gen.rs"),
        )
        .build();
}
```

The host loads the library from `env!("BLOOD_MODULE_MY_MODULE")`. Paths start at `Cargo.toml`; if `workspace.blood` is elsewhere, add `.workspace("../..")`. The helper builds the generator from its own checkout, so the two always match, and it can regenerate code even while the module does not compile. To ship the host, copy the library next to the executable and load it from there.

## Use it from a Blood workspace

**As a dependency**, so the generator version is pinned in `package.lock`. Make a small workspace member:

```blood
// tools/bindgen/package.blood
Package {
    name: "bindgen_tool"
    entry: "bindgen_tool.main"
    deps: [
        Dep {
            name: "blood_bindgen"
            source: .Git { url: "https://github.com/Porabuild/blood-bridge.git", tag: "v0.2.0", path: "blood/bindgen" }
            caps: [.Fs, .Process, .Stdio]
        }
    ]
}
```

```blood
// tools/bindgen/main.blood
namespace bindgen_tool

pub fn main() -> u8 {
    provide { std.sys.Host } { blood_bindgen.run(std.os.args()) }
}
```

```sh
blood pkg lock
blood run bindgen_tool.main -- generate --schema schema.json --blood-out protocol_gen.blood --rust-out protocol_gen.rs
```

The `main` has to be yours: Blood lets only a project's own packages provide host access.

**As a binary**, from the [latest release](https://github.com/Porabuild/blood-bridge/releases/latest) (Linux x64, macOS arm64, Windows x64).

`blood run` first loads the whole workspace, so it cannot regenerate code while the workspace fails to load. The binary and `build.rs` can.

## Generate the exports

Add a `module` block to the schema and pass `--exports-out exports_gen.blood`:

```json
"module": {
  "model": "CounterModel",
  "msg": "CounterMsg",
  "draw": "draw_counter",
  "update": "on_counter"
}
```

You write the model, the message type, and the functions; the generated file holds the session, stepping, RPC dispatch, and exports. Its header lists the exact signature of every function it expects. The package still needs `ffi: Ffi { symbols: ["blood_bridge_*"] }`. See [`examples/counter`](../../examples/counter/blood/counter.blood).

Each RPC calls `handle_<rpc_name>`, then redraws and sends the reply:

```blood
priv fn handle_increment(mut m: CounterModel, mut outbox: blood_bridge.EventOutbox, move args: IncrementRequest) -> IncrementReply
```

An RPC marked `"read_only": true` gets an immutable model and no outbox, and does not redraw. RPCs without request fields have no `args`.

A request that does not decode never reaches a handler: the host gets `BridgeError::BadRequest`, and `BridgeError::UnknownOp` for an operation the module does not have.

Optional keys:

| Key | Use |
| --- | --- |
| `session` | Name of the generated session struct (default `BridgeSession`). It has two fields, `host` and `model`. |
| `draw_gpu` | A separate view for GPU pixels, for example with an opaque background |
| `hooks.create` | Build the session yourself: read the init payload, set reduced motion, or build a model that has no defaults. Without it the model is `Model {}` with full motion. |
| `hooks.configure` | Read the configure payload. Runs after the host has the new theme, scale, and tier; call `s.host.invalidate()` if the model changed. |
| `hooks.step` | Wrap every step, including those after edits and RPCs. Call `bridge_step` for the standard one. |
| `hooks.edit` | Wrap text edits. Call `bridge_edit` for the standard one, and return whether the edit was accepted. |
| `hooks.rpc` | Handle operations that are not in `rpcs`, such as `OP_COMMIT_TREE` in Mode B. Return `.Changed`, `.ReadOnly`, `.BadRequest` for bytes that do not decode, or `.Unhandled`. |
| `provide` | Layers the exports give to handlers and hooks, such as `["std.sys.Host"]` |

[`blood/bindgen_fixture`](../bindgen_fixture/fixture_module.blood) uses all of them.

### Files, network, and other services

In Blood only an export can provide host services, so list the layers your code needs in the `module` block:

```json
"provide": ["std.sys.Host"]
```

Handlers and hooks can then ask for any service those layers contain:

```blood
priv fn handle_load(mut m: Model, mut outbox: blood_bridge.EventOutbox, move args: LoadRequest) -> LoadReply needs { std.sys.Fs }
```

`std.sys.Host` covers everything the standard library offers. To allow less, name single layers such as `std.sys.SystemFs`, or a `layer` of your own. `draw` and `update` never get services: do that work in an RPC or a `step` hook.

### Slow work

Handlers run on the host's calling thread, so a slow one blocks its UI. Mark such an RPC `"background": true` and write two functions instead of one:

```blood
// On a worker thread, without the model.
priv fn handle_load_rows(move args: LoadRowsRequest) -> LoadRowsReply needs { std.sys.Fs }

// Back on the UI thread, with the reply.
priv fn apply_load_rows(mut m: Model, mut outbox: blood_bridge.EventOutbox, move reply: LoadRowsReply)
```

The Rust client gets two methods to match:

```rust
let call = client.start_load_rows(&request, move || wake_ui())?;
// Later, on the UI thread:
let reply = client.finish_load_rows(call)?;
```

Requests in flight are independent. Finish them in the order you want them applied, or drop one to ignore it. A reply finished after a hot reload or restart is applied to the new model.

A module that writes its exports by hand needs `blood_bridge_run_background`, which runs the handler, and `blood_bridge_background_reply`, which returns its reply. `dispatch_rpc` then receives that reply as the request and applies it.

## Keep the two sides in step

Generated code carries a fingerprint of the wire format: names, numbers, types, and order, but not docs or defaults. The Rust `load` function and `RpcClient` refuse a module with another fingerprint (`BridgeError::SchemaMismatch`), instead of misreading its data. If the module writes its exports by hand, `blood_bridge_schema_fingerprint` is what reports it.

## Options

Run `blood-bindgen generate --help` for the full list.

- `--check` changes nothing and exits 1 when an output is missing or out of date. Use it in CI.
- `--blood blood --blood-dir DIR` reads widget docs, files, and signatures from a Blood workspace.
- `--map FILE` reads them from a saved snapshot instead; `--map-out FILE` writes that snapshot.

Exit status: `0` up to date, `1` drift, `2` invalid input or usage.
