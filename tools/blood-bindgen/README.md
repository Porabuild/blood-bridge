# `blood-bindgen`

Schema-driven binary protocol and widget-binding code generator for `blood-bridge`.

`blood-bindgen` reads a JSON protocol schema (optionally enriched and verified against
`blood --json map --sig --docs`) and emits byte-compatible codecs on both sides:

- **Blood** (`.blood` module targeting `blood.bridge.BinReader` / `BinWriter` / `EventOutbox` / `DecodedTree`)
- **Rust** (`.rs` module targeting `blood_bridge::{BinReader, BinWriter, BridgeSession, BridgeEvent, WidgetTree, NodeId}`)

Supports both execution modes over the same `blood-bridge` C-ABI:

1. **Mode A (Whole-Module Embed)**: Typed binary RPC requests/replies, semantic events,
   enums, and records with generated `BridgeSession` client helpers.
2. **Mode B (Binary Widget Protocol `BWT1`)**: Typed widget property structs, fluent Rust
   builders, compiler-extracted Blood docstrings/signatures, and zero-copy Blood payload
   decoders (eliminating untyped slot packing and delimiter-encoded strings).

## Usage

```bash
PYTHONPATH=tools/blood-bindgen python3 -m blood_bindgen generate \
  --schema path/to/bridge_schema.json \
  --blood-out path/to/protocol_gen.blood \
  --rust-out path/to/protocol_gen.rs \
  --blood blood --blood-dir path/to/blood/workspace
```

Verify zero drift in CI:

```bash
PYTHONPATH=tools/blood-bindgen python3 -m blood_bindgen generate \
  --schema path/to/bridge_schema.json \
  --blood-out path/to/protocol_gen.blood \
  --rust-out path/to/protocol_gen.rs \
  --check
```
