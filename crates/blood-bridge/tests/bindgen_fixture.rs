//! Compiles and exercises the Rust that `blood-bindgen` generates for
//! `blood/bindgen_fixture/schema.json`, a schema covering every generator feature.

#[path = "../../../blood/bindgen_fixture/protocol_gen.rs"]
#[expect(
    dead_code,
    non_camel_case_types,
    unused_imports,
    reason = "tests use only part of the generated surface, and one enum has lowercase variants"
)]
mod protocol_gen;

use blood_bridge::{NodeId, WidgetTree, decode_tree_envelope};
use protocol_gen::{
    ActionButtonProps, ColumnSpec, DataGridProps, Emphasis, KIND_ACTION_BUTTON, LargeMetrics,
    Limits, WIDGET_CATALOG, facade,
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The same bytes are asserted in `blood/bindgen_fixture/fixture_tests.blood`.
#[test]
fn blood_and_rust_generated_encoders_agree_on_the_wire() {
    let props = ActionButtonProps {
        label: "Пі".to_owned(),
        emphasis: Emphasis::Primary,
        disabled: true,
        badge: Some("\0ne".to_owned()),
    };
    assert_eq!(
        hex(&props.to_bytes()),
        "04000000d09fd19600010103000000006e65"
    );
    assert_eq!(
        ActionButtonProps::from_bytes(&props.to_bytes()),
        Some(props)
    );
}

#[test]
fn nested_payloads_round_trip_and_refuse_truncation() {
    let props = DataGridProps {
        columns: vec![ColumnSpec {
            key: "k".to_owned(),
            ..ColumnSpec::default()
        }],
        columns_len: 1,
        rows: vec![vec!["a".to_owned(), String::new()], vec![]],
        selected_row: Some(7),
        tags: Some(vec!["日本".to_owned()]),
        metrics: Some(LargeMetrics {
            m6: -7.5,
            ..LargeMetrics::default()
        }),
        raw_meta: vec![0, 255],
    };
    let bytes = props.to_bytes();
    assert_eq!(DataGridProps::from_bytes(&bytes), Some(props));
    for cut in 0..bytes.len() {
        assert_eq!(
            DataGridProps::from_bytes(&bytes[..cut]),
            None,
            "cut at {cut}"
        );
    }
}

#[test]
fn literal_defaults_keep_their_exact_values() {
    let limits = Limits::default();
    assert_eq!((limits.low, limits.high), (i64::MIN, u64::MAX));
    assert_eq!(
        (limits.small, limits.byte, limits.port),
        (i32::MIN, 255, 65535)
    );
    assert_eq!((limits.huge, limits.tiny), (1e16, 1e-5));
    assert_eq!(limits.text, "tab\t \"q\" \\ é🌸 $5 ${x} \u{1}");
}

#[test]
fn builders_lower_into_a_decodable_tree() {
    let mut tree = WidgetTree::new();
    let _ = facade::ActionButton::new(42, "Go")
        .key("go")
        .emphasis(Emphasis::Danger)
        .push(&mut tree, NodeId::ROOT);
    let bytes = tree.finish();
    let decoded = decode_tree_envelope(&bytes).expect("valid tree");
    let node = &decoded.nodes[0];
    assert_eq!(
        (node.kind, node.action_id, node.key),
        (KIND_ACTION_BUTTON, 42, "go")
    );
    let props = ActionButtonProps::from_bytes(node.payload).expect("valid props");
    assert_eq!(
        (props.label.as_str(), props.emphasis),
        ("Go", Emphasis::Danger)
    );
    assert_eq!(WIDGET_CATALOG.len(), 3);
}
