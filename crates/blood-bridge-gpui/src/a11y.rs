//! Blood's accessibility tree as AccessKit nodes.
//!
//! The nodes are synthetic children of the view's root element, so no GPUI layout is spent on
//! them, and GPUI asks for them only while assistive technology is connected.

use std::cell::RefCell;
use std::rc::Rc;

use blood_bridge::{A11yAction, A11yNode, A11yRole, BloodInput, Frame};
use gpui::accesskit::{Action, ActionData, Node, NodeId, Rect, TextPosition, TextSelection};
use gpui::{A11ySubtreeBuilder, App, Role, Toggled, WeakEntity, Window};

use crate::BloodBridgeView;

/// A node that takes actions: its AccessKit id, its Blood id, and whether it holds text.
pub(crate) struct Target {
    node: NodeId,
    id: u64,
    click: bool,
    text: bool,
}

/// Filled while the tree is built, and read when the view paints and can register listeners.
pub(crate) type Targets = Rc<RefCell<Vec<Target>>>;

fn role_of(node: &A11yNode) -> Role {
    match node.kind() {
        A11yRole::Group | A11yRole::Embed => Role::Group,
        A11yRole::Grid => Role::Grid,
        A11yRole::ScrollView => Role::ScrollView,
        A11yRole::List => Role::List,
        A11yRole::ListItem => Role::ListItem,
        A11yRole::Heading => Role::Heading,
        A11yRole::Label => Role::Label,
        A11yRole::Button => Role::Button,
        A11yRole::TextField => Role::TextInput,
        A11yRole::Switch => Role::Switch,
        A11yRole::Dialog => Role::Dialog,
        A11yRole::RadioButton => Role::RadioButton,
        A11yRole::Image => Role::Image,
    }
}

/// `origin` and the result are in physical pixels, as AccessKit wants them.
fn bounds_of(node: &A11yNode, origin: (f64, f64), scale: f64) -> Rect {
    let [x, y, w, h] = node.rect.map(f64::from);
    Rect {
        x0: origin.0 + x * scale,
        y0: origin.1 + y * scale,
        x1: origin.0 + (x + w) * scale,
        y1: origin.1 + (y + h) * scale,
    }
}

fn describe(a: &A11yNode, names: &str, origin: (f64, f64), scale: f64) -> Node {
    let kind = a.kind();
    let mut node = Node::new(role_of(a));
    node.set_bounds(bounds_of(a, origin, scale));
    let (label, value) = (a.label(names), a.value(names));
    if kind == A11yRole::Label {
        // AccessKit keeps the text of a label in its value.
        node.set_value(if label.is_empty() { value } else { label });
    } else {
        if !label.is_empty() {
            node.set_label(label);
        }
        if kind == A11yRole::TextField || !value.is_empty() {
            node.set_value(value);
        }
    }
    if let Some(checked) = a.checked() {
        node.set_toggled(Toggled::from(checked));
    }
    if a.is_expanded() {
        node.set_expanded(true);
    }
    if let Some(selected) = a.selected() {
        node.set_selected(selected);
    }
    if a.set_size > 0 {
        node.set_position_in_set(a.pos_in_set.saturating_sub(1) as usize);
        node.set_size_of_set(a.set_size as usize);
    }
    if a.is_disabled() {
        node.set_disabled();
        return node;
    }
    if a.is_clickable() {
        node.add_action(Action::Focus);
        if kind == A11yRole::TextField {
            if a.is_read_only() {
                node.set_read_only();
            } else {
                node.add_action(Action::SetValue);
            }
        } else {
            node.add_action(Action::Click);
        }
    }
    node
}

/// The most characters in one text run, because AccessKit counts word starts in a `u8`.
const RUN_CHARS: usize = 255;

/// The text of a field in pieces that are each one line or a part of one. The last piece is
/// empty after a line break, for the caret to stand in.
fn text_pieces(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while let Some((end, _)) = rest.char_indices().nth(RUN_CHARS) {
            let (piece, after) = rest.split_at(end);
            pieces.push(piece);
            rest = after;
        }
        pieces.push(rest);
    }
    if text.is_empty() || text.ends_with('\n') {
        pieces.push("");
    }
    pieces
}

fn text_run(piece: &str) -> Node {
    let mut node = Node::new(Role::TextRun);
    node.set_value(piece);
    // A CRLF counts as one character, as AccessKit asks.
    let mut lengths: Vec<u8> = Vec::new();
    let mut words: Vec<u8> = Vec::new();
    let mut gap = true;
    let mut chars = piece.chars().peekable();
    while let Some(c) = chars.next() {
        if gap && !c.is_whitespace() {
            words.push(lengths.len() as u8);
        }
        gap = c.is_whitespace();
        let mut length = c.len_utf8() as u8;
        if c == '\r' && chars.next_if_eq(&'\n').is_some() {
            length += 1;
        }
        lengths.push(length);
    }
    node.set_character_lengths(lengths);
    node.set_word_starts(words);
    node
}

/// The position of byte `offset` of a field's text, whose pieces are the nodes `runs`.
fn text_position(pieces: &[&str], runs: &[NodeId], offset: u32) -> Option<TextPosition> {
    let mut left = offset as usize;
    for (i, (piece, node)) in pieces.iter().zip(runs).enumerate() {
        if left < piece.len() || i + 1 == pieces.len() {
            let before = piece.get(..left).unwrap_or(piece);
            return Some(TextPosition {
                node: *node,
                character_index: before.chars().count(),
            });
        }
        left -= piece.len();
    }
    None
}

/// Give the text field `field` its text as [`Role::TextRun`] children. Linux reads the text of
/// a field only from those, and every system needs them to follow the caret.
fn push_text(a: &A11yNode, frame: &Frame, field: &mut Node, builder: &mut A11ySubtreeBuilder<'_>) {
    let pieces = text_pieces(a.value(&frame.names));
    let ids: Vec<NodeId> = (0..pieces.len())
        .map(|i| builder.synthetic_node_id(("text", a.id, i)))
        .collect();
    let siblings = builder.parent_node().children().to_vec();
    for (i, piece) in pieces.iter().enumerate() {
        let mut run = text_run(piece);
        if let Some(bounds) = field.bounds() {
            run.set_bounds(bounds);
        }
        if i > 0 && !pieces[i - 1].ends_with('\n') {
            run.set_previous_on_line(ids[i - 1]);
        }
        if i + 1 < ids.len() && !piece.ends_with('\n') {
            run.set_next_on_line(ids[i + 1]);
        }
        builder.push_child(ids[i], run);
    }
    // The builder only adds children to the view's own node.
    builder.parent_node().set_children(siblings);
    let ime = frame.header.ime_state();
    if a.id == frame.header.focus_id
        && let Some(anchor) = text_position(&pieces, &ids, ime.selection_anchor)
        && let Some(focus) = text_position(&pieces, &ids, ime.selection_caret)
    {
        field.set_text_selection(TextSelection { anchor, focus });
    }
    field.set_children(ids);
}

/// Add every meaningful node of `frame` below the view's root node.
pub(crate) fn push_nodes(
    frame: &Frame,
    scale: f32,
    builder: &mut A11ySubtreeBuilder<'_>,
    targets: &Targets,
) {
    let root = builder.parent_node().bounds().unwrap_or_default();
    let mut found = targets.borrow_mut();
    found.clear();
    for a in frame.a11y.iter().filter(|a| a.is_meaningful()) {
        let node = builder.synthetic_node_id(a.id);
        let mut described = describe(a, &frame.names, (root.x0, root.y0), f64::from(scale));
        if a.kind() == A11yRole::TextField {
            push_text(a, frame, &mut described, builder);
        }
        if !builder.push_child(node, described) {
            continue;
        }
        if a.id == frame.header.focus_id {
            // GPUI's focus is on the whole view; this says which control inside has it.
            builder.parent_node().set_active_descendant(node);
        }
        if a.is_clickable() {
            let text = a.kind() == A11yRole::TextField;
            found.push(Target {
                node,
                id: a.id,
                click: !text,
                text: text && !a.is_read_only(),
            });
        }
    }
}

/// Send the actions of assistive technology to Blood. Call while painting.
pub(crate) fn listen(targets: &Targets, view: &WeakEntity<BloodBridgeView>, window: &mut Window) {
    for t in targets.borrow().iter() {
        let id = t.id;
        let mut on = |action, blood| {
            let view = view.clone();
            window.on_a11y_action(t.node, action, move |_, window, cx| {
                let input = BloodInput::Accessibility { action: blood, id };
                act(&view, window, cx, |view, window, cx| {
                    let _ = view.dispatch_input(&input, window, cx);
                });
            });
        };
        on(Action::Focus, A11yAction::Focus);
        if t.click {
            on(Action::Click, A11yAction::Press);
        }
        if t.text {
            let view = view.clone();
            window.on_a11y_action(t.node, Action::SetValue, move |data, window, cx| {
                let Some(ActionData::Value(text)) = data else {
                    return;
                };
                act(&view, window, cx, |view, window, cx| {
                    view.set_field_text(id, text, window, cx);
                });
            });
        }
    }
}

fn act(
    view: &WeakEntity<BloodBridgeView>,
    window: &mut Window,
    cx: &mut App,
    f: impl FnOnce(&mut BloodBridgeView, &mut Window, &mut gpui::Context<'_, BloodBridgeView>),
) {
    let _ = view.update(cx, |view, cx| {
        // The action says where in Blood the focus goes, whatever key came before it.
        view.tab_in = None;
        view.focus_handle.focus(window, cx);
        f(view, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use blood_bridge::{BridgeSession, BridgeTransport};

    use super::*;

    #[gpui::test]
    fn an_action_after_a_tab_goes_where_it_says(cx: &mut gpui::TestAppContext) {
        let mock = blood_bridge::MockTransport::new();
        let transport = std::sync::Arc::clone(&mock) as std::sync::Arc<dyn BridgeTransport>;
        let tier = blood_bridge::RenderTier::VectorPod;
        let session = BridgeSession::open(transport, 100.0, 100.0, 1.0, tier, &[]).expect("open");
        let (view, cx) = cx.add_window_view(|_, cx| BloodBridgeView::new(session, cx));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        let input = BloodInput::Accessibility {
            action: A11yAction::Focus,
            id: 7,
        };
        cx.update(|window, cx| {
            act(&view.downgrade(), window, cx, |view, window, cx| {
                assert!(view.focus_handle.is_focused(window));
                view.dispatch_input(&input, window, cx).expect("focus");
            });
        });
        cx.run_until_parked();
        let steps = mock.recorded_steps();
        let sent = |input: &BloodInput| {
            let wire = input.to_wire();
            steps.contains(&wire)
        };
        assert!(sent(&input) && sent(&BloodInput::Focus));
        assert!(!sent(&BloodInput::FocusByTab { reverse: false }));
    }

    #[test]
    fn the_text_of_a_field_is_cut_into_lines_and_short_runs() {
        assert_eq!(text_pieces(""), [""]);
        assert_eq!(text_pieces("one\ntwo"), ["one\n", "two"]);
        assert_eq!(text_pieces("one\n"), ["one\n", ""]);
        let long = "я".repeat(RUN_CHARS + 1);
        let pieces = text_pieces(&long);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces.concat(), long);

        let run = text_run(" Hi 🌸\r\n");
        assert_eq!(run.character_lengths(), [1, 1, 1, 1, 4, 2]);
        assert_eq!(run.word_starts(), [1, 4]);
    }

    #[test]
    fn the_caret_is_found_in_the_right_run() {
        let text = "Пр\nab";
        let (pieces, ids) = (text_pieces(text), [NodeId(1), NodeId(2)]);
        let at = |offset| {
            let p = text_position(&pieces, &ids, offset).expect("a position");
            (p.node.0, p.character_index)
        };
        assert_eq!(at(0), (1, 0));
        assert_eq!(at(4), (1, 2), "before the line break");
        assert_eq!(at(5), (2, 0));
        assert_eq!(at(7), (2, 2));
        assert_eq!(at(99), (2, 2), "past the end");
    }
}
