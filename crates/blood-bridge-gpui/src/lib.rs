//! Generic GPUI `0.3.0` adapter for [`blood_bridge`].
//!
//! Renders any Blood [`BridgeSession`] inside GPUI with:
//! - **Tier 1 (`RenderTier::GpuPixels`)**: Cross-platform `BGRA8`
//!   [`gpui::RenderImage`] painted in O(1) via `Window::paint_image` with
//!   explicit `Window::drop_image` / `cx.on_release` cleanup (zero sprite-atlas leaks).
//! - **Tier 2 (`RenderTier::VectorPod`)**: Native GPU vector painting
//!   (`Window::paint_quad`, `Window::paint_path`, `text_system().shape_line`,
//!   `Window::with_content_mask`), Windows DirectWrite `wght=500` variable-axis
//!   parity via in-memory `SegUIVar.ttf` instancing (`App::text_system().add_fonts`),
//!   window-root overlay escape via [`gpui::deferred`] with interactive overlay
//!   hit forwarding, and true intrinsic Blood sizing via
//!   `Window::request_keyed_measured_layout`.
//! - **`HostVTable` parity**: UTF-16-safe [`gpui::EntityInputHandler`] native
//!   OS IME, `Window::set_cursor_style`, monotonic `web_time::Instant` +
//!   `Window::on_next_frame` animation stepping (`Wakeup::Idle` = 0% idle CPU),
//!   window-level `DispatchPhase::Capture` pointer capture, clipboard sync, and
//!   host-owned `NativeSlot` mounting.
//! - **Accessibility**: Blood's whole tree as AccessKit nodes, with focus, press, and
//!   set-value actions. It costs nothing until assistive technology connects.

mod a11y;
mod composition;
mod windows_font;

pub use blood_bridge as bridge;
pub use blood_bridge::{
    BloodInput, BridgeEvent, BridgeSession, CursorKind, EditOp, Frame, ImeState, NativeSlotRect,
    PixelFrame, RenderTier, Wakeup,
};

#[cfg(target_os = "windows")]
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::f32::consts::PI;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use composition::{Composition, Field};

use blood_bridge::abi::{STROKE_ARC, STROKE_LINE, STROKE_QUAD};
use blood_bridge::{ClipRect, Quad, Stroke, TextRun, Tri, keys, linear_premul_to_srgb_blend};
use gpui::{
    AnyElement, App, AvailableSpace, Background, BorderStyle, Bounds, BoxShadow, ClipboardItem,
    ContentMask, Context, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId,
    ElementInputHandler, EntityInputHandler, FillOptions, FillRule, FocusHandle, Focusable, Font,
    FontFeatures, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    IntoElement, KeyDownEvent, Keystroke, LayoutId, LineCap, LineJoin, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Path, PathBuilder, PathStyle, Pixels, Point,
    Render, RenderImage, Rgba, ScrollDelta, ScrollEvent, Size, StrokeOptions, Style, TextAlign,
    TextRun as GpuiRun, TouchPhase, UTF16Selection, Window, bounds, canvas, deferred, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use image::{Frame as ImageFrame, RgbaImage};
use smallvec::smallvec;
use web_time::Instant;

/// The buttons Blood knows.
const BUTTONS: [MouseButton; 3] = [MouseButton::Left, MouseButton::Right, MouseButton::Middle];

static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(1);

/// Convert [`CursorKind`] into GPUI's [`CursorStyle`].
#[must_use]
pub const fn blood_cursor_to_gpui(cursor: CursorKind) -> CursorStyle {
    match cursor {
        CursorKind::Default => CursorStyle::Arrow,
        CursorKind::Pointer => CursorStyle::PointingHand,
        CursorKind::Text => CursorStyle::IBeam,
        CursorKind::ResizeEW => CursorStyle::ResizeLeftRight,
        CursorKind::ResizeNS => CursorStyle::ResizeUpDown,
    }
}

/// Convert GPUI [`Modifiers`] into Blood's `keys::MOD_*` bitmask (`ui.engine.mac_mods`).
///
/// On non-macOS platforms Blood's native hosts map physical `Ctrl` exclusively to
/// `MOD_SUPER` (`ui.Mods.cmd = true, ctrl = false`) and `Win`/`Super` to `MOD_CTRL`,
/// because Blood's `ui.edit_key` requires `mods.cmd && !mods.ctrl`.
#[must_use]
pub const fn gpui_mods_to_blood(mods: Modifiers) -> u32 {
    let mut out = 0u32;
    if mods.shift {
        out |= keys::MOD_SHIFT;
    }
    if mods.alt {
        out |= keys::MOD_ALT;
    }
    #[cfg(target_os = "macos")]
    {
        if mods.control {
            out |= keys::MOD_CTRL;
        }
        if mods.platform {
            out |= keys::MOD_SUPER;
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if mods.control {
            out |= keys::MOD_SUPER;
        }
        if mods.platform {
            out |= keys::MOD_CTRL;
        }
    }
    out
}

/// Whether a GPUI [`KeyDownEvent`] represents printable text input (no shortcut
/// modifiers, not a navigation/editing control key) that GPUI will also deliver
/// via [`EntityInputHandler::replace_text_in_range`]. Option (macOS) and AltGr, which
/// arrives as Ctrl+Alt elsewhere, type characters too.
#[must_use]
pub fn is_gpui_printable_key(ev: &KeyDownEvent) -> bool {
    let mods = ev.keystroke.modifiers;
    let types_text = if cfg!(target_os = "macos") {
        mods.alt && !mods.control
    } else {
        // Without a character this is a shortcut.
        mods.alt && mods.control && ev.keystroke.key_char.is_some()
    };
    if mods.platform || ((mods.control || mods.alt) && !types_text) {
        return false;
    }
    let key = ev.keystroke.key.as_str();
    if matches!(
        key,
        "tab"
            | "enter"
            | "return"
            | "escape"
            | "backspace"
            | "delete"
            | "insert"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "menu"
            | "contextmenu"
    ) {
        return false;
    }
    if let Some(rest) = key.strip_prefix('f')
        && rest.parse::<u32>().is_ok_and(|n| (1..=12).contains(&n))
    {
        return false;
    }
    key == "space"
        || ev
            .keystroke
            .key_char
            .as_deref()
            .is_some_and(|s| !s.is_empty() && s.chars().all(|c| !c.is_control()))
        || key.chars().count() == 1
}

fn gpui_button_to_blood(button: MouseButton) -> u32 {
    match button {
        MouseButton::Right => keys::BUTTON_RIGHT,
        MouseButton::Middle => keys::BUTTON_MIDDLE,
        _ => keys::BUTTON_LEFT,
    }
}

/// Convert a GPUI [`ScrollEvent`] into Blood `0.0.30`'s `(dx, dy, mods)` scroll tuple,
/// scaling line steps to Blood's native per-line point sizes and packing `keys::WHEEL_*` flags.
#[must_use]
pub fn gpui_scroll_to_blood(ev: &ScrollEvent) -> (f32, f32, u32) {
    const LINE_STEP_PT: f32 = if cfg!(target_os = "windows") {
        100.0 / 3.0
    } else {
        40.0
    };
    let base = gpui_mods_to_blood(ev.modifiers);
    match ev.delta {
        ScrollDelta::Pixels(p) => {
            let phase = match ev.touch_phase {
                TouchPhase::Started => keys::WHEEL_PHASE_BEGAN,
                TouchPhase::Moved => keys::WHEEL_PHASE_CHANGED,
                TouchPhase::Ended => keys::WHEEL_PHASE_ENDED,
                TouchPhase::Cancelled => keys::WHEEL_PHASE_CANCELLED,
            };
            (
                f32::from(p.x),
                f32::from(p.y),
                keys::pack_wheel_mods(base, phase, keys::WHEEL_PHASE_NONE, true, false, false),
            )
        }
        ScrollDelta::Lines(p) => (
            p.x * LINE_STEP_PT,
            p.y * LINE_STEP_PT,
            keys::pack_wheel_mods(
                base,
                keys::WHEEL_PHASE_NONE,
                keys::WHEEL_PHASE_NONE,
                false,
                true,
                false,
            ),
        ),
    }
}

/// Whether the host may want this key too: a shortcut other than those that edit text.
fn is_host_chord(ev: &KeyDownEvent) -> bool {
    let mods = ev.keystroke.modifiers;
    let mut key = ev.keystroke.key.chars();
    let letter = key.next().filter(|_| key.next().is_none());
    (mods.platform || mods.control) && letter.is_some_and(|c| !keys::edits_text(c))
}

/// Whether the key is Tab (`Some(false)`) or Shift+Tab (`Some(true)`), which move the focus.
fn tab_direction(key: &Keystroke) -> Option<bool> {
    let mods = key.modifiers;
    let plain = !(mods.control || mods.alt || mods.platform);
    (key.key == "tab" && plain).then_some(mods.shift)
}

/// Translate a GPUI [`KeyDownEvent`] into a Blood `(key_code, mods)` pair.
#[must_use]
pub fn gpui_key_to_blood(ev: &KeyDownEvent) -> Option<(u32, u32)> {
    let key = ev.keystroke.key.as_str();
    let mods = ev.keystroke.modifiers;
    let code = match key {
        "tab" => keys::KEY_TAB,
        "enter" | "return" => keys::KEY_ENTER,
        "escape" => keys::KEY_ESCAPE,
        "space" => keys::KEY_SPACE,
        "backspace" => keys::KEY_BACKSPACE,
        "delete" => keys::KEY_DELETE,
        "insert" => keys::KEY_INSERT,
        "left" => keys::KEY_LEFT,
        "right" => keys::KEY_RIGHT,
        "up" => keys::KEY_UP,
        "down" => keys::KEY_DOWN,
        "home" => keys::KEY_HOME,
        "end" => keys::KEY_END,
        "pageup" => keys::KEY_PAGE_UP,
        "pagedown" => keys::KEY_PAGE_DOWN,
        "menu" | "contextmenu" => keys::KEY_MENU,
        _ => {
            if let Some(rest) = key.strip_prefix('f')
                && let Ok(n) = rest.parse::<u32>()
                && (1..=12).contains(&n)
            {
                return Some((keys::KEY_F1 + (n - 1), gpui_mods_to_blood(mods)));
            }
            let has_shortcut = mods.control || mods.platform || mods.alt;
            if has_shortcut && key.chars().count() == 1 {
                key.chars().next()? as u32
            } else if let Some(ch) = ev
                .keystroke
                .key_char
                .as_deref()
                .and_then(|s| s.chars().next())
                .filter(|c| !c.is_control())
            {
                ch as u32
            } else if key.chars().count() == 1 {
                key.chars().next()? as u32
            } else {
                return None;
            }
        }
    };
    Some((code, gpui_mods_to_blood(mods)))
}

/// Convert a UTF-16 code unit offset into a valid UTF-8 byte boundary in `text`.
#[must_use]
pub fn utf16_to_utf8_offset(text: &str, utf16_off: usize) -> usize {
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos >= utf16_off {
            return byte_idx;
        }
        u16_pos += ch.len_utf16();
    }
    text.len()
}

/// Convert a UTF-8 byte offset (clamped to char boundary) into UTF-16 code units in `text`.
#[must_use]
pub fn utf8_to_utf16_offset(text: &str, byte_off: usize) -> usize {
    let clamped = byte_off.min(text.len());
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if byte_idx >= clamped {
            break;
        }
        u16_pos += ch.len_utf16();
    }
    u16_pos
}

/// Build a GPUI [`RenderImage`] directly from Blood's native `BGRA8` [`PixelFrame`].
#[must_use]
pub fn pixel_frame_to_render_image(px: &PixelFrame) -> Option<Arc<RenderImage>> {
    if px.width == 0 || px.height == 0 {
        return None;
    }
    let bgra = px.to_bgra8();
    let img = RgbaImage::from_raw(px.width, px.height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec![ImageFrame::new(img)])))
}

/// Type alias for a host-provided GPUI `NativeSlot` child builder.
pub type SlotBuilder =
    Arc<dyn Fn(&NativeSlotRect, &mut Window, &mut App) -> Option<AnyElement> + Send + Sync>;

/// Type alias for a callback receiving semantic [`BridgeEvent`] batches from Blood.
pub type EventHandler = Arc<dyn Fn(&[BridgeEvent], &mut Window, &mut App) + Send + Sync>;

/// Push-based wakeup action selected by [`WakeScheduler`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WakeAction {
    /// Cancel any pending frame/timer callback (0% idle CPU).
    None,
    /// Schedule a single `window.on_next_frame` callback tagged with `generation`.
    NextFrame { generation: u64 },
    /// Schedule a single timer callback for `delay_ns` tagged with `generation`.
    Timer { generation: u64, delay_ns: u64 },
}

#[derive(Default)]
struct WakeScheduler {
    generation: u64,
    next_frame_scheduled: bool,
    armed: bool,
}

impl WakeScheduler {
    fn plan(&mut self, wakeup: Wakeup, now_ns: u64) -> WakeAction {
        match wakeup {
            Wakeup::Idle => {
                self.generation = self.generation.wrapping_add(1);
                self.next_frame_scheduled = false;
                self.armed = false;
                WakeAction::None
            }
            Wakeup::Now => {
                if self.next_frame_scheduled {
                    WakeAction::None
                } else {
                    self.generation = self.generation.wrapping_add(1);
                    self.next_frame_scheduled = true;
                    self.armed = true;
                    WakeAction::NextFrame {
                        generation: self.generation,
                    }
                }
            }
            Wakeup::At(deadline_ns) => {
                let delay_ns = deadline_ns.saturating_sub(now_ns).max(1_000_000);
                self.generation = self.generation.wrapping_add(1);
                self.next_frame_scheduled = false;
                self.armed = true;
                WakeAction::Timer {
                    generation: self.generation,
                    delay_ns,
                }
            }
        }
    }

    fn on_next_frame_fired(&mut self, generation: u64) -> bool {
        if self.generation != generation {
            return false;
        }
        self.next_frame_scheduled = false;
        self.armed = false;
        true
    }

    fn on_timer_fired(&mut self, generation: u64) -> bool {
        if self.generation != generation {
            return false;
        }
        self.armed = false;
        true
    }

    fn is_armed(&self) -> bool {
        self.armed
    }
}

/// First-class GPUI view hosting any Blood [`BridgeSession`] with full
/// dual-tier rendering, UTF-16-safe `EntityInputHandler` OS IME, cursor,
/// clipboard, `deferred` interactive overlays, and `NativeSlot` mounting.
pub struct BloodBridgeView {
    view_id: u64,
    session: BridgeSession,
    focus_handle: FocusHandle,
    clock_epoch: Instant,
    now_ns: u64,
    cached_image: Option<Arc<RenderImage>>,
    cached_image_seq: u32,
    retired_images: Vec<Arc<RenderImage>>,
    composition: Composition,
    /// The field that `composition` is in.
    composing_in: u64,
    /// Mouse buttons that went down in the view and are not up yet, one bit each.
    held_buttons: u32,
    /// The pointer is over the view itself, not only over a popup that reaches beyond it.
    hovered: bool,
    /// Whether Blood was last told that it has the keyboard.
    told_focus: bool,
    /// The key just pressed was Tab (false) or Shift+Tab (true), and the view had no focus.
    tab_in: Option<bool>,
    /// Follow the view's focus, the window's activation, and the Tab key, from the first render.
    focus_subs: Vec<gpui::Subscription>,
    last_origin: Point<Pixels>,
    slot_builder: Option<SlotBuilder>,
    on_events: Option<EventHandler>,
    use_intrinsic_measure: bool,
    fit_viewport: bool,
    wake: WakeScheduler,
    _release_sub: gpui::Subscription,
}

impl BloodBridgeView {
    /// Wrap an open [`BridgeSession`] inside a GPUI view.
    #[must_use]
    pub fn new(session: BridgeSession, cx: &mut Context<'_, Self>) -> Self {
        ensure_blood_fonts_registered(cx);
        let release_sub = cx.on_release(|this: &mut Self, cx: &mut App| {
            if let Some(img) = this.cached_image.take() {
                cx.drop_image(img, None);
            }
            for old in this.retired_images.drain(..) {
                cx.drop_image(old, None);
            }
        });
        let mut this = Self {
            view_id: NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed),
            session,
            focus_handle: cx.focus_handle().tab_stop(true),
            clock_epoch: Instant::now(),
            now_ns: 1_000_000,
            cached_image: None,
            cached_image_seq: 0,
            retired_images: Vec::new(),
            composition: Composition::default(),
            composing_in: 0,
            held_buttons: 0,
            hovered: false,
            told_focus: false,
            tab_in: None,
            focus_subs: Vec::new(),
            last_origin: Point::default(),
            slot_builder: None,
            on_events: None,
            use_intrinsic_measure: false,
            fit_viewport: false,
            wake: WakeScheduler::default(),
            _release_sub: release_sub,
        };
        this.refresh_gpu_image_cache();
        this
    }

    /// Register a builder mounting native GPUI children into Blood `NativeSlot`s.
    pub fn set_slot_builder(&mut self, builder: SlotBuilder) {
        self.slot_builder = Some(builder);
    }

    /// Register a callback receiving semantic events emitted by Blood.
    pub fn set_event_handler(&mut self, handler: EventHandler) {
        self.on_events = Some(handler);
    }

    /// Enable intrinsic sizing (`Window::request_keyed_measured_layout`) from Blood's measured bounds.
    pub fn set_intrinsic_measure(&mut self, enabled: bool) {
        self.use_intrinsic_measure = enabled;
    }

    /// Synchronize Blood's logical viewport to `window.viewport_size()` automatically on
    /// render (recommended for full-window Mode A / Mode B surfaces).
    pub fn set_fit_viewport(&mut self, enabled: bool) {
        self.fit_viewport = enabled;
    }

    #[must_use]
    pub fn session(&self) -> &BridgeSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut BridgeSession {
        &mut self.session
    }

    #[must_use]
    pub fn measure(&self) -> (f32, f32) {
        self.session.measure()
    }

    fn monotonic_now_ns(&mut self) -> u64 {
        let elapsed = self.clock_epoch.elapsed().as_nanos();
        let ns = u64::try_from(elapsed).unwrap_or(u64::MAX).max(1_000_000);
        self.now_ns = self.now_ns.max(ns);
        self.now_ns
    }

    /// Reconfigure appearance, display scale, render tier, or module payload and
    /// synchronize GPUI `RenderImage`, clipboard, cursor, and wakeup scheduling.
    pub fn configure(
        &mut self,
        dark: bool,
        scale: f32,
        tier: RenderTier,
        cfg_payload: &[u8],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let events = self.session.configure(dark, scale, tier, cfg_payload)?;
        self.after_step(events.clone(), window, cx);
        Ok(events)
    }

    /// Resize logical viewport bounds in points and synchronize GPUI host state.
    pub fn resize(
        &mut self,
        width: f32,
        height: f32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let events = self.session.resize(width, height)?;
        self.after_step(events.clone(), window, cx);
        Ok(events)
    }

    /// Dispatch a typed binary RPC to Blood and refresh the GPUI view.
    pub fn rpc(
        &mut self,
        op: u32,
        request: &[u8],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<Vec<u8>, blood_bridge::BridgeError> {
        let reply = self.session.rpc(op, request)?;
        let events = self.session.drain_events();
        self.after_step(events, window, cx);
        Ok(reply)
    }

    /// Use the session directly, for example through a generated `RpcClient`, and then refresh
    /// the view and deliver events as [`Self::rpc`] does.
    pub fn with_session<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        f: impl FnOnce(&mut BridgeSession) -> R,
    ) -> R {
        let result = f(&mut self.session);
        let events = self.session.drain_events();
        self.after_step(events, window, cx);
        result
    }

    /// Replace the text of field `id`, as assistive technology asks.
    fn set_field_text(
        &mut self,
        id: u64,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let now_ns = self.monotonic_now_ns();
        self.composition = Composition::default();
        self.with_session(window, cx, |session| {
            let _ = session.set_field_text(now_ns, id, text);
        });
    }

    /// Whether keys go to the view. The focus can also be on one that the host no longer shows.
    fn has_keyboard(&self, window: &Window) -> bool {
        self.focus_handle.is_focused(window) && self.focus_handle.is_rendered(window)
    }

    /// Tell Blood when the view gains or loses the keyboard. Losing it cancels a press.
    fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let focused = window.is_window_active() && self.has_keyboard(window);
        if focused == self.told_focus {
            return;
        }
        self.told_focus = focused;
        if !focused {
            self.held_buttons = 0;
            self.unmark_text(window, cx);
        }
        let by_tab = self.tab_in.take();
        let input = match by_tab.filter(|_| window.last_input_was_keyboard()) {
            _ if !focused => BloodInput::Blur,
            Some(reverse) => BloodInput::FocusByTab { reverse },
            None => BloodInput::Focus,
        };
        let _ = self.dispatch_input(&input, window, cx);
        // GPUI calls this while it draws, when it ignores that the view changed.
        cx.defer_in(window, |_, _, cx| cx.notify());
    }

    /// Whether the last Tab goes on to the host. A lost module has nothing to stop at.
    fn tab_leaves(&self) -> bool {
        self.session.is_lost() || self.session.header().tab_left()
    }

    /// Give Blood the Tab key before the host's key bindings, which often move focus with it.
    /// They, or `on_key_down`, get the ones that leave Blood.
    fn intercept_tab(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.tab_in = None;
        let Some(reverse) = tab_direction(key) else {
            return;
        };
        if window.has_pending_keystrokes() {
            // It may end a longer key binding of the host. If not, `on_key_down` gets it.
            return;
        }
        if !self.has_keyboard(window) {
            self.tab_in = Some(reverse);
            return;
        }
        self.tab_in_blood(reverse, window, cx);
        if !self.tab_leaves() {
            cx.stop_propagation();
        }
    }

    fn tab_in_blood(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.unmark_text(window, cx);
        let mods = if reverse { keys::MOD_SHIFT } else { 0 };
        let code = keys::KEY_TAB;
        let _ = self.dispatch_input(&BloodInput::Key { code, mods }, window, cx);
        if self.session.header().tab_left() {
            // When nothing else takes the focus, Tab goes round inside Blood.
            cx.defer_in(window, move |view, window, cx| {
                if view.has_keyboard(window) && view.session.header().focus_id == 0 {
                    let _ = view.dispatch_input(&BloodInput::FocusByTab { reverse }, window, cx);
                }
            });
        }
    }

    fn watch_focus(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.focus_subs.is_empty() {
            let handle = self.focus_handle.clone();
            let (view, own) = (cx.weak_entity(), window.window_handle());
            self.focus_subs = vec![
                cx.intercept_keystrokes(move |ev, window, cx| {
                    if window.window_handle() == own {
                        let _ = view.update(cx, |view, cx| {
                            view.intercept_tab(&ev.keystroke, window, cx);
                        });
                    }
                }),
                cx.on_focus(&handle, window, Self::sync_focus),
                cx.on_blur(&handle, window, Self::sync_focus),
                cx.observe_window_activation(window, Self::sync_focus),
            ];
        }
    }

    /// The pointer left the view: end hover, unless a press or an overlay still holds it.
    fn on_hover(&mut self, hovered: &bool, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.hovered = *hovered;
        self.end_hover(window, cx);
    }

    fn end_hover(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.hovered || self.held_buttons != 0 {
            return;
        }
        let (x, y) = self.local(window.mouse_position());
        if !self.session.frame().popup_at(x, y) {
            let _ = self.dispatch_input(&BloodInput::POINTER_AWAY, window, cx);
        }
    }

    /// Forward a [`BloodInput`] into Blood and synchronize GPUI `HostVTable` state.
    pub fn dispatch_input(
        &mut self,
        input: &BloodInput,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let now_ns = self.monotonic_now_ns();
        let stepped = self.session.step(now_ns, input);
        if self.session.is_lost() {
            // Observers of this view can look at `session().is_lost()`.
            cx.notify();
        }
        let events = stepped?;
        self.after_step(events.clone(), window, cx);
        Ok(events)
    }

    fn refresh_gpu_image_cache(&mut self) {
        let Some(px) = self.session.pixels() else {
            if let Some(old) = self.cached_image.take() {
                self.retired_images.push(old);
            }
            self.cached_image_seq = 0;
            return;
        };
        if px.frame_seq == self.cached_image_seq && self.cached_image.is_some() {
            return;
        }
        if let Some(next_img) = pixel_frame_to_render_image(&px) {
            if let Some(old) = self.cached_image.replace(next_img) {
                self.retired_images.push(old);
            }
            self.cached_image_seq = px.frame_seq;
        }
    }

    fn flush_retired_images(&mut self, window: &mut Window) {
        for old in self.retired_images.drain(..) {
            let _ = window.drop_image(old);
        }
    }

    fn schedule_wakeup(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        // Push-based Wakeup scheduling (`Wakeup::Idle` schedules zero timers -> 0% idle CPU).
        let now_ns = self.monotonic_now_ns();
        match self.wake.plan(self.session.wakeup(), now_ns) {
            WakeAction::None => {}
            WakeAction::NextFrame { generation } => {
                let weak = cx.entity().downgrade();
                window.on_next_frame(move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if this.wake.on_next_frame_fired(generation) {
                            let _ = this.dispatch_input(&BloodInput::Tick, window, cx);
                        }
                    });
                });
            }
            WakeAction::Timer {
                generation,
                delay_ns,
            } => {
                cx.spawn_in(window, async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_nanos(delay_ns))
                        .await;
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if this.wake.on_timer_fired(generation) {
                            let _ = this.dispatch_input(&BloodInput::Tick, window, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn after_step(
        &mut self,
        events: Vec<BridgeEvent>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.refresh_gpu_image_cache();
        self.flush_retired_images(window);
        if self.session.header().focus_id != self.composing_in {
            // Blood dropped it with the focus of its field.
            self.composition = Composition::default();
        }

        if self.session.header().clipboard_dirty()
            && let Ok(Some(copied)) = self.session.take_clipboard()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(copied));
        }

        self.schedule_wakeup(window, cx);

        if !events.is_empty()
            && let Some(cb) = self.on_events.clone()
        {
            // Defer callback delivery until after `BloodBridgeView`'s exclusive entity lease
            // is released so host event handlers may safely call `commit()` / `rpc()` on this view.
            window.defer(cx, move |window, cx| {
                cb(&events, window, cx);
            });
        }
        cx.notify();
    }

    /// A position in the window as Blood counts it, from the corner of the view.
    fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let at = position - self.last_origin;
        (at.x.into(), at.y.into())
    }

    fn on_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.unmark_text(window, cx);
        let (x, y) = self.local(ev.position);
        let button = gpui_button_to_blood(ev.button);
        self.held_buttons |= 1 << button;
        let _ = self.dispatch_input(
            &BloodInput::PointerDown {
                x,
                y,
                button,
                mods: gpui_mods_to_blood(ev.modifiers),
            },
            window,
            cx,
        );
    }

    fn on_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (x, y) = self.local(ev.position);
        let _ = self.dispatch_input(
            &BloodInput::PointerMove {
                x,
                y,
                mods: gpui_mods_to_blood(ev.modifiers),
            },
            window,
            cx,
        );
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        let (x, y) = self.local(ev.position);
        let button = gpui_button_to_blood(ev.button);
        self.held_buttons &= !(1 << button);
        let _ = self.dispatch_input(
            &BloodInput::PointerUp {
                x,
                y,
                button,
                mods: gpui_mods_to_blood(ev.modifiers),
            },
            window,
            cx,
        );
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        let (dx, dy, mods) = gpui_scroll_to_blood(ev);
        let _ = self.dispatch_input(&BloodInput::Scroll { dx, dy, mods }, window, cx);
        // What Blood does not scroll, the content around the view can.
        if self.session.header().scrolled() {
            cx.stop_propagation();
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(reverse) = tab_direction(&ev.keystroke) {
            if !self.tab_leaves() {
                // `intercept_tab` left it to the host, which had no use for it.
                self.tab_in_blood(reverse, window, cx);
            }
            if self.tab_leaves() {
                if reverse {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
            }
            cx.stop_propagation();
            return;
        }
        // When a Blood text field is focused, GPUI delivers printable non-shortcut text
        // via `EntityInputHandler::replace_text_in_range` (WM_CHAR / IME); skip it here so
        // typed characters are never inserted twice.
        if self.session.ime_state().active && is_gpui_printable_key(ev) {
            return;
        }
        let is_paste = (ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform)
            && ev.keystroke.key.eq_ignore_ascii_case("v");
        if is_paste {
            // Without text there, Blood must not paste what was copied earlier.
            let text = cx.read_from_clipboard().and_then(|item| item.text());
            let _ = self.session.set_clipboard(&text.unwrap_or_default());
        }
        if let Some((code, mut mods)) = gpui_key_to_blood(ev) {
            if ev.is_held {
                mods |= keys::MOD_REPEAT;
            }
            let _ = self.dispatch_input(&BloodInput::Key { code, mods }, window, cx);
            if !is_host_chord(ev) {
                cx.stop_propagation();
            }
        }
    }
}

impl Focusable for BloodBridgeView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for BloodBridgeView {
    /// Without a text field, keys go to Blood's controls and not to the input method.
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<'_, Self>) -> bool {
        self.session.ime_state().active || self.composition.is_active()
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<String> {
        let ime = self.session.ime_state();
        let frame = self.session.frame();
        let field = Field::new(&ime, frame.focused_text());
        let (text, range) = self.composition.read(range_utf16, &field)?;
        *adjusted_range = Some(range);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<UTF16Selection> {
        let ime = self.session.ime_state();
        Some(UTF16Selection {
            range: self.composition.selection(&Field::new(&ime, None)),
            reversed: !self.composition.is_active() && ime.selection_caret < ime.selection_anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<Range<usize>> {
        self.composition.marked()
    }

    /// End the composition and keep its text.
    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.composition.is_active() {
            let text = self.composition.text.clone();
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let ime = self.session.ime_state();
        if !ime.active && !self.composition.is_active() {
            return;
        }
        let (anchor, caret) = {
            let frame = self.session.frame();
            let field = Field::new(&ime, frame.focused_text());
            field.bytes(&self.composition.target(range_utf16, &field))
        };
        self.composition = Composition::default();
        let now_ns = self.monotonic_now_ns();
        self.with_session(window, cx, |session| {
            let _ = session.commit_text(now_ns, anchor, caret, text);
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let ime = self.session.ime_state();
        if !ime.active {
            return;
        }
        let (old, new, select) = {
            let frame = self.session.frame();
            let field = Field::new(&ime, frame.focused_text());
            let old = field.bytes(&self.composition.target(None, &field));
            self.composition
                .update(range_utf16, new_text, new_selected_range_utf16, &field);
            let new = field.bytes(&self.composition.target(None, &field));
            (old, new, self.composition.selected_bytes())
        };
        self.composing_in = self.session.header().focus_id;
        let now_ns = self.monotonic_now_ns();
        let text = self.composition.text.clone();
        self.with_session(window, cx, |session| {
            if new != old {
                // Blood composes over its selection, so select what the OS wants replaced.
                let _ = session.edit(now_ns, EditOp::Select, new.0, new.1, "");
            }
            let _ = session.set_preedit(&text, select.0, select.1);
        });
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<Bounds<Pixels>> {
        let ime = self.session.ime_state();
        if !ime.active {
            return None;
        }
        Some(rect_to_bounds(element_bounds.origin, ime.rect))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<usize> {
        Some(self.session.ime_state().sel_end as usize)
    }
}

impl Render for BloodBridgeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.watch_focus(window, cx);
        if self.fit_viewport && !self.use_intrinsic_measure {
            let vp = window.viewport_size();
            let vp_w = f32::from(vp.width).floor().max(1.0);
            let vp_h = f32::from(vp.height).floor().max(1.0);
            let cur = self.session.frame();
            if (cur.width - vp_w).abs() >= 1.0 || (cur.height - vp_h).abs() >= 1.0 {
                // Not only the frame: a resize can also bring events and a new deadline.
                let _ = self.resize(vp_w, vp_h, window, cx);
            }
        }
        self.refresh_gpu_image_cache();
        self.flush_retired_images(window);
        // Self-start push-based animation ticking if Blood opened already animating.
        if self.session.wakeup() != Wakeup::Idle && !self.wake.is_armed() {
            self.schedule_wakeup(window, cx);
        }
        let frame = self.session.frame();
        let cursor = blood_cursor_to_gpui(self.session.cursor());
        let gpu_image = if self.session.render_tier() == RenderTier::GpuPixels {
            self.cached_image.clone()
        } else {
            None
        };
        let (measured_w, measured_h) = if self.use_intrinsic_measure {
            let (cw, ch) = self.session.measure();
            // Overlay-only or closed widgets report (0, 0) base bounds and take zero inline space.
            (cw.max(0.0), ch.max(0.0))
        } else {
            (frame.width.max(1.0), frame.height.max(1.0))
        };

        let entity = cx.entity();
        let focus = self.focus_handle.clone();
        let paint_el = BloodBridgePaintElement {
            entity: entity.clone(),
            focus: focus.clone(),
            frame: Arc::clone(&frame),
            gpu_image: gpu_image.clone(),
            cursor,
            intrinsic_size: size(px(measured_w), px(measured_h)),
            use_intrinsic_measure: self.use_intrinsic_measure,
            overlay_only: false,
            a11y: a11y::Targets::default(),
        };

        let mut container = div()
            .id(ElementId::NamedInteger(
                "blood-bridge-root".into(),
                self.view_id,
            ))
            .relative()
            .w(px(measured_w))
            .h(px(measured_h))
            .track_focus(&self.focus_handle)
            .role(gpui::Role::Group)
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_hover(cx.listener(Self::on_hover))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_key_down(cx.listener(Self::on_key_down));
        for button in BUTTONS {
            container = container
                .on_mouse_down(button, cx.listener(Self::on_mouse_down))
                .on_mouse_up(button, cx.listener(Self::on_mouse_up));
        }
        if window.is_a11y_active() {
            let (frame, targets) = (Arc::clone(&frame), Rc::clone(&paint_el.a11y));
            let scale = window.scale_factor();
            container = container.a11y_synthetic_children(move |builder| {
                a11y::push_nodes(&frame, scale, builder, &targets);
            });
        }
        container = container.child(paint_el);

        // Mount base NativeSlots inside Blood-computed clip rects.
        if let Some(builder) = self.slot_builder.clone() {
            for slot in &frame.slots {
                if !slot.is_overlay()
                    && let Some(child) = builder(slot, window, cx)
                    && let Some(mounted) = mount_native_slot(slot, child)
                {
                    container = container.child(mounted);
                }
            }
        }

        // Escape overlay pass to window root via `gpui::deferred` so menus, popovers,
        // tooltips, and modals never clip inside parent bounds — and forward clicks
        // on overlay quads directly into Blood instead of swallowing them!
        if frame.has_overlay() || frame.slots.iter().any(NativeSlotRect::is_overlay) {
            let mut overlay_wrap = div()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(frame.width.max(1.0)))
                .h(px(frame.height.max(1.0)));

            // Paint overlays inside `deferred` in Tier 2, in Tier 1 when base NativeSlots sit
            // beneath the overlay, OR in Tier 1 under `use_intrinsic_measure` (where base paint
            // is clipped to the compact inline box and overlays must paint unclipped at window root).
            let need_deferred_paint = gpu_image.is_none()
                || self.use_intrinsic_measure
                || frame.slots.iter().any(|s| !s.is_overlay());
            if need_deferred_paint {
                let overlay_paint = BloodBridgePaintElement {
                    entity: entity.clone(),
                    focus: focus.clone(),
                    frame: Arc::clone(&frame),
                    gpu_image: if self.use_intrinsic_measure {
                        gpu_image.clone()
                    } else {
                        None
                    },
                    cursor,
                    intrinsic_size: size(px(frame.width.max(1.0)), px(frame.height.max(1.0))),
                    use_intrinsic_measure: false,
                    overlay_only: true,
                    a11y: a11y::Targets::default(),
                };
                overlay_wrap = overlay_wrap.child(overlay_paint);
            }

            // Clipped per-overlay-quad hit targets forward left/right pointer & scroll events
            // into Blood and stop propagation so underlying base NativeSlots never receive clicks.
            for (nth, q) in frame.quads.iter().filter(|q| q.is_overlay()).enumerate() {
                let Some([qx, qy, qw, qh]) = q.clipped_bounds(&frame.clips) else {
                    continue;
                };
                let mut hit = div()
                    .id(("blood-bridge-popup", nth))
                    .absolute()
                    .left(px(qx))
                    .top(px(qy))
                    .w(px(qw))
                    .h(px(qh))
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                        cx.stop_propagation();
                        this.on_mouse_move(ev, window, cx);
                    }))
                    .on_hover(cx.listener(|this, inside: &bool, window, cx| {
                        if !inside {
                            this.end_hover(window, cx);
                        }
                    }))
                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                        cx.stop_propagation();
                        this.on_scroll(ev, window, cx);
                    }));
                for button in BUTTONS {
                    hit = hit
                        .on_mouse_down(
                            button,
                            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.on_mouse_down(ev, window, cx);
                            }),
                        )
                        .on_mouse_up(
                            button,
                            cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                                cx.stop_propagation();
                                this.on_mouse_up(ev, window, cx);
                            }),
                        );
                }
                overlay_wrap = overlay_wrap.child(hit);
            }

            // Overlay NativeSlots sit above overlay hit blockers.
            if let Some(builder) = self.slot_builder.clone() {
                for slot in &frame.slots {
                    if slot.is_overlay()
                        && let Some(child) = builder(slot, window, cx)
                        && let Some(mounted) = mount_native_slot(slot, child)
                    {
                        overlay_wrap = overlay_wrap.child(mounted);
                    }
                }
            }
            container = container.child(deferred(overlay_wrap).with_priority(10));
        }

        container
    }
}

/// Give the view every `E` of the window, before anything else, while a button is down in it.
fn capture_pointer<E: gpui::MouseEvent>(
    view: &gpui::Entity<BloodBridgeView>,
    window: &mut Window,
    handle: fn(&mut BloodBridgeView, &E, &mut Window, &mut Context<'_, BloodBridgeView>),
) {
    let view = view.downgrade();
    window.on_mouse_event(move |ev: &E, phase, window, cx| {
        if phase != DispatchPhase::Capture {
            return;
        }
        let taken = view.update(cx, |view, cx| {
            let held = view.held_buttons != 0;
            if held {
                handle(view, ev, window, cx);
            }
            held
        });
        if taken.unwrap_or(false) {
            cx.stop_propagation();
        }
    });
}

struct BloodBridgePaintElement {
    entity: gpui::Entity<BloodBridgeView>,
    focus: FocusHandle,
    frame: Arc<Frame>,
    gpu_image: Option<Arc<RenderImage>>,
    cursor: CursorStyle,
    intrinsic_size: Size<Pixels>,
    use_intrinsic_measure: bool,
    overlay_only: bool,
    a11y: a11y::Targets,
}

impl Element for BloodBridgePaintElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: size(
                self.intrinsic_size.width.into(),
                self.intrinsic_size.height.into(),
            ),
            ..Style::default()
        };
        if self.use_intrinsic_measure {
            let intrinsic = self.intrinsic_size;
            let key = (
                self.frame.header.frame_seq,
                intrinsic.width.as_f32().to_bits(),
                intrinsic.height.as_f32().to_bits(),
            );
            let layout_id =
                window.request_keyed_measured_layout(style, key, move |known, available, _, _| {
                    let w = known.width.unwrap_or_else(|| match available.width {
                        AvailableSpace::Definite(max_w) => intrinsic.width.min(max_w),
                        AvailableSpace::MinContent | AvailableSpace::MaxContent => intrinsic.width,
                    });
                    let h = known.height.unwrap_or_else(|| match available.height {
                        AvailableSpace::Definite(max_h) => intrinsic.height.min(max_h),
                        AvailableSpace::MinContent | AvailableSpace::MaxContent => intrinsic.height,
                    });
                    size(w, h)
                });
            return (layout_id, ());
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if !self.overlay_only {
            self.entity.update(cx, |view, _| {
                view.last_origin = bounds.origin;
            });
            Some(window.insert_hitbox(bounds, HitboxBehavior::Normal))
        } else {
            None
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(hb) = hitbox.as_ref() {
            window.set_cursor_style(self.cursor, hb);
        }
        if !self.overlay_only {
            a11y::listen(&self.a11y, &self.entity.downgrade(), window);
            // While a button is down, the pointer belongs to Blood wherever it goes, and only to it.
            capture_pointer(&self.entity, window, BloodBridgeView::on_mouse_move);
            capture_pointer(&self.entity, window, BloodBridgeView::on_mouse_up);
            // A popup closes when the user presses the host's own content, which still gets the
            // press.
            let weak_down = self.entity.downgrade();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && !bounds.contains(&ev.position) {
                    let _ = weak_down.update(cx, |this, cx| {
                        let (x, y) = this.local(ev.position);
                        if this.session.frame().press_closes_popup(x, y) {
                            let _ = this.dispatch_input(&BloodInput::PressOutside, window, cx);
                        }
                    });
                }
            });
            window.handle_input(
                &self.focus,
                ElementInputHandler::new(bounds, self.entity.clone()),
                cx,
            );
        }

        // Tier 1: O(1) BGRA8 GPU pixel image paint at Blood's true logical viewport size.
        if let Some(img) = &self.gpu_image {
            let image_bounds = gpui::bounds(
                bounds.origin,
                size(
                    px(self.frame.width.max(1.0)),
                    px(self.frame.height.max(1.0)),
                ),
            );
            if self.overlay_only {
                // Sample each clipped overlay quad sub-rect directly from the full Tier 1 GPU
                // framebuffer inside `gpui::deferred` so overlays paint pixel-exact without
                // clipping to the compact inline base box or occluding siblings.
                for q in &self.frame.quads {
                    if !q.is_overlay() {
                        continue;
                    }
                    let Some([qx, qy, qw, qh]) = q.clipped_bounds(&self.frame.clips) else {
                        continue;
                    };
                    let sub_bounds = gpui::bounds(
                        point(bounds.origin.x + px(qx), bounds.origin.y + px(qy)),
                        size(px(qw), px(qh)),
                    );
                    let _ = window.paint_image(
                        sub_bounds,
                        image_bounds,
                        Corners::default(),
                        Arc::clone(img),
                        0,
                        false,
                    );
                }
                return;
            }
            if bounds.size.width > px(0.0) && bounds.size.height > px(0.0) {
                let _ = window.paint_image(
                    bounds,
                    image_bounds,
                    Corners::default(),
                    Arc::clone(img),
                    0,
                    false,
                );
            }
            return;
        }

        // Tier 2: Native GPUI vector painting.
        paint_frame_layer(bounds.origin, &self.frame, self.overlay_only, window, cx);
    }
}

/// Paint a standalone Tier 2 POD [`Frame`] onto a GPUI [`canvas`] element.
pub fn paint_frame_canvas(frame: Arc<Frame>, overlay_only: bool) -> AnyElement {
    let w = frame.width.max(1.0);
    let h = frame.height.max(1.0);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            paint_frame_layer(bounds.origin, &frame, overlay_only, window, cx);
        },
    )
    .w(px(w))
    .h(px(h))
    .into_any_element()
}

/// Paint either the base pass (`overlay = false`) or overlay pass (`overlay = true`) of `frame`.
pub fn paint_frame_layer(
    origin: Point<Pixels>,
    frame: &Frame,
    overlay: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let mut bands = BTreeSet::new();
    for q in &frame.quads {
        if q.is_overlay() == overlay {
            bands.insert(q.draw_band());
        }
    }
    for tri in &frame.tris {
        if tri.is_overlay() == overlay {
            bands.insert(tri.draw_band());
        }
    }
    for st in &frame.strokes {
        if st.is_overlay() == overlay {
            bands.insert(st.draw_band());
        }
    }
    for run in &frame.runs {
        if run.is_overlay() == overlay {
            bands.insert(run.draw_band());
        }
    }
    for band in bands {
        for q in &frame.quads {
            if q.is_overlay() == overlay && q.draw_band() == band {
                paint_quad(origin, frame, q, window);
            }
        }
        for tri in &frame.tris {
            if tri.is_overlay() == overlay && tri.draw_band() == band {
                paint_tri(origin, frame, tri, window);
            }
        }
        for st in &frame.strokes {
            if st.is_overlay() == overlay && st.draw_band() == band {
                paint_stroke(origin, frame, st, window);
            }
        }
        for run in &frame.runs {
            if run.is_overlay() == overlay && run.draw_band() == band {
                paint_text_run(origin, frame, run, window, cx);
            }
        }
    }
}

fn srgb_to_hsla(rgba: [f32; 4]) -> Hsla {
    Rgba {
        r: rgba[0],
        g: rgba[1],
        b: rgba[2],
        a: rgba[3],
    }
    .into()
}

fn rect_to_bounds(origin: Point<Pixels>, r: [f32; 4]) -> Bounds<Pixels> {
    bounds(
        point(origin.x + px(r[0]), origin.y + px(r[1])),
        size(px(r[2].max(0.0)), px(r[3].max(0.0))),
    )
}

/// GPUI's `ContentMask` only clips to axis-aligned rectangles, so when a quad is clipped by a
/// rounded `ClipRect` (e.g. `ColorArea` or `ColorSlider` capsule bands), inherit each matching
/// outer corner radius onto the quad's SDF corners.
fn inherit_rounded_clip_corners(
    q_rect: [f32; 4],
    mut radii: [f32; 4],
    clip: Option<ClipRect>,
) -> [f32; 4] {
    let Some(c) = clip else {
        return radii;
    };
    if !c.radii.iter().any(|&r| r > 0.0) {
        return radii;
    }
    const EPS: f32 = 1.5;
    let q_left = q_rect[0];
    let q_top = q_rect[1];
    let q_right = q_rect[0] + q_rect[2];
    let q_bottom = q_rect[1] + q_rect[3];
    let c_left = c.rect[0];
    let c_top = c.rect[1];
    let c_right = c.rect[0] + c.rect[2];
    let c_bottom = c.rect[1] + c.rect[3];
    let touches_left = q_left <= c_left + EPS;
    let touches_top = q_top <= c_top + EPS;
    let touches_right = q_right >= c_right - EPS;
    let touches_bottom = q_bottom >= c_bottom - EPS;
    if touches_left && touches_top {
        radii[0] = radii[0].max(c.radii[0]);
    }
    if touches_right && touches_top {
        radii[1] = radii[1].max(c.radii[1]);
    }
    if touches_right && touches_bottom {
        radii[2] = radii[2].max(c.radii[2]);
    }
    if touches_left && touches_bottom {
        radii[3] = radii[3].max(c.radii[3]);
    }
    radii
}

/// Sanitize inherited clip radii without clamping to `min(w, h) * 0.5`, matching
/// Blood's `win/shaders.hlsl` `clip_coverage` (`r > 0.01 && r < 1e9`).
fn sanitize_clip_radii(radii: [f32; 4]) -> [f32; 4] {
    radii.map(|r| {
        if r.is_finite() && r > 0.01 && r < 1e9 {
            r
        } else {
            0.0
        }
    })
}

/// Return whether `p` lies inside or on the boundary of rounded rectangle `clip`.
fn point_in_rounded_clip(p: [f32; 2], clip: &ClipRect) -> bool {
    let [cx, cy, cw, ch] = clip.rect;
    let [tl, tr, br, bl] = sanitize_clip_radii(clip.radii);
    if p[0] < cx - 1e-3 || p[0] > cx + cw + 1e-3 || p[1] < cy - 1e-3 || p[1] > cy + ch + 1e-3 {
        return false;
    }
    let outside_corner = |ccx: f32, ccy: f32, r: f32, sx: f32, sy: f32| -> bool {
        if r <= 0.0 {
            return false;
        }
        let u = sx * (p[0] - ccx);
        let v = sy * (p[1] - ccy);
        u > 0.0 && v > 0.0 && u * u + v * v > (r + 1e-3) * (r + 1e-3)
    };
    !outside_corner(cx + tl, cy + tl, tl, -1.0, -1.0)
        && !outside_corner(cx + cw - tr, cy + tr, tr, 1.0, -1.0)
        && !outside_corner(cx + cw - br, cy + ch - br, br, 1.0, 1.0)
        && !outside_corner(cx + bl, cy + ch - bl, bl, -1.0, 1.0)
}

/// Return true when any rounded corner of `clip` trims the intersection of `rect` with `clip.rect`.
fn rounded_clip_cuts_rect(rect: [f32; 4], clip: &ClipRect) -> bool {
    let [tl, tr, br, bl] = sanitize_clip_radii(clip.radii);
    if tl == 0.0 && tr == 0.0 && br == 0.0 && bl == 0.0 {
        return false;
    }
    let [cx, cy, cw, ch] = clip.rect;
    let ix0 = rect[0].max(cx);
    let iy0 = rect[1].max(cy);
    let ix1 = (rect[0] + rect[2]).min(cx + cw);
    let iy1 = (rect[1] + rect[3]).min(cy + ch);
    if ix1 <= ix0 || iy1 <= iy0 {
        return true;
    }
    let cuts = |px_x: f32, px_y: f32, ccx: f32, ccy: f32, r: f32, sx: f32, sy: f32| -> bool {
        if r <= 0.0 {
            return false;
        }
        let u = sx * (px_x - ccx);
        let v = sy * (px_y - ccy);
        u > 0.0 && v > 0.0 && u * u + v * v > r * r + 1e-4
    };
    cuts(ix0, iy0, cx + tl, cy + tl, tl, -1.0, -1.0)
        || cuts(ix1, iy0, cx + cw - tr, cy + tr, tr, 1.0, -1.0)
        || cuts(ix1, iy1, cx + cw - br, cy + ch - br, br, 1.0, 1.0)
        || cuts(ix0, iy1, cx + bl, cy + ch - bl, bl, -1.0, 1.0)
}

/// Analytically intersect an axis-aligned rectangle with a rounded `ClipRect`, returning the
/// clockwise boundary polygon vertices and its tight axis-aligned bounding rect `[x, y, w, h]`.
/// Returns `None` when the intersection is empty.
fn intersect_rect_with_rounded_clip(
    rect: [f32; 4],
    clip: &ClipRect,
) -> Option<(Vec<[f32; 2]>, [f32; 4])> {
    let [cx, cy, cw, ch] = clip.rect;
    let ix0 = rect[0].max(cx);
    let iy0 = rect[1].max(cy);
    let ix1 = (rect[0] + rect[2]).min(cx + cw);
    let iy1 = (rect[1] + rect[3]).min(cy + ch);
    if ix1 - ix0 <= 1e-4 || iy1 - iy0 <= 1e-4 {
        return None;
    }
    let [tl, tr, br, bl] = sanitize_clip_radii(clip.radii);
    // Order: Top-Left, Top-Right, Bottom-Right, Bottom-Left (clockwise perimeter).
    let corners = [
        ([ix0, iy0], cx + tl, cy + tl, tl, -1.0f32, -1.0f32, true),
        ([ix1, iy0], cx + cw - tr, cy + tr, tr, 1.0, -1.0, false),
        ([ix1, iy1], cx + cw - br, cy + ch - br, br, 1.0, 1.0, true),
        ([ix0, iy1], cx + bl, cy + ch - bl, bl, -1.0, 1.0, false),
    ];
    let mut pts: Vec<[f32; 2]> = Vec::with_capacity(48);
    let mut push_pt = |p: [f32; 2]| {
        if let Some(last) = pts.last()
            && (last[0] - p[0]).abs() < 1e-4
            && (last[1] - p[1]).abs() < 1e-4
        {
            return;
        }
        pts.push(p);
    };
    for (sharp, ccx, ccy, r, sx, sy, ascending) in corners {
        let u_min = (if sx > 0.0 { ix0 - ccx } else { ccx - ix1 }).max(0.0);
        let u_max = if sx > 0.0 { ix1 - ccx } else { ccx - ix0 };
        let v_min = (if sy > 0.0 { iy0 - ccy } else { ccy - iy1 }).max(0.0);
        let v_max = if sy > 0.0 { iy1 - ccy } else { ccy - iy0 };
        if r > 0.0 && u_max > 0.0 && v_max > 0.0 {
            if u_min * u_min + v_min * v_min >= r * r - 1e-4 {
                return None;
            }
            let t_lo = (v_min / r)
                .clamp(0.0, 1.0)
                .asin()
                .max((u_max / r).clamp(0.0, 1.0).acos());
            let t_hi = (u_min / r)
                .clamp(0.0, 1.0)
                .acos()
                .min((v_max / r).clamp(0.0, 1.0).asin());
            if t_hi - t_lo > 1e-4 {
                let steps = ((t_hi - t_lo) * r / 1.0).ceil().clamp(4.0, 24.0) as usize;
                for i in 0..=steps {
                    let frac = i as f32 / steps as f32;
                    let theta = if ascending {
                        t_lo + (t_hi - t_lo) * frac
                    } else {
                        t_hi - (t_hi - t_lo) * frac
                    };
                    let (s, c) = theta.sin_cos();
                    let p = [
                        (ccx + sx * r * c).clamp(ix0, ix1),
                        (ccy + sy * r * s).clamp(iy0, iy1),
                    ];
                    push_pt(p);
                }
                continue;
            }
        }
        if point_in_rounded_clip(sharp, clip) {
            push_pt(sharp);
        }
    }
    if pts.len() >= 2
        && let (Some(first), Some(last)) = (pts.first(), pts.last())
        && (first[0] - last[0]).abs() < 1e-4
        && (first[1] - last[1]).abs() < 1e-4
    {
        pts.pop();
    }
    if pts.len() < 3 {
        return None;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for &[px_x, px_y] in &pts {
        min_x = min_x.min(px_x);
        min_y = min_y.min(px_y);
        max_x = max_x.max(px_x);
        max_y = max_y.max(px_y);
    }
    if max_x - min_x <= 1e-4 || max_y - min_y <= 1e-4 {
        return None;
    }
    Some((pts, [min_x, min_y, max_x - min_x, max_y - min_y]))
}

fn build_polygon_path(origin: Point<Pixels>, pts: &[[f32; 2]]) -> Option<Path> {
    if pts.len() < 3 {
        return None;
    }
    let mut builder = PathBuilder::fill();
    builder.move_to(point(origin.x + px(pts[0][0]), origin.y + px(pts[0][1])));
    for &[px_x, px_y] in &pts[1..] {
        builder.line_to(point(origin.x + px(px_x), origin.y + px(px_y)));
    }
    builder.close();
    builder.build().ok()
}

fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// Clamp a horizontal `STROKE_LINE` (such as `ColorSlider` alpha checkerboard rows) inside the
/// horizontal chord of a rounded `ClipRect` so rectangular stroke caps never poke past pill ends.
fn clamp_horizontal_stroke_to_rounded_clip(
    p0: [f32; 2],
    p1: [f32; 2],
    half_w: f32,
    clip: &ClipRect,
) -> Option<([f32; 2], [f32; 2])> {
    if !clip.radii.iter().any(|&r| r > 0.0) || (p0[1] - p1[1]).abs() > 0.5 {
        return Some((p0, p1));
    }
    let y = 0.5 * (p0[1] + p1[1]);
    let c_left = clip.rect[0];
    let c_top = clip.rect[1];
    let c_right = clip.rect[0] + clip.rect[2];
    let c_bottom = clip.rect[1] + clip.rect[3];
    let y_hi = (y - half_w).max(c_top);
    let y_lo = (y + half_w).min(c_bottom);
    let corner_inset = |r: f32, edge_y: f32, is_top: bool| -> f32 {
        if r <= 0.0 {
            return 0.0;
        }
        let dy = if is_top {
            (c_top + r - edge_y).max(0.0)
        } else {
            (edge_y - (c_bottom - r)).max(0.0)
        };
        if dy <= 0.0 {
            0.0
        } else if dy >= r {
            r
        } else {
            r - (r * r - dy * dy).sqrt()
        }
    };
    let left_inset =
        corner_inset(clip.radii[0], y_hi, true).max(corner_inset(clip.radii[3], y_lo, false));
    let right_inset =
        corner_inset(clip.radii[1], y_hi, true).max(corner_inset(clip.radii[2], y_lo, false));
    let min_x = c_left + left_inset;
    let max_x = c_right - right_inset;
    if max_x <= min_x {
        return None;
    }
    let lo_x = p0[0].min(p1[0]).max(min_x);
    let hi_x = p0[0].max(p1[0]).min(max_x);
    if hi_x <= lo_x {
        return None;
    }
    if p0[0] <= p1[0] {
        Some(([lo_x, p0[1]], [hi_x, p1[1]]))
    } else {
        Some(([hi_x, p0[1]], [lo_x, p1[1]]))
    }
}

/// Clamp corner radii to `min(w, h) * 0.5` and sanitize non-finite/negative values,
/// matching Blood's `win/shaders.hlsl` SDF and GPUI's `Corners::clamp_radii_for_quad_size`.
fn clamped_radii(rect: [f32; 4], radii: [f32; 4]) -> [f32; 4] {
    let max_r = rect[2].min(rect[3]).max(0.0) * 0.5;
    radii.map(|r| {
        if r.is_finite() && r > 0.0 {
            r.min(max_r)
        } else {
            0.0
        }
    })
}

fn clamped_corners(rect: [f32; 4], radii: [f32; 4]) -> Corners<Pixels> {
    let r = clamped_radii(rect, radii);
    Corners {
        top_left: px(r[0]),
        top_right: px(r[1]),
        bottom_right: px(r[2]),
        bottom_left: px(r[3]),
    }
}

/// Append a closed rounded rectangle subpath to `builder` using cubic quarter-circles.
/// `reverse == true` traces counter-clockwise for `FillRule::EvenOdd` inner cutouts.
fn append_rounded_rect(
    builder: &mut PathBuilder,
    origin: Point<Pixels>,
    rect: [f32; 4],
    radii: [f32; 4],
    reverse: bool,
) {
    const KAPPA: f32 = 0.552_284_8;
    let [x, y, w, h] = rect;
    let [tl, tr, br, bl] = clamped_radii(rect, radii);
    let pt = |px_x: f32, px_y: f32| point(origin.x + px(px_x), origin.y + px(px_y));
    let x1 = x + w;
    let y1 = y + h;
    if !reverse {
        builder.move_to(pt(x + tl, y));
        builder.line_to(pt(x1 - tr, y));
        if tr > 0.0 {
            let k = tr * KAPPA;
            builder.cubic_bezier_to(pt(x1, y + tr), pt(x1 - tr + k, y), pt(x1, y + tr - k));
        }
        builder.line_to(pt(x1, y1 - br));
        if br > 0.0 {
            let k = br * KAPPA;
            builder.cubic_bezier_to(pt(x1 - br, y1), pt(x1, y1 - br + k), pt(x1 - br + k, y1));
        }
        builder.line_to(pt(x + bl, y1));
        if bl > 0.0 {
            let k = bl * KAPPA;
            builder.cubic_bezier_to(pt(x, y1 - bl), pt(x + bl - k, y1), pt(x, y1 - bl + k));
        }
        builder.line_to(pt(x, y + tl));
        if tl > 0.0 {
            let k = tl * KAPPA;
            builder.cubic_bezier_to(pt(x + tl, y), pt(x, y + tl - k), pt(x + tl - k, y));
        }
    } else {
        builder.move_to(pt(x + tl, y));
        if tl > 0.0 {
            let k = tl * KAPPA;
            builder.cubic_bezier_to(pt(x, y + tl), pt(x + tl - k, y), pt(x, y + tl - k));
        }
        builder.line_to(pt(x, y1 - bl));
        if bl > 0.0 {
            let k = bl * KAPPA;
            builder.cubic_bezier_to(pt(x + bl, y1), pt(x, y1 - bl + k), pt(x + bl - k, y1));
        }
        builder.line_to(pt(x1 - br, y1));
        if br > 0.0 {
            let k = br * KAPPA;
            builder.cubic_bezier_to(pt(x1, y1 - br), pt(x1 - br + k, y1), pt(x1, y1 - br + k));
        }
        builder.line_to(pt(x1, y + tr));
        if tr > 0.0 {
            let k = tr * KAPPA;
            builder.cubic_bezier_to(pt(x1 - tr, y), pt(x1, y + tr - k), pt(x1 - tr + k, y));
        }
        builder.line_to(pt(x + tl, y));
    }
    builder.close();
}

/// Build an exact inset rounded border ring under `FillRule::EvenOdd` so fractional widths
/// (like Blood's `1.5pt` focus ring) avoid GPUI's `round_stroke_to_device_pixel` shrinkage to `1px`.
fn build_rounded_ring_path(
    origin: Point<Pixels>,
    rect: [f32; 4],
    radii: [f32; 4],
    border_w: f32,
) -> Option<Path> {
    let [x, y, w, h] = rect;
    if w <= 0.0 || h <= 0.0 || border_w <= 0.0 {
        return None;
    }
    let outer_r = clamped_radii(rect, radii);
    let mut builder = PathBuilder::default().with_style(PathStyle::Fill(FillOptions {
        fill_rule: FillRule::EvenOdd,
    }));
    append_rounded_rect(&mut builder, origin, rect, outer_r, false);
    let inner_w = w - 2.0 * border_w;
    let inner_h = h - 2.0 * border_w;
    if inner_w > 0.01 && inner_h > 0.01 {
        let inner_rect = [x + border_w, y + border_w, inner_w, inner_h];
        let inner_r = outer_r.map(|r| (r - border_w).max(0.0));
        append_rounded_rect(&mut builder, origin, inner_rect, inner_r, true);
    }
    builder.build().ok()
}

fn paint_quad(origin: Point<Pixels>, frame: &Frame, q: &Quad, window: &mut Window) {
    if q.rect[2] <= 0.0 || q.rect[3] <= 0.0 {
        return;
    }
    let dark = frame.header.is_dark();
    let clip = q.effective_clip_rect(&frame.clips);
    let eff_radii = clamped_radii(q.rect, inherit_rounded_clip_corners(q.rect, q.radii, clip));
    let b = rect_to_bounds(origin, q.rect);
    let corners = clamped_corners(q.rect, eff_radii);

    if let Some((start_srgb, end_srgb, vertical)) = q.gradient_stops_srgb_blended(dark) {
        if start_srgb[3] <= 0.001 && end_srgb[3] <= 0.001 {
            return;
        }
        // Narrow contiguous gradient bands (e.g. `ColorSlider` Hue's 24 strips, each ~9px wide
        // inside a 9.5px-radius capsule) cannot rely on `gpui::quad`'s per-quad corner radius
        // clamping (`min(w, h) * 0.5`). Clip analytically to the rounded `ClipRect` path so
        // `paint_path` renders the exact capsule gradient with zero corner bleed.
        if let Some(c) = clip
            && !q.radii.iter().any(|&r| r > 0.0)
            && rounded_clip_cuts_rect(q.rect, &c)
        {
            let Some((pts, clipped_bounds)) = intersect_rect_with_rounded_clip(q.rect, &c) else {
                return;
            };
            let (t0, t1) = if vertical {
                let h = q.rect[3].max(1e-4);
                (
                    ((clipped_bounds[1] - q.rect[1]) / h).clamp(0.0, 1.0),
                    ((clipped_bounds[1] + clipped_bounds[3] - q.rect[1]) / h).clamp(0.0, 1.0),
                )
            } else {
                let w = q.rect[2].max(1e-4);
                (
                    ((clipped_bounds[0] - q.rect[0]) / w).clamp(0.0, 1.0),
                    ((clipped_bounds[0] + clipped_bounds[2] - q.rect[0]) / w).clamp(0.0, 1.0),
                )
            };
            let adj_start = lerp_rgba(start_srgb, end_srgb, t0);
            let adj_end = lerp_rgba(start_srgb, end_srgb, t1);
            let angle = if vertical { 180.0 } else { 90.0 };
            let bg: Background = linear_gradient(
                angle,
                linear_color_stop(srgb_to_hsla(adj_start), 0.0),
                linear_color_stop(srgb_to_hsla(adj_end), 1.0),
            );
            let Some(path) = build_polygon_path(origin, &pts) else {
                return;
            };
            let mask = ContentMask {
                bounds: rect_to_bounds(origin, c.rect),
            };
            window.with_content_mask(Some(mask), |window| {
                window.paint_path(path, bg);
            });
            return;
        }
        let angle = if vertical { 180.0 } else { 90.0 };
        let bg: Background = linear_gradient(
            angle,
            linear_color_stop(srgb_to_hsla(start_srgb), 0.0),
            linear_color_stop(srgb_to_hsla(end_srgb), 1.0),
        );
        let draw = |window: &mut Window| {
            window.paint_quad(gpui::quad(
                b,
                corners,
                bg,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::Solid,
            ));
        };
        if let Some(c) = clip {
            let mask = ContentMask {
                bounds: rect_to_bounds(origin, c.rect),
            };
            window.with_content_mask(Some(mask), draw);
        } else {
            draw(window);
        }
        return;
    }

    let fill_rgba = q.fill_srgb_blended(dark);
    let border_rgba = q.border_srgb_blended(dark);
    let has_fill = fill_rgba[3] > 0.001;
    let has_border = q.border_w > 0.0 && border_rgba[3] > 0.001;
    let sh_alpha = q.shadow_alpha(dark);
    let has_shadow = sh_alpha > 0.001;
    if !has_fill && !has_border && !has_shadow {
        return;
    }
    let has_frac_border = has_border && q.border_w.fract().abs() > 0.01;
    let border_widths = if has_border && !has_frac_border {
        Edges::all(px(q.border_w))
    } else {
        Edges::default()
    };
    let ring = if has_frac_border {
        build_rounded_ring_path(origin, q.rect, eff_radii, q.border_w)
    } else {
        None
    };
    let draw = |window: &mut Window| {
        if has_shadow {
            window.paint_drop_shadows(
                b,
                corners,
                &[BoxShadow {
                    color: srgb_to_hsla([0.0, 0.0, 0.0, sh_alpha]),
                    offset: point(px(0.0), px(q.shadow[1])),
                    blur_radius: px(q.shadow[0]),
                    spread_radius: px(0.0),
                    inset: false,
                }],
            );
        }
        if has_fill || (has_border && !has_frac_border) {
            window.paint_quad(gpui::quad(
                b,
                corners,
                srgb_to_hsla(fill_rgba),
                border_widths,
                srgb_to_hsla(border_rgba),
                BorderStyle::Solid,
            ));
        }
        if let Some(ring_path) = ring {
            window.paint_path(ring_path, srgb_to_hsla(border_rgba));
        }
    };
    if let Some(c) = clip {
        let mask = ContentMask {
            bounds: rect_to_bounds(origin, c.rect),
        };
        window.with_content_mask(Some(mask), draw);
    } else {
        draw(window);
    }
}

fn paint_tri(origin: Point<Pixels>, frame: &Frame, tri: &Tri, window: &mut Window) {
    let max_alpha = tri.ink_a[3].max(tri.ink_b[3]).max(tri.ink_c[3]);
    if max_alpha <= 0.001 {
        return;
    }
    let avg = [
        (tri.ink_a[0] + tri.ink_b[0] + tri.ink_c[0]) / 3.0,
        (tri.ink_a[1] + tri.ink_b[1] + tri.ink_c[1]) / 3.0,
        (tri.ink_a[2] + tri.ink_b[2] + tri.ink_c[2]) / 3.0,
        (tri.ink_a[3] + tri.ink_b[3] + tri.ink_c[3]) / 3.0,
    ];
    let color = srgb_to_hsla(linear_premul_to_srgb_blend(avg, frame.header.is_dark()));
    if color.a <= 0.001 {
        return;
    }
    let mut builder = PathBuilder::fill();
    builder.move_to(point(origin.x + px(tri.a[0]), origin.y + px(tri.a[1])));
    builder.line_to(point(origin.x + px(tri.b[0]), origin.y + px(tri.b[1])));
    builder.line_to(point(origin.x + px(tri.c[0]), origin.y + px(tri.c[1])));
    builder.close();
    let Ok(path) = builder.build() else {
        return;
    };
    if let Some(ix) = tri.clip_index()
        && let Some(clip) = frame.clips.get(ix)
        && clip.rect[2] > 0.0
        && clip.rect[3] > 0.0
    {
        let mask = ContentMask {
            bounds: rect_to_bounds(origin, clip.rect),
        };
        window.with_content_mask(Some(mask), |window| {
            window.paint_path(path, color);
        });
        return;
    }
    window.paint_path(path, color);
}

fn adaptive_arc_steps(radius: f32, sweep: f32) -> usize {
    let abs_sweep = sweep.abs();
    let angle_steps = (abs_sweep / (PI / 32.0)).ceil() as usize;
    let arc_len_steps = (radius.max(0.0) * abs_sweep / 2.0).ceil() as usize;
    angle_steps.max(arc_len_steps).clamp(12, 128)
}

fn stroke_options_for(st: &Stroke) -> StrokeOptions {
    let (line_cap, line_join) = if st.is_round_cap() {
        (LineCap::Round, LineJoin::Round)
    } else {
        (LineCap::Butt, LineJoin::Miter)
    };
    StrokeOptions {
        line_width: st.width(),
        line_cap,
        line_join,
        ..StrokeOptions::default()
    }
}

fn zero_length_round_dot(st: &Stroke) -> Option<([f32; 2], f32)> {
    if !st.is_round_cap() {
        return None;
    }
    let radius = st.width() * 0.5;
    if radius <= 0.0 {
        return None;
    }
    match st.kind {
        STROKE_ARC => {
            let r = st.end_w[0].max(0.0);
            let sweep = (st.ctrl[3] - st.ctrl[2]).abs();
            if r <= 1e-4 {
                Some(([st.ctrl[0], st.ctrl[1]], radius))
            } else if sweep <= 1e-4 {
                let (s, c) = st.ctrl[2].sin_cos();
                Some(([st.ctrl[0] + r * c, st.ctrl[1] + r * s], radius))
            } else {
                None
            }
        }
        STROKE_QUAD => {
            let p0 = [st.ctrl[0], st.ctrl[1]];
            let c = [st.ctrl[2], st.ctrl[3]];
            let p1 = [st.end_w[0], st.end_w[1]];
            let d1 = (c[0] - p0[0]).hypot(c[1] - p0[1]);
            let d2 = (p1[0] - p0[0]).hypot(p1[1] - p0[1]);
            (d1 <= 1e-3 && d2 <= 1e-3).then_some((p0, radius))
        }
        _ => {
            let d = (st.end_w[0] - st.ctrl[0]).hypot(st.end_w[1] - st.ctrl[1]);
            (d <= 1e-3).then_some(([st.ctrl[0], st.ctrl[1]], radius))
        }
    }
}

fn build_circle_path(origin: Point<Pixels>, center: [f32; 2], radius: f32) -> Option<Path> {
    if radius <= 0.0 {
        return None;
    }
    let rect = [
        center[0] - radius,
        center[1] - radius,
        radius * 2.0,
        radius * 2.0,
    ];
    let mut builder = PathBuilder::fill();
    append_rounded_rect(&mut builder, origin, rect, [radius; 4], false);
    builder.build().ok()
}

fn build_annular_sector_path(
    origin: Point<Pixels>,
    cx: f32,
    cy: f32,
    r_in: f32,
    r_out: f32,
    a0: f32,
    a1: f32,
) -> Option<Path> {
    let sweep = a1 - a0;
    if r_out <= 0.0 || sweep.abs() <= 1e-5 {
        return None;
    }
    let is_full_circle = sweep.abs() >= 2.0 * PI - 1e-3;
    if is_full_circle {
        let mut builder = PathBuilder::default().with_style(PathStyle::Fill(FillOptions {
            fill_rule: FillRule::EvenOdd,
        }));
        append_rounded_rect(
            &mut builder,
            origin,
            [cx - r_out, cy - r_out, r_out * 2.0, r_out * 2.0],
            [r_out; 4],
            false,
        );
        if r_in > 1e-3 {
            append_rounded_rect(
                &mut builder,
                origin,
                [cx - r_in, cy - r_in, r_in * 2.0, r_in * 2.0],
                [r_in; 4],
                true,
            );
        }
        return builder.build().ok();
    }
    let steps = adaptive_arc_steps(r_out, sweep);
    let mut builder = PathBuilder::fill();
    let pt = |ang: f32, r: f32| {
        let (s, c) = ang.sin_cos();
        point(origin.x + px(cx + r * c), origin.y + px(cy + r * s))
    };
    builder.move_to(pt(a0, r_out));
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        builder.line_to(pt(a0 + sweep * t, r_out));
    }
    if r_in <= 1e-3 {
        builder.line_to(point(origin.x + px(cx), origin.y + px(cy)));
    } else {
        for i in (0..=steps).rev() {
            let t = i as f32 / steps as f32;
            builder.line_to(pt(a0 + sweep * t, r_in));
        }
    }
    builder.close();
    builder.build().ok()
}

fn build_stroke_path(
    origin: Point<Pixels>,
    st: &Stroke,
    resolved_clip: Option<&ClipRect>,
) -> Option<Path> {
    if let Some((center, radius)) = zero_length_round_dot(st) {
        return build_circle_path(origin, center, radius);
    }
    if st.kind == STROKE_ARC && !st.is_round_cap() {
        let r = st.end_w[0].max(0.0);
        let half_w = st.width() * 0.5;
        return build_annular_sector_path(
            origin,
            st.ctrl[0],
            st.ctrl[1],
            (r - half_w).max(0.0),
            r + half_w,
            st.ctrl[2],
            st.ctrl[3],
        );
    }
    let mut builder = PathBuilder::default().with_style(PathStyle::Stroke(stroke_options_for(st)));
    match st.kind {
        STROKE_ARC => {
            let r = st.end_w[0].max(0.0);
            let sweep = st.ctrl[3] - st.ctrl[2];
            let is_full_circle = sweep.abs() >= 2.0 * PI - 1e-3;
            let steps = adaptive_arc_steps(r, sweep);
            let pts = st.sample_arc(steps);
            if pts.len() < 2 {
                return None;
            }
            let draw_pts = if is_full_circle {
                &pts[..pts.len() - 1]
            } else {
                &pts[..]
            };
            builder.move_to(point(
                origin.x + px(draw_pts[0][0]),
                origin.y + px(draw_pts[0][1]),
            ));
            for pt in &draw_pts[1..] {
                builder.line_to(point(origin.x + px(pt[0]), origin.y + px(pt[1])));
            }
            if is_full_circle {
                builder.close();
            }
        }
        STROKE_QUAD => {
            let p0 = point(origin.x + px(st.ctrl[0]), origin.y + px(st.ctrl[1]));
            let c = point(origin.x + px(st.ctrl[2]), origin.y + px(st.ctrl[3]));
            let p1 = point(origin.x + px(st.end_w[0]), origin.y + px(st.end_w[1]));
            builder.move_to(p0);
            builder.curve_to(p1, c);
        }
        STROKE_LINE => {
            let mut a = [st.ctrl[0], st.ctrl[1]];
            let mut b = [st.end_w[0], st.end_w[1]];
            if let Some(clip) = resolved_clip
                && (a[1] - b[1]).abs() <= 0.5
                && (a[0] - b[0]).abs() > 1e-3
            {
                if !st.is_round_cap() {
                    if clip.radii.iter().any(|&r| r > 0.0) {
                        let half_w = st.end_w[2];
                        let y = 0.5 * (a[1] + b[1]);
                        let x0 = a[0].min(b[0]);
                        let bar_rect = [x0, y - half_w, (b[0] - a[0]).abs(), half_w * 2.0];
                        let (pts, _) = intersect_rect_with_rounded_clip(bar_rect, clip)?;
                        return build_polygon_path(origin, &pts);
                    }
                } else {
                    let (ca, cb) =
                        clamp_horizontal_stroke_to_rounded_clip(a, b, st.end_w[2], clip)?;
                    a = ca;
                    b = cb;
                }
            }
            builder.move_to(point(origin.x + px(a[0]), origin.y + px(a[1])));
            builder.line_to(point(origin.x + px(b[0]), origin.y + px(b[1])));
        }
        _ => {
            let p0 = point(origin.x + px(st.ctrl[0]), origin.y + px(st.ctrl[1]));
            let p1 = point(origin.x + px(st.end_w[0]), origin.y + px(st.end_w[1]));
            builder.move_to(p0);
            builder.line_to(p1);
        }
    }
    builder.build().ok()
}

fn paint_stroke(origin: Point<Pixels>, frame: &Frame, st: &Stroke, window: &mut Window) {
    let color = srgb_to_hsla(st.color_srgb_blended(frame.header.is_dark()));
    if color.a <= 0.001 || st.end_w[2] <= 0.0 {
        return;
    }
    let resolved_clip = st
        .clip_index()
        .and_then(|ix| frame.clips.get(ix))
        .filter(|clip| clip.rect[2] > 0.0 && clip.rect[3] > 0.0);
    let Some(path) = build_stroke_path(origin, st, resolved_clip) else {
        return;
    };
    if let Some(clip) = resolved_clip {
        let mask = ContentMask {
            bounds: rect_to_bounds(origin, clip.rect),
        };
        window.with_content_mask(Some(mask), |window| {
            window.paint_path(path, color);
        });
        return;
    }
    window.paint_path(path, color);
}

/// `TextRun.align` bit 2 (`UI_RUN_TRIM_CAP` in Blood `ui`): vertically center on cap height.
const RUN_TRIM_CAP: u8 = 0x04;

static GPUI_MONO_FAMILY: OnceLock<&'static str> = OnceLock::new();

#[must_use]
const fn blood_face_is_mono(face: u8) -> bool {
    face == 4 || face == 6
}

#[derive(Clone, Copy)]
enum WssOpticalBucket {
    Small,
    Text,
    Display,
}

const fn blood_windows_optical_bucket(size_pt: f32) -> WssOpticalBucket {
    if size_pt < 12.0 {
        WssOpticalBucket::Small
    } else if size_pt < 20.0 {
        WssOpticalBucket::Text
    } else {
        WssOpticalBucket::Display
    }
}

/// Match Blood's Windows DirectWrite optical-size buckets (`win/text_win.c:570-584`) using the
/// DirectWrite WSS sub-family names exposed by `GetSystemFontCollection` on Windows 11.
/// On Windows 10 where `Segoe UI Variable *` is absent, GPUI's fallback stack falls back to
/// `"Segoe UI"` and `"Arial"`.
#[must_use]
pub const fn blood_windows_sans_family(size_pt: f32) -> &'static str {
    match blood_windows_optical_bucket(size_pt) {
        WssOpticalBucket::Small => "Segoe UI Variable Small",
        WssOpticalBucket::Text => "Segoe UI Variable Text",
        WssOpticalBucket::Display => "Segoe UI Variable Display",
    }
}

fn select_mono_family_from_installed(installed: &[String]) -> &'static str {
    #[cfg(target_os = "windows")]
    const CANDIDATES: &[&str] = &["Cascadia Mono", "Consolas", "Courier New"];
    #[cfg(target_os = "macos")]
    const CANDIDATES: &[&str] = &["SF Mono", "Menlo", "Monaco"];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    const CANDIDATES: &[&str] = &[
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Noto Sans Mono",
        "monospace",
    ];

    for &candidate in CANDIDATES {
        if installed
            .iter()
            .any(|name| name.eq_ignore_ascii_case(candidate))
        {
            return candidate;
        }
    }
    CANDIDATES[0]
}

fn resolve_gpui_mono_family(window: &Window) -> &'static str {
    GPUI_MONO_FAMILY.get_or_init(|| {
        let installed = window.text_system().all_font_names();
        select_mono_family_from_installed(&installed)
    })
}

#[cfg(target_os = "windows")]
fn with_font_feature(features: FontFeatures, tag: &str, value: u32) -> FontFeatures {
    let existing = features.tag_value_list();
    if existing.iter().any(|(t, _)| t == tag) {
        return features;
    }
    let mut out = Vec::with_capacity(existing.len() + 1);
    out.extend(existing.iter().cloned());
    out.push((tag.to_owned(), value));
    FontFeatures(Arc::new(out))
}

/// Compute the vertical offset applied to `RUN_TRIM_CAP` single-line text in GPUI.
///
/// `gpui-0.3.0`'s `paint_line` places the baseline at
/// `(line_height + shaped.ascent - shaped.descent) * 0.5`, where DirectWrite supplies positive
/// `ascent = line_metrics.baseline` and positive `descent = height - baseline` (matching Blood's
/// normal baseline at `win/text_win.c:1857`). Adding this offset yields Blood's `RUN_TRIM_CAP`
/// baseline `(line_height + cap_height) * 0.5` (`win/text_win.c:1861`).
#[must_use]
pub const fn blood_gpui_trim_cap_adjust_y(
    cap_height: f32,
    shaped_ascent: f32,
    shaped_descent: f32,
) -> f32 {
    if cap_height > 0.0 {
        (cap_height - (shaped_ascent - shaped_descent)) * 0.5
    } else {
        0.0
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
struct WindowsMediumFontRegistered(bool);

#[cfg(target_os = "windows")]
impl gpui::Global for WindowsMediumFontRegistered {}

/// DirectWrite WSS sub-family names for the in-memory `wght=500` Medium clone.
///
/// Precondition: the returned family name is only registered in GPUI's font
/// system after [`ensure_blood_fonts_registered`] returns `true`.
#[must_use]
pub const fn blood_windows_medium_sans_family(size_pt: f32) -> &'static str {
    match blood_windows_optical_bucket(size_pt) {
        WssOpticalBucket::Small => windows_font::WINDOWS_MEDIUM_FAMILY_SMALL,
        WssOpticalBucket::Text => windows_font::WINDOWS_MEDIUM_FAMILY_TEXT,
        WssOpticalBucket::Display => windows_font::WINDOWS_MEDIUM_FAMILY_DISPLAY,
    }
}

/// Register the in-memory Windows `wght=500` Medium `Segoe UI Variable` clone on
/// `cx` once per [`App`], enabling exact `FACE_MEDIUM (500)` rendering in
/// Tier 2 (`VectorPod`) without `unsafe` or redistributed system fonts.
///
/// Returns `true` when the Medium clone is registered and ready for use on
/// Windows, or `false` on non-Windows platforms or if the OS font already
/// exposes a native `500` instance or could not be loaded.
pub fn ensure_blood_fonts_registered(cx: &mut App) -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Some(state) = cx.try_global::<WindowsMediumFontRegistered>() {
            return state.0;
        }
        let ok = windows_font::medium_sans_font_bytes().is_some_and(|bytes| {
            cx.text_system()
                .add_fonts(vec![Cow::Borrowed(bytes)])
                .is_ok()
        });
        cx.set_global(WindowsMediumFontRegistered(ok));
        ok
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cx;
        false
    }
}

/// Map a Blood `ui.FACE_*` slot and point size onto a GPUI [`Font`], selecting
/// the in-memory Windows `wght=500` Medium clone for `FACE_MEDIUM` (`face == 1`)
/// when [`ensure_blood_fonts_registered`] succeeds.
#[must_use]
pub fn blood_font_for_gpui_in_app(
    base: Font,
    face: u8,
    font_size: f32,
    mono_family: Option<&'static str>,
    cx: &mut App,
) -> Font {
    #[cfg(target_os = "windows")]
    {
        let mut font = blood_font_for_gpui(base, face, font_size, mono_family);
        if face == 1 && ensure_blood_fonts_registered(cx) {
            font.family = blood_windows_medium_sans_family(font_size.max(6.0)).into();
        }
        font
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = cx;
        blood_font_for_gpui(base, face, font_size, mono_family)
    }
}

/// Map a Blood `ui.FACE_*` slot and point size onto a GPUI [`Font`] matching Blood's native
/// DirectWrite / CoreText / FreeType system typography.
///
/// Note: on Windows 11, `Segoe UI Variable Text` has no named `500` instance, so
/// `FACE_MEDIUM` (`face == 1`) snaps to Semibold (`600`) when passed directly to
/// GPUI's `GetMatchingFonts` lookup. Prefer [`blood_font_for_gpui_in_app`] when
/// an [`App`] context is available so the in-memory `wght=500` clone is selected.
#[must_use]
pub fn blood_font_for_gpui(
    mut font: Font,
    face: u8,
    font_size: f32,
    mono_family: Option<&'static str>,
) -> Font {
    let size_pt = font_size.max(6.0);
    font.weight = match face {
        1 => FontWeight::MEDIUM,
        2 => FontWeight::SEMIBOLD,
        3 => FontWeight::BOLD,
        5 => FontWeight::LIGHT,
        _ => FontWeight::NORMAL,
    };
    if blood_face_is_mono(face) {
        let family = mono_family.unwrap_or({
            #[cfg(target_os = "windows")]
            {
                "Cascadia Mono"
            }
            #[cfg(target_os = "macos")]
            {
                "SF Mono"
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            {
                "DejaVu Sans Mono"
            }
        });
        font.family = family.into();
        if face == 6 {
            font.features = FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]));
        }
    } else {
        #[cfg(target_os = "windows")]
        {
            font.family = blood_windows_sans_family(size_pt).into();
            // `gpui_platform_windows` calls `IDWriteTextLayout::SetTypography` with only
            // `liga=1, clig=1, calt=1`, which silently disables OpenType `kern` in DirectWrite
            // unless `kern=1` is explicitly present.
            font.features = with_font_feature(font.features, "kern", 1);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = size_pt;
        }
    }
    font
}

fn split_text_run_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

fn paint_text_run(
    origin: Point<Pixels>,
    frame: &Frame,
    run: &TextRun,
    window: &mut Window,
    cx: &mut App,
) {
    if run.rgba[3] == 0
        || !run.font_size.is_finite()
        || run.font_size <= 0.0
        || run.rect[2] <= 0.0
        || run.rect[3] <= 0.0
    {
        return;
    }
    let text = run.text(&frame.text);
    if text.is_empty() {
        return;
    }
    let size_pt = run.font_size.max(6.0);
    let mono_family = blood_face_is_mono(run.face).then(|| resolve_gpui_mono_family(window));
    let font = blood_font_for_gpui_in_app(
        window.text_style().font(),
        run.face,
        size_pt,
        mono_family,
        cx,
    );
    let font_size = px(size_pt);
    let color = srgb_to_hsla([
        f32::from(run.rgba[0]) / 255.0,
        f32::from(run.rgba[1]) / 255.0,
        f32::from(run.rgba[2]) / 255.0,
        f32::from(run.rgba[3]) / 255.0,
    ]);
    let is_trim_cap = (run.align & RUN_TRIM_CAP) != 0;
    let is_multiline = (!is_trim_cap && run.rect[3] > size_pt * 2.2) || text.contains('\n');
    let (align, align_width) = match run.align_kind() {
        1 => (TextAlign::Center, Some(px(run.rect[2].max(0.0)))),
        2 => (TextAlign::Right, Some(px(run.rect[2].max(0.0)))),
        _ => (TextAlign::Left, None),
    };
    let base_x = origin.x + px(run.rect[0] + run.shift[0]);
    let base_y = origin.y + px(run.rect[1] + run.shift[1]);
    let font_id = window.text_system().resolve_font(&font);
    let cap_height = window.text_system().cap_height(font_id, font_size);
    let natural_pitch = px((f32::from(window.text_system().ascent(font_id, font_size))
        + f32::from(window.text_system().descent(font_id, font_size)).abs())
    .max(size_pt * 1.15));
    let mut paint_all = |window: &mut Window| {
        if is_multiline {
            let wrap_width = px(run.rect[2].max(1.0));
            let mut cur_y = base_y;
            for raw_line in split_text_run_lines(text) {
                if raw_line.is_empty() {
                    cur_y += natural_pitch;
                    continue;
                }
                let gpui_run = GpuiRun {
                    len: raw_line.len(),
                    font: font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                if let Ok(wrapped_lines) = window.text_system().shape_text(
                    raw_line.to_owned().into(),
                    font_size,
                    &[gpui_run],
                    Some(wrap_width),
                    None,
                ) {
                    for wrapped in wrapped_lines {
                        let _ = wrapped.paint(
                            point(base_x, cur_y),
                            natural_pitch,
                            align,
                            None,
                            window,
                            cx,
                        );
                        cur_y += natural_pitch * (wrapped.wrap_boundaries.len() + 1) as f32;
                    }
                } else {
                    let fallback_run = GpuiRun {
                        len: raw_line.len(),
                        font: font.clone(),
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = window.text_system().shape_line(
                        raw_line.to_owned().into(),
                        font_size,
                        &[fallback_run],
                        None,
                    );
                    let _ = shaped.paint(
                        point(base_x, cur_y),
                        natural_pitch,
                        align,
                        align_width,
                        window,
                        cx,
                    );
                    cur_y += natural_pitch;
                }
            }
        } else {
            let gpui_run = GpuiRun {
                len: text.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                text.to_owned().into(),
                font_size,
                &[gpui_run],
                None,
            );
            let line_height = px(run.rect[3].max(1.0));
            let y_adjust = if is_trim_cap {
                px(blood_gpui_trim_cap_adjust_y(
                    f32::from(cap_height),
                    f32::from(shaped.ascent),
                    f32::from(shaped.descent),
                ))
            } else {
                px(0.0)
            };
            let pos = point(base_x, base_y + y_adjust);
            let _ = shaped.paint(pos, line_height, align, align_width, window, cx);
        }
    };
    if run.has_clip() {
        let mask = ContentMask {
            bounds: rect_to_bounds(origin, run.clip),
        };
        window.with_content_mask(Some(mask), paint_all);
    } else {
        paint_all(window);
    }
}

fn mount_native_slot(slot: &NativeSlotRect, child: AnyElement) -> Option<AnyElement> {
    let [cx, cy, cw, ch] = slot.clipped_bounds()?;
    let [x, y, w, h] = slot.rect;

    let mut inner = div()
        .absolute()
        .left(px(x - cx))
        .top(px(y - cy))
        .w(px(w))
        .h(px(h))
        .overflow_hidden();
    if slot.radii[0] > 0.0 {
        inner = inner.rounded_tl(px(slot.radii[0]));
    }
    if slot.radii[1] > 0.0 {
        inner = inner.rounded_tr(px(slot.radii[1]));
    }
    if slot.radii[2] > 0.0 {
        inner = inner.rounded_br(px(slot.radii[2]));
    }
    if slot.radii[3] > 0.0 {
        inner = inner.rounded_bl(px(slot.radii[3]));
    }

    let mut outer = div();
    for button in BUTTONS {
        outer = outer
            .on_mouse_down(button, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(button, |_, _, cx| cx.stop_propagation());
    }
    Some(
        outer
            .absolute()
            .left(px(cx))
            .top(px(cy))
            .w(px(cw))
            .h(px(ch))
            .overflow_hidden()
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_key_down(|_, _, cx| cx.stop_propagation())
            .child(inner.child(child))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_utf8_conversion_handles_multibyte_cjk_cyrillic_and_emoji() {
        let s = "AПривіт🌸Z";
        // 'A' (1 u16, 1B), 6 Cyrillic chars (6 u16, 12B), '🌸' (2 u16, 4B), 'Z' (1 u16, 1B)
        assert_eq!(utf16_to_utf8_offset(s, 0), 0);
        assert_eq!(utf16_to_utf8_offset(s, 1), 1);
        assert_eq!(utf16_to_utf8_offset(s, 7), 13);
        // Mid-surrogate (8) snaps safely to a valid char boundary without panicking!
        assert!(s.is_char_boundary(utf16_to_utf8_offset(s, 8)));
        assert_eq!(utf16_to_utf8_offset(s, 9), 17);
        assert_eq!(utf16_to_utf8_offset(s, 10), 18);
        assert_eq!(utf8_to_utf16_offset(s, 13), 7);
        assert_eq!(utf8_to_utf16_offset(s, 17), 9);
    }

    #[test]
    fn split_text_run_lines_strips_newlines_for_gpui_shape_line() {
        let lines = split_text_run_lines("Line one\r\nLine two\n\nLine four");
        assert_eq!(lines, vec!["Line one", "Line two", "", "Line four"]);
        for line in lines {
            assert!(!line.contains('\n') && !line.contains('\r'));
        }
    }

    #[test]
    fn gpui_ctrl_maps_to_blood_super_on_non_macos_and_printable_key_guard_works() {
        let ctrl_mods = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let mapped = gpui_mods_to_blood(ctrl_mods);
        #[cfg(target_os = "macos")]
        assert_eq!(mapped, keys::MOD_CTRL);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(mapped, keys::MOD_SUPER);

        let printable = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::default(),
                key: "a".to_owned(),
                key_char: Some("a".to_owned()),
            },
            is_held: false,
            prefer_character_input: true,
        };
        assert!(is_gpui_printable_key(&printable));

        let shortcut = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: ctrl_mods,
                key: "c".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(!is_gpui_printable_key(&shortcut));

        let escape = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: Modifiers::default(),
                key: "escape".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(!is_gpui_printable_key(&escape));
    }

    #[test]
    fn blood_font_for_gpui_maps_weights_windows_opsz_buckets_and_mono_faces() {
        let base = gpui::font(".SystemUIFont");

        let small = blood_font_for_gpui(base.clone(), 5, 11.0, None);
        assert_eq!(small.weight, FontWeight::LIGHT);
        #[cfg(target_os = "windows")]
        assert_eq!(small.family.as_ref(), "Segoe UI Variable Small");

        let body = blood_font_for_gpui(base.clone(), 0, 14.0, None);
        assert_eq!(body.weight, FontWeight::NORMAL);
        #[cfg(target_os = "windows")]
        assert_eq!(body.family.as_ref(), "Segoe UI Variable Text");

        let medium = blood_font_for_gpui(base.clone(), 1, 14.0, None);
        assert_eq!(medium.weight, FontWeight::MEDIUM);

        let semibold = blood_font_for_gpui(base.clone(), 2, 16.0, None);
        assert_eq!(semibold.weight, FontWeight::SEMIBOLD);

        let display = blood_font_for_gpui(base.clone(), 3, 24.0, None);
        assert_eq!(display.weight, FontWeight::BOLD);
        #[cfg(target_os = "windows")]
        assert_eq!(display.family.as_ref(), "Segoe UI Variable Display");

        let mono = blood_font_for_gpui(base.clone(), 4, 13.0, Some("Consolas"));
        assert_eq!(mono.weight, FontWeight::NORMAL);
        assert_eq!(mono.family.as_ref(), "Consolas");
        assert!(mono.features.tag_value_list().is_empty());

        let tmono = blood_font_for_gpui(base, 6, 13.0, Some("Cascadia Mono"));
        assert_eq!(tmono.family.as_ref(), "Cascadia Mono");
        assert_eq!(tmono.features.tag_value_list(), &[("tnum".to_owned(), 1)]);

        let picked =
            select_mono_family_from_installed(&["Arial".to_owned(), "Consolas".to_owned()]);
        #[cfg(target_os = "windows")]
        assert_eq!(picked, "Consolas");
        let _ = picked;
    }

    #[test]
    fn blood_windows_medium_sans_family_matches_optical_buckets() {
        assert_eq!(
            blood_windows_medium_sans_family(10.0),
            windows_font::WINDOWS_MEDIUM_FAMILY_SMALL
        );
        assert_eq!(
            blood_windows_medium_sans_family(11.99),
            windows_font::WINDOWS_MEDIUM_FAMILY_SMALL
        );
        assert_eq!(
            blood_windows_medium_sans_family(12.0),
            windows_font::WINDOWS_MEDIUM_FAMILY_TEXT
        );
        assert_eq!(
            blood_windows_medium_sans_family(19.99),
            windows_font::WINDOWS_MEDIUM_FAMILY_TEXT
        );
        assert_eq!(
            blood_windows_medium_sans_family(20.0),
            windows_font::WINDOWS_MEDIUM_FAMILY_DISPLAY
        );
        assert_eq!(
            blood_windows_medium_sans_family(30.0),
            windows_font::WINDOWS_MEDIUM_FAMILY_DISPLAY
        );
    }

    #[test]
    fn gpui_windows_sans_enables_kerning_and_trim_cap_baseline_matches_blood() {
        let base = gpui::font(".SystemUIFont");
        #[cfg(target_os = "windows")]
        {
            for face in [0u8, 1, 2, 3, 5] {
                for size in [10.0f32, 14.0, 24.0] {
                    let f = blood_font_for_gpui(base.clone(), face, size, None);
                    assert!(
                        f.features
                            .tag_value_list()
                            .iter()
                            .any(|(tag, val)| tag == "kern" && *val == 1),
                        "expected kern=1 on Windows sans face={face} size={size}"
                    );
                }
            }
            // Existing caller features are preserved alongside `kern=1`.
            let mut with_feat = base.clone();
            with_feat.features = FontFeatures(Arc::new(vec![("ss01".to_owned(), 1)]));
            let merged = blood_font_for_gpui(with_feat, 2, 24.0, None);
            assert_eq!(
                merged.features.tag_value_list(),
                &[("ss01".to_owned(), 1), ("kern".to_owned(), 1)]
            );
            // Mono does not receive `kern=1`.
            let mono = blood_font_for_gpui(base.clone(), 4, 13.0, Some("Cascadia Mono"));
            assert!(mono.features.tag_value_list().is_empty());
        }
        let _ = base;

        // Verify exact match to Blood's `win/text_win.c:1857-1861` baseline for both
        // Segoe UI Variable Text (sans) and Cascadia Mono across small/text/display sizes.
        let metrics = [
            // (ascent/upm, descent/upm, cap/upm)
            (2210.0f32 / 2048.0, 514.0 / 2048.0, 1434.0 / 2048.0),
            (1900.0f32 / 2048.0, 480.0 / 2048.0, 1420.0 / 2048.0),
        ];
        for (asc_r, desc_r, cap_r) in metrics {
            for size in [10.0f32, 11.0, 12.0, 14.0, 16.0, 20.0, 24.0, 30.0] {
                let asc = size * asc_r;
                let desc = size * desc_r;
                let cap = size * cap_r;
                for h in [16.0f32, 20.0, 28.0, 36.0] {
                    let normal_base = (h + asc - desc) * 0.5;
                    let adjust = blood_gpui_trim_cap_adjust_y(cap, asc, desc);
                    let trim_base = normal_base + adjust;
                    let expected_trim = (h + cap) * 0.5;
                    assert!(
                        (trim_base - expected_trim).abs() < 1e-4,
                        "size={size} h={h}: got {trim_base}, expected {expected_trim}"
                    );
                }
            }
        }
        // Cascadia Mono has ascent - descent == capHeight, so trim adjustment is zero.
        assert_eq!(
            blood_gpui_trim_cap_adjust_y(
                13.0 * 1420.0 / 2048.0,
                13.0 * 1900.0 / 2048.0,
                13.0 * 480.0 / 2048.0
            ),
            0.0
        );
        // Zero/missing cap height leaves baseline untouched.
        assert_eq!(blood_gpui_trim_cap_adjust_y(0.0, 15.1, 3.5), 0.0);
    }

    #[test]
    fn rounded_clip_corner_inheritance_and_stroke_clamping_trim_pill_ends() {
        let capsule = ClipRect {
            rect: [10.0, 20.0, 200.0, 20.0],
            radii: [9.5, 9.5, 9.5, 9.5],
        };
        // Leftmost Hue band inherits TL/BL capsule radii, middle band stays square, rightmost inherits TR/BR.
        assert_eq!(
            inherit_rounded_clip_corners([10.0, 20.0, 34.0, 20.0], [0.0; 4], Some(capsule)),
            [9.5, 0.0, 0.0, 9.5]
        );
        assert_eq!(
            inherit_rounded_clip_corners([44.0, 20.0, 34.0, 20.0], [0.0; 4], Some(capsule)),
            [0.0; 4]
        );
        assert_eq!(
            inherit_rounded_clip_corners([176.0, 20.0, 34.0, 20.0], [0.0; 4], Some(capsule)),
            [0.0, 9.5, 9.5, 0.0]
        );

        // Checkerboard horizontal stroke wholly inside the corner notch outside the capsule cap is
        // trimmed away, while a stroke spanning past the cap edge is inset cleanly inside the chord.
        assert!(
            clamp_horizontal_stroke_to_rounded_clip([10.0, 24.0], [18.0, 24.0], 4.0, &capsule)
                .is_none()
        );
        let (a, b) =
            clamp_horizontal_stroke_to_rounded_clip([14.0, 24.0], [26.0, 24.0], 4.0, &capsule)
                .expect("stroke extending into capsule body");
        assert!(
            a[0] >= 19.0,
            "expected left edge inset inside capsule cap, got {}",
            a[0]
        );
        assert_eq!(b[0], 26.0);
    }

    #[test]
    fn clamped_radii_match_pill_caps_and_sanitize_invalid_values() {
        assert_eq!(
            clamped_radii([10.0, 20.0, 120.0, 36.0], [999.0, 18.0, -4.0, f32::NAN]),
            [18.0, 18.0, 0.0, 0.0]
        );
        assert_eq!(
            clamped_radii([0.0, 0.0, 16.0, 32.0], [20.0; 4]),
            [8.0, 8.0, 8.0, 8.0]
        );
        assert_eq!(clamped_radii([0.0, 0.0, 0.0, 12.0], [6.0; 4]), [0.0; 4]);
    }

    #[test]
    fn strokes_support_round_caps_dots_annular_sectors_and_full_circles() {
        let origin = point(px(0.0), px(0.0));
        // Zero-length round-capped line (`Sparkline` endpoint dot).
        let dot = Stroke {
            ctrl: [48.0, 12.0, 0.0, 0.0],
            end_w: [48.0, 12.0, 3.0],
            ink_premul: [0.6, 0.05, 0.1, 1.0],
            kind: STROKE_LINE,
            clip_ix: u32::MAX,
            flags: blood_bridge::abi::STROKE_CAP_ROUND,
        };
        assert_eq!(zero_length_round_dot(&dot), Some(([48.0, 12.0], 3.0)));
        assert!(build_stroke_path(origin, &dot, None).is_some());

        // Round-capped arc uses round caps/joins and scales segment density with radius.
        let round_arc = Stroke {
            ctrl: [100.0, 100.0, -PI * 0.5, PI * 1.45],
            end_w: [80.0, 0.0, 6.0],
            ink_premul: [0.4, 0.2, 0.8, 1.0],
            kind: STROKE_ARC,
            clip_ix: u32::MAX,
            flags: blood_bridge::abi::STROKE_CAP_ROUND,
        };
        let opts = stroke_options_for(&round_arc);
        assert_eq!(opts.line_cap, LineCap::Round);
        assert_eq!(opts.line_join, LineJoin::Round);
        assert!(
            adaptive_arc_steps(80.0, PI * 1.95) >= 64,
            "large-radius arcs need smooth high-density chords"
        );
        assert!(zero_length_round_dot(&round_arc).is_none());
        assert!(build_stroke_path(origin, &round_arc, None).is_some());

        // Full-circle round-capped arc closes cleanly without duplicating endpoints.
        let full_round_arc = Stroke {
            ctrl: [100.0, 100.0, 0.0, 2.0 * PI],
            ..round_arc
        };
        assert!(build_stroke_path(origin, &full_round_arc, None).is_some());

        // Butt-capped partial annular sector (`DonutChart`), full-circle track (`RadialChart`),
        // and zero-inner-radius pie wedge (`PieChart`) all produce valid solid fill paths.
        let donut = Stroke {
            flags: 0,
            ..round_arc
        };
        assert_eq!(stroke_options_for(&donut).line_cap, LineCap::Butt);
        assert!(build_stroke_path(origin, &donut, None).is_some());
        let full_track = Stroke {
            ctrl: [100.0, 100.0, 0.0, 2.0 * PI],
            flags: 0,
            ..round_arc
        };
        assert!(build_stroke_path(origin, &full_track, None).is_some());
        let pie = Stroke {
            ctrl: [100.0, 100.0, 0.0, PI * 0.5],
            end_w: [20.0, 0.0, 20.0],
            flags: 0,
            ..donut
        };
        assert!(build_stroke_path(origin, &pie, None).is_some());

        // Degenerate butt-capped dot produces no filled circle.
        let butt_dot = Stroke { flags: 0, ..dot };
        assert_eq!(zero_length_round_dot(&butt_dot), None);
    }

    #[test]
    fn hue_slider_bands_and_skeleton_clip_exactly_to_rounded_rect() {
        let origin = point(px(0.0), px(0.0));
        // Hue slider capsule `[390, 759, 223, 19]`, `r = 9.5`, band 0 width `9px` (< `r`!).
        let capsule = ClipRect {
            rect: [390.0, 759.0, 223.0, 19.0],
            radii: [9.5; 4],
        };
        let band0 = [390.0, 759.0, 9.0, 19.0];
        let band1 = [399.0, 759.0, 9.0, 19.0];
        let band_mid = [450.0, 759.0, 9.0, 19.0];
        let band_last = [604.0, 759.0, 9.0, 19.0];
        assert!(rounded_clip_cuts_rect(band0, &capsule));
        assert!(rounded_clip_cuts_rect(band1, &capsule));
        assert!(!rounded_clip_cuts_rect(band_mid, &capsule));
        assert!(rounded_clip_cuts_rect(band_last, &capsule));

        let (pts0, b0) = intersect_rect_with_rounded_clip(band0, &capsule).expect("band 0 visible");
        assert!(
            pts0.len() >= 10,
            "band 0 must trace full curved capsule arc"
        );
        for &p in &pts0 {
            assert!(
                point_in_rounded_clip(p, &capsule),
                "vertex {p:?} escaped capsule clip!"
            );
        }
        // Top-left corner at x=390, y=759 must be excluded; vertex at x=390 sits near mid-height.
        assert!((b0[0] - 390.0).abs() < 1e-3 && (b0[2] - 9.0).abs() < 1e-3);
        let left_ys: Vec<f32> = pts0
            .iter()
            .filter(|p| (p[0] - 390.0).abs() < 0.05)
            .map(|p| p[1])
            .collect();
        assert!(
            left_ys.iter().all(|&y| (y - 768.5).abs() < 1.5),
            "expected curved left cap centered at y=768.5, got {left_ys:?}"
        );
        assert!(build_polygon_path(origin, &pts0).is_some());

        // Rightmost band stays strictly inside the capsule's right arc as well.
        let (pts_last, _) =
            intersect_rect_with_rounded_clip(band_last, &capsule).expect("band last visible");
        assert!(pts_last.iter().all(|&p| point_in_rounded_clip(p, &capsule)));

        // Non-zero horizontal round-capped stroke inside a capsule clip is trimmed to the chord,
        // while a zero-length round dot survives intact (preserving `Sparkline` endpoint dot).
        let round_horiz = Stroke {
            ctrl: [390.0, 768.5, 0.0, 0.0],
            end_w: [440.0, 768.5, 9.5],
            ink_premul: [0.8, 0.1, 0.1, 1.0],
            kind: STROKE_LINE,
            clip_ix: 0,
            flags: blood_bridge::abi::STROKE_CAP_ROUND,
        };
        let (ra, rb) =
            clamp_horizontal_stroke_to_rounded_clip([390.0, 768.5], [440.0, 768.5], 9.5, &capsule)
                .expect("round horizontal stroke survives");
        assert!((ra[0] - 399.5).abs() < 1e-3 && (rb[0] - 440.0).abs() < 1e-3);
        assert!(build_stroke_path(origin, &round_horiz, Some(&capsule)).is_some());

        let dot = Stroke {
            ctrl: [392.0, 761.0, 0.0, 0.0],
            end_w: [392.0, 761.0, 3.0],
            ink_premul: [0.6, 0.05, 0.1, 1.0],
            kind: STROKE_LINE,
            clip_ix: 0,
            flags: blood_bridge::abi::STROKE_CAP_ROUND,
        };
        assert!(build_stroke_path(origin, &dot, Some(&capsule)).is_some());

        // Skeleton: full-height butt-capped horizontal STROKE_LINE inside rounded ClipRect (`r=4`).
        let skel_clip = ClipRect {
            rect: [366.0, 330.0, 200.0, 20.0],
            radii: [4.0; 4],
        };
        let skel = Stroke {
            ctrl: [366.0, 340.0, 0.0, 0.0],
            end_w: [566.0, 340.0, 10.0],
            ink_premul: [0.9, 0.9, 0.9, 1.0],
            kind: STROKE_LINE,
            clip_ix: 0,
            flags: 0,
        };
        let (skel_pts, skel_bounds) =
            intersect_rect_with_rounded_clip([366.0, 330.0, 200.0, 20.0], &skel_clip)
                .expect("skeleton bar visible");
        assert!(
            (skel_bounds[0] - 366.0).abs() < 1e-3 && (skel_bounds[2] - 200.0).abs() < 1e-3,
            "skeleton must span full [366, 566] without 4px inset, got {skel_bounds:?}"
        );
        assert!(
            skel_pts
                .iter()
                .all(|&p| point_in_rounded_clip(p, &skel_clip))
        );
        assert!(
            !skel_pts
                .iter()
                .any(|&p| (p[0] - 366.0).abs() < 0.01 && (p[1] - 330.0).abs() < 0.01),
            "skeleton sharp top-left corner must be rounded off"
        );
        assert!(build_stroke_path(origin, &skel, Some(&skel_clip)).is_some());
    }

    #[test]
    fn focus_ring_path_preserves_fractional_width_and_symmetric_inset() {
        let origin = point(px(0.0), px(0.0));
        // Verify exact clamped outer/inner ring bounds and radii for Button, ToggleButton, Switch.
        let cases = [
            // (pill_rect, pill_r, border_w)
            ([32.0f32, 131.0, 124.0, 35.0], 17.5f32, 1.5f32), // Button
            ([176.0, 131.0, 96.0, 35.0], 17.5, 1.5),          // ToggleButton
            ([210.0, 210.0, 44.0, 24.0], 12.0, 1.5),          // Switch
        ];
        for ([px_x, px_y, pw, ph], pr, bw) in cases {
            let ring_rect = [px_x - 3.5, px_y - 3.5, pw + 7.0, ph + 7.0];
            let ring_radii = [pr + 3.5; 4];
            let outer_r = clamped_radii(ring_rect, ring_radii);
            let inner_rect = [
                ring_rect[0] + bw,
                ring_rect[1] + bw,
                ring_rect[2] - 2.0 * bw,
                ring_rect[3] - 2.0 * bw,
            ];
            let inner_r = clamped_radii(inner_rect, outer_r.map(|r| (r - bw).max(0.0)));
            // Outer and inner rects are symmetrically inset by exact `border_w` on all 4 sides.
            assert!((inner_rect[0] - ring_rect[0] - bw).abs() < 1e-4);
            assert!((inner_rect[1] - ring_rect[1] - bw).abs() < 1e-4);
            assert!(
                ((ring_rect[0] + ring_rect[2]) - (inner_rect[0] + inner_rect[2]) - bw).abs() < 1e-4
            );
            assert!(
                ((ring_rect[1] + ring_rect[3]) - (inner_rect[1] + inner_rect[3]) - bw).abs() < 1e-4
            );
            assert!(
                outer_r
                    .iter()
                    .zip(inner_r.iter())
                    .all(|(o, i)| (o - i - bw).abs() < 1e-4)
            );
            assert!(build_rounded_ring_path(origin, ring_rect, ring_radii, bw).is_some());
        }
        // Tiny box smaller than `2 * border_w` fills cleanly without panicking.
        assert!(build_rounded_ring_path(origin, [0.0, 0.0, 2.0, 2.0], [1.0; 4], 1.5).is_some());
        assert!(build_rounded_ring_path(origin, [0.0, 0.0, 0.0, 10.0], [0.0; 4], 1.5).is_none());

        // Filled + fractional 1.5pt border badge (`chip.blood:51`) builds a valid inset ring.
        let badge_rect = [10.0f32, 20.0, 64.0, 22.0];
        let badge_radii = [11.0; 4];
        assert!(build_rounded_ring_path(origin, badge_rect, badge_radii, 1.5).is_some());
        // Inherited clip radii > min(w, h) * 0.5 are NOT shrunk, matching Blood `clip_coverage`.
        let oversize = ClipRect {
            rect: [0.0, 0.0, 20.0, 10.0],
            radii: [12.0, 0.0, 0.0, 0.0],
        };
        assert_eq!(sanitize_clip_radii(oversize.radii), [12.0, 0.0, 0.0, 0.0]);
        assert!(rounded_clip_cuts_rect([0.0, 0.0, 20.0, 10.0], &oversize));
        let (ov_pts, ov_bounds) =
            intersect_rect_with_rounded_clip([0.0, 0.0, 20.0, 10.0], &oversize)
                .expect("oversize-radius clip intersection");
        // Independent circle-equation check against (cx=12, cy=12, r=12) — NOT reusing helper.
        let expected_min_x = 12.0 - (12.0f32 * 12.0 - 2.0 * 2.0).sqrt();
        assert!(
            (ov_bounds[0] - expected_min_x).abs() < 0.02,
            "expected un-shrunk min_x={expected_min_x}, got {}",
            ov_bounds[0]
        );
        assert!((ov_bounds[0] + ov_bounds[2] - 20.0).abs() < 1e-3);
        assert!(ov_bounds[1].abs() < 1e-3 && (ov_bounds[1] + ov_bounds[3] - 10.0).abs() < 1e-3);
        for &[x, y] in &ov_pts {
            assert!((0.0..=20.001).contains(&x) && (0.0..=10.001).contains(&y));
            if x < 12.0 && y < 12.0 {
                let d2 = (x - 12.0) * (x - 12.0) + (y - 12.0) * (y - 12.0);
                assert!(
                    d2 <= 12.0 * 12.0 + 0.05,
                    "vertex ({x}, {y}) escaped r=12 circle (d2={d2})"
                );
            }
        }
    }

    #[test]
    fn wake_scheduler_ticks_continuously_cancels_stale_and_idles_at_zero_timers() {
        let mut sched = WakeScheduler::default();
        assert_eq!(sched.plan(Wakeup::Idle, 1_000_000), WakeAction::None);
        assert!(!sched.is_armed());

        let WakeAction::NextFrame { generation: g1 } = sched.plan(Wakeup::Now, 1_000_000) else {
            panic!("expected NextFrame for Wakeup::Now");
        };
        assert!(sched.is_armed());
        // Duplicate Wakeup::Now while frame callback is pending schedules nothing extra.
        assert_eq!(sched.plan(Wakeup::Now, 2_000_000), WakeAction::None);

        // Idle cancels pending generation so late callback becomes a no-op.
        assert_eq!(sched.plan(Wakeup::Idle, 3_000_000), WakeAction::None);
        assert!(!sched.is_armed());
        assert!(!sched.on_next_frame_fired(g1));

        // Transitioning Now -> idle -> Now: stale g1 callback must NOT clear active g2 flag!
        let WakeAction::NextFrame { generation: g2 } = sched.plan(Wakeup::Now, 4_000_000) else {
            panic!("expected NextFrame for second Wakeup::Now");
        };
        assert!(!sched.on_next_frame_fired(g1));
        assert!(sched.is_armed());
        assert!(sched.on_next_frame_fired(g2));
        assert!(!sched.is_armed());

        // Wakeup::At arms a single timer for remaining duration; Wakeup::Now supersedes it.
        let WakeAction::Timer {
            generation: gt,
            delay_ns,
        } = sched.plan(Wakeup::At(20_000_000), 5_000_000)
        else {
            panic!("expected Timer for Wakeup::At");
        };
        assert_eq!(delay_ns, 15_000_000);
        let WakeAction::NextFrame { generation: g3 } = sched.plan(Wakeup::Now, 6_000_000) else {
            panic!("expected NextFrame superseding Timer");
        };
        assert!(!sched.on_timer_fired(gt));
        assert!(sched.on_next_frame_fired(g3));
    }

    #[test]
    fn gpui_scroll_packs_pixel_phases_and_discrete_line_notches() {
        for (touch_phase, expected_phase) in [
            (TouchPhase::Started, keys::WHEEL_PHASE_BEGAN),
            (TouchPhase::Moved, keys::WHEEL_PHASE_CHANGED),
            (TouchPhase::Ended, keys::WHEEL_PHASE_ENDED),
            (TouchPhase::Cancelled, keys::WHEEL_PHASE_CANCELLED),
        ] {
            let ev = ScrollEvent {
                delta: ScrollDelta::Pixels(point(px(1.5), px(-12.0))),
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                touch_phase,
                ..ScrollEvent::default()
            };
            let (dx, dy, mods) = gpui_scroll_to_blood(&ev);
            assert_eq!((dx, dy), (1.5, -12.0));
            assert_eq!(mods & keys::MOD_SHIFT, keys::MOD_SHIFT);
            assert_eq!(
                (mods & keys::WHEEL_PHASE_MASK) >> keys::WHEEL_PHASE_SHIFT,
                expected_phase
            );
            assert_eq!(mods & keys::WHEEL_MOMENTUM_MASK, 0);
            assert_ne!(mods & keys::WHEEL_PRECISE, 0);
            assert_eq!(mods & keys::WHEEL_NOTCH, 0);
        }

        let line_step = if cfg!(target_os = "windows") {
            100.0 / 3.0
        } else {
            40.0
        };
        let ev = ScrollEvent {
            delta: ScrollDelta::Lines(point(0.0, -1.0)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            ..ScrollEvent::default()
        };
        let (dx, dy, mods) = gpui_scroll_to_blood(&ev);
        assert_eq!(dx, 0.0);
        assert!((dy + line_step).abs() < 1e-4);
        assert_eq!(mods, keys::WHEEL_NOTCH);
    }
}
