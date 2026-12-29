"""Unit, validation, determinism, drift, and randomized fuzz tests for `blood-bindgen`."""

from __future__ import annotations

import json
import math
import random
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from blood_bindgen.__main__ import main as cli_main
from blood_bindgen.gen_blood import generate_blood
from blood_bindgen.gen_rust import generate_rust
from blood_bindgen.schema import parse_schema_dict
from blood_bindgen.wire import (
    ROOT_PARENT,
    BinReader,
    BinWriter,
    decode_fields,
    decode_tree_envelope,
    encode_fields,
    encode_tree_envelope,
)

SAMPLE_SCHEMA = {
    "schema_version": 1,
    "package": "acme_ui",
    "blood_namespace": "acme.protocol",
    "rust_module_doc": "Generated binary bridge protocol for Acme UI.",
    "enums": [
        {
            "name": "Emphasis",
            "doc": "Visual emphasis level.",
            "variants": [
                {"name": "Primary", "tag": 0, "doc": "Filled primary emphasis."},
                {"name": "Secondary", "tag": 1},
                {"name": "Danger", "tag": 2},
            ],
        }
    ],
    "records": [
        {
            "name": "ColumnSpec",
            "doc": "Tabular column definition.",
            "fields": [
                {"name": "key", "type": "str", "default": ""},
                {"name": "label", "type": "str", "default": ""},
                {"name": "width", "type": "f32", "default": 120.0},
                {"name": "sortable", "type": "bool", "default": True},
            ],
        },
        {
            "name": "LargeMetrics",
            "doc": "Non-Copy all-scalar record exceeding 48 bytes.",
            "fields": [
                {"name": "m0", "type": "f64", "default": 0.0},
                {"name": "m1", "type": "f64", "default": 0.0},
                {"name": "m2", "type": "f64", "default": 0.0},
                {"name": "m3", "type": "f64", "default": 0.0},
                {"name": "m4", "type": "f64", "default": 0.0},
                {"name": "m5", "type": "f64", "default": 0.0},
                {"name": "m6", "type": "f64", "default": 0.0},
            ],
        },
    ],
    "rpcs": [
        {
            "name": "SetFilter",
            "op": 1,
            "doc": "Update backend search filter.",
            "request": [
                {"name": "query", "type": "str", "default": ""},
                {"name": "limit", "type": "option<u32>"},
            ],
            "reply": [
                {"name": "total", "type": "u32", "default": 0},
                {"name": "matched", "type": "u32", "default": 0},
                {"name": "scores", "type": "vec<f64>"},
            ],
        }
    ],
    "events": [
        {
            "name": "RowActivated",
            "tag": 1,
            "doc": "Fired when user activates a row.",
            "fields": [
                {"name": "row_index", "type": "u32", "default": 0},
                {"name": "label", "type": "str", "default": ""},
            ],
        }
    ],
    "widgets": [
        {
            "name": "ActionButton",
            "tag": 10,
            "family": "buttons",
            "blood_fn": "acme.button",
            "interactive": True,
            "fields": [
                {"name": "label", "type": "str", "required": True, "doc": "Button text."},
                {"name": "emphasis", "type": "Emphasis", "default": "Primary"},
                {"name": "disabled", "type": "bool", "default": False},
                {"name": "badge", "type": "option<str>"},
            ],
        },
        {
            "name": "DataGrid",
            "tag": 11,
            "family": "display",
            "blood_fn": "acme.data_grid",
            "interactive": True,
            "fields": [
                {"name": "columns", "type": "vec<ColumnSpec>"},
                {"name": "columns_len", "type": "u32", "default": 0},
                {"name": "rows", "type": "vec<vec<str>>"},
                {"name": "selected_row", "type": "option<u32>"},
                {"name": "tags", "type": "option<vec<str>>"},
                {"name": "metrics", "type": "option<LargeMetrics>"},
                {"name": "raw_meta", "type": "bytes"},
            ],
        },
        {
            "name": "CalendarYearPicker",
            "tag": 12,
            "family": "dates",
            "blood_fn": "acme.calendar_year_picker",
            "interactive": False,
            "fields": [
                {"name": "min_year", "type": "i32", "default": 1970},
                {"name": "emphasis", "type": "Emphasis", "default": "Danger"},
            ],
        },
    ],
}

SAMPLE_MAP = {
    "sigs": [
        {
            "name": "acme.button",
            "kind": "fn",
            "visibility": "pub",
            "file": "packages/acme/button.blood",
            "doc": "Canonical action button from Blood compiler map.",
            "sig": "pub fn button<Msg>(mut v: ui.View<Msg>, key: str, label: str)",
        },
        {
            "name": "acme.data_grid",
            "kind": "fn",
            "visibility": "pub",
            "file": "packages/acme/grid.blood",
            "doc": "Virtualizable multi-column grid.",
            "sig": "pub fn data_grid<Msg>(mut v: ui.View<Msg>, key: str)",
        },
        {
            "name": "acme.calendar_year_picker",
            "kind": "fn",
            "visibility": "pub",
            "file": "packages/acme/dates.blood",
            "doc": "Zero-arg non-interactive long-name widget.",
            "sig": "pub fn calendar_year_picker<Msg>(mut v: ui.View<Msg>, key: str)",
        },
    ]
}


def _rand_text(rng: random.Random) -> str:
    alphabet = [
        "a",
        "Z",
        "0",
        " ",
        "\x00",
        "\t",
        "\n",
        "\r",
        "\\",
        '"',
        "П",
        "р",
        "и",
        "в",
        "і",
        "т",
        "🌸",
        "🚀",
        "日",
        "本",
    ]
    n = rng.randint(0, 24)
    return "".join(rng.choice(alphabet) for _ in range(n))


class BindgenTests(unittest.TestCase):
    def test_schema_enrichment_and_codegen_determinism(self) -> None:
        schema = parse_schema_dict(SAMPLE_SCHEMA, raw_map=SAMPLE_MAP)
        self.assertEqual(
            schema.widgets[0].doc, "Canonical action button from Blood compiler map."
        )
        self.assertEqual(schema.widgets[0].blood_file, "packages/acme/button.blood")

        blood_a = generate_blood(schema)
        blood_b = generate_blood(schema)
        self.assertEqual(blood_a, blood_b)
        self.assertIn("namespace acme.protocol", blood_a)
        self.assertIn("pub const KIND_ACTION_BUTTON: u16 = 10u16", blood_a)
        self.assertIn("pub fn decode_action_button_props(data: [u8]) -> Option<ActionButtonProps>", blood_a)

        rust_a = generate_rust(schema)
        rust_b = generate_rust(schema)
        self.assertEqual(rust_a, rust_b)
        self.assertIn("pub struct ActionButtonBuilder", rust_a)
        self.assertIn("Canonical action button from Blood compiler map.", rust_a)
        self.assertIn("pub fn set_filter(", rust_a)
        self.assertIn("pub enum ModuleEvent", rust_a)
        self.assertIn("pub mod facade {", rust_a)
        self.assertIn("pub use super::ActionButtonBuilder as ActionButton;", rust_a)
        self.assertIn("pub use super::ActionButtonProps;", rust_a)

    def test_negative_validation_catches_errors(self) -> None:
        bad_tag = json.loads(json.dumps(SAMPLE_SCHEMA))
        bad_tag["widgets"][0]["tag"] = 1  # collides with built-in KIND_STACK
        with self.assertRaises(ValueError):
            parse_schema_dict(bad_tag)

        facade_collision = json.loads(json.dumps(SAMPLE_SCHEMA))
        facade_collision["widgets"][0]["name"] = "Emphasis"  # collides with enum Emphasis in facade
        with self.assertRaises(ValueError):
            parse_schema_dict(facade_collision)

        missing_fn_map = {"sigs": []}
        with self.assertRaises(ValueError):
            parse_schema_dict(SAMPLE_SCHEMA, raw_map=missing_fn_map)

        cyclic = json.loads(json.dumps(SAMPLE_SCHEMA))
        cyclic["records"].append(
            {"name": "LoopRec", "fields": [{"name": "next", "type": "option<LoopRec>"}]}
        )
        with self.assertRaises(ValueError):
            parse_schema_dict(cyclic)

        bad_enum_default = json.loads(json.dumps(SAMPLE_SCHEMA))
        bad_enum_default["widgets"][0]["fields"][1]["default"] = "NonExistent"
        with self.assertRaises(ValueError):
            parse_schema_dict(bad_enum_default)

        reserved_kw = json.loads(json.dumps(SAMPLE_SCHEMA))
        reserved_kw["records"][0]["fields"].append({"name": "virtual", "type": "bool"})
        with self.assertRaises(ValueError):
            parse_schema_dict(reserved_kw)

        non_fn_map = {
            "sigs": [
                {
                    "name": "acme.button",
                    "kind": "struct",
                    "visibility": "pub",
                    "file": "a.blood",
                    "doc": "not a fn",
                    "sig": "pub struct button",
                }
            ]
        }
        with self.assertRaises(ValueError):
            parse_schema_dict(SAMPLE_SCHEMA, raw_map=non_fn_map)

    def test_cli_generate_and_check_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            s_path = t / "schema.json"
            m_path = t / "map.json"
            b_out = t / "proto.blood"
            r_out = t / "proto.rs"
            fm_out = t / "filtered_map.json"
            s_path.write_text(json.dumps(SAMPLE_SCHEMA), encoding="utf-8")
            m_path.write_text(json.dumps(SAMPLE_MAP), encoding="utf-8")

            rc = cli_main(
                [
                    "generate",
                    "--schema",
                    str(s_path),
                    "--map",
                    str(m_path),
                    "--blood-out",
                    str(b_out),
                    "--rust-out",
                    str(r_out),
                    "--map-out",
                    str(fm_out),
                ]
            )
            self.assertEqual(rc, 0)

            rc_check = cli_main(
                [
                    "generate",
                    "--schema",
                    str(s_path),
                    "--map",
                    str(fm_out),
                    "--blood-out",
                    str(b_out),
                    "--rust-out",
                    str(r_out),
                    "--check",
                ]
            )
            self.assertEqual(rc_check, 0)

            # Mutate output and verify --check catches drift.
            r_out.write_text(r_out.read_text(encoding="utf-8") + "\n// drift\n", encoding="utf-8")
            rc_drift = cli_main(
                [
                    "generate",
                    "--schema",
                    str(s_path),
                    "--map",
                    str(fm_out),
                    "--blood-out",
                    str(b_out),
                    "--rust-out",
                    str(r_out),
                    "--check",
                ]
            )
            self.assertEqual(rc_drift, 1)

    def test_fuzz_randomized_trees_unicode_embedded_nuls_and_truncations(self) -> None:
        schema = parse_schema_dict(SAMPLE_SCHEMA, raw_map=SAMPLE_MAP)
        rng = random.Random(20261229)
        btn_fields = schema.widgets[0].fields
        grid_fields = schema.widgets[1].fields

        for trial in range(250):
            node_count = rng.randint(1, 14)
            nodes: list[tuple[int, int, int, str, bytes]] = []
            expected_props: list[tuple[int, dict]] = []

            for idx in range(node_count):
                parent = ROOT_PARENT if idx == 0 else rng.randint(0, idx - 1)
                if rng.random() < 0.5:
                    kind = 10
                    props = {
                        "label": _rand_text(rng),
                        "emphasis": rng.choice(["Primary", "Secondary", "Danger"]),
                        "disabled": rng.choice([True, False]),
                        "badge": None if rng.random() < 0.4 else _rand_text(rng),
                    }
                    w = BinWriter()
                    encode_fields(schema, btn_fields, props, w)
                    payload = w.to_bytes()
                    expected_props.append((kind, props))
                else:
                    kind = 11
                    ncols = rng.randint(0, 4)
                    nrows = rng.randint(0, 4)
                    props = {
                        "columns": [
                            {
                                "key": _rand_text(rng),
                                "label": _rand_text(rng),
                                "width": float(rng.choice([0.0, -0.0, 48.5, 320.25, 1e6])),
                                "sortable": rng.choice([True, False]),
                            }
                            for _ in range(ncols)
                        ],
                        "columns_len": ncols,
                        "rows": [
                            [_rand_text(rng) for _ in range(ncols)]
                            for _ in range(nrows)
                        ],
                        "selected_row": None if rng.random() < 0.5 else rng.randint(0, 1000),
                        "tags": None
                        if rng.random() < 0.4
                        else [_rand_text(rng) for _ in range(rng.randint(0, 3))],
                        "metrics": None
                        if rng.random() < 0.5
                        else {f"m{i}": float(i) * 1.25 for i in range(7)},
                        "raw_meta": bytes(rng.randint(0, 255) for _ in range(rng.randint(0, 16))),
                    }
                    w = BinWriter()
                    encode_fields(schema, grid_fields, props, w)
                    payload = w.to_bytes()
                    expected_props.append((kind, props))

                nodes.append((parent, kind, idx + 1, _rand_text(rng), payload))

            raw_tree = encode_tree_envelope(nodes, flags=trial & 0xFFFF)
            decoded = decode_tree_envelope(raw_tree)
            self.assertIsNotNone(decoded)
            assert decoded is not None
            flags, dec_nodes = decoded
            self.assertEqual(flags, trial & 0xFFFF)
            self.assertEqual(len(dec_nodes), node_count)

            for i, (orig, dec) in enumerate(zip(nodes, dec_nodes)):
                self.assertEqual(orig, dec)
                kind, exp_p = expected_props[i]
                pr = BinReader(dec[4])
                ok, got_p = decode_fields(
                    schema, btn_fields if kind == 10 else grid_fields, pr
                )
                self.assertTrue(ok)
                self.assertTrue(pr.is_eof)
                if kind == 10:
                    self.assertEqual(got_p, exp_p)
                else:
                    self.assertEqual(got_p["rows"], exp_p["rows"])
                    self.assertEqual(got_p["selected_row"], exp_p["selected_row"])
                    self.assertEqual(got_p["raw_meta"], exp_p["raw_meta"])
                    for gc, ec in zip(got_p["columns"], exp_p["columns"]):
                        self.assertEqual(gc["key"], ec["key"])
                        self.assertEqual(gc["label"], ec["label"])
                        self.assertEqual(gc["sortable"], ec["sortable"])
                        self.assertTrue(math.isclose(gc["width"], ec["width"], rel_tol=1e-5))

            # Trailing garbage must be rejected strictly.
            self.assertIsNone(decode_tree_envelope(raw_tree + b"\x00"))
            # Exhaustive prefix truncation on first 15 randomized trees (all byte offsets 0..len).
            if trial < 15:
                for cut in range(len(raw_tree)):
                    self.assertIsNone(decode_tree_envelope(raw_tree[:cut]))


if __name__ == "__main__":
    unittest.main()
