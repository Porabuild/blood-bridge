"""CLI entry point for `blood-bindgen`."""

from __future__ import annotations

import argparse
import difflib
import json
import sys
from pathlib import Path
from typing import Any

from .gen_blood import generate_blood
from .gen_rust import generate_rust
from .schema import build_filtered_map, load_blood_map_from_cli, load_schema


def _write_or_check(path: Path, content: str, check: bool) -> bool:
    if check:
        if not path.exists():
            print(f"DRIFT: missing generated file {path}", file=sys.stderr)
            return False
        existing = path.read_text(encoding="utf-8")
        if existing != content:
            diff = list(
                difflib.unified_diff(
                    existing.splitlines(),
                    content.splitlines(),
                    fromfile=str(path),
                    tofile=f"{path} (generated)",
                    n=2,
                    lineterm="",
                )
            )
            print(f"DRIFT: {path} is out of date ({len(diff)} diff lines):", file=sys.stderr)
            for line in diff[:40]:
                print(f"  {line}", file=sys.stderr)
            return False
        return True
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8", newline="\n")
    return True


def _cmd_generate(args: argparse.Namespace) -> int:
    if args.blood and args.map:
        print("ERROR: --blood and --map are mutually exclusive", file=sys.stderr)
        return 2
    schema_path = Path(args.schema).resolve()
    raw_map: dict[str, Any] | None = None
    if args.blood:
        blood_dir = Path(args.blood_dir).resolve() if args.blood_dir else schema_path.parent
        blood_db = Path(args.blood_db).resolve() if args.blood_db else None
        map_paths = tuple(args.map_path or ())
        raw_map = load_blood_map_from_cli(
            args.blood, blood_dir, map_paths, blood_db=blood_db
        )
    elif args.map:
        raw_map = json.loads(Path(args.map).read_text(encoding="utf-8"))

    schema = load_schema(schema_path, raw_map=raw_map)

    ok = True
    generated_count = 0

    if args.map_out:
        if raw_map is None:
            print("ERROR: --map-out requires --blood or --map", file=sys.stderr)
            return 2
        filtered = build_filtered_map(schema, raw_map)
        rendered = json.dumps(filtered, indent=2, ensure_ascii=False) + "\n"
        ok = _write_or_check(Path(args.map_out), rendered, args.check) and ok
        generated_count += 1

    if args.blood_out:
        blood_src = generate_blood(schema)
        ok = _write_or_check(Path(args.blood_out), blood_src, args.check) and ok
        generated_count += 1

    if args.rust_out:
        rust_src = generate_rust(schema)
        ok = _write_or_check(Path(args.rust_out), rust_src, args.check) and ok
        generated_count += 1

    if generated_count == 0:
        print("ERROR: specify at least one of --blood-out, --rust-out, or --map-out", file=sys.stderr)
        return 2

    if not ok:
        return 1

    mode = "verified" if args.check else "generated"
    print(
        f"OK: {mode} {schema.package} "
        f"({len(schema.enums)} enums, {len(schema.records)} records, "
        f"{len(schema.rpcs)} rpcs, {len(schema.events)} events, {len(schema.widgets)} widgets)"
    )
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="blood-bindgen",
        description="Schema-driven binary protocol and widget-binding generator for blood-bridge.",
    )
    sub = parser.add_subparsers(dest="command", required=True)
    gen = sub.add_parser("generate", help="Generate or verify Blood and Rust bindings.")
    gen.add_argument("--schema", required=True, help="Path to JSON bridge schema manifest.")
    gen.add_argument("--blood-out", help="Output path for generated Blood (.blood) codec.")
    gen.add_argument("--rust-out", help="Output path for generated Rust (.rs) bindings.")
    gen.add_argument("--map-out", help="Output path for filtered Blood map JSON snapshot.")
    gen.add_argument("--blood", help="Path to `blood` CLI to run `blood --json map --sig --docs`.")
    gen.add_argument("--blood-dir", help="Working directory for `blood --json map`.")
    gen.add_argument("--blood-db", help="Optional Blood store directory forwarded as `--db`.")
    gen.add_argument(
        "--map-path",
        action="append",
        help="Optional subpath argument forwarded to `blood --json map` (repeatable).",
    )
    gen.add_argument("--map", help="Pre-generated `blood --json map` JSON file.")
    gen.add_argument(
        "--check",
        action="store_true",
        help="Verify output files match generated output without modifying disk.",
    )
    gen.set_defaults(func=_cmd_generate)

    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
