# Security Policy

## Reporting a Vulnerability

`blood-bridge` includes a C-ABI dynamic loader (`LoadLibraryW` / `dlopen`) and binary wire decoders (`BWT1`, `BinReader`). We take memory safety, bounds checking, and FFI soundness seriously.

Please **do not** open a public GitHub issue for suspected security vulnerabilities.

Instead, report privately via [GitHub Security Advisories](https://github.com/Porabuild/blood-bridge/security/advisories/new) with:

- Affected version / commit SHA
- Component (`blood_bridge`, `blood-bridge`, `blood-bridge-rune`, `blood-bridge-gpui`, or `blood-bindgen`)
- Minimal reproduction input or wire bytes
- Impact assessment

## Supported Versions

Only the latest `0.1.x` release receives security fixes while the project is pre-`1.0`.
