## Summary

<!-- What changed and why? -->

## Contract impact

- [ ] No C-ABI / `BWT1` / `BinCodec` wire change
- [ ] Wire/ABI change — updated both Blood and Rust sides + round-trip/truncation tests

## Verification

- [ ] `python scripts/check_versions.py`
- [ ] `python -m unittest discover -s tools/blood-bindgen/tests -v`
- [ ] Blood check, lint (`0` findings), guarded tests & `examples/counter`
- [ ] Rust `fmt`, `clippy -D warnings`, `test --locked`, `doc -D warnings`
