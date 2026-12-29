"""Canonical Python reference codec matching `blood.bridge` and `blood-bridge` byte-for-byte."""

from __future__ import annotations

import struct
from typing import Any

from .schema import BridgeSchema, FieldDef

BWT1_MAGIC = 0x42575431
BWT1_VERSION = 1
OP_COMMIT_TREE = 0x42570001
ROOT_PARENT = 0xFFFFFFFF
MAX_TREE_NODES = 16384


class BinWriter:
    def __init__(self) -> None:
        self._buf = bytearray()

    def to_bytes(self) -> bytes:
        return bytes(self._buf)

    def write_u8(self, v: int) -> None:
        self._buf.append(v & 0xFF)

    def write_bool(self, v: bool) -> None:
        self._buf.append(1 if v else 0)

    def write_u16(self, v: int) -> None:
        self._buf.extend(struct.pack("<H", v & 0xFFFF))

    def write_u32(self, v: int) -> None:
        self._buf.extend(struct.pack("<I", v & 0xFFFFFFFF))

    def write_i32(self, v: int) -> None:
        self._buf.extend(struct.pack("<i", v))

    def write_u64(self, v: int) -> None:
        self._buf.extend(struct.pack("<Q", v & 0xFFFFFFFFFFFFFFFF))

    def write_i64(self, v: int) -> None:
        self._buf.extend(struct.pack("<q", v))

    def write_f32(self, v: float) -> None:
        self._buf.extend(struct.pack("<f", v))

    def write_f64(self, v: float) -> None:
        self._buf.extend(struct.pack("<d", v))

    def write_bytes(self, data: bytes) -> None:
        if len(data) > 0xFFFFFFFF:
            raise ValueError(f"Byte payload exceeds u32 length limit: {len(data)}")
        self.write_u32(len(data))
        self._buf.extend(data)

    def write_str(self, s: str) -> None:
        self.write_bytes(s.encode("utf-8"))


class BinReader:
    def __init__(self, data: bytes) -> None:
        self._data = data
        self._pos = 0

    @property
    def pos(self) -> int:
        return self._pos

    @property
    def remaining(self) -> int:
        return max(0, len(self._data) - self._pos)

    @property
    def is_eof(self) -> bool:
        return self._pos >= len(self._data)

    def _take(self, n: int) -> bytes | None:
        if n < 0 or self.remaining < n:
            return None
        chunk = self._data[self._pos : self._pos + n]
        self._pos += n
        return chunk

    def read_u8(self) -> int | None:
        b = self._take(1)
        return None if b is None else b[0]

    def read_bool(self) -> bool | None:
        b = self.read_u8()
        return None if b is None else (b != 0)

    def read_u16(self) -> int | None:
        b = self._take(2)
        return None if b is None else struct.unpack("<H", b)[0]

    def read_u32(self) -> int | None:
        b = self._take(4)
        return None if b is None else struct.unpack("<I", b)[0]

    def read_i32(self) -> int | None:
        b = self._take(4)
        return None if b is None else struct.unpack("<i", b)[0]

    def read_u64(self) -> int | None:
        b = self._take(8)
        return None if b is None else struct.unpack("<Q", b)[0]

    def read_i64(self) -> int | None:
        b = self._take(8)
        return None if b is None else struct.unpack("<q", b)[0]

    def read_f32(self) -> float | None:
        b = self._take(4)
        return None if b is None else struct.unpack("<f", b)[0]

    def read_f64(self) -> float | None:
        b = self._take(8)
        return None if b is None else struct.unpack("<d", b)[0]

    def read_bytes(self) -> bytes | None:
        n = self.read_u32()
        if n is None:
            return None
        return self._take(n)

    def read_str(self) -> str | None:
        raw = self.read_bytes()
        if raw is None:
            return None
        try:
            return raw.decode("utf-8")
        except UnicodeDecodeError:
            return None


def encode_value(schema: BridgeSchema, type_expr: str, value: Any, w: BinWriter) -> None:
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        getattr(w, f"write_{inner}")(value)
    elif kind == "enum":
        enum_def = schema.enum_map[inner or ""]
        if isinstance(value, int):
            w.write_u8(value)
        else:
            for v in enum_def.variants:
                if v.name == value:
                    w.write_u8(v.tag)
                    return
            raise ValueError(f"Unknown variant {value!r} for enum {enum_def.name}")
    elif kind == "record":
        rec = schema.record_map[inner or ""]
        encode_fields(schema, rec.fields, value, w)
    elif kind == "option":
        if value is None:
            w.write_bool(False)
        else:
            w.write_bool(True)
            encode_value(schema, inner or "", value, w)
    elif kind == "vec":
        w.write_u32(len(value))
        for item in value:
            encode_value(schema, inner or "", item, w)
    else:
        raise ValueError(f"Unsupported type {type_expr!r}")


def decode_value(schema: BridgeSchema, type_expr: str, r: BinReader) -> tuple[bool, Any]:
    kind, inner = schema.parse_type(type_expr)
    if kind == "scalar":
        val = getattr(r, f"read_{inner}")()
        return (False, None) if val is None else (True, val)
    if kind == "enum":
        enum_def = schema.enum_map[inner or ""]
        tag = r.read_u8()
        if tag is None:
            return (False, None)
        for v in enum_def.variants:
            if v.tag == tag:
                return (True, v.name)
        return (False, None)
    if kind == "record":
        rec = schema.record_map[inner or ""]
        return decode_fields(schema, rec.fields, r)
    if kind == "option":
        present = r.read_bool()
        if present is None:
            return (False, None)
        if not present:
            return (True, None)
        return decode_value(schema, inner or "", r)
    if kind == "vec":
        count = r.read_u32()
        if count is None or count > r.remaining:
            return (False, None)
        items = []
        for _ in range(count):
            ok, item = decode_value(schema, inner or "", r)
            if not ok:
                return (False, None)
            items.append(item)
        return (True, items)
    raise ValueError(f"Unsupported type {type_expr!r}")


def encode_fields(
    schema: BridgeSchema, fields: tuple[FieldDef, ...], values: dict[str, Any], w: BinWriter
) -> None:
    for f in fields:
        encode_value(schema, f.type_expr, values[f.name], w)


def decode_fields(
    schema: BridgeSchema, fields: tuple[FieldDef, ...], r: BinReader
) -> tuple[bool, dict[str, Any]]:
    out: dict[str, Any] = {}
    for f in fields:
        ok, val = decode_value(schema, f.type_expr, r)
        if not ok:
            return (False, {})
        out[f.name] = val
    return (True, out)


def encode_tree_envelope(
    nodes: list[tuple[int, int, int, str, bytes]], flags: int = 0
) -> bytes:
    """Encode a list of `(parent, kind, action_id, key, payload)` tuples as a `BWT1` envelope."""
    w = BinWriter()
    w.write_u32(BWT1_MAGIC)
    w.write_u16(BWT1_VERSION)
    w.write_u16(flags)
    w.write_u32(len(nodes))
    for parent, kind, action_id, key, payload in nodes:
        w.write_u32(parent)
        w.write_u16(kind)
        w.write_u16(0)
        w.write_u32(action_id)
        w.write_str(key)
        w.write_bytes(payload)
    return w.to_bytes()


def decode_tree_envelope(
    data: bytes,
) -> tuple[int, list[tuple[int, int, int, str, bytes]]] | None:
    r = BinReader(data)
    if r.read_u32() != BWT1_MAGIC:
        return None
    if r.read_u16() != BWT1_VERSION:
        return None
    flags = r.read_u16()
    count = r.read_u32()
    if flags is None or count is None or count > MAX_TREE_NODES:
        return None
    if count * 20 > r.remaining:
        return None
    nodes: list[tuple[int, int, int, str, bytes]] = []
    for idx in range(count):
        parent = r.read_u32()
        if parent is None or (parent != ROOT_PARENT and parent >= idx):
            return None
        kind = r.read_u16()
        reserved = r.read_u16()
        action_id = r.read_u32()
        key = r.read_str()
        payload = r.read_bytes()
        if None in (kind, reserved, action_id, key, payload):
            return None
        nodes.append((parent, kind, action_id, key, payload))
    if not r.is_eof:
        return None
    return (flags, nodes)
