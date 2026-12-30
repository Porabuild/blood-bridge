//! Generic `BWT1` binary widget-tree arena encoder and decoder shared byte-for-byte
//! with `blood/bridge/tree.blood` and `blood/bindgen`.

use crate::codec::{BinReader, BinWriter};
use crate::dylib::BridgeError;
use crate::session::BridgeSession;

/// Wire magic `"BWT1"` (`0x4257_5431`).
pub const BWT1_MAGIC: u32 = 0x4257_5431;
/// Binary widget-tree envelope format version.
pub const BWT1_VERSION: u16 = 1;
/// Tree envelope flag: unconditionally apply committed host props onto persistent Blood widget state.
pub const TREE_FLAG_FORCE_PROPS: u16 = 1;
/// Standard `blood_bridge_dispatch_rpc` operation tag used by Mode B widget hosts.
pub const OP_COMMIT_TREE: u32 = 0x4257_0001;
/// Parent index sentinel marking a top-level root node.
pub const ROOT_PARENT: u32 = u32::MAX;

/// Built-in vertical stack container kind tag.
pub const KIND_STACK: u16 = 1;
/// Built-in horizontal row container kind tag.
pub const KIND_ROW: u16 = 2;
/// Built-in host-owned native slot portal kind tag.
pub const KIND_NATIVE_SLOT: u16 = 3;
/// Built-in scrollable container kind tag.
pub const KIND_SCROLL: u16 = 4;

/// Maximum nodes permitted in a single decoded tree envelope.
pub const MAX_TREE_NODES: u32 = 16_384;

/// Index of a node pushed into a [`WidgetTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(pub u32);

impl NodeId {
    /// Sentinel parent meaning "attach directly under the root container".
    pub const ROOT: Self = Self(ROOT_PARENT);

    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Built-in structural props for [`KIND_STACK`] and [`KIND_ROW`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContainerProps {
    pub gap: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub width: f32,
    pub height: f32,
    pub align: u8,
}

impl Default for ContainerProps {
    fn default() -> Self {
        Self {
            gap: 8.0,
            pad_x: 0.0,
            pad_y: 0.0,
            width: 0.0,
            height: 0.0,
            align: 0,
        }
    }
}

impl ContainerProps {
    pub fn encode(&self, w: &mut BinWriter) {
        w.write_f32(self.gap);
        w.write_f32(self.pad_x);
        w.write_f32(self.pad_y);
        w.write_f32(self.width);
        w.write_f32(self.height);
        w.write_u8(self.align);
    }

    #[must_use]
    pub fn decode(r: &mut BinReader<'_>) -> Option<Self> {
        Some(Self {
            gap: r.read_f32()?,
            pad_x: r.read_f32()?,
            pad_y: r.read_f32()?,
            width: r.read_f32()?,
            height: r.read_f32()?,
            align: r.read_u8()?,
        })
    }
}

/// Built-in structural props for [`KIND_NATIVE_SLOT`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeSlotProps {
    pub slot_id: u32,
    pub width: f32,
    pub height: f32,
}

impl NativeSlotProps {
    pub fn encode(&self, w: &mut BinWriter) {
        w.write_u32(self.slot_id);
        w.write_f32(self.width);
        w.write_f32(self.height);
    }

    #[must_use]
    pub fn decode(r: &mut BinReader<'_>) -> Option<Self> {
        Some(Self {
            slot_id: r.read_u32()?,
            width: r.read_f32()?,
            height: r.read_f32()?,
        })
    }
}

/// Built-in structural props for [`KIND_SCROLL`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollProps {
    pub width: f32,
    pub height: f32,
    pub gap: f32,
    pub pad: f32,
}

impl Default for ScrollProps {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 240.0,
            gap: 8.0,
            pad: 0.0,
        }
    }
}

impl ScrollProps {
    pub fn encode(&self, w: &mut BinWriter) {
        w.write_f32(self.width);
        w.write_f32(self.height);
        w.write_f32(self.gap);
        w.write_f32(self.pad);
    }

    #[must_use]
    pub fn decode(r: &mut BinReader<'_>) -> Option<Self> {
        Some(Self {
            width: r.read_f32()?,
            height: r.read_f32()?,
            gap: r.read_f32()?,
            pad: r.read_f32()?,
        })
    }
}

/// Mode B binary widget-tree arena builder emitting the `BWT1` wire format.
#[derive(Clone, Debug, Default)]
pub struct WidgetTree {
    flags: u16,
    node_count: u32,
    nodes_buf: BinWriter,
    scratch: BinWriter,
}

impl WidgetTree {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_flags(mut self, flags: u16) -> Self {
        self.flags = flags;
        self
    }

    /// Force Blood widget state slots to unconditionally synchronize with committed props
    /// (useful for strictly controlled host state and re-opening dismissed overlays).
    #[must_use]
    pub fn force_props(mut self) -> Self {
        self.flags |= TREE_FLAG_FORCE_PROPS;
        self
    }

    pub fn clear(&mut self) {
        self.node_count = 0;
        self.nodes_buf.clear();
        self.scratch.clear();
    }

    #[must_use]
    pub const fn len(&self) -> u32 {
        self.node_count
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.node_count == 0
    }

    /// Fallibly push a raw typed node, returning `None` if `parent` is out of order
    /// or `MAX_TREE_NODES` has been reached.
    pub fn try_push_node(
        &mut self,
        parent: NodeId,
        kind: u16,
        action_id: u32,
        key: &str,
        encode_payload: impl FnOnce(&mut BinWriter),
    ) -> Option<NodeId> {
        let idx = self.node_count;
        if idx >= MAX_TREE_NODES || (parent != NodeId::ROOT && parent.0 >= idx) {
            return None;
        }
        self.scratch.clear();
        encode_payload(&mut self.scratch);

        self.nodes_buf.write_u32(parent.0);
        self.nodes_buf.write_u16(kind);
        self.nodes_buf.write_u16(0);
        self.nodes_buf.write_u32(action_id);
        self.nodes_buf.write_str(key);
        self.nodes_buf.write_bytes(self.scratch.as_slice());

        self.node_count += 1;
        Some(NodeId(idx))
    }

    /// Push a raw typed node into the tree arena and return its [`NodeId`].
    ///
    /// # Panics
    /// Panics if `parent` is neither [`NodeId::ROOT`] nor an earlier node `< self.len()`,
    /// or if pushing would exceed [`MAX_TREE_NODES`].
    pub fn push_node(
        &mut self,
        parent: NodeId,
        kind: u16,
        action_id: u32,
        key: &str,
        encode_payload: impl FnOnce(&mut BinWriter),
    ) -> NodeId {
        let idx = self.node_count;
        assert!(
            idx < MAX_TREE_NODES,
            "WidgetTree exceeds MAX_TREE_NODES ({MAX_TREE_NODES})"
        );
        assert!(
            parent == NodeId::ROOT || parent.0 < idx,
            "parent node {:?} must precede child index {idx}",
            parent
        );
        self.try_push_node(parent, kind, action_id, key, encode_payload)
            .expect("validated node push")
    }

    /// Push a vertical stack container.
    pub fn stack(&mut self, parent: NodeId, props: ContainerProps) -> NodeId {
        self.push_node(parent, KIND_STACK, 0, "", |w| props.encode(w))
    }

    /// Push a horizontal row container.
    pub fn row(&mut self, parent: NodeId, props: ContainerProps) -> NodeId {
        self.push_node(parent, KIND_ROW, 0, "", |w| props.encode(w))
    }

    /// Push a host-owned native slot placeholder.
    pub fn native_slot(&mut self, parent: NodeId, slot_id: u32, width: f32, height: f32) -> NodeId {
        let props = NativeSlotProps {
            slot_id,
            width,
            height,
        };
        self.push_node(parent, KIND_NATIVE_SLOT, 0, "", |w| props.encode(w))
    }

    /// Push a vertical scroll container.
    pub fn scroll(&mut self, parent: NodeId, props: ScrollProps) -> NodeId {
        self.push_node(parent, KIND_SCROLL, 0, "", |w| props.encode(w))
    }

    /// Append all nodes from `other` underneath `parent`, preserving internal parent links.
    /// Returns the first new node, or `None` without a change when they do not fit.
    pub fn append_subtree(&mut self, parent: NodeId, other: &Self) -> Option<NodeId> {
        let bytes = other.finish();
        let decoded = decode_tree_envelope(&bytes)?;
        let base = self.node_count;
        // Check for room first: a partly appended subtree would be worse than none.
        if other.node_count > MAX_TREE_NODES - base {
            return None;
        }
        let mut first = None;
        for node in decoded.nodes {
            let mapped_parent = if node.parent == NodeId::ROOT {
                parent
            } else {
                NodeId(base + node.parent.0)
            };
            let id =
                self.try_push_node(mapped_parent, node.kind, node.action_id, node.key, |w| {
                    w.write_raw(node.payload)
                })?;
            if first.is_none() {
                first = Some(id);
            }
        }
        first
    }

    /// Serialize the complete `BWT1` binary envelope into a byte buffer.
    #[must_use]
    pub fn finish(&self) -> Vec<u8> {
        let mut out = BinWriter::with_capacity(12 + self.nodes_buf.len());
        out.write_u32(BWT1_MAGIC);
        out.write_u16(BWT1_VERSION);
        out.write_u16(self.flags);
        out.write_u32(self.node_count);
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(self.nodes_buf.as_slice());
        bytes
    }

    /// Commit this binary widget tree into an open Mode B [`BridgeSession`] over [`OP_COMMIT_TREE`].
    pub fn commit(&self, session: &mut BridgeSession) -> Result<Vec<u8>, BridgeError> {
        let bytes = self.finish();
        session.rpc(OP_COMMIT_TREE, &bytes)
    }
}

/// Decoded node view produced by [`decode_tree_envelope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedTreeNode<'a> {
    pub parent: NodeId,
    pub kind: u16,
    pub action_id: u32,
    pub key: &'a str,
    pub payload: &'a [u8],
}

/// Decoded `BWT1` envelope referencing slices inside the input buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedTree<'a> {
    pub flags: u16,
    pub nodes: Vec<DecodedTreeNode<'a>>,
}

/// Decode and validate a `BWT1` binary widget tree envelope without copying payloads.
#[must_use]
pub fn decode_tree_envelope(bytes: &[u8]) -> Option<DecodedTree<'_>> {
    let mut r = BinReader::new(bytes);
    if r.read_u32()? != BWT1_MAGIC {
        return None;
    }
    if r.read_u16()? != BWT1_VERSION {
        return None;
    }
    let flags = r.read_u16()?;
    let node_count = r.read_u32()?;
    if node_count > MAX_TREE_NODES {
        return None;
    }
    if (node_count as usize).checked_mul(20)? > r.remaining() {
        return None;
    }

    let mut nodes = Vec::with_capacity(node_count as usize);
    for idx in 0..node_count {
        let parent = r.read_u32()?;
        if parent != ROOT_PARENT && parent >= idx {
            return None;
        }
        let kind = r.read_u16()?;
        let _reserved = r.read_u16()?;
        let action_id = r.read_u32()?;
        let key = r.read_str()?;
        let payload = r.read_bytes()?;
        nodes.push(DecodedTreeNode {
            parent: NodeId(parent),
            kind,
            action_id,
            key,
            payload,
        });
    }
    if !r.is_eof() {
        return None;
    }
    Some(DecodedTree { flags, nodes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bwt1_round_trip_and_truncation_safety() {
        let mut tree = WidgetTree::new().with_flags(7);
        let root = tree.stack(
            NodeId::ROOT,
            ContainerProps {
                gap: 12.0,
                pad_x: 16.0,
                pad_y: 8.0,
                width: 480.0,
                height: 0.0,
                align: 1,
            },
        );
        let row = tree.row(root, ContainerProps::default());
        let _slot = tree.native_slot(row, 42, 200.0, 96.0);
        let _custom = tree.push_node(row, 100, 9, "custom\0key\t🌸", |w| {
            w.write_str("value\0with\tnuls\nПривіт");
            w.write_f64(-123.75);
        });

        let bytes = tree.finish();
        let decoded = decode_tree_envelope(&bytes).expect("valid BWT1 envelope");
        assert_eq!(decoded.flags, 7);
        assert_eq!(decoded.nodes.len(), 4);
        assert_eq!(decoded.nodes[0].parent, NodeId::ROOT);
        assert_eq!(decoded.nodes[0].kind, KIND_STACK);
        assert_eq!(decoded.nodes[1].parent, NodeId(0));
        assert_eq!(decoded.nodes[2].parent, NodeId(1));
        assert_eq!(decoded.nodes[3].key, "custom\0key\t🌸");

        let mut pr = BinReader::new(decoded.nodes[3].payload);
        assert_eq!(pr.read_str(), Some("value\0with\tnuls\nПривіт"));
        assert_eq!(pr.read_f64(), Some(-123.75));
        assert!(pr.is_eof());

        // Every strict prefix must fail gracefully without panicking.
        for cut in 0..bytes.len() {
            assert!(
                decode_tree_envelope(&bytes[..cut]).is_none(),
                "truncated prefix len={cut} should return None"
            );
        }
    }

    #[test]
    fn bwt1_rejects_forward_parent_and_bad_magic() {
        let mut w = BinWriter::new();
        w.write_u32(BWT1_MAGIC);
        w.write_u16(BWT1_VERSION);
        w.write_u16(0);
        w.write_u32(1);
        w.write_u32(0); // self-parent cycle at idx 0
        w.write_u16(KIND_STACK);
        w.write_u16(0);
        w.write_u32(0);
        w.write_str("");
        w.write_bytes(&[]);
        assert!(decode_tree_envelope(w.as_slice()).is_none());

        let mut bad = w.into_bytes();
        bad[0] ^= 0xFF;
        assert!(decode_tree_envelope(&bad).is_none());
    }
}
