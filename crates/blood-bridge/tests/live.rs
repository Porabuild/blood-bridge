//! `BridgeSession` against the real `blood/bindgen_fixture` module. Build it, then run:
//!
//! ```text
//! blood build bindgen_fixture --emit cdylib --rt-prefix blood_bridge --release -o libfixture.so
//! BLOOD_BRIDGE_FIXTURE_LIB=$PWD/libfixture.so cargo test -p blood-bridge --test live
//! ```
//!
//! Without the variable every test passes without checking anything.

#[path = "../../../blood/bindgen_fixture/protocol_gen.rs"]
#[expect(
    dead_code,
    non_camel_case_types,
    unused_imports,
    reason = "tests use only part of the generated surface, and one enum has lowercase variants"
)]
mod protocol;

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use blood_bridge::{
    A11yAction, A11yRole, BloodInput, BridgeError, BridgeSession, HotReload, NodeId, RenderTier,
    WidgetTree, check_schema,
};
use protocol::{LoadRowsRequest, ModuleEvent, PingRequest, RpcClient, SetFilterRequest};

const OP_COUNT_STEPS: u32 = 0x100;
const OP_FILL: u32 = 0x101;
const OP_TRAP: u32 = 0x102;
const OP_FLOOD: u32 = 0x103;

fn library() -> Option<PathBuf> {
    let path = std::env::var_os("BLOOD_BRIDGE_FIXTURE_LIB")?;
    Some(PathBuf::from(path))
}

fn open(tier: RenderTier, scale: f32) -> Option<BridgeSession> {
    let transport = protocol::load(library()?).expect("load the fixture");
    Some(BridgeSession::open(transport, 200.0, 100.0, scale, tier, &[]).expect("open a session"))
}

fn port(session: &mut BridgeSession) -> u16 {
    let reply = RpcClient::new(session).ping(&PingRequest {});
    reply.expect("ping").limits.port
}

#[test]
fn a_reply_of_any_size_arrives_and_the_operation_runs_once() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    for size in [0u32, 65_536, 65_537, 3_000_000] {
        let reply = session.rpc(OP_FILL, &size.to_le_bytes()).expect("fill");
        assert_eq!(reply.len(), size as usize);
        assert!(
            reply
                .iter()
                .enumerate()
                .all(|(i, b)| usize::from(*b) == i % 251)
        );
    }
}

#[test]
fn failures_name_their_cause_and_leave_the_session_usable() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    assert_eq!(
        session.rpc(0xdead, &[]),
        Err(BridgeError::UnknownOp { op: 0xdead })
    );
    let op = protocol::RPC_SET_FILTER;
    assert_eq!(session.rpc(op, &[9]), Err(BridgeError::BadRequest { op }));
    assert_eq!(
        session.expect_schema(1),
        Err(BridgeError::SchemaMismatch {
            expected: 1,
            found: protocol::SCHEMA_FINGERPRINT
        })
    );
    let request = SetFilterRequest {
        query: "abc".to_owned(),
        limit: Some(7),
    };
    let reply = RpcClient::new(&mut session)
        .set_filter(&request)
        .expect("set_filter");
    assert_eq!((reply.total, reply.matched), (7, 3));
}

#[test]
fn a_trap_loses_one_session_and_restart_brings_it_back() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    let mut other = open(RenderTier::VectorPod, 1.0).expect("second session");
    let trapped = session.rpc(OP_TRAP, &1u32.to_le_bytes());
    assert!(
        matches!(trapped, Err(BridgeError::BloodTrap { .. })),
        "{trapped:?}"
    );
    assert!(session.is_lost());
    assert!(matches!(
        session.rpc(OP_COUNT_STEPS, &[]),
        Err(BridgeError::SessionLost { .. })
    ));
    assert_eq!(port(&mut other), 0);

    let mut init = vec![1u8];
    init.extend(42u32.to_le_bytes());
    session.restart(&init).expect("restart");
    assert!(!session.is_lost());
    assert_eq!(port(&mut session), 42);
}

#[test]
fn many_events_arrive_and_dropped_ones_are_counted() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    session
        .rpc(OP_FLOOD, &5_000u32.to_le_bytes())
        .expect("flood");
    let events = session.drain_events();
    assert_eq!(events.len(), 5_000);
    assert!(matches!(
        ModuleEvent::decode(&events[4_999]),
        Some(ModuleEvent::RowActivated {
            action_id: 4_999,
            ..
        })
    ));
    assert_eq!(session.dropped_events(), 0);

    session
        .rpc(OP_FLOOD, &70_000u32.to_le_bytes())
        .expect("flood");
    let kept = session.drain_events().len();
    assert_eq!(kept + session.dropped_events() as usize, 70_000);
    assert_eq!(kept, 65_536);
}

#[test]
fn background_calls_run_beside_the_session() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    let (tx, rx) = mpsc::channel();
    let request = LoadRowsRequest { count: 2_000 };
    let mut call = RpcClient::new(&mut session)
        .start_load_rows(&request, move || tx.send(()).expect("test is waiting"))
        .expect("start");
    // The session stays usable while the worker runs.
    assert_eq!(port(&mut session), 0);
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the worker ends");
    assert!(call.is_finished());
    let reply = RpcClient::new(&mut session)
        .finish_load_rows(call)
        .expect("finish");
    assert_eq!(reply.rows.len(), 2_000);
    assert_eq!(reply.rows[1_999], "row 1999");
    let events = session.drain_events();
    assert_eq!(events.len(), 1, "`apply_load_rows` runs once");
    assert_eq!(events[0].action_id, 2_000);
}

#[test]
fn hot_reload_picks_up_a_rebuilt_library() {
    let Some(built) = library() else { return };
    let dir = std::env::temp_dir().join(format!("blood-bridge-reload-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(built.file_name().expect("file name"));
    std::fs::copy(&built, &path).expect("copy the library");

    let (mut reload, transport) = HotReload::load(&path).expect("load");
    check_schema(&*transport, protocol::SCHEMA_FINGERPRINT).expect("same schema");
    let mut session = BridgeSession::open(transport, 200.0, 100.0, 1.0, RenderTier::VectorPod, &[])
        .expect("open");
    assert!(reload.poll().is_none());
    assert!(path.exists(), "the build output is not touched");

    // Windows refuses this write when the library itself is mapped.
    std::fs::write(&path, b"half a library").expect("overwrite");
    assert!(reload.poll().is_none(), "one look is not enough");
    assert!(reload.poll().expect("changed").is_err());
    assert_eq!(port(&mut session), 0, "the old module keeps running");

    std::fs::copy(&built, &path).expect("rebuild");
    assert!(reload.poll().is_none());
    let next = reload.poll().expect("changed").expect("loads");
    let mut init = vec![1u8];
    init.extend(7u32.to_le_bytes());
    session.reload(next, &init).expect("reload");
    assert_eq!(port(&mut session), 7);
    assert!(reload.poll().is_none());
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Some build tools and stores keep their output read-only.
#[cfg(unix)]
#[test]
fn hot_reload_loads_a_read_only_library() {
    use std::os::unix::fs::PermissionsExt;
    let Some(built) = library() else { return };
    let name = format!("blood-bridge-read-only-{}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(built.file_name().expect("file name"));
    std::fs::copy(&built, &path).expect("copy the library");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    assert!(HotReload::load(&path).is_ok());
    let left = std::fs::read_dir(&dir).expect("temp dir").count();
    assert_eq!(left, 1, "only the library itself");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_programs_can_watch_the_same_library() {
    let Some(built) = library() else { return };
    let load = |_| {
        let built = built.clone();
        std::thread::spawn(move || (0..5).all(|_| HotReload::load(&built).is_ok()))
    };
    let threads: Vec<_> = (0..2).map(load).collect();
    for thread in threads {
        assert!(thread.join().expect("load"), "a load failed");
    }
}

#[test]
fn a_session_in_a_thread_local_ends_with_its_thread() {
    use std::cell::RefCell;
    thread_local!(static SESSION: RefCell<Option<BridgeSession>> = const { RefCell::new(None) });
    let thread = std::thread::spawn(|| {
        SESSION.with(|s| *s.borrow_mut() = open(RenderTier::VectorPod, 1.0));
    });
    thread.join().expect("no panic in the destructor");
}

#[test]
fn restart_keeps_the_theme_over_the_payload() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    let dark = [1u8, 5, 0, 0, 0];
    session.restart(&dark).expect("restart");
    assert!(!session.header().is_dark(), "it was light");
    let tier = RenderTier::VectorPod;
    session.configure(true, 1.0, tier, &[]).expect("dark");
    session.restart(&[]).expect("restart");
    assert!(session.header().is_dark());
}

#[test]
fn a_minimized_surface_comes_back() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    let quads = session.frame().quads.len();
    let (width, height) = (0.0, 0.0);
    let input = BloodInput::Resize { width, height };
    session.step(5_000_000, &input).expect("minimize");
    session.resize(200.0, 100.0).expect("restore");
    assert_eq!(session.frame().quads.len(), quads);
}

#[test]
fn two_modules_run_side_by_side() {
    let Some(built) = library() else { return };
    let dir = std::env::temp_dir().join(format!("blood-bridge-two-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let mut sessions = Vec::new();
    for seed in 1u32..4 {
        let path = dir.join(format!("{seed}{}", std::env::consts::DLL_SUFFIX));
        std::fs::copy(&built, &path).expect("copy the library");
        let transport = protocol::load(&path).expect("load");
        let mut init = vec![0u8];
        init.extend(seed.to_le_bytes());
        for tier in [RenderTier::VectorPod, RenderTier::GpuPixels] {
            let transport = transport.clone();
            let session = BridgeSession::open(transport, 200.0, 100.0, 1.0, tier, &init);
            sessions.push((seed, session.expect("open")));
        }
    }
    for (seed, session) in &mut sessions {
        assert_eq!(u32::from(port(session)), *seed);
    }
    drop(sessions);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The system prints a warning for every Objective-C class that two loaded libraries share.
#[cfg(target_os = "macos")]
#[test]
fn libraries_do_not_share_classes() {
    if library().is_none() {
        return;
    }
    for test in [
        "hot_reload_picks_up_a_rebuilt_library",
        "two_modules_run_side_by_side",
    ] {
        let out = std::process::Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", test, "--nocapture"])
            .output()
            .expect("run it again");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}");
        assert!(!said.contains("is implemented in both"), "{said}");
    }
}

#[test]
fn accessibility_actions_reach_the_button() {
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    let frame = session.frame();
    let button = frame.a11y.iter().find(|n| n.kind() == A11yRole::Button);
    let id = button.expect("the button is a node").id;
    let action = A11yAction::Press;
    let events = session
        .step(5_000_000, &BloodInput::Accessibility { action, id })
        .expect("press");
    let events = [events, session.drain_events()].concat();
    assert_eq!(events.len(), 1, "one tap: {events:?}");
}

/// Mean brightness of the pixels in the logical rectangle `[x, y, w, h]`.
fn brightness(px: &blood_bridge::PixelFrame, scale: f32, rect: [f32; 4]) -> f32 {
    let at = |v: f32| (v * scale).round() as usize;
    let (mut sum, mut n) = (0u64, 0u64);
    for y in at(rect[1])..at(rect[1] + rect[3]) {
        for x in at(rect[0])..at(rect[0] + rect[2]) {
            let i = (y * px.width as usize + x) * 4;
            sum += px.bytes[i..i + 3]
                .iter()
                .map(|b| u64::from(*b))
                .sum::<u64>();
            n += 3;
        }
    }
    sum as f32 / n as f32
}

#[test]
fn gpu_frames_have_the_exact_scale_and_agree_with_the_layout() {
    for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0, 3.0, 4.0] {
        let Some(mut session) = open(RenderTier::GpuPixels, scale) else {
            return;
        };
        let mut tree = WidgetTree::new();
        tree.native_slot(NodeId::ROOT, 1, 10.0, 10.0);
        tree.commit(&mut session).expect("commit");
        let frame = session.frame();
        assert_eq!(frame.slots.len(), 1);
        let Some(px) = session.pixels() else {
            eprintln!("no GPU adapter: checked only the fallback");
            assert!(!frame.quads.is_empty(), "the plain planes take over");
            continue;
        };
        assert_eq!(
            (px.width as f32, px.height as f32),
            ((200.0 * scale).round(), (100.0 * scale).round()),
            "at {scale}x"
        );
        // Uncovered pixels clear to transparent (0) on macOS Metal and to the Light-theme
        // surface color (236) on Windows D3D12 / Linux wgpu (Blood 0.0.26+ #5253), while the
        // Light-theme button interior is pure white (255).
        let background = brightness(&px, scale, [190.0, 90.0, 4.0, 4.0]);
        assert!(
            background <= 1.0 || (background - 236.0).abs() <= 2.0,
            "unexpected uncovered background {background} at {scale}x"
        );
        let [x, y, w, h] = frame.quads[0].rect;
        let mid = y + h / 2.0 - 1.0;
        for (at, inside) in [
            ([x + 2.0, mid, 2.0, 2.0], true),
            ([x + w - 4.0, mid, 2.0, 2.0], true),
            ([x + w + 2.0, mid, 2.0, 2.0], false),
            ([x + w / 2.0, y + h + 2.0, 2.0, 2.0], false),
        ] {
            let mean = brightness(&px, scale, at);
            if inside {
                assert!(
                    mean >= 250.0 && mean > background + 12.0,
                    "expected white button fill inside {at:?} at {scale}x, got {mean} (bg {background})"
                );
            } else {
                assert!(
                    (mean - background).abs() <= 2.0,
                    "expected uncovered background {background} outside {at:?} at {scale}x, got {mean}"
                );
            }
        }
    }
}

#[test]
fn a_click_moves_the_reported_caret() {
    const OP_FORM: u32 = 0x104;
    let Some(mut session) = open(RenderTier::VectorPod, 1.0) else {
        return;
    };
    session.rpc(OP_FORM, &1u32.to_le_bytes()).expect("form");
    let frame = session.frame();
    let field = frame.a11y.iter().find(|n| n.kind() == A11yRole::TextField);
    let [x, y, w, h] = field.expect("a text field").rect;
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    let (button, mods) = (0, 0);
    let down = BloodInput::PointerDown { x, y, button, mods };
    let up = BloodInput::PointerUp { x, y, button, mods };
    session.step(1_000_000_000, &down).expect("press");
    session.step(1_010_000_000, &up).expect("release");
    let ime = session.ime_state();
    let frame = session.frame();
    let text = frame.focused_text().expect("the field has the keyboard");
    let id = session.header().focus_id;
    let before = &text[..ime.selection_caret as usize];
    assert_ne!(before, "", "the click was past the text");
    assert_eq!(ime.selection_anchor, ime.selection_caret);
    assert_eq!(before.encode_utf16().count(), ime.sel_start as usize);

    // Empty text deletes what it replaces.
    session
        .commit_text(1_020_000_000, 0, ime.selection_caret, "")
        .expect("cut");
    let rest = &text[ime.selection_caret as usize..];
    assert_eq!(session.frame().focused_text(), Some(rest));
    assert!(
        session
            .set_field_text(1_030_000_000, id, "")
            .expect("clear")
    );
    assert_eq!(session.frame().focused_text(), Some(""));
}
