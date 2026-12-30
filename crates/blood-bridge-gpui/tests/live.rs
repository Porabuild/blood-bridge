//! `BloodBridgeView` in GPUI's simulated window, showing the real `blood/bindgen_fixture` module.
//! See `crates/blood-bridge/tests/live.rs` for how to build and name the library. Without it
//! every test passes without checking anything.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use blood_bridge_gpui::bridge::abi::{HostEventKind, QUAD_OVERLAY, SURFACE_VISIBLE};
use blood_bridge_gpui::bridge::{
    A11yAction, A11yNode, A11yRole, BridgeTransport, DynamicTransport, MockTransport,
    NativeSlotRect, Quad,
};
use blood_bridge_gpui::{BloodBridgeView, BloodInput, BridgeEvent, BridgeSession, RenderTier};
use gpui::{
    AppContext, ClipboardItem, Context, Entity, EntityInputHandler, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, Keystroke, Modifiers, MouseButton, ParentElement,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, Styled, TestAppContext, VisualTestContext,
    Window, div, point, prelude::FluentBuilder, px,
};

const OP_TRAP: u32 = 0x102;
const OP_FORM: u32 = 0x104;
const NAME: &str = "Привіт 🌸 all";

type View = Entity<BloodBridgeView>;

/// The module showing one of its pages with custom init payload, or nothing without a library.
fn session_with_init(page: u32, init: &[u8]) -> Option<BridgeSession> {
    let path = std::env::var_os("BLOOD_BRIDGE_FIXTURE_LIB")?;
    let transport = Arc::new(DynamicTransport::load(path).expect("load the fixture"));
    let mut session =
        BridgeSession::open(transport, 300.0, 200.0, 1.0, RenderTier::VectorPod, init)
            .expect("open a session");
    session.rpc(OP_FORM, &page.to_le_bytes()).expect("page");
    Some(session)
}

/// The module showing one of its pages, or nothing without a library.
fn session(page: u32) -> Option<BridgeSession> {
    session_with_init(page, &[])
}

fn open(cx: &mut TestAppContext) -> Option<(View, &mut VisualTestContext)> {
    let session = session(1)?;
    let (view, cx) = cx.add_window_view(|_, cx| BloodBridgeView::new(session, cx));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    Some((view, cx))
}

fn center(view: &View, cx: &mut VisualTestContext, role: A11yRole) -> Point<Pixels> {
    view.read_with(cx, |view, _| {
        let frame = view.session().frame();
        let node = frame
            .a11y
            .iter()
            .find(|n| n.kind() == role && n.is_clickable());
        let [x, y, w, h] = node.expect("a control").rect;
        point(px(x + w / 2.0), px(y + h / 2.0))
    })
}

/// The text field's value, from Blood's model.
fn name(view: &View, cx: &mut VisualTestContext) -> String {
    view.update_in(cx, |view, window, cx| {
        let reply = view.rpc(OP_FORM, &1u32.to_le_bytes(), window, cx);
        String::from_utf8(reply.expect("form")[4..].to_vec()).expect("UTF-8")
    })
}

fn focus_name(view: &View, cx: &mut VisualTestContext) {
    let at = center(view, cx, A11yRole::TextField);
    cx.simulate_click(at, Modifiers::default());
    let active = view.read_with(cx, |view, _| view.session().ime_state().active);
    assert!(active, "the field has the keyboard");
}

#[gpui::test]
fn assistive_technology_sees_controls_text_and_focus(cx: &mut TestAppContext) {
    let Some((view, cx)) = open(cx) else { return };
    cx.update(|window, cx| window.focus_next(cx));
    let focused = view.update_in(cx, |v, window, cx| v.focus_handle(cx).is_focused(window));
    assert!(focused, "Tab reaches the view");
    cx.simulate_accessibility_activation();
    focus_name(&view, cx);
    let tree = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().expect("a tree")
    });
    // Linux reads the text of a field only from its text runs.
    for part in [
        "Plain note",
        NAME,
        "Loud",
        "\"Switch\"",
        "\"TextInput\"",
        "\"TextRun\"",
    ] {
        assert!(tree.contains(part), "{part} is missing from {tree}");
    }
}

#[gpui::test]
fn composing_replaces_the_right_text(cx: &mut TestAppContext) {
    let Some((view, cx)) = open(cx) else { return };
    let accepts = |view: &mut BloodBridgeView, window: &mut Window, cx: &mut Context<'_, _>| {
        view.accepts_text_input(window, cx)
    };
    assert!(
        !view.update_in(cx, accepts),
        "no text field has the keyboard"
    );
    focus_name(&view, cx);
    assert!(view.update_in(cx, accepts));
    view.update_in(cx, |view, window, cx| {
        let mut covered = None;
        let all = view.text_for_range(0..99, &mut covered, window, cx);
        assert_eq!(all.as_deref(), Some(NAME));
        // Compose over the flower, as reconversion does.
        view.replace_and_mark_text_in_range(Some(7..9), "はな", Some(2..2), window, cx);
        assert_eq!(view.marked_text_range(window, cx), Some(7..9));
        let all = view.text_for_range(0..99, &mut covered, window, cx);
        assert_eq!(all.as_deref(), Some("Привіт はな all"));
        // Cancelling brings the flower back.
        view.replace_and_mark_text_in_range(None, "", None, window, cx);
        view.unmark_text(window, cx);
        assert_eq!(view.marked_text_range(window, cx), None);
    });
    assert_eq!(
        name(&view, cx),
        NAME,
        "a cancelled composition changes nothing"
    );
    view.update_in(cx, |view, window, cx| {
        view.replace_and_mark_text_in_range(Some(7..9), "はな", None, window, cx);
        view.unmark_text(window, cx);
    });
    assert_eq!(
        name(&view, cx),
        "Привіт はな all",
        "unmarking keeps the text"
    );
    view.update_in(cx, |view, window, cx| {
        view.replace_text_in_range(Some(0..6), "Hi", window, cx);
    });
    assert_eq!(name(&view, cx), "Hi はな all");
}

#[gpui::test]
fn typing_pasting_and_clicking_reach_blood(cx: &mut TestAppContext) {
    let Some((view, cx)) = open(cx) else { return };
    let events: Arc<Mutex<Vec<BridgeEvent>>> = Arc::default();
    let seen = Arc::clone(&events);
    view.update(cx, |view, _| {
        view.set_event_handler(Arc::new(move |batch, _, _| {
            seen.lock().expect("events").extend_from_slice(batch);
        }));
    });
    focus_name(&view, cx);
    let all = if cfg!(target_os = "macos") {
        ("cmd-a", "cmd-v")
    } else {
        ("ctrl-a", "ctrl-v")
    };
    cx.simulate_keystrokes(all.0);
    cx.simulate_input("ok");
    // Option on macOS and AltGr elsewhere type characters.
    let at = Keystroke {
        modifiers: Modifiers {
            alt: true,
            control: !cfg!(target_os = "macos"),
            ..Modifiers::default()
        },
        key: "l".to_owned(),
        key_char: Some("@".to_owned()),
    };
    let window = cx.update(|window, _| window.window_handle());
    cx.dispatch_keystroke(window, at);
    assert_eq!(name(&view, cx), "ok@");
    cx.write_to_clipboard(ClipboardItem::new_string("🌸 paste".to_owned()));
    cx.simulate_keystrokes(all.0);
    cx.simulate_keystrokes(all.1);
    assert_eq!(name(&view, cx), "🌸 paste");

    // Only a left click presses the button, and only one that ends on it.
    let at = center(&view, cx, A11yRole::Button);
    for button in [MouseButton::Right, MouseButton::Middle] {
        cx.simulate_mouse_down(at, button, Modifiers::default());
        cx.simulate_mouse_up(at, button, Modifiers::default());
    }
    assert_eq!(events.lock().expect("events").len(), 0);
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    cx.deactivate_window();
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert_eq!(
        events.lock().expect("events").len(),
        0,
        "losing the window cancels"
    );
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(events.lock().expect("events").len(), 1);
}

#[gpui::test]
fn hover_ends_when_the_pointer_leaves(cx: &mut TestAppContext) {
    let Some((view, cx)) = open(cx) else { return };
    let cursor = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.session().cursor());
    let idle = cursor(cx);
    let at = center(&view, cx, A11yRole::Button);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    assert_ne!(cursor(cx), idle);
    cx.simulate_mouse_move(point(px(900.0), px(700.0)), None, Modifiers::default());
    assert_eq!(cursor(cx), idle);
}

#[gpui::test]
fn the_session_can_be_used_directly(cx: &mut TestAppContext) {
    let Some((view, cx)) = open(cx) else { return };
    let events: Arc<Mutex<usize>> = Arc::default();
    let seen = Arc::clone(&events);
    view.update_in(cx, |view, window, cx| {
        view.set_event_handler(Arc::new(move |batch, _, _| {
            *seen.lock().expect("count") += batch.len();
        }));
        let id = {
            let frame = view.session().frame();
            let button = frame.a11y.iter().find(|n| n.kind() == A11yRole::Button);
            button.expect("a button").id
        };
        let action = A11yAction::Press;
        view.with_session(window, cx, |session| {
            let press = BloodInput::Accessibility { action, id };
            let events = session.step(9_000_000, &press).expect("press");
            session.requeue_events(events);
        });
    });
    cx.run_until_parked();
    assert_eq!(*events.lock().expect("count"), 1);
}

fn plain_quad(rect: [f32; 4], flags: u32) -> Quad {
    Quad {
        rect,
        clip: [0.0; 4],
        radii: [0.0; 4],
        border_w: 0.0,
        fill_premul: [0.2, 0.2, 0.2, 1.0],
        border_premul: [0.0; 4],
        shadow: [0.0; 2],
        flags,
        kind: 0,
    }
}

/// A view 320 × 180 big with a popup below it, and the inputs Blood gets, as `(kind, x, y)`.
fn open_mock(cx: &mut TestAppContext) -> (Arc<MockTransport>, &mut VisualTestContext) {
    let mock = MockTransport::new();
    mock.set_quads(vec![
        plain_quad([0.0, 0.0, 320.0, 180.0], 0),
        plain_quad([0.0, 200.0, 100.0, 60.0], QUAD_OVERLAY),
    ]);
    let transport = Arc::clone(&mock) as Arc<dyn BridgeTransport>;
    let tier = RenderTier::VectorPod;
    let session = BridgeSession::open(transport, 400.0, 400.0, 1.0, tier, &[]).expect("open");
    let (_, cx) = cx.add_window_view(|_, cx| {
        let mut view = BloodBridgeView::new(session, cx);
        view.set_intrinsic_measure(true);
        view
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (mock, cx)
}

fn last_input(mock: &MockTransport) -> (u32, i32, i32) {
    let steps = mock.recorded_steps();
    let (kind, _, a, b) = *steps.last().expect("an input");
    (kind, a, b)
}

fn wire(input: &BloodInput) -> (u32, i32, i32) {
    let (kind, _, a, b) = input.to_wire();
    (kind, a, b)
}

#[gpui::test]
fn hover_ends_when_the_pointer_leaves_a_popup(cx: &mut TestAppContext) {
    let (mock, cx) = open_mock(cx);
    let none = Modifiers::default();
    let away = wire(&BloodInput::POINTER_AWAY);
    cx.simulate_mouse_move(point(px(10.0), px(10.0)), None, none);
    cx.simulate_mouse_move(point(px(10.0), px(220.0)), None, none);
    assert_ne!(last_input(&mock), away, "over the popup");
    cx.simulate_mouse_move(point(px(700.0), px(500.0)), None, none);
    assert_eq!(last_input(&mock), away);
}

#[gpui::test]
fn a_drag_goes_on_when_another_button_comes_up(cx: &mut TestAppContext) {
    let (mock, cx) = open_mock(cx);
    let none = Modifiers::default();
    let (inside, outside) = (point(px(10.0), px(10.0)), point(px(700.0), px(500.0)));
    cx.simulate_mouse_down(inside, MouseButton::Left, none);
    cx.simulate_mouse_down(inside, MouseButton::Right, none);
    cx.simulate_mouse_up(inside, MouseButton::Right, none);
    cx.simulate_mouse_move(outside, MouseButton::Left, none);
    let (x, y, button, mods) = (700.0, 500.0, 0, 0);
    let dragged = BloodInput::PointerMove { x, y, mods };
    assert_eq!(last_input(&mock), wire(&dragged));
    cx.simulate_mouse_up(outside, MouseButton::Left, none);
    let released = wire(&BloodInput::PointerUp { x, y, button, mods });
    let steps = mock.recorded_steps();
    assert!(
        steps
            .iter()
            .any(|&(kind, _, a, b)| (kind, a, b) == released)
    );
}

#[gpui::test]
fn a_control_of_the_host_inside_the_view_keeps_its_keys(cx: &mut TestAppContext) {
    let mock = MockTransport::new();
    let rect = [10.0, 10.0, 50.0, 20.0];
    mock.set_slots(vec![NativeSlotRect {
        slot_id: 1,
        flags: SURFACE_VISIBLE,
        rect,
        radii: [0.0; 4],
        clip: rect,
    }]);
    let transport = Arc::clone(&mock) as Arc<dyn BridgeTransport>;
    let tier = RenderTier::VectorPod;
    let session = BridgeSession::open(transport, 100.0, 100.0, 1.0, tier, &[]).expect("open");
    let inside = cx.update(|cx| cx.focus_handle());
    let handle = inside.clone();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut view = BloodBridgeView::new(session, cx);
        view.set_slot_builder(Arc::new(move |_, _, _| {
            Some(div().size_full().track_focus(&handle).into_any_element())
        }));
        view
    });
    let own = view.read_with(cx, |view, cx| view.focus_handle(cx));
    let mut keys = |focus: &FocusHandle| {
        cx.update(|window, cx| {
            window.activate_window();
            focus.focus(window, cx);
        });
        cx.run_until_parked();
        let before = mock.recorded_steps().len();
        cx.simulate_keystrokes("a tab");
        let steps = mock.recorded_steps().split_off(before);
        let is_key = |kind| kind == HostEventKind::Key as u32;
        steps.iter().filter(|step| is_key(step.0)).count()
    };
    assert_eq!(keys(&inside), 0);
    assert_eq!(keys(&own), 2);
}

/// Host content around the view that counts the wheel events it gets.
struct Page {
    view: View,
    wheels: usize,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        div()
            .size_full()
            .on_scroll(cx.listener(|page, _: &ScrollEvent, _, _| page.wheels += 1))
            .child(self.view.clone())
    }
}

#[gpui::test]
fn the_host_scrolls_what_blood_does_not(cx: &mut TestAppContext) {
    let Some(session) = session(2) else { return };
    let row = session.frame().slots[0].rect;
    let (page, cx) = cx.add_window_view(|_, cx| Page {
        view: cx.new(|cx| BloodBridgeView::new(session, cx)),
        wheels: 0,
    });
    let position = point(px(row[0] + 5.0), px(row[1] + 5.0));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let mut wheel = |dy: f32| {
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..ScrollEvent::default()
        });
        page.read_with(cx, |page, _| page.wheels)
    };
    assert_eq!(wheel(-20.0), 0, "Blood's list moves");
    assert_eq!(wheel(-900.0), 0, "to its end");
    assert_eq!(wheel(-20.0), 1, "then the page");
}

#[gpui::test]
fn discrete_line_wheel_eases_and_hands_off_at_end(cx: &mut TestAppContext) {
    let Some(session) = session_with_init(2, &[0, 0, 0, 0, 0, 1]) else {
        return;
    };
    let row = session.frame().slots[0].rect;
    let (page, cx) = cx.add_window_view(|_, cx| Page {
        view: cx.new(|cx| BloodBridgeView::new(session, cx)),
        wheels: 0,
    });
    let position = point(px(row[0] + 5.0), px(row[1] + 5.0));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let mut wheel = |lines: f32| {
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0.0, lines)),
            ..ScrollEvent::default()
        });
        page.read_with(cx, |page, app| {
            (page.wheels, page.view.read(app).session().wakeup())
        })
    };
    let (wheels, wake) = wheel(-1.0);
    assert_eq!(wheels, 0, "Blood eases the discrete notch");
    assert_eq!(wake, blood_bridge_gpui::Wakeup::Now);
    let (wheels, _) = wheel(-30.0);
    assert_eq!(wheels, 0, "Blood eases to its end");
    let (wheels, _) = wheel(-1.0);
    assert_eq!(wheels, 1, "then hands off to the page immediately");
}

gpui::actions!(live, [Next, Previous, Chord]);

/// The view between two controls of the host.
struct Form {
    view: View,
    before: FocusHandle,
    after: FocusHandle,
    /// What it shows: its own controls, and the view.
    shows: (bool, bool),
    clicks: usize,
    chords: usize,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let control = |handle: &FocusHandle| div().h(px(20.0)).w(px(100.0)).track_focus(handle);
        div()
            .size_full()
            .on_action(|_: &Next, window, cx| window.focus_next(cx))
            .on_action(|_: &Previous, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|form, _: &Chord, _, _| form.chords += 1))
            .when(self.shows.0, |page| {
                page.child(control(&self.before).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|form, _, _, _| form.clicks += 1),
                ))
            })
            .when(self.shows.1, |page| page.child(self.view.clone()))
            .when(self.shows.0, |page| page.child(control(&self.after)))
    }
}

fn open_form(
    page: u32,
    cx: &mut TestAppContext,
) -> Option<(Entity<Form>, View, &mut VisualTestContext)> {
    let session = session(page)?;
    let (form, cx) = cx.add_window_view(|_, cx| Form {
        view: cx.new(|cx| BloodBridgeView::new(session, cx)),
        before: cx.focus_handle().tab_stop(true),
        after: cx.focus_handle().tab_stop(true),
        shows: (true, true),
        clicks: 0,
        chords: 0,
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let view = form.read_with(cx, |form, _| form.view.clone());
    Some((form, view, cx))
}

/// Where the keyboard is after each of the keys: a control of the host, or one in Blood.
fn tab_through(
    form: &Entity<Form>,
    keys: &[&str],
    cx: &mut VisualTestContext,
) -> Vec<&'static str> {
    let mut path = Vec::new();
    for key in keys {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        path.push(form.update_in(cx, |form, window, cx| {
            if form.before.is_focused(window) {
                return "before";
            } else if form.after.is_focused(window) {
                return "after";
            }
            assert!(form.view.focus_handle(cx).is_focused(window));
            let frame = form.view.read(cx).session().frame();
            let id = frame.header.focus_id;
            let node = frame.a11y.iter().find(|n| n.id == id);
            match node.map(A11yNode::kind) {
                Some(A11yRole::Button) => "button",
                Some(A11yRole::TextField) => "field",
                Some(A11yRole::Switch) => "switch",
                _ => "nothing",
            }
        }));
    }
    path
}

#[gpui::test]
fn tab_goes_through_blood_and_back_to_the_host(cx: &mut TestAppContext) {
    // Most hosts bind the key. Others leave it to the view.
    for bound in [true, false] {
        if bound {
            cx.update(|cx| {
                cx.bind_keys([
                    KeyBinding::new("tab", Next, None),
                    KeyBinding::new("shift-tab", Previous, None),
                ]);
            });
        } else {
            cx.update(gpui::App::clear_key_bindings);
        }
        let Some((form, _, cx)) = open_form(1, cx) else {
            return;
        };
        form.update_in(cx, |form, window, cx| form.before.focus(window, cx));
        cx.run_until_parked();
        if !bound {
            // The host's own controls do nothing with the key here.
            form.update_in(cx, |form, window, cx| {
                form.view.focus_handle(cx).focus(window, cx);
            });
            let inside = tab_through(&form, &["tab", "tab", "tab", "tab"], cx);
            assert_eq!(inside, ["button", "field", "switch", "after"]);
            continue;
        }
        let there = tab_through(&form, &["tab"; 5], cx);
        assert_eq!(there, ["button", "field", "switch", "after", "before"]);
        let back = tab_through(&form, &["shift-tab"; 5], cx);
        assert_eq!(back, ["after", "switch", "field", "button", "before"]);
    }
}

#[gpui::test]
fn the_view_shows_where_tab_arrives(cx: &mut TestAppContext) {
    let Some((form, view, cx)) = open_form(1, cx) else {
        return;
    };
    form.update_in(cx, |form, window, cx| form.before.focus(window, cx));
    cx.run_until_parked();
    // Which control had the keyboard at each redraw. Screen readers learn it from there too.
    let drawn = Rc::new(RefCell::new(Vec::new()));
    let seen = drawn.clone();
    let _watch = cx.update(|_, cx| {
        cx.observe(&view, move |view, cx| {
            let id = view.read(cx).session().header().focus_id;
            seen.borrow_mut().push(id);
        })
    });
    cx.update(|_, cx| cx.bind_keys([KeyBinding::new("tab", Next, None)]));
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    let id = view.read_with(cx, |view, _| view.session().header().focus_id);
    assert_ne!(id, 0);
    assert_eq!(drawn.borrow().last(), Some(&id));
}

#[gpui::test]
fn tab_stays_in_a_dialog(cx: &mut TestAppContext) {
    let Some((form, view, cx)) = open_form(4, cx) else {
        return;
    };
    view.update_in(cx, |view, window, cx| {
        view.focus_handle(cx).focus(window, cx);
    });
    cx.run_until_parked();
    // Blood also stops at what lies behind the dialog.
    let path = tab_through(&form, &["tab"; 4], cx);
    assert_eq!(path, ["nothing", "button", "nothing", "button"]);
}

#[gpui::test]
fn a_press_in_the_host_closes_a_popup(cx: &mut TestAppContext) {
    for (page, closes) in [(3, true), (4, false)] {
        let Some((form, view, cx)) = open_form(page, cx) else {
            return;
        };
        let overlay = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.session().frame().has_overlay())
        };
        assert!(overlay(cx));
        cx.simulate_click(point(px(10.0), px(10.0)), Modifiers::default());
        assert_eq!(overlay(cx), !closes, "page {page}");
        let clicks = form.read_with(cx, |form, _| form.clicks);
        assert_eq!(clicks, 1, "the host gets it too");
    }
}

/// The usual keys of a host, and one of two strokes.
fn bind_keys(cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        cx.bind_keys([
            KeyBinding::new("tab", Next, None),
            KeyBinding::new("shift-tab", Previous, None),
            KeyBinding::new("ctrl-k tab", Chord, None),
        ]);
    });
}

fn focus_view(view: &View, cx: &mut VisualTestContext) {
    view.update_in(cx, |view, window, cx| {
        view.focus_handle(cx).focus(window, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn tab_can_end_a_longer_shortcut_of_the_host(cx: &mut TestAppContext) {
    let Some((form, view, cx)) = open_form(1, cx) else {
        return;
    };
    bind_keys(cx);
    focus_view(&view, cx);
    let path = tab_through(&form, &["tab", "ctrl-k tab", "tab"], cx);
    assert_eq!(path, ["button", "button", "field"]);
    assert_eq!(form.read_with(cx, |form, _| form.chords), 1);
}

#[gpui::test]
fn tab_goes_round_when_the_view_is_the_only_stop(cx: &mut TestAppContext) {
    let Some((form, view, cx)) = open_form(1, cx) else {
        return;
    };
    bind_keys(cx);
    form.update(cx, |form, _| form.shows.0 = false);
    focus_view(&view, cx);
    let there = tab_through(&form, &["tab"; 5], cx);
    assert_eq!(there, ["button", "field", "switch", "button", "field"]);
    let back = tab_through(&form, &["shift-tab"; 3], cx);
    assert_eq!(back, ["button", "switch", "field"]);
}

#[gpui::test]
fn a_view_that_is_not_shown_or_lost_leaves_tab_to_the_host(cx: &mut TestAppContext) {
    for lost in [true, false] {
        let Some((form, view, cx)) = open_form(1, cx) else {
            return;
        };
        bind_keys(cx);
        focus_view(&view, cx);
        if lost {
            let trapped = view.update_in(cx, |v, window, cx| {
                v.rpc(OP_TRAP, &[1, 0, 0, 0], window, cx)
            });
            assert!(trapped.is_err() && view.read_with(cx, |v, _| v.session().is_lost()));
            assert_eq!(tab_through(&form, &["tab"], cx), ["after"]);
            continue;
        }
        let tabs = Rc::new(RefCell::new(0));
        let seen = tabs.clone();
        cx.update(|_, cx| {
            cx.on_action(move |_: &Next, _| *seen.borrow_mut() += 1);
        });
        form.update(cx, |form, cx| {
            form.shows.1 = false;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        assert_eq!(*tabs.borrow(), 1);
    }
}

#[gpui::test]
fn unfinished_text_stays_in_the_field_it_was_typed_in(cx: &mut TestAppContext) {
    // By Tab to the next control, by a click, and by the host taking the focus.
    for way in 0..3 {
        let Some((form, view, cx)) = open_form(1, cx) else {
            return;
        };
        bind_keys(cx);
        focus_view(&view, cx);
        assert_eq!(tab_through(&form, &["tab", "tab"], cx)[1], "field");
        view.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(Some(0..6), "にほ", None, window, cx);
        });
        match way {
            0 => cx.simulate_keystrokes("tab"),
            1 => {
                let below = point(px(0.0), px(20.0));
                let at = center(&view, cx, A11yRole::Switch) + below;
                cx.simulate_click(at, Modifiers::default());
            }
            _ => form.update_in(cx, |form, window, cx| form.before.focus(window, cx)),
        }
        cx.run_until_parked();
        let marked = view.update_in(cx, |v, window, cx| v.marked_text_range(window, cx));
        assert_eq!(marked, None, "way {way}");
        assert_eq!(name(&view, cx), "にほ 🌸 all", "way {way}");
    }
}
