## Summary

<!-- What changed and why? -->

## Contract impact

- [ ] No C-ABI / `BWT1` / `BinCodec` wire change
- [ ] Wire/ABI change — updated both Blood and Rust sides + round-trip/truncation tests

## Verification

- [ ] `python scripts/check_versions.py`
- [ ] Blood check, lint (`0` findings), guarded tests & `examples/counter`
- [ ] `blood-bindgen ... --check` for `examples/counter` and `blood/bindgen_fixture`
- [ ] Rust `fmt`, `clippy -D warnings`, `test --locked`, `doc -D warnings`
