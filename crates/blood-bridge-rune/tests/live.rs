//! `RuneBridgeSurface` in Rune's simulated window, showing the real `blood/bindgen_fixture`
//! module. See `crates/blood-bridge/tests/live.rs` for how to build and name the library.
//! Without it every test passes without checking anything.

use std::sync::Arc;

use blood_bridge_rune::bridge::{A11yNode, A11yRole, DynamicTransport};
use blood_bridge_rune::{BridgeSession, RenderTier, RuneBridgeSurface};
use rune::a11y::{Action, ActionData, Role};
use rune::{
    Cx, El, Env, Ime, Key, KeyEvent, Mods, PhysicalInput, PointerButton, Runtime, WheelEvent, el,
};
use rune_core::input_scope::time;

const OP_TRAP: u32 = 0x102;
const OP_FORM: u32 = 0x104;
const NAME: &str = "Привіт 🌸 all";

struct App {
    surface: RuneBridgeSurface,
    /// Wheel events and shortcuts that the surface left to the host.
    wheels: usize,
    chords: Vec<Key>,
}

fn view(app: &App, _: &mut Cx<App>) -> El {
    let surface = app
        .surface
        .view_interactive("blood", |app: &mut App| &mut app.surface, |_| None);
    el().key("root")
        .size(400.0, 300.0)
        .on_wheel(|app: &mut App, _, _| {
            app.wheels += 1;
            true
        })
        .on_key(|app: &mut App, ev: &KeyEvent, _| {
            app.chords.push(ev.key.clone());
            true
        })
        .child(surface)
}

fn open() -> Option<Runtime<App>> {
    open_page(1)
}

fn open_page_with_init(page: u32, init: &[u8]) -> Option<Runtime<App>> {
    let path = std::env::var_os("BLOOD_BRIDGE_FIXTURE_LIB")?;
    let transport = Arc::new(DynamicTransport::load(path).expect("load the fixture"));
    let mut session =
        BridgeSession::open(transport, 300.0, 200.0, 1.0, RenderTier::VectorPod, init)
            .expect("open a session");
    session.rpc(OP_FORM, &page.to_le_bytes()).expect("page");
    let surface = RuneBridgeSurface::new(session, 1).with_input_method(true);
    let app = App {
        surface,
        wheels: 0,
        chords: Vec::new(),
    };
    let mut rt = Runtime::new(app, view, (400.0, 300.0), Env::new(true, 1.0));
    rt.hooks.on_ime = Some(|app, event, tx| app.surface.handle_ime(event, tx));
    rt.frame(0.0);
    Some(rt)
}

fn open_page(page: u32) -> Option<Runtime<App>> {
    open_page_with_init(page, &[])
}

fn node(rt: &Runtime<App>, role: A11yRole) -> A11yNode {
    let frame = rt.state.surface.frame();
    let mut nodes = frame.a11y.iter();
    *nodes
        .find(|n| n.kind() == role && n.is_clickable())
        .expect("a control")
}

fn center(rt: &Runtime<App>, role: A11yRole) -> (f32, f32) {
    let [x, y, w, h] = node(rt, role).rect;
    (x + w / 2.0, y + h / 2.0)
}

fn key_of(node: &A11yNode) -> String {
    format!("blood-a11y-{}", node.id)
}

/// The text field's value, from Blood's model.
fn name(rt: &mut Runtime<App>) -> String {
    let reply = rt.state.surface.rpc(OP_FORM, &1u32.to_le_bytes());
    String::from_utf8(reply.expect("form")[4..].to_vec()).expect("UTF-8")
}

fn click(rt: &mut Runtime<App>, role: A11yRole) {
    let (x, y) = center(rt, role);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.02);
    rt.frame(0.02);
}

fn typed(text: &str, mods: Mods) -> KeyEvent {
    let key = Key::Text(text.to_owned());
    KeyEvent { key, mods }
}

#[test]
fn assistive_technology_reads_and_uses_the_controls() {
    let Some(mut rt) = open() else { return };
    let tree = rt.accessibility_tree();
    let has = |role, label, value| {
        let mut nodes = tree.nodes.iter().map(|(_, n)| n);
        nodes.any(|n| n.role() == role && n.label() == label && n.value() == value)
    };
    assert!(has(Role::Label, Some("Plain note"), Some("Plain note")));
    assert!(has(Role::TextInput, Some("Name"), Some(NAME)));
    assert!(has(Role::Switch, Some("Loud"), None));
    let (button, field) = (node(&rt, A11yRole::Button), node(&rt, A11yRole::TextField));
    let switch = node(&rt, A11yRole::Switch);
    assert!(rt.accessibility_action(&key_of(&button), Action::Click, None));
    rt.frame(0.02);
    assert_eq!(rt.state.surface.drain_events().len(), 1, "one press");
    assert!(switch.is_checked());
    assert!(rt.accessibility_action(&key_of(&switch), Action::Click, None));
    rt.frame(0.02);
    assert!(!node(&rt, A11yRole::Switch).is_checked());
    let text = Some(ActionData::Value("Нове".into()));
    assert!(rt.accessibility_action(&key_of(&field), Action::SetValue, text));
    rt.frame(0.02);
    assert_eq!(name(&mut rt), "Нове");
}

#[test]
fn typing_and_composing_reach_the_text_field() {
    let Some(mut rt) = open() else { return };
    assert_eq!(rt.ime_area(), None, "no field has the keyboard yet");
    click(&mut rt, A11yRole::TextField);
    assert!(rt.ime_area().is_some(), "the input method is on");
    rt.key(typed("!", Mods::default()));
    // Option on macOS and AltGr elsewhere type characters.
    let alt = Mods {
        alt: true,
        ctrl: !cfg!(target_os = "macos"),
        ..Mods::default()
    };
    rt.key(typed("å", alt));
    rt.frame(0.02);
    assert_eq!(name(&mut rt), format!("{NAME}!å"));

    let caret = |rt: &Runtime<App>| {
        let tree = rt.accessibility_tree();
        let mut nodes = tree.nodes.iter().map(|(_, n)| n);
        let field = nodes
            .find(|n| n.role() == Role::TextInput)
            .expect("a field");
        field
            .text_selection()
            .expect("a caret")
            .focus
            .character_index
    };
    let end = caret(&rt);
    rt.key(KeyEvent {
        key: Key::Left,
        mods: Mods::default(),
    });
    rt.frame(0.02);
    assert_eq!(caret(&rt), end - 1, "screen readers follow the caret");
    rt.key(KeyEvent {
        key: Key::End,
        mods: Mods::default(),
    });
    rt.frame(0.02);

    rt.ime(Ime::Preedit("に".into(), None, Vec::new()));
    rt.frame(0.02);
    assert_eq!(name(&mut rt), format!("{NAME}!å"), "not text yet");
    rt.ime(Ime::Commit("日本".into()));
    rt.frame(0.02);
    assert_eq!(name(&mut rt), format!("{NAME}!å日本"));
    // Convert the first word again, as the input method asks.
    rt.ime(Ime::Select(0.."Привіт".len()));
    rt.ime(Ime::Commit("Hi".into()));
    rt.frame(0.02);
    assert_eq!(name(&mut rt), "Hi 🌸 all!å日本");

    rt.update(|_, tx| tx.blur());
    rt.frame(0.02);
    rt.frame(0.02);
    assert_eq!(rt.ime_area(), None, "the input method is off again");
}

#[test]
fn only_a_finished_left_click_presses() {
    let Some(mut rt) = open() else { return };
    let (x, y) = center(&rt, A11yRole::Button);
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    rt.frame(0.02);
    rt.button_down(x, y, PointerButton::Middle);
    rt.button_up(x, y, PointerButton::Middle);
    rt.frame(0.02);
    let other_buttons = rt.state.surface.drain_events().len();
    assert_eq!(other_buttons, 0, "a right and a middle click");
    rt.pointer_down(x, y);
    rt.frame(0.02);
    rt.cancel_pointer();
    rt.frame(0.02);
    assert_eq!(
        rt.state.surface.drain_events().len(),
        0,
        "a taken-over press"
    );
    rt.pointer_down(x, y);
    rt.frame(0.02);
    rt.window_focus(false);
    rt.frame(0.02);
    rt.pointer_up(x, y);
    rt.frame(0.02);
    let after_blur = rt.state.surface.drain_events().len();
    rt.window_focus(true);
    click(&mut rt, A11yRole::Button);
    assert_eq!(rt.state.surface.drain_events().len(), 1);
    assert_eq!(after_blur, 0, "the window lost the keyboard");
}

#[test]
fn hover_ends_when_the_pointer_leaves() {
    let Some(mut rt) = open() else { return };
    let idle = rt.state.surface.cursor();
    let (x, y) = center(&rt, A11yRole::Button);
    rt.pointer_move(x, y);
    rt.frame(0.02);
    assert_ne!(rt.state.surface.cursor(), idle);
    rt.pointer_move(390.0, 290.0);
    rt.frame(0.02);
    assert_eq!(rt.state.surface.cursor(), idle);
}

#[test]
fn the_host_gets_what_blood_does_not_use() {
    let Some(mut rt) = open_page(2) else { return };
    let row = rt.state.surface.frame().slots[0].rect;
    let (x, y) = (row[0] + 5.0, row[1] + 5.0);
    rt.pointer_move(x, y);
    let mut wheel = |dy| {
        rt.wheel_event(WheelEvent::new(0.0, dy).at(x, y));
        // Rune keeps one gesture with whoever took its start.
        rt.frame(1.0);
        rt.state.wheels
    };
    assert_eq!(wheel(-20.0), 0, "Blood's list moves");
    assert_eq!(wheel(-900.0), 0, "to its end");
    assert_eq!(wheel(-20.0), 1, "then the page");

    let Some(mut rt) = open() else { return };
    click(&mut rt, A11yRole::TextField);
    let mods = Mods {
        cmd: true,
        ..Mods::default()
    };
    for letter in ['n', 'a'] {
        let key = Key::Command(letter);
        rt.key(KeyEvent { key, mods });
    }
    rt.frame(0.02);
    assert_eq!(rt.state.chords, [Key::Command('n')], "Blood selects all");
}

#[test]
fn notched_wheel_scroll_eases_and_hands_off_at_end() {
    let Some(mut rt) = open_page_with_init(2, &[0, 0, 0, 0, 0, 1]) else {
        return;
    };
    let row = rt.state.surface.frame().slots[0].rect;
    let (x, y) = (row[0] + 5.0, row[1] + 5.0);
    rt.pointer_move(x, y);
    let mut wheel = |dy| {
        rt.wheel_event(WheelEvent::new(0.0, dy).notch(true).at(x, y));
        rt.frame(0.02);
        (rt.state.wheels, rt.state.surface.wakeup())
    };
    let (wheels, wake) = wheel(-40.0);
    assert_eq!(wheels, 0, "Blood eases the discrete notch");
    assert_eq!(wake, blood_bridge_rune::Wakeup::Now);
    let (wheels, _) = wheel(-900.0);
    assert_eq!(wheels, 0, "Blood eases to its end");
    let (wheels, _) = wheel(-40.0);
    assert_eq!(wheels, 1, "then hands off to the page immediately");
}

/// The surface between two controls of the host.
fn form(app: &App, _: &mut Cx<App>) -> El {
    let surface = app
        .surface
        .view_interactive("blood", |app: &mut App| &mut app.surface, |_| None);
    let control = |key: &str| {
        el().key(key.to_owned())
            .size(100.0, 20.0)
            .focusable(true)
            .on_press(|app: &mut App| app.wheels += 1)
    };
    rune::col()
        .key("root")
        .size(400.0, 300.0)
        .child(control("before"))
        .child(surface)
        .child(control("after"))
}

fn open_form(page: u32) -> Option<Runtime<App>> {
    let app = open_page(page)?.state;
    let mut rt = Runtime::new(app, form, (400.0, 300.0), Env::new(true, 1.0));
    rt.frame(0.0);
    Some(rt)
}

/// Where the keyboard is after `count` presses of Tab: a control of the host, or one in Blood.
fn tab_through(rt: &mut Runtime<App>, shift: bool, count: usize) -> Vec<String> {
    let mut path = Vec::new();
    for _ in 0..count {
        let mods = Mods {
            shift,
            ..Mods::default()
        };
        // A window tells Rune about the held keys apart from the key.
        rt.physical_with_fallback(PhysicalInput::Modifiers(mods), None);
        let tab = KeyEvent {
            key: Key::Tab,
            mods,
        };
        {
            // A window also says when the key came.
            let _time = time::scope(Some(rune::time::Instant::now()));
            rt.key(tab.clone());
        }
        for _ in 0..3 {
            rt.frame(0.02);
        }
        rt.key_up(tab);
        rt.frame(0.02);
        let at = rt.presented_focus_key().unwrap_or_default().to_owned();
        path.push(if at.ends_with("blood") {
            let frame = rt.state.surface.frame();
            let id = frame.header.focus_id;
            let node = frame.a11y.iter().find(|n| n.id == id);
            node.map_or("nothing".to_owned(), |n| format!("{:?}", n.kind()))
        } else {
            at.rsplit('/').next().unwrap_or_default().to_owned()
        });
    }
    path
}

#[test]
fn tab_goes_through_blood_and_back_to_the_host() {
    let Some(mut rt) = open_form(1) else { return };
    let there = tab_through(&mut rt, false, 6);
    let path = ["before", "Button", "TextField", "Switch", "after", "before"];
    assert_eq!(there, path);
    let back = tab_through(&mut rt, true, 5);
    assert_eq!(back, ["after", "Switch", "TextField", "Button", "before"]);
}

#[test]
fn focus_the_host_hands_back_stays_where_it_was() {
    let Some(mut rt) = open_form(1) else { return };
    assert_eq!(tab_through(&mut rt, false, 3)[2], "TextField");
    let field = rt.state.surface.frame().header.focus_id;
    for key in ["before", "blood"] {
        rt.update(|_, tx| tx.focus(key, true));
        for _ in 0..3 {
            rt.frame(0.02);
        }
    }
    assert_eq!(rt.state.surface.frame().header.focus_id, field);
}

#[test]
fn tab_stays_in_a_dialog() {
    let Some(mut rt) = open_form(4) else { return };
    let path = tab_through(&mut rt, false, 5);
    assert_eq!(path[0], "before");
    // Blood also stops at what lies behind the dialog.
    assert_eq!(path[1..], ["nothing", "Button", "nothing", "Button"]);
}

#[test]
fn a_press_in_the_host_closes_a_popup() {
    for (page, closes) in [(3, true), (4, false)] {
        let Some(mut rt) = open_form(page) else {
            return;
        };
        assert!(rt.state.surface.frame().has_overlay());
        rt.pointer_down(10.0, 10.0);
        rt.pointer_up(10.0, 10.0);
        rt.frame(0.02);
        assert_eq!(rt.state.surface.frame().has_overlay(), !closes);
        assert_eq!(rt.state.wheels, 1, "the host gets it too");
    }
}

#[test]
fn tab_starts_anew_after_a_click_in_the_host() {
    let Some(mut rt) = open_form(1) else { return };
    let (x, y) = center(&rt, A11yRole::TextField);
    // The surface is below a control of the host.
    for (x, y) in [(x, y + 20.0), (10.0, 10.0)] {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..3 {
            rt.frame(0.02);
        }
    }
    assert_eq!(rt.state.wheels, 1, "the host was pressed");
    assert_ne!(rt.state.surface.frame().header.focus_id, 0);
    assert_eq!(tab_through(&mut rt, false, 2), ["Button", "TextField"]);
}

#[test]
fn tab_goes_round_when_the_surface_is_the_only_stop() {
    let Some(rt) = open() else { return };
    let mut rt = Runtime::new(rt.state, view, (400.0, 300.0), Env::new(true, 1.0));
    rt.frame(0.0);
    let there = tab_through(&mut rt, false, 5);
    let path = ["Button", "TextField", "Switch", "Button", "TextField"];
    assert_eq!(there, path);
    let back = tab_through(&mut rt, true, 3);
    assert_eq!(back, ["Button", "Switch", "TextField"]);
}

#[test]
fn a_lost_module_leaves_tab_to_the_host() {
    let Some(mut rt) = open_form(1) else { return };
    assert_eq!(tab_through(&mut rt, false, 2)[1], "Button");
    let trapped = rt.state.surface.rpc(OP_TRAP, &1u32.to_le_bytes());
    assert!(trapped.is_err() && rt.state.surface.session().is_lost());
    assert_eq!(tab_through(&mut rt, false, 2), ["after", "before"]);
}

#[test]
fn a_control_of_the_host_inside_the_surface_keeps_its_keys() {
    fn page(app: &App, _: &mut Cx<App>) -> El {
        fn surface(app: &mut App) -> &mut RuneBridgeSurface {
            &mut app.surface
        }
        let surface = app.surface.view_interactive("blood", surface, |_| {
            let row = el().key("inside").size(40.0, 20.0).focusable(true);
            Some(row.on_press(|app: &mut App| app.wheels += 1))
        });
        let after = el().key("after").size(10.0, 10.0).focusable(true);
        let root = rune::col().key("root").size(400.0, 300.0).child(surface);
        root.child(after.on_press(|_: &mut App| {}))
    }
    let Some(rt) = open_page(2) else { return };
    let mut rt = Runtime::new(rt.state, page, (400.0, 300.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.update(|_, tx| tx.focus("inside", true));
    for _ in 0..3 {
        rt.frame(0.02);
    }
    rt.key(typed(" ", Mods::default()));
    rt.frame(0.02);
    rt.key_up(typed(" ", Mods::default()));
    rt.frame(0.02);
    assert_eq!(rt.state.wheels, 1, "Space presses it");
}
