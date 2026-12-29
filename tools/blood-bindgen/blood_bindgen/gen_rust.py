"""Rust code generator for `blood-bindgen` targeting `blood_bridge`."""

from __future__ import annotations

import json

from .schema import (
    BridgeSchema,
    EnumDef,
    FieldDef,
    WidgetDef,
    to_screaming_snake,
    to_snake_case,
)


def _rust_str(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def _rust_type(schema: BridgeSchema, type_expr: str) -> str:
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        if inner == "str":
            return "String"
        if inner == "bytes":
            return "Vec<u8>"
        return inner or ""
    if kind in ("enum", "record"):
        return inner or ""
    if kind == "option":
        return f"Option<{_rust_type(schema, inner or '')}>"
    if kind == "vec":
        return f"Vec<{_rust_type(schema, inner or '')}>"
    raise ValueError(f"Unsupported type: {type_expr!r}")


def _rust_param_type(schema: BridgeSchema, type_expr: str) -> tuple[str, str]:
    """Return `(param_type, conversion_expr)` for builder setter parameters."""
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar" and inner == "str":
        return ("impl Into<String>", "value.into()")
    if kind == "scalar" and inner == "bytes":
        return ("impl Into<Vec<u8>>", "value.into()")
    if kind == "vec":
        elem = _rust_type(schema, inner or "")
        return (f"impl Into<Vec<{elem}>>", "value.into()")
    return (_rust_type(schema, type_expr), "value")


def _rust_default(schema: BridgeSchema, f: FieldDef) -> str:
    kind, inner = schema.parse_type(f.type_expr)
    val = f.default
    if kind == "scalar":
        if inner == "bool":
            return "true" if bool(val) else "false"
        if inner in ("u8", "u16", "u32", "i32", "u64", "i64"):
            return f"{int(val or 0)}"
        if inner in ("f32", "f64"):
            v = float(val or 0.0)
            s = repr(v)
            return s if ("." in s or "e" in s or "E" in s) else f"{s}.0"
        if inner == "str":
            if val:
                return f"{_rust_str(str(val))}.to_owned()"
            return "String::new()"
        if inner == "bytes":
            return "Vec::new()"
    if kind == "enum":
        enum_def = schema.enum_map[inner or ""]
        vname = str(val) if f.has_default and val is not None else enum_def.variants[0].name
        return f"{inner}::{vname}"
    if kind == "record":
        return f"{inner}::default()"
    if kind == "option":
        return "None"
    if kind == "vec":
        return "Vec::new()"
    raise ValueError(f"Cannot compute Rust default for {f.type_expr!r}")


def _is_standard_rust_default(schema: BridgeSchema, f: FieldDef) -> bool:
    kind, inner = schema.parse_type(f.type_expr)
    val = f.default
    if kind == "scalar":
        if inner == "bool":
            return not bool(val)
        if inner in ("u8", "u16", "u32", "i32", "u64", "i64"):
            return int(val or 0) == 0
        if inner in ("f32", "f64"):
            return float(val or 0.0) == 0.0
        if inner == "str":
            return not val
        if inner == "bytes":
            return True
    if kind == "enum":
        enum_def = schema.enum_map[inner or ""]
        return (not f.has_default) or (val is None) or (str(val) == enum_def.variants[0].name)
    if kind in ("record", "option", "vec"):
        return True
    return False


def _emit_rust_encode_expr(
    schema: BridgeSchema,
    type_expr: str,
    expr: str,
    writer: str,
    indent: str,
    by_ref: bool = False,
    depth: int = 0,
) -> list[str]:
    """Emit Rust encoding statements for `expr` (owned place if `by_ref=False`, `&T` if `by_ref=True`)."""
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        if inner == "str":
            arg = expr if by_ref else f"&{expr}"
            return [f"{indent}{writer}.write_str({arg});"]
        if inner == "bytes":
            arg = expr if by_ref else f"&{expr}"
            return [f"{indent}{writer}.write_bytes({arg});"]
        arg = f"*{expr}" if by_ref else expr
        return [f"{indent}{writer}.write_{inner}({arg});"]
    if kind == "enum":
        return [f"{indent}{writer}.write_u8({expr}.to_u8());"]
    if kind == "record":
        return [f"{indent}{expr}.encode({writer});"]
    if kind == "option":
        v = f"v_{depth}"
        inner_lines = _emit_rust_encode_expr(
            schema, inner or "", v, "w", indent + "    ", by_ref=True, depth=depth + 1
        )
        if len(inner_lines) == 1:
            body = inner_lines[0].strip().rstrip(";")
            one = f"{indent}{writer}.write_opt({expr}.as_ref(), |w, {v}| {body});"
            if len(one) <= 100:
                return [one]
        lines = [f"{indent}{writer}.write_opt({expr}.as_ref(), |w, {v}| {{"]
        lines.extend(inner_lines)
        lines.append(f"{indent}}});")
        return lines
    if kind == "vec":
        item = f"item_{depth}"
        slice_expr = expr if by_ref else f"&{expr}"
        inner_lines = _emit_rust_encode_expr(
            schema, inner or "", item, "w", indent + "    ", by_ref=True, depth=depth + 1
        )
        if len(inner_lines) == 1:
            body = inner_lines[0].strip().rstrip(";")
            one = f"{indent}{writer}.write_slice({slice_expr}, |w, {item}| {body});"
            if len(one) <= 100:
                return [one]
        lines = [f"{indent}{writer}.write_slice({slice_expr}, |w, {item}| {{"]
        lines.extend(inner_lines)
        lines.append(f"{indent}}});")
        return lines
    raise ValueError(f"Unsupported type: {type_expr!r}")


def _emit_rust_decode_opt_expr(
    schema: BridgeSchema, type_expr: str, reader: str, depth: int = 0
) -> str:
    """Return a Rust expression of type `Option<T>` (no trailing `?`)."""
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        if inner == "str":
            return f"{reader}.read_string()"
        if inner == "bytes":
            return f"{reader}.read_bytes().map(<[u8]>::to_vec)"
        return f"{reader}.read_{inner}()"
    if kind == "enum":
        return f"{reader}.read_u8().and_then({inner}::from_u8)"
    if kind == "record":
        return f"{inner}::decode({reader})"
    if kind == "option":
        rd = f"rd_{depth}"
        inner_code = _emit_rust_decode_opt_expr(schema, inner or "", rd, depth + 1)
        return f"{reader}.read_opt(|{rd}| {inner_code})"
    if kind == "vec":
        rd = f"rd_{depth}"
        inner_code = _emit_rust_decode_opt_expr(schema, inner or "", rd, depth + 1)
        return f"{reader}.read_vec(|{rd}| {inner_code})"
    raise ValueError(f"Unsupported type: {type_expr!r}")


def _emit_struct_rust(
    schema: BridgeSchema,
    name: str,
    fields: tuple[FieldDef, ...],
    doc: str,
) -> list[str]:
    lines: list[str] = []
    can_derive_default = all(_is_standard_rust_default(schema, f) for f in fields)
    derives = (
        "#[derive(Clone, Debug, Default, PartialEq)]"
        if can_derive_default
        else "#[derive(Clone, Debug, PartialEq)]"
    )
    lines.append(f"/// {doc or name}")
    lines.append(derives)
    if not fields:
        lines.append(f"pub struct {name} {{}}")
    else:
        lines.append(f"pub struct {name} {{")
        for f in fields:
            if f.doc:
                lines.append(f"    /// {f.doc}")
            lines.append(f"    pub {f.name}: {_rust_type(schema, f.type_expr)},")
        lines.append("}")
    lines.append("")

    if not can_derive_default:
        lines.append(f"impl Default for {name} {{")
        lines.append("    fn default() -> Self {")
        pairs = [(f.name, _rust_default(schema, f)) for f in fields]
        body = ", ".join(f"{k}: {v}" for k, v in pairs)
        all_simple = all("(" not in v and "::" not in v and '"' not in v for _, v in pairs)
        if all_simple and len(body) <= 18:
            lines.append(f"        Self {{ {body} }}")
        else:
            lines.append("        Self {")
            for k, v in pairs:
                lines.append(f"            {k}: {v},")
            lines.append("        }")
        lines.append("    }")
        lines.append("}")
        lines.append("")

    lines.append(f"impl {name} {{")
    lines.append("    /// Encode into a little-endian [`blood_bridge::BinWriter`].")
    lines.append("    pub fn encode(&self, bin_w: &mut blood_bridge::BinWriter) {")
    if not fields:
        lines.append("        let _ = bin_w;")
    for f in fields:
        lines.extend(
            _emit_rust_encode_expr(
                schema, f.type_expr, f"self.{f.name}", "bin_w", "        ", by_ref=False
            )
        )
    lines.append("    }")
    lines.append("")
    lines.append("    /// Encode to a freshly allocated byte vector.")
    lines.append("    #[must_use]")
    lines.append("    pub fn to_bytes(&self) -> Vec<u8> {")
    lines.append("        let mut bin_w = blood_bridge::BinWriter::new();")
    lines.append("        self.encode(&mut bin_w);")
    lines.append("        bin_w.into_bytes()")
    lines.append("    }")
    lines.append("")
    lines.append("    /// Decode from a little-endian [`blood_bridge::BinReader`].")
    lines.append("    #[must_use]")
    lines.append("    pub fn decode(bin_r: &mut blood_bridge::BinReader<'_>) -> Option<Self> {")
    if not fields:
        lines.append("        let _ = bin_r;")
        lines.append("        Some(Self {})")
    else:
        for f in fields:
            dec = _emit_rust_decode_opt_expr(schema, f.type_expr, "bin_r")
            stmt = f"        let {f.name} = {dec}?;"
            if len(stmt) <= 100:
                lines.append(stmt)
            else:
                lines.append(f"        let {f.name} =")
                lines.append(f"            {dec}?;")
        field_names = ", ".join(f.name for f in fields)
        if len(field_names) <= 18:
            lines.append(f"        Some(Self {{ {field_names} }})")
        else:
            lines.append("        Some(Self {")
            for f in fields:
                lines.append(f"            {f.name},")
            lines.append("        })")
    lines.append("    }")
    lines.append("")
    lines.append("    /// Decode directly from a complete byte slice (rejecting trailing bytes).")
    lines.append("    #[must_use]")
    lines.append("    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {")
    lines.append("        let mut bin_r = blood_bridge::BinReader::new(bytes);")
    lines.append("        let out = Self::decode(&mut bin_r)?;")
    lines.append("        bin_r.is_eof().then_some(out)")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    return lines


def _emit_enum_rust(e: EnumDef) -> list[str]:
    lines: list[str] = []
    lines.append(f"/// {e.doc or e.name}")
    lines.append("#[repr(u8)]")
    lines.append("#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]")
    lines.append(f"pub enum {e.name} {{")
    for idx, v in enumerate(e.variants):
        if v.doc:
            lines.append(f"    /// {v.doc}")
        if idx == 0:
            lines.append("    #[default]")
        lines.append(f"    {v.name} = {v.tag},")
    lines.append("}")
    lines.append("")

    lines.append(f"impl {e.name} {{")
    lines.append("    #[must_use]")
    lines.append("    pub const fn to_u8(self) -> u8 {")
    lines.append("        self as u8")
    lines.append("    }")
    lines.append("")
    lines.append("    #[must_use]")
    lines.append("    pub const fn from_u8(tag: u8) -> Option<Self> {")
    lines.append("        match tag {")
    for v in e.variants:
        lines.append(f"            {v.tag} => Some(Self::{v.name}),")
    lines.append("            _ => None,")
    lines.append("        }")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    return lines


def _emit_widget_builder_rust(schema: BridgeSchema, w: WidgetDef) -> list[str]:
    lines: list[str] = []
    props_name = f"{w.name}Props"
    builder_name = f"{w.name}Builder"
    kind_const = f"KIND_{to_screaming_snake(w.name)}"
    required = [f for f in w.fields if f.required]
    zero_arg_ctor = (not w.interactive) and (not required)

    doc_lines = [f"/// {w.doc or f'Fluent builder for `{w.name}`.'}"]
    if w.blood_fn:
        loc = f" (`{w.blood_file}`)" if w.blood_file else ""
        doc_lines.append("///")
        doc_lines.append(f"/// Generated from Blood `{w.blood_fn}`{loc}.")
    if w.blood_sig:
        doc_lines.append(f"/// Blood signature: `{w.blood_sig}`")
    lines.extend(doc_lines)
    lines.append("#[must_use]")
    if zero_arg_ctor:
        lines.append("#[derive(Clone, Debug, Default, PartialEq)]")
    else:
        lines.append("#[derive(Clone, Debug, PartialEq)]")
    lines.append(f"pub struct {builder_name} {{")
    lines.append("    action_id: u32,")
    lines.append("    key: String,")
    lines.append(f"    props: {props_name},")
    lines.append("}")
    lines.append("")

    lines.append(f"impl {builder_name} {{")
    ctor_params: list[tuple[str, str]] = []
    if w.interactive:
        ctor_params.append(("action_id", "u32"))
    for f in required:
        pty, _ = _rust_param_type(schema, f.type_expr)
        pname = f"field_{f.name}" if f.name in ("action_id", "props") else f.name
        ctor_params.append((pname, pty))

    lines.append(f"    /// Create a new `{builder_name}`.")
    one_sig = f"    pub fn new({', '.join(f'{n}: {t}' for n, t in ctor_params)}) -> Self {{"
    if len(one_sig) <= 100:
        lines.append(one_sig)
    else:
        lines.append("    pub fn new(")
        for n, t in ctor_params:
            lines.append(f"        {n}: {t},")
        lines.append("    ) -> Self {")
    if required:
        if len(required) == len(w.fields):
            lines.append(f"        let built_props = {props_name} {{")
            for f in required:
                _, conv = _rust_param_type(schema, f.type_expr)
                pname = f"field_{f.name}" if f.name in ("action_id", "props") else f.name
                rhs = conv.replace("value", pname)
                if rhs == f.name:
                    lines.append(f"            {f.name},")
                else:
                    lines.append(f"            {f.name}: {rhs},")
            lines.append("        };")
        else:
            lines.append(f"        let built_props = {props_name} {{")
            for f in required:
                _, conv = _rust_param_type(schema, f.type_expr)
                pname = f"field_{f.name}" if f.name in ("action_id", "props") else f.name
                rhs = conv.replace("value", pname)
                if rhs == f.name:
                    lines.append(f"            {f.name},")
                else:
                    lines.append(f"            {f.name}: {rhs},")
            lines.append(f"            ..{props_name}::default()")
            lines.append("        };")
    else:
        lines.append(f"        let built_props = {props_name}::default();")
    lines.append("        Self {")
    if w.interactive:
        lines.append("            action_id,")
    else:
        lines.append("            action_id: 0,")
    lines.append("            key: String::new(),")
    lines.append("            props: built_props,")
    lines.append("        }")
    lines.append("    }")
    lines.append("")

    lines.append(
        "    /// Assign an explicit stable widget key (empty falls back to deterministic tag+action key)."
    )
    lines.append("    pub fn key(mut self, key: impl Into<String>) -> Self {")
    lines.append("        self.key = key.into();")
    lines.append("        self")
    lines.append("    }")
    lines.append("")

    if not w.interactive:
        lines.append("    /// Optionally bind an action identifier for interaction events.")
        lines.append("    pub fn action_id(mut self, action_id: u32) -> Self {")
        lines.append("        self.action_id = action_id;")
        lines.append("        self")
        lines.append("    }")
        lines.append("")

    for f in w.fields:
        pty, conv = _rust_param_type(schema, f.type_expr)
        setter_name = (
            f"with_{f.name}"
            if f.name in ("key", "action_id", "new", "push", "into_tree", "props")
            else f.name
        )
        if f.doc:
            lines.append(f"    /// {f.doc}")
        sig = f"    pub fn {setter_name}(mut self, value: {pty}) -> Self {{"
        if len(sig) <= 100:
            lines.append(sig)
        else:
            lines.append(f"    pub fn {setter_name}(")
            lines.append("        mut self,")
            lines.append(f"        value: {pty},")
            lines.append("    ) -> Self {")
        lines.append(f"        self.props.{f.name} = {conv};")
        lines.append("        self")
        lines.append("    }")
        lines.append("")

    lines.append("    /// Borrow the underlying typed properties struct.")
    lines.append("    #[must_use]")
    lines.append(f"    pub fn props(&self) -> &{props_name} {{")
    lines.append("        &self.props")
    lines.append("    }")
    lines.append("")

    lines.append("    /// Lower this widget node into a [`blood_bridge::WidgetTree`] under `parent`.")
    lines.append("    pub fn push(")
    lines.append("        self,")
    lines.append("        tree: &mut blood_bridge::WidgetTree,")
    lines.append("        parent: blood_bridge::NodeId,")
    lines.append("    ) -> blood_bridge::NodeId {")
    lines.append("        let props = self.props;")
    lines.append(f"        let kind = {kind_const};")
    lines.append("        tree.push_node(parent, kind, self.action_id, &self.key, |w| {")
    lines.append("            props.encode(w);")
    lines.append("        })")
    lines.append("    }")
    lines.append("")

    lines.append(
        "    /// Build a standalone single-widget [`blood_bridge::WidgetTree`] for Mode B embedding."
    )
    lines.append("    #[must_use]")
    lines.append("    pub fn into_tree(self) -> blood_bridge::WidgetTree {")
    lines.append("        let mut tree = blood_bridge::WidgetTree::new();")
    lines.append("        let _ = self.push(&mut tree, blood_bridge::NodeId::ROOT);")
    lines.append("        tree")
    lines.append("    }")
    lines.append("}")
    lines.append("")
    return lines


def generate_rust(schema: BridgeSchema) -> str:
    lines: list[str] = [
        "// @generated by blood-bindgen. Do not edit manually.",
        f"//! {schema.rust_module_doc}",
        "",
    ]

    if schema.rpcs:
        for rpc in schema.rpcs:
            c = f"RPC_{to_screaming_snake(rpc.name)}"
            lines.append(f"/// {rpc.doc or f'RPC operation tag for `{rpc.name}`.'}")
            lines.append(f"pub const {c}: u32 = {rpc.op};")
        lines.append("")

    if schema.events:
        for ev in schema.events:
            c = f"EV_{to_screaming_snake(ev.name)}"
            lines.append(f"/// {ev.doc or f'Event tag for `{ev.name}`.'}")
            lines.append(f"pub const {c}: u32 = {ev.tag};")
        lines.append("")

    if schema.widgets:
        for w in schema.widgets:
            c = f"KIND_{to_screaming_snake(w.name)}"
            lines.append(f"/// {w.doc or f'Widget kind tag for `{w.name}`.'}")
            lines.append(f"pub const {c}: u16 = {w.tag};")
        lines.append("")

    for e in schema.enums:
        lines.extend(_emit_enum_rust(e))

    for rec in schema.records:
        lines.extend(_emit_struct_rust(schema, rec.name, rec.fields, rec.doc))

    for rpc in schema.rpcs:
        lines.extend(
            _emit_struct_rust(
                schema, f"{rpc.name}Request", rpc.request, f"Request payload for RPC `{rpc.name}`."
            )
        )
        lines.extend(
            _emit_struct_rust(
                schema, f"{rpc.name}Reply", rpc.reply, f"Reply payload for RPC `{rpc.name}`."
            )
        )

    if schema.rpcs:
        lines.append("/// Typed Mode A RPC client helpers bound to a [`blood_bridge::BridgeSession`].")
        lines.append("pub struct RpcClient<'a> {")
        lines.append("    session: &'a mut blood_bridge::BridgeSession,")
        lines.append("}")
        lines.append("")
        lines.append("impl<'a> RpcClient<'a> {")
        lines.append("    /// Wrap an open [`blood_bridge::BridgeSession`].")
        lines.append("    pub fn new(session: &'a mut blood_bridge::BridgeSession) -> Self {")
        lines.append("        Self { session }")
        lines.append("    }")
        lines.append("")
        for idx, rpc in enumerate(schema.rpcs):
            fn_name = to_snake_case(rpc.name)
            op_const = f"RPC_{to_screaming_snake(rpc.name)}"
            req_ty = f"{rpc.name}Request"
            rep_ty = f"{rpc.name}Reply"
            lines.append(f"    /// {rpc.doc or f'Invoke RPC `{rpc.name}`.'}")
            lines.append(f"    pub fn {fn_name}(")
            lines.append("        &mut self,")
            lines.append(f"        req: &{req_ty},")
            lines.append(f"    ) -> Result<{rep_ty}, blood_bridge::BridgeError> {{")
            lines.append(f"        let op = {op_const};")
            lines.append("        let req_bytes = req.to_bytes();")
            lines.append("        let reply_bytes = self.session.rpc(op, &req_bytes)?;")
            lines.append("        let err = blood_bridge::BridgeError::MalformedReply { op };")
            lines.append(f"        {rep_ty}::from_bytes(&reply_bytes).ok_or(err)")
            lines.append("    }")
            if idx + 1 < len(schema.rpcs):
                lines.append("")
        lines.append("}")
        lines.append("")

    for ev in schema.events:
        lines.extend(
            _emit_struct_rust(
                schema, f"{ev.name}Event", ev.fields, ev.doc or f"Payload for event `{ev.name}`."
            )
        )

    if schema.events:
        lines.append("/// Decoded semantic module event emitted by Blood.")
        lines.append("#[derive(Clone, Debug, PartialEq)]")
        lines.append("pub enum ModuleEvent {")
        for ev in schema.events:
            lines.append(f"    /// {ev.doc or ev.name}")
            lines.append(f"    {ev.name} {{")
            lines.append("        action_id: u32,")
            lines.append(f"        payload: {ev.name}Event,")
            lines.append("    },")
        lines.append("    /// Forward-compatible fallback for unrecognized event tags.")
        lines.append("    Unknown(blood_bridge::BridgeEvent),")
        lines.append("}")
        lines.append("")
        lines.append("impl ModuleEvent {")
        lines.append("    /// Decode a raw [`blood_bridge::BridgeEvent`] into a typed [`ModuleEvent`].")
        lines.append("    #[must_use]")
        lines.append("    pub fn decode(ev: &blood_bridge::BridgeEvent) -> Option<Self> {")
        lines.append("        match ev.tag {")
        for ev in schema.events:
            ev_const = f"EV_{to_screaming_snake(ev.name)}"
            lines.append(f"            {ev_const} => Some(Self::{ev.name} {{")
            lines.append("                action_id: ev.action_id,")
            lines.append(f"                payload: {ev.name}Event::from_bytes(&ev.payload)?,")
            lines.append("            }),")
        lines.append("            _ => Some(Self::Unknown(ev.clone())),")
        lines.append("        }")
        lines.append("    }")
        lines.append("}")
        lines.append("")

    for w in schema.widgets:
        lines.extend(
            _emit_struct_rust(
                schema, f"{w.name}Props", w.fields, w.doc or f"Typed properties for `{w.name}`."
            )
        )
        lines.extend(_emit_widget_builder_rust(schema, w))

    if schema.widgets:
        lines.append("/// Static catalog metadata for a generated Mode B widget.")
        lines.append("#[derive(Clone, Copy, Debug, PartialEq, Eq)]")
        lines.append("pub struct WidgetMeta {")
        lines.append("    pub name: &'static str,")
        lines.append("    pub tag: u16,")
        lines.append("    pub family: &'static str,")
        lines.append("    pub blood_fn: &'static str,")
        lines.append("    pub blood_file: &'static str,")
        lines.append("    pub interactive: bool,")
        lines.append("    pub container: bool,")
        lines.append("    pub overlay: bool,")
        lines.append("}")
        lines.append("")
        lines.append("/// Complete compile-time widget registry emitted from the schema.")
        lines.append("pub const WIDGET_CATALOG: &[WidgetMeta] = &[")
        for w in schema.widgets:
            lines.append("    WidgetMeta {")
            lines.append(f"        name: {_rust_str(w.name)},")
            lines.append(f"        tag: KIND_{to_screaming_snake(w.name)},")
            lines.append(f"        family: {_rust_str(w.family)},")
            lines.append(f"        blood_fn: {_rust_str(w.blood_fn)},")
            lines.append(f"        blood_file: {_rust_str(w.blood_file)},")
            lines.append(f"        interactive: {'true' if w.interactive else 'false'},")
            lines.append(f"        container: {'true' if w.container else 'false'},")
            lines.append(f"        overlay: {'true' if w.overlay else 'false'},")
            lines.append("    },")
        lines.append("];")
        lines.append("")
        lines.append("/// Thin component-name facade re-exporting every generated widget builder,")
        lines.append("/// prop record, enum, event, and catalog entry under its canonical name.")
        lines.append("pub mod facade {")
        facade_uses: list[str] = [
            "    pub use super::WIDGET_CATALOG;",
            "    pub use super::WidgetMeta;",
        ]
        if schema.events:
            facade_uses.append("    pub use super::ModuleEvent;")
        for e in schema.enums:
            facade_uses.append(f"    pub use super::{e.name};")
        for rec in schema.records:
            facade_uses.append(f"    pub use super::{rec.name};")
        for ev in schema.events:
            facade_uses.append(f"    pub use super::{ev.name}Event;")
        for w in schema.widgets:
            facade_uses.append(f"    pub use super::{w.name}Builder as {w.name};")
            facade_uses.append(f"    pub use super::{w.name}Props;")
        lines.extend(sorted(facade_uses))
        lines.append("}")
        lines.append("")

    return "\n".join(lines).rstrip() + "\n"
