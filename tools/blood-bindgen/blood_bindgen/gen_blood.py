"""Blood code generator for `blood-bindgen` targeting `blood.bridge`."""

from __future__ import annotations

import json

from .schema import (
    BridgeSchema,
    EnumDef,
    FieldDef,
    to_screaming_snake,
    to_snake_case,
)


def _blood_str(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def _blood_type(schema: BridgeSchema, type_expr: str) -> str:
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        if inner == "bytes":
            return "Vec<u8>"
        return inner or ""
    if kind in ("enum", "record"):
        return inner or ""
    if kind == "option":
        return f"Option<{_blood_type(schema, inner or '')}>"
    if kind == "vec":
        return f"Vec<{_blood_type(schema, inner or '')}>"
    raise ValueError(f"Unsupported type: {type_expr!r}")


def _blood_default(schema: BridgeSchema, f: FieldDef) -> str:
    kind, inner = schema.parse_type(f.type_expr)
    val = f.default
    if kind == "scalar":
        if inner == "bool":
            return "true" if bool(val) else "false"
        if inner == "u8":
            return f"{int(val or 0)}u8"
        if inner == "u16":
            return f"{int(val or 0)}u16"
        if inner == "u32":
            return f"{int(val or 0)}u32"
        if inner == "i32":
            return f"{int(val or 0)}"
        if inner == "u64":
            return f"{int(val or 0)}u64"
        if inner == "i64":
            return f"{int(val or 0)}i64"
        if inner in ("f32", "f64"):
            v = float(val or 0.0)
            s = repr(v)
            return s if ("." in s or "e" in s or "E" in s) else f"{s}.0"
        if inner == "str":
            return _blood_str(str(val or ""))
        if inner == "bytes":
            return "[]"
    if kind == "enum":
        enum_def = schema.enum_map[inner or ""]
        vname = str(val) if f.has_default and val is not None else enum_def.variants[0].name
        return f".{vname}"
    if kind == "record":
        return f"{inner} {{}}"
    if kind == "option":
        return ".None"
    if kind == "vec":
        return "[]"
    raise ValueError(f"Cannot compute Blood default for {f.type_expr!r}")


def _emit_blood_write_expr(
    schema: BridgeSchema,
    type_expr: str,
    expr: str,
    writer: str,
    indent: str,
    depth: int = 0,
) -> list[str]:
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        if inner == "bytes":
            return [f"{indent}{writer}.write_bytes({expr}.view_of())"]
        return [f"{indent}{writer}.write_{inner}({expr})"]
    if kind == "enum":
        return [f"{indent}{writer}.write_u8({expr}.to_u8())"]
    if kind == "record":
        return [f"{indent}{expr}.encode(mut {writer})"]
    if kind == "option":
        var = f"__bg_opt_{depth}"
        lines = [f"{indent}match {expr} {{"]
        lines.append(f"{indent}    .Some({var}) => {{")
        lines.append(f"{indent}        {writer}.write_bool(true)")
        lines.extend(
            _emit_blood_write_expr(schema, inner or "", var, writer, indent + "        ", depth + 1)
        )
        lines.append(f"{indent}    }}")
        lines.append(f"{indent}    .None => {{ {writer}.write_bool(false) }}")
        lines.append(f"{indent}}}")
        return lines
    if kind == "vec":
        idx = f"__bg_i_{depth}"
        cnt = f"__bg_n_{depth}"
        lines = [
            f"{indent}let {cnt} = std.num.min({expr}.len(), 0xFFFFFFFFu64)",
            f"{indent}{writer}.write_u32({cnt}.to_u32())",
            f"{indent}for {idx} in 0..{cnt} {{",
        ]
        lines.extend(
            _emit_blood_write_expr(
                schema, inner or "", f"{expr}[{idx}]", writer, indent + "    ", depth + 1
            )
        )
        lines.append(f"{indent}}}")
        return lines
    raise ValueError(f"Unsupported type: {type_expr!r}")


def _emit_blood_read_bind(
    schema: BridgeSchema,
    type_expr: str,
    var_name: str,
    reader: str,
    data: str,
    indent: str,
    depth: int = 0,
) -> list[str]:
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        return [f"{indent}let .Some({var_name}) = {reader}.read_{inner}({data}) else {{ return .None }}"]
    if kind == "enum":
        tag_var = f"__bg_tag_{depth}_{var_name}"
        return [
            f"{indent}let .Some({tag_var}) = {reader}.read_u8({data}) else {{ return .None }}",
            f"{indent}let .Some({var_name}) = {inner}.from_u8({tag_var}) else {{ return .None }}",
        ]
    if kind == "record":
        return [
            f"{indent}let .Some({var_name}) = {inner}.decode(mut {reader}, {data}) else {{ return .None }}"
        ]
    if kind == "option":
        flag = f"__bg_has_{depth}_{var_name}"
        elem = f"__bg_some_{depth}_{var_name}"
        btype = _blood_type(schema, inner or "")
        is_copy = schema.is_blood_copy_type(inner or "")
        mv = "" if is_copy else "move "
        lines = [
            f"{indent}let .Some({flag}) = {reader}.read_bool({data}) else {{ return .None }}",
            f"{indent}let {var_name}: Option<{btype}> = .None",
            f"{indent}if {flag} {{",
        ]
        lines.extend(
            _emit_blood_read_bind(schema, inner or "", elem, reader, data, indent + "    ", depth + 1)
        )
        lines.append(f"{indent}    {var_name} = .Some({mv}{elem})")
        lines.append(f"{indent}}}")
        return lines
    if kind == "vec":
        cnt = f"__bg_len_{depth}_{var_name}"
        elem = f"__bg_el_{depth}_{var_name}"
        btype = _blood_type(schema, inner or "")
        is_copy = schema.is_blood_copy_type(inner or "")
        mv = "" if is_copy else "move "
        lines = [
            f"{indent}let .Some({cnt}) = {reader}.read_u32({data}) else {{ return .None }}",
            f"{indent}if {cnt}.to_u64() > {reader}.remaining({data}) {{ return .None }}",
            f"{indent}let {var_name} = Vec.with_capacity<{btype}>({cnt}.to_u64())",
            f"{indent}for _ in 0..{cnt}.to_u64() {{",
        ]
        lines.extend(
            _emit_blood_read_bind(schema, inner or "", elem, reader, data, indent + "    ", depth + 1)
        )
        lines.append(f"{indent}    {var_name}.push({mv}{elem})")
        lines.append(f"{indent}}}")
        return lines
    raise ValueError(f"Unsupported type: {type_expr!r}")


def _emit_struct_codec(
    schema: BridgeSchema,
    name: str,
    fields: tuple[FieldDef, ...],
    doc: str,
    emit_encode: bool = True,
    emit_decode: bool = True,
    emit_slice_decode: bool = False,
) -> list[str]:
    lines: list[str] = []
    is_copy = schema.is_blood_copy_struct(fields)
    lines.append(f"/// {doc or name}")
    if is_copy:
        lines.append("@derive(Copy)")
    lines.append(f"pub struct {name} {{")
    for f in fields:
        fdoc = f.doc or f"Field `{f.name}`."
        btype = _blood_type(schema, f.type_expr)
        dflt = _blood_default(schema, f)
        lines.append(f"    /// {fdoc}")
        lines.append(f"    pub {f.name}: {btype} = {dflt}")
    lines.append("}")
    lines.append("")

    if emit_encode:
        lines.append(f"/// Encode `{name}` into a little-endian `blood.bridge.BinWriter`.")
        lines.append(f"pub fn {name}.encode(v: {name}, mut w: blood.bridge.BinWriter) {{")
        if not fields:
            lines.append("    let _ = v")
            lines.append("    let _ = w")
        for f in fields:
            lines.extend(_emit_blood_write_expr(schema, f.type_expr, f"v.{f.name}", "w", "    "))
        lines.append("}")
        lines.append("")

    if emit_decode:
        lines.append(f"/// Decode `{name}` from a `blood.bridge.BinReader` over `data`.")
        lines.append(
            f"pub fn {name}.decode(mut r: blood.bridge.BinReader, data: [u8]) -> Option<{name}> {{"
        )
        if not fields:
            lines.append("    let _ = r")
            lines.append("    let _ = data")
            lines.append(f"    .Some({name} {{}})")
        else:
            for f in fields:
                lines.extend(
                    _emit_blood_read_bind(schema, f.type_expr, f"__bg_f_{f.name}", "r", "data", "    ")
                )
            lines.append(f"    let out = {name} {{")
            for f in fields:
                f_copy = schema.is_blood_copy_type(f.type_expr)
                mv = "" if f_copy else "move "
                lines.append(f"        {f.name}: {mv}__bg_f_{f.name}")
            lines.append("    }")
            mv_out = "" if is_copy else "move "
            lines.append(f"    .Some({mv_out}out)")
        lines.append("}")
        lines.append("")

    if emit_slice_decode:
        fn_name = f"decode_{to_snake_case(name)}"
        lines.append(f"/// Decode `{name}` from a complete standalone byte slice (rejecting trailing bytes).")
        lines.append(f"pub fn {fn_name}(data: [u8]) -> Option<{name}> {{")
        lines.append("    let r = blood.bridge.BinReader.new()")
        lines.append(f"    let .Some(out) = {name}.decode(mut r, data) else {{ return .None }}")
        lines.append("    if !r.is_eof(data) { return .None }")
        mv_out = "" if is_copy else "move "
        lines.append(f"    .Some({mv_out}out)")
        lines.append("}")
        lines.append("")

    return lines


def _emit_enum(e: EnumDef) -> list[str]:
    lines: list[str] = []
    lines.append(f"/// {e.doc or e.name}")
    lines.append("@derive(Copy)")
    lines.append(f"pub enum {e.name} {{")
    for v in e.variants:
        if v.doc:
            lines.append(f"    /// {v.doc}")
        lines.append(f"    {v.name}")
    lines.append("}")
    lines.append("")

    lines.append(f"/// Convert `{e.name}` to its wire `u8` tag.")
    lines.append(f"pub fn {e.name}.to_u8(v: {e.name}) -> u8 {{")
    lines.append("    match v {")
    for v in e.variants:
        lines.append(f"        .{v.name} => {v.tag}u8")
    lines.append("    }")
    lines.append("}")
    lines.append("")

    lines.append(f"/// Decode `{e.name}` from its wire `u8` tag.")
    lines.append(f"pub fn {e.name}.from_u8(tag: u8) -> Option<{e.name}> {{")
    lines.append("    match tag {")
    for v in e.variants:
        lines.append(f"        {v.tag}u8 => .Some(.{v.name})")
    lines.append("        _ => .None")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    return lines


def generate_blood(schema: BridgeSchema) -> str:
    lines: list[str] = [
        "// @generated by blood-bindgen. Do not edit manually.",
        f"/// Generated binary bridge protocol for `{schema.package}`.",
        f"namespace {schema.blood_namespace}",
        "",
    ]

    if schema.rpcs:
        lines.append("// Mode A RPC operation tags.")
        for rpc in schema.rpcs:
            c = f"RPC_{to_screaming_snake(rpc.name)}"
            lines.append(f"/// {rpc.doc or f'RPC op {rpc.name}.'}")
            lines.append(f"pub const {c}: u32 = {rpc.op}u32")
        lines.append("")

    if schema.events:
        lines.append("// Semantic event tags emitted through `blood.bridge.EventOutbox`.")
        for ev in schema.events:
            c = f"EV_{to_screaming_snake(ev.name)}"
            lines.append(f"/// {ev.doc or f'Event tag {ev.name}.'}")
            lines.append(f"pub const {c}: u32 = {ev.tag}u32")
        lines.append("")

    if schema.widgets:
        lines.append("// Mode B widget node kind tags inside `BWT1` binary trees.")
        for w in schema.widgets:
            c = f"KIND_{to_screaming_snake(w.name)}"
            lines.append(f"/// {w.doc or f'Widget kind tag for {w.name}.'}")
            lines.append(f"pub const {c}: u16 = {w.tag}u16")
        lines.append("")

    for e in schema.enums:
        lines.extend(_emit_enum(e))

    for rec in schema.records:
        lines.extend(
            _emit_struct_codec(
                schema,
                rec.name,
                rec.fields,
                rec.doc or f"Shared binary record `{rec.name}`.",
                emit_encode=True,
                emit_decode=True,
            )
        )

    for rpc in schema.rpcs:
        req_name = f"{rpc.name}Request"
        rep_name = f"{rpc.name}Reply"
        lines.extend(
            _emit_struct_codec(
                schema,
                req_name,
                rpc.request,
                f"Request payload for RPC `{rpc.name}`.",
                emit_encode=True,
                emit_decode=True,
                emit_slice_decode=True,
            )
        )
        lines.extend(
            _emit_struct_codec(
                schema,
                rep_name,
                rpc.reply,
                f"Reply payload for RPC `{rpc.name}`.",
                emit_encode=True,
                emit_decode=True,
                emit_slice_decode=True,
            )
        )
        lines.append(
            f"/// Encode `{rep_name}` into a C-ABI reply buffer. Returns the exact required byte length"
        )
        lines.append("/// and writes nothing when `out.len()` is smaller than required.")
        lines.append(
            f"pub fn write_{to_snake_case(rpc.name)}_reply(reply: {rep_name}, mut out: [u8]) -> u32 {{"
        )
        lines.append("    let w = blood.bridge.BinWriter.new()")
        lines.append("    reply.encode(mut w)")
        lines.append("    let n = w.bytes.len()")
        lines.append("    if n > out.len() { return n.to_u32() }")
        lines.append("    for i in 0..n { out[i] = w.bytes[i] }")
        lines.append("    n.to_u32()")
        lines.append("}")
        lines.append("")

    for ev in schema.events:
        ev_struct = f"{ev.name}Event"
        ev_const = f"EV_{to_screaming_snake(ev.name)}"
        lines.extend(
            _emit_struct_codec(
                schema,
                ev_struct,
                ev.fields,
                ev.doc or f"Event payload for `{ev.name}`.",
                emit_encode=True,
                emit_decode=True,
                emit_slice_decode=True,
            )
        )
        lines.append(f"/// Push `{ev_struct}` into a `blood.bridge.EventOutbox`.")
        lines.append(
            f"pub fn emit_{to_snake_case(ev.name)}(mut outbox: blood.bridge.EventOutbox, action_id: u32, payload: {ev_struct}) {{"
        )
        lines.append("    let w = blood.bridge.BinWriter.new()")
        lines.append("    payload.encode(mut w)")
        lines.append(f"    outbox.push({ev_const}, action_id, w.bytes.view_of())")
        lines.append("}")
        lines.append("")

    for w in schema.widgets:
        props_name = f"{w.name}Props"
        lines.extend(
            _emit_struct_codec(
                schema,
                props_name,
                w.fields,
                w.doc or f"Decoded binary properties for `{w.name}`.",
                emit_encode=True,
                emit_decode=True,
                emit_slice_decode=True,
            )
        )

    return "\n".join(lines).rstrip() + "\n"
