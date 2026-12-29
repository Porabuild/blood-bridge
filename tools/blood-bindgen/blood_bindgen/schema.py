"""Schema model, validation, and `blood --json map` enrichment."""

from __future__ import annotations

import json
import re
import subprocess
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

# Scalar (byte_size, byte_align) in Blood; None means heap-owned (non-Copy).
SCALAR_LAYOUT: dict[str, tuple[int, int] | None] = {
    "bool": (1, 1),
    "u8": (1, 1),
    "u16": (2, 2),
    "u32": (4, 4),
    "i32": (4, 4),
    "u64": (8, 8),
    "i64": (8, 8),
    "f32": (4, 4),
    "f64": (8, 8),
    "str": None,
    "bytes": None,
}

INT_RANGES: dict[str, tuple[int, int]] = {
    "u8": (0, 255),
    "u16": (0, 65535),
    "u32": (0, 0xFFFF_FFFF),
    "i32": (-0x8000_0000, 0x7FFF_FFFF),
    "u64": (0, 0xFFFF_FFFF_FFFF_FFFF),
    "i64": (-0x8000_0000_0000_0000, 0x7FFF_FFFF_FFFF_FFFF),
}

IDENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
BUILTIN_WIDGET_TAGS = {1, 2, 3, 4}
RESERVED_GENERATED_TYPES = {"RpcClient", "ModuleEvent", "WidgetMeta", "WIDGET_CATALOG", "facade"}
RESERVED_KEYWORDS = {
    # Shared Blood 0.0.25 & Rust 2024 strict/reserved keywords.
    "abstract", "as", "async", "await", "become", "box", "break", "catch",
    "const", "continue", "crate", "defer", "do", "dyn", "else", "enum",
    "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in",
    "is", "let", "loop", "macro", "match", "mod", "move", "mut",
    "namespace", "needs", "override", "priv", "provide", "pub", "ref",
    "region", "requires", "return", "self", "Self", "static", "struct",
    "super", "test", "trait", "true", "try", "type", "typeof", "unsafe",
    "unsized", "use", "virtual", "where", "while", "with", "yield",
}

BLOOD_COPY_MAX_BYTES = 128


def _align_up(offset: int, align: int) -> int:
    return (offset + align - 1) & ~(align - 1)


def to_snake_case(name: str) -> str:
    s1 = re.sub(r"(.)([A-Z][a-z]+)", r"\1_\2", name)
    return re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", s1).lower()


def to_screaming_snake(name: str) -> str:
    return to_snake_case(name).upper()


def normalize_doc(doc: str | None) -> str:
    if not doc:
        return ""
    return " ".join(doc.strip().split())


@dataclass(frozen=True)
class EnumVariant:
    name: str
    tag: int
    doc: str = ""


@dataclass(frozen=True)
class EnumDef:
    name: str
    variants: tuple[EnumVariant, ...]
    doc: str = ""


@dataclass(frozen=True)
class FieldDef:
    name: str
    type_expr: str
    default: Any = None
    has_default: bool = False
    required: bool = False
    doc: str = ""


@dataclass(frozen=True)
class RecordDef:
    name: str
    fields: tuple[FieldDef, ...]
    doc: str = ""


@dataclass(frozen=True)
class RpcDef:
    name: str
    op: int
    request: tuple[FieldDef, ...]
    reply: tuple[FieldDef, ...]
    doc: str = ""


@dataclass(frozen=True)
class EventDef:
    name: str
    tag: int
    fields: tuple[FieldDef, ...]
    doc: str = ""


@dataclass(frozen=True)
class WidgetDef:
    name: str
    tag: int
    family: str
    fields: tuple[FieldDef, ...]
    blood_fn: str = ""
    interactive: bool = False
    container: bool = False
    overlay: bool = False
    doc: str = ""
    blood_file: str = ""
    blood_sig: str = ""


@dataclass
class BridgeSchema:
    schema_version: int
    package: str
    blood_namespace: str
    rust_module_doc: str = "Generated typed binary bridge protocol."
    enums: tuple[EnumDef, ...] = ()
    records: tuple[RecordDef, ...] = ()
    rpcs: tuple[RpcDef, ...] = ()
    events: tuple[EventDef, ...] = ()
    widgets: tuple[WidgetDef, ...] = ()
    enum_map: dict[str, EnumDef] = field(default_factory=dict, repr=False)
    record_map: dict[str, RecordDef] = field(default_factory=dict, repr=False)

    def __post_init__(self) -> None:
        self.enum_map = {e.name: e for e in self.enums}
        self.record_map = {r.name: r for r in self.records}

    def parse_type(self, type_expr: str) -> tuple[str, str | None]:
        t = type_expr.strip()
        if t.startswith("vec<") and t.endswith(">"):
            return ("vec", t[4:-1].strip())
        if t.startswith("option<") and t.endswith(">"):
            return ("option", t[7:-1].strip())
        if t in SCALAR_LAYOUT:
            return ("scalar", t)
        if t in self.enum_map:
            return ("enum", t)
        if t in self.record_map:
            return ("record", t)
        raise ValueError(f"Unknown schema type: {type_expr!r}")

    def copy_layout(self, type_expr: str) -> tuple[int, int] | None:
        """Return `(byte_size, align)` iff `type_expr` is Blood `Copy`, else `None`."""
        kind, inner = self.parse_type(type_expr)
        if kind == "scalar":
            return SCALAR_LAYOUT[inner or ""]
        if kind == "enum":
            return (1, 1)
        if kind == "option":
            inner_lay = self.copy_layout(inner or "")
            if inner_lay is None:
                return None
            sz, al = inner_lay
            # Tag byte + padding to inner align + inner size, rounded to align.
            tag_off = _align_up(1, al)
            total = _align_up(tag_off + sz, al)
            return (total, al)
        if kind == "record":
            rec = self.record_map[inner or ""]
            lay = self.fields_copy_layout(rec.fields)
            if lay is None or lay[0] > BLOOD_COPY_MAX_BYTES:
                return None
            return lay
        return None

    def fields_copy_layout(self, fields: tuple[FieldDef, ...]) -> tuple[int, int] | None:
        if not fields:
            return (0, 1)
        offset = 0
        max_align = 1
        for f in fields:
            lay = self.copy_layout(f.type_expr)
            if lay is None:
                return None
            sz, al = lay
            offset = _align_up(offset, al)
            offset += sz
            if al > max_align:
                max_align = al
        return (_align_up(offset, max_align), max_align)

    def is_blood_copy_type(self, type_expr: str) -> bool:
        """True iff a Blood value of `type_expr` implements `Copy`."""
        return self.copy_layout(type_expr) is not None

    def is_blood_copy_struct(self, fields: tuple[FieldDef, ...]) -> bool:
        """Apply Blood `@derive(Copy)` iff all fields are Copy and aligned size <= 128B."""
        lay = self.fields_copy_layout(fields)
        return lay is not None and lay[0] <= BLOOD_COPY_MAX_BYTES


def _validate_ident(label: str, name: str) -> None:
    if not IDENT_RE.match(name):
        raise ValueError(f"Invalid identifier for {label}: {name!r}")
    if name.startswith("__bg_"):
        raise ValueError(f"Identifier prefix '__bg_' is reserved for codegen in {label}: {name!r}")
    if name in RESERVED_KEYWORDS:
        raise ValueError(f"Reserved Blood/Rust keyword cannot be used for {label}: {name!r}")


def _parse_fields(raw_fields: list[dict[str, Any]], owner: str) -> tuple[FieldDef, ...]:
    seen: set[str] = set()
    out: list[FieldDef] = []
    for item in raw_fields:
        name = item["name"]
        _validate_ident(f"{owner}.field", name)
        if name in seen:
            raise ValueError(f"Duplicate field {name!r} in {owner}")
        seen.add(name)
        type_expr = item["type"]
        has_default = "default" in item
        out.append(
            FieldDef(
                name=name,
                type_expr=type_expr,
                default=item.get("default"),
                has_default=has_default,
                required=bool(item.get("required", False)),
                doc=normalize_doc(item.get("doc")),
            )
        )
    return tuple(out)


def _validate_field_default(schema: BridgeSchema, owner: str, f: FieldDef) -> None:
    if not f.has_default or f.default is None:
        return
    kind, inner = schema.parse_type(f.type_expr)
    val = f.default
    if kind == "scalar":
        if inner == "bool":
            if not isinstance(val, bool):
                raise ValueError(f"{owner}.{f.name}: bool default must be boolean, got {val!r}")
        elif inner in INT_RANGES:
            if isinstance(val, bool) or not isinstance(val, int):
                raise ValueError(f"{owner}.{f.name}: {inner} default must be integer, got {val!r}")
            lo, hi = INT_RANGES[inner]
            if not (lo <= val <= hi):
                raise ValueError(f"{owner}.{f.name}: {inner} default {val} out of range [{lo}, {hi}]")
        elif inner in ("f32", "f64"):
            if isinstance(val, bool) or not isinstance(val, (int, float)):
                raise ValueError(f"{owner}.{f.name}: {inner} default must be numeric, got {val!r}")
        elif inner == "str":
            if not isinstance(val, str):
                raise ValueError(f"{owner}.{f.name}: str default must be string, got {val!r}")
        elif inner == "bytes":
            raise ValueError(f"{owner}.{f.name}: non-null default is not supported for `bytes`")
    elif kind == "enum":
        enum_def = schema.enum_map[inner or ""]
        valid = {v.name for v in enum_def.variants}
        if not isinstance(val, str) or val not in valid:
            raise ValueError(
                f"{owner}.{f.name}: invalid default {val!r} for enum {enum_def.name} (valid: {sorted(valid)})"
            )
    else:
        raise ValueError(
            f"{owner}.{f.name}: non-null default is not supported for composite type {f.type_expr!r}"
        )


def load_blood_map_from_cli(
    blood_exe: str,
    blood_dir: Path,
    paths: tuple[str, ...] = (),
    blood_db: Path | None = None,
) -> dict[str, Any]:
    cmd = [blood_exe]
    if blood_db is not None:
        cmd.extend(["--db", str(blood_db)])
    cmd.extend(["--json", "map", "--sig", "--docs", *paths])
    proc = subprocess.run(
        cmd,
        cwd=str(blood_dir),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if proc.returncode != 0:
        detail = proc.stderr.strip() or proc.stdout.strip()
        raise RuntimeError(
            f"blood --json map failed ({proc.returncode}): {detail}"
        )
    return json.loads(proc.stdout)


def load_schema(
    schema_path: Path,
    raw_map: dict[str, Any] | None = None,
) -> BridgeSchema:
    raw = json.loads(schema_path.read_text(encoding="utf-8"))
    return parse_schema_dict(raw, raw_map=raw_map)


def parse_schema_dict(
    raw: dict[str, Any],
    raw_map: dict[str, Any] | None = None,
) -> BridgeSchema:
    version = int(raw.get("schema_version", 1))
    if version != 1:
        raise ValueError(f"Unsupported schema_version: {version}")
    package = str(raw["package"]).strip()
    blood_namespace = str(raw["blood_namespace"]).strip()
    rust_module_doc = normalize_doc(
        raw.get("rust_module_doc", "Generated typed binary bridge protocol.")
    )

    seen_types: set[str] = set(SCALAR_LAYOUT.keys()) | set(RESERVED_GENERATED_TYPES)
    seen_consts: set[str] = set()
    seen_rpc_fns: set[str] = set()

    def claim_type(name: str, label: str) -> None:
        if name in seen_types:
            raise ValueError(f"Generated symbol collision for {label}: {name!r}")
        seen_types.add(name)

    def claim_const(name: str, label: str) -> None:
        if name in seen_consts:
            raise ValueError(f"Generated constant collision for {label}: {name!r}")
        seen_consts.add(name)

    enums: list[EnumDef] = []
    for item in raw.get("enums", []):
        name = item["name"]
        _validate_ident("enum", name)
        claim_type(name, "enum")
        seen_vnames: set[str] = set()
        seen_tags: set[int] = set()
        variants: list[EnumVariant] = []
        for idx, v in enumerate(item.get("variants", [])):
            vname = v["name"]
            _validate_ident(f"enum {name} variant", vname)
            tag = int(v.get("tag", idx))
            if not (0 <= tag <= 255):
                raise ValueError(f"Enum {name}.{vname} tag out of u8 range: {tag}")
            if vname in seen_vnames or tag in seen_tags:
                raise ValueError(f"Duplicate variant name or tag in enum {name}: {vname}={tag}")
            seen_vnames.add(vname)
            seen_tags.add(tag)
            variants.append(EnumVariant(name=vname, tag=tag, doc=normalize_doc(v.get("doc"))))
        if not variants:
            raise ValueError(f"Enum {name} must declare at least one variant")
        enums.append(EnumDef(name=name, variants=tuple(variants), doc=normalize_doc(item.get("doc"))))

    records: list[RecordDef] = []
    for item in raw.get("records", []):
        name = item["name"]
        _validate_ident("record", name)
        claim_type(name, "record")
        fields = _parse_fields(item.get("fields", []), f"record {name}")
        if not fields:
            raise ValueError(f"Record {name} must declare at least one field")
        records.append(RecordDef(name=name, fields=fields, doc=normalize_doc(item.get("doc"))))

    rpcs: list[RpcDef] = []
    seen_ops: set[int] = set()
    for item in raw.get("rpcs", []):
        name = item["name"]
        _validate_ident("rpc", name)
        op = int(item["op"])
        if op <= 0 or op > 0xFFFF_FFFF:
            raise ValueError(f"RPC {name} op must be a positive u32, got {op}")
        if op in seen_ops:
            raise ValueError(f"Duplicate RPC op: {name} ({op})")
        seen_ops.add(op)
        claim_type(f"{name}Request", f"rpc {name} request")
        claim_type(f"{name}Reply", f"rpc {name} reply")
        claim_const(f"RPC_{to_screaming_snake(name)}", f"rpc {name}")
        fn_snake = to_snake_case(name)
        if fn_snake in seen_rpc_fns or fn_snake == "new":
            raise ValueError(f"Duplicate or reserved RPC snake_case method name: {fn_snake!r}")
        seen_rpc_fns.add(fn_snake)
        rpcs.append(
            RpcDef(
                name=name,
                op=op,
                request=_parse_fields(item.get("request", []), f"rpc {name}.request"),
                reply=_parse_fields(item.get("reply", []), f"rpc {name}.reply"),
                doc=normalize_doc(item.get("doc")),
            )
        )

    events: list[EventDef] = []
    seen_ev_tags: set[int] = set()
    for item in raw.get("events", []):
        name = item["name"]
        _validate_ident("event", name)
        tag = int(item["tag"])
        if tag <= 0 or tag > 0xFFFF_FFFF:
            raise ValueError(f"Event {name} tag must be a positive u32, got {tag}")
        if tag in seen_ev_tags:
            raise ValueError(f"Duplicate event tag: {name} ({tag})")
        seen_ev_tags.add(tag)
        claim_type(f"{name}Event", f"event {name}")
        claim_const(f"EV_{to_screaming_snake(name)}", f"event {name}")
        events.append(
            EventDef(
                name=name,
                tag=tag,
                fields=_parse_fields(item.get("fields", []), f"event {name}"),
                doc=normalize_doc(item.get("doc")),
            )
        )

    map_by_name: dict[str, dict[str, Any]] = {}
    if raw_map is not None:
        for sig in raw_map.get("sigs", []):
            if sig.get("visibility") == "pub" and sig.get("kind") == "fn":
                sname = sig["name"]
                if sname in map_by_name:
                    raise ValueError(f"Duplicate pub fn entry in blood --json map: {sname!r}")
                map_by_name[sname] = sig

    widgets: list[WidgetDef] = []
    seen_widget_tags: set[int] = set(BUILTIN_WIDGET_TAGS)
    for item in raw.get("widgets", []):
        name = item["name"]
        _validate_ident("widget", name)
        tag = int(item["tag"])
        if tag <= 0 or tag > 0xFFFF:
            raise ValueError(f"Widget {name} tag out of u16 range: {tag}")
        if tag in seen_widget_tags:
            raise ValueError(f"Widget {name} tag {tag} collides with reserved or earlier tag")
        seen_widget_tags.add(tag)
        claim_type(name, f"widget {name} facade alias")
        claim_type(f"{name}Props", f"widget {name} props")
        claim_type(f"{name}Builder", f"widget {name} builder")
        claim_const(f"KIND_{to_screaming_snake(name)}", f"widget {name}")

        blood_fn = str(item.get("blood_fn", "")).strip()
        doc = normalize_doc(item.get("doc"))
        blood_file = str(item.get("blood_file", "")).replace("\\", "/")
        blood_sig = normalize_doc(item.get("blood_sig"))
        if raw_map is not None and blood_fn:
            entry = map_by_name.get(blood_fn)
            if entry is None:
                raise ValueError(
                    f"Widget {name} references blood_fn {blood_fn!r} missing from blood --json map (pub fn)"
                )
            map_doc = normalize_doc(entry.get("doc"))
            if map_doc:
                doc = map_doc
            blood_file = str(entry.get("file", "")).replace("\\", "/")
            blood_sig = normalize_doc(entry.get("sig"))

        widgets.append(
            WidgetDef(
                name=name,
                tag=tag,
                family=str(item.get("family", "core")),
                fields=_parse_fields(item.get("fields", []), f"widget {name}"),
                blood_fn=blood_fn,
                interactive=bool(item.get("interactive", False)),
                container=bool(item.get("container", False)),
                overlay=bool(item.get("overlay", False)),
                doc=doc,
                blood_file=blood_file,
                blood_sig=blood_sig,
            )
        )

    schema = BridgeSchema(
        schema_version=version,
        package=package,
        blood_namespace=blood_namespace,
        rust_module_doc=rust_module_doc,
        enums=tuple(enums),
        records=tuple(records),
        rpcs=tuple(rpcs),
        events=tuple(events),
        widgets=tuple(widgets),
    )

    # Validate every field type expression recursively, detect record cycles, and validate defaults.
    visiting: set[str] = set()
    visited: set[str] = set()

    def check_type(type_expr: str) -> None:
        kind, inner = schema.parse_type(type_expr)
        if kind in ("vec", "option"):
            check_type(inner or "")
        elif kind == "record":
            rec_name = inner or ""
            if rec_name in visiting:
                raise ValueError(f"Recursive record cycle involving {rec_name!r}")
            if rec_name not in visited:
                visiting.add(rec_name)
                for rf in schema.record_map[rec_name].fields:
                    check_type(rf.type_expr)
                visiting.remove(rec_name)
                visited.add(rec_name)

    for rec in schema.records:
        check_type(rec.name)
        for rf in rec.fields:
            _validate_field_default(schema, f"record {rec.name}", rf)
    for rpc in schema.rpcs:
        for f in rpc.request:
            check_type(f.type_expr)
            _validate_field_default(schema, f"rpc {rpc.name}.request", f)
        for f in rpc.reply:
            check_type(f.type_expr)
            _validate_field_default(schema, f"rpc {rpc.name}.reply", f)
    for ev in schema.events:
        for f in ev.fields:
            check_type(f.type_expr)
            _validate_field_default(schema, f"event {ev.name}", f)
    for w in schema.widgets:
        for f in w.fields:
            check_type(f.type_expr)
            _validate_field_default(schema, f"widget {w.name}", f)

    return schema


def build_filtered_map(schema: BridgeSchema, raw_map: dict[str, Any]) -> dict[str, Any]:
    """Extract a deterministic compact snapshot of Blood `pub fn` metadata referenced by `schema`."""
    wanted = {w.blood_fn for w in schema.widgets if w.blood_fn}
    by_name: dict[str, dict[str, Any]] = {}
    for entry in raw_map.get("sigs", []):
        if (
            entry.get("visibility") == "pub"
            and entry.get("kind") == "fn"
            and entry.get("name") in wanted
        ):
            name = entry["name"]
            if name in by_name:
                raise ValueError(f"Duplicate pub fn entry in blood --json map: {name!r}")
            by_name[name] = {
                "name": name,
                "kind": "fn",
                "visibility": "pub",
                "file": str(entry.get("file", "")).replace("\\", "/"),
                "doc": normalize_doc(entry.get("doc")),
                "sig": normalize_doc(entry.get("sig")),
            }
    sigs = [by_name[k] for k in sorted(by_name)]
    return {
        "schema_version": 1,
        "package": schema.package,
        "count": len(sigs),
        "sigs": sigs,
    }
