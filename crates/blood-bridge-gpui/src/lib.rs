//! Generic GPUI `0.3.0` adapter for [`blood_bridge`].
//!
//! Renders any Blood [`BridgeSession`] inside GPUI with:
//! - **Tier 1 (`RenderTier::GpuPixels`)**: Cross-platform `BGRA8`
//!   [`gpui::RenderImage`] painted in O(1) via `Window::paint_image` with
//!   explicit `Window::drop_image` / `cx.on_release` cleanup (zero sprite-atlas leaks).
//! - **Tier 2 (`RenderTier::VectorPod`)**: Native GPU vector painting
//!   (`Window::paint_quad`, `Window::paint_path`, `text_system().shape_line`,
//!   `Window::with_content_mask`), window-root overlay escape via
//!   [`gpui::deferred`] with interactive overlay hit forwarding, and true
//!   intrinsic Blood sizing via `Window::request_keyed_measured_layout`.
//! - **`HostVTable` parity**: UTF-16-safe [`gpui::EntityInputHandler`] native
//!   OS IME, `Window::set_cursor_style`, monotonic `web_time::Instant` +
//!   `Window::on_next_frame` animation stepping (`Wakeup::Idle` = 0% idle CPU),
//!   window-level `DispatchPhase::Capture` pointer capture, clipboard sync, and
//!   host-owned `NativeSlot` mounting.

pub use blood_bridge as bridge;
pub use blood_bridge::{
    BloodInput, BridgeEvent, BridgeSession, CursorKind, EditOp, Frame, ImeState, NativeSlotRect,
    PixelFrame, RenderTier, Wakeup,
};

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use blood_bridge::abi::{STROKE_ARC, STROKE_LINE, STROKE_QUAD};
use blood_bridge::{ClipRect, Quad, Stroke, TextRun, Tri, keys, linear_premul_to_srgb_blend};
use gpui::{
    AnyElement, App, AvailableSpace, Background, BorderStyle, Bounds, BoxShadow, ClipboardItem,
    ContentMask, Context, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId,
    ElementInputHandler, EntityInputHandler, FocusHandle, Focusable, Font, FontFeatures,
    FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement,
    KeyDownEvent, LayoutId, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, Render, RenderImage, Rgba, ScrollDelta, ScrollEvent, Size, Style,
    TextAlign, TextRun as GpuiRun, UTF16Selection, Window, bounds, canvas, deferred, div,
    linear_color_stop, linear_gradient, point, prelude::*, px, size,
};
use image::{Frame as ImageFrame, RgbaImage};
use smallvec::smallvec;
use web_time::Instant;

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
/// via [`EntityInputHandler::replace_text_in_range`].
#[must_use]
pub fn is_gpui_printable_key(ev: &KeyDownEvent) -> bool {
    let mods = ev.keystroke.modifiers;
    if mods.control || mods.platform || mods.alt {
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
    marked_text: String,
    marked_range_utf16: Option<Range<usize>>,
    pointer_captured: bool,
    last_origin: Point<Pixels>,
    slot_builder: Option<SlotBuilder>,
    on_events: Option<EventHandler>,
    use_intrinsic_measure: bool,
    fit_viewport: bool,
    wake_generation: u64,
    next_frame_scheduled: bool,
    _release_sub: gpui::Subscription,
}

impl BloodBridgeView {
    /// Wrap an open [`BridgeSession`] inside a GPUI view.
    #[must_use]
    pub fn new(session: BridgeSession, cx: &mut Context<'_, Self>) -> Self {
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
            focus_handle: cx.focus_handle(),
            clock_epoch: Instant::now(),
            now_ns: 1_000_000,
            cached_image: None,
            cached_image_seq: 0,
            retired_images: Vec::new(),
            marked_text: String::new(),
            marked_range_utf16: None,
            pointer_captured: false,
            last_origin: Point::default(),
            slot_builder: None,
            on_events: None,
            use_intrinsic_measure: false,
            fit_viewport: false,
            wake_generation: 0,
            next_frame_scheduled: false,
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

    /// Forward a [`BloodInput`] into Blood and synchronize GPUI `HostVTable` state.
    pub fn dispatch_input(
        &mut self,
        input: &BloodInput,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let now_ns = self.monotonic_now_ns();
        let events = self.session.step(now_ns, input)?;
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

    fn after_step(
        &mut self,
        events: Vec<BridgeEvent>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.refresh_gpu_image_cache();
        self.flush_retired_images(window);

        if self.session.header().clipboard_dirty()
            && let Ok(Some(copied)) = self.session.take_clipboard()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(copied));
        }

        // Push-based Wakeup scheduling (`Wakeup::Idle` schedules zero timers -> 0% idle CPU).
        match self.session.wakeup() {
            Wakeup::Idle => {
                self.wake_generation = self.wake_generation.wrapping_add(1);
                self.next_frame_scheduled = false;
            }
            Wakeup::Now => {
                if !self.next_frame_scheduled {
                    self.next_frame_scheduled = true;
                    let weak = cx.entity().downgrade();
                    let wake_gen = self.wake_generation;
                    window.on_next_frame(move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.next_frame_scheduled = false;
                            if this.wake_generation == wake_gen {
                                let _ = this.dispatch_input(&BloodInput::Tick, window, cx);
                            }
                        });
                    });
                }
            }
            Wakeup::At(deadline_ns) => {
                let now_ns = self.monotonic_now_ns();
                let delay_ns = deadline_ns.saturating_sub(now_ns).max(1_000_000);
                self.wake_generation = self.wake_generation.wrapping_add(1);
                self.next_frame_scheduled = false;
                let wake_gen = self.wake_generation;
                cx.spawn_in(window, async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_nanos(delay_ns))
                        .await;
                    let _ = weak.update_in(cx, |this, window, cx| {
                        if this.wake_generation == wake_gen {
                            let _ = this.dispatch_input(&BloodInput::Tick, window, cx);
                        }
                    });
                })
                .detach();
            }
        }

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

    fn on_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.pointer_captured = true;
        let local_x = f32::from(ev.position.x - self.last_origin.x);
        let local_y = f32::from(ev.position.y - self.last_origin.y);
        let button = match ev.button {
            MouseButton::Right => keys::BUTTON_RIGHT,
            MouseButton::Middle => keys::BUTTON_MIDDLE,
            _ => keys::BUTTON_LEFT,
        };
        let _ = self.dispatch_input(
            &BloodInput::PointerDown {
                x: local_x,
                y: local_y,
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
        let local_x = f32::from(ev.position.x - self.last_origin.x);
        let local_y = f32::from(ev.position.y - self.last_origin.y);
        let _ = self.dispatch_input(
            &BloodInput::PointerMove {
                x: local_x,
                y: local_y,
                mods: gpui_mods_to_blood(ev.modifiers),
            },
            window,
            cx,
        );
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.pointer_captured = false;
        let local_x = f32::from(ev.position.x - self.last_origin.x);
        let local_y = f32::from(ev.position.y - self.last_origin.y);
        let button = match ev.button {
            MouseButton::Right => keys::BUTTON_RIGHT,
            MouseButton::Middle => keys::BUTTON_MIDDLE,
            _ => keys::BUTTON_LEFT,
        };
        let _ = self.dispatch_input(
            &BloodInput::PointerUp {
                x: local_x,
                y: local_y,
                button,
                mods: gpui_mods_to_blood(ev.modifiers),
            },
            window,
            cx,
        );
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        let (dx, dy) = match ev.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(p) => (p.x * 24.0, p.y * 24.0),
        };
        let _ = self.dispatch_input(
            &BloodInput::Scroll {
                dx,
                dy,
                mods: gpui_mods_to_blood(ev.modifiers),
            },
            window,
            cx,
        );
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        // When a Blood text field is focused, GPUI delivers printable non-shortcut text
        // via `EntityInputHandler::replace_text_in_range` (WM_CHAR / IME); skip it here so
        // typed characters are never inserted twice.
        if self.session.ime_state().active && is_gpui_printable_key(ev) {
            return;
        }
        let is_paste = (ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform)
            && ev.keystroke.key.eq_ignore_ascii_case("v");
        if is_paste
            && let Some(item) = cx.read_from_clipboard()
            && let Some(text) = item.text()
        {
            let _ = self.session.set_clipboard(&text);
        }
        if let Some((code, mods)) = gpui_key_to_blood(ev) {
            let _ = self.dispatch_input(&BloodInput::Key { code, mods }, window, cx);
        }
    }
}

impl Focusable for BloodBridgeView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for BloodBridgeView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<String> {
        let total_u16 = self.marked_text.encode_utf16().count();
        let end_u16 = range_utf16.end.min(total_u16);
        let start_u16 = range_utf16.start.min(end_u16);
        let start_b = utf16_to_utf8_offset(&self.marked_text, start_u16);
        let end_b = utf16_to_utf8_offset(&self.marked_text, end_u16);
        *adjusted_range = Some(start_u16..end_u16);
        Some(self.marked_text[start_b..end_b].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<UTF16Selection> {
        let ime = self.session.ime_state();
        let start = ime.sel_start as usize;
        let end = ime.sel_end as usize;
        Some(UTF16Selection {
            range: start..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> Option<Range<usize>> {
        self.marked_range_utf16.clone()
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.marked_text.clear();
        self.marked_range_utf16 = None;
        if self.session.clear_preedit().unwrap_or(false) {
            let events = self.session.drain_events();
            self.after_step(events, window, cx);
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
        if !ime.active && self.marked_text.is_empty() {
            return;
        }
        self.marked_text.clear();
        self.marked_range_utf16 = None;
        let _ = self.session.clear_preedit();
        let now_ns = self.monotonic_now_ns();
        let (anchor, caret) = match range_utf16 {
            Some(r) => (r.start as u32, r.end as u32),
            None => (ime.selection_anchor, ime.selection_caret),
        };
        let edited = self
            .session
            .edit(now_ns, EditOp::Commit, anchor, caret, text)
            .unwrap_or(false);
        if !edited {
            let mut t = now_ns;
            for ch in text.chars() {
                let _ = self.session.step(
                    t,
                    &BloodInput::Text {
                        scalar: ch as u32,
                        mods: 0,
                    },
                );
                t = t.saturating_add(1_000);
            }
        }
        let events = self.session.drain_events();
        self.after_step(events, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.marked_text = new_text.to_owned();
        let u16_len = new_text.encode_utf16().count();
        self.marked_range_utf16 = if u16_len == 0 { None } else { Some(0..u16_len) };
        let (cs_b, ce_b) = new_selected_range_utf16
            .map(|r| {
                (
                    utf16_to_utf8_offset(new_text, r.start) as u32,
                    utf16_to_utf8_offset(new_text, r.end) as u32,
                )
            })
            .unwrap_or((new_text.len() as u32, new_text.len() as u32));
        if self
            .session
            .set_preedit(new_text, cs_b, ce_b)
            .unwrap_or(false)
        {
            let events = self.session.drain_events();
            self.after_step(events, window, cx);
        }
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
        if self.fit_viewport && !self.use_intrinsic_measure {
            let vp = window.viewport_size();
            let vp_w = f32::from(vp.width).floor().max(1.0);
            let vp_h = f32::from(vp.height).floor().max(1.0);
            let cur = self.session.frame();
            if (cur.width - vp_w).abs() >= 1.0 || (cur.height - vp_h).abs() >= 1.0 {
                let _ = self.session.resize(vp_w, vp_h);
            }
        }
        self.refresh_gpu_image_cache();
        self.flush_retired_images(window);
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
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(paint_el);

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
                };
                overlay_wrap = overlay_wrap.child(overlay_paint);
            }

            // Clipped per-overlay-quad hit targets forward left/right pointer & scroll events
            // into Blood and stop propagation so underlying base NativeSlots never receive clicks.
            for q in &frame.quads {
                if !q.is_overlay() {
                    continue;
                }
                let Some([qx, qy, qw, qh]) = clipped_quad_rect(&frame, q) else {
                    continue;
                };
                overlay_wrap = overlay_wrap.child(
                    div()
                        .absolute()
                        .left(px(qx))
                        .top(px(qy))
                        .w(px(qw))
                        .h(px(qh))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.on_mouse_down(ev, window, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.on_mouse_down(ev, window, cx);
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                            cx.stop_propagation();
                            this.on_mouse_move(ev, window, cx);
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                                cx.stop_propagation();
                                this.on_mouse_up(ev, window, cx);
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Right,
                            cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                                cx.stop_propagation();
                                this.on_mouse_up(ev, window, cx);
                            }),
                        )
                        .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                            cx.stop_propagation();
                            this.on_scroll(ev, window, cx);
                        })),
                );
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

struct BloodBridgePaintElement {
    entity: gpui::Entity<BloodBridgeView>,
    focus: FocusHandle,
    frame: Arc<Frame>,
    gpu_image: Option<Arc<RenderImage>>,
    cursor: CursorStyle,
    intrinsic_size: Size<Pixels>,
    use_intrinsic_measure: bool,
    overlay_only: bool,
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
            // Window-level pointer capture so drag/release outside bounds or over a NativeSlot
            // always delivers PointerMove / PointerUp to Blood once without bubbling duplicates.
            let weak_move = self.entity.downgrade();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let mut handled = false;
                    let _ = weak_move.update(cx, |this, cx| {
                        if this.pointer_captured {
                            this.on_mouse_move(ev, window, cx);
                            handled = true;
                        }
                    });
                    if handled {
                        cx.stop_propagation();
                    }
                }
            });
            let weak_up = self.entity.downgrade();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let mut handled = false;
                    let _ = weak_up.update(cx, |this, cx| {
                        if this.pointer_captured {
                            this.on_mouse_up(ev, window, cx);
                            handled = true;
                        }
                    });
                    if handled {
                        cx.stop_propagation();
                    }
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
                    let Some([qx, qy, qw, qh]) = clipped_quad_rect(&self.frame, q) else {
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

fn clipped_quad_rect(frame: &Frame, q: &Quad) -> Option<[f32; 4]> {
    let [qx, qy, qw, qh] = q.rect;
    if qw <= 0.0 || qh <= 0.0 {
        return None;
    }
    if let Some([cx, cy, cw, ch]) = q.effective_clip(&frame.clips) {
        let x0 = qx.max(cx);
        let y0 = qy.max(cy);
        let x1 = (qx + qw).min(cx + cw);
        let y1 = (qy + qh).min(cy + ch);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        return Some([x0, y0, x1 - x0, y1 - y0]);
    }
    Some([qx, qy, qw, qh])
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

fn paint_quad(origin: Point<Pixels>, frame: &Frame, q: &Quad, window: &mut Window) {
    if q.rect[2] <= 0.0 || q.rect[3] <= 0.0 {
        return;
    }
    let dark = frame.header.is_dark();
    let clip = q.effective_clip_rect(&frame.clips);
    let eff_radii = inherit_rounded_clip_corners(q.rect, q.radii, clip);
    let b = rect_to_bounds(origin, q.rect);
    let corners = Corners {
        top_left: px(eff_radii[0]),
        top_right: px(eff_radii[1]),
        bottom_right: px(eff_radii[2]),
        bottom_left: px(eff_radii[3]),
    };

    if let Some((start_srgb, end_srgb, vertical)) = q.gradient_stops_srgb_blended(dark) {
        if start_srgb[3] <= 0.001 && end_srgb[3] <= 0.001 {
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
    let border_widths = if has_border {
        Edges::all(px(q.border_w))
    } else {
        Edges::default()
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
        if has_fill || has_border {
            window.paint_quad(gpui::quad(
                b,
                corners,
                srgb_to_hsla(fill_rgba),
                border_widths,
                srgb_to_hsla(border_rgba),
                BorderStyle::Solid,
            ));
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

fn paint_stroke(origin: Point<Pixels>, frame: &Frame, st: &Stroke, window: &mut Window) {
    let color = srgb_to_hsla(st.color_srgb_blended(frame.header.is_dark()));
    if color.a <= 0.001 || st.end_w[2] <= 0.0 {
        return;
    }
    let resolved_clip = st
        .clip_index()
        .and_then(|ix| frame.clips.get(ix))
        .filter(|clip| clip.rect[2] > 0.0 && clip.rect[3] > 0.0);
    let mut builder = PathBuilder::stroke(px(st.width()));
    match st.kind {
        STROKE_ARC => {
            let pts = st.sample_arc(24);
            if pts.len() < 2 {
                return;
            }
            builder.move_to(point(origin.x + px(pts[0][0]), origin.y + px(pts[0][1])));
            for pt in &pts[1..] {
                builder.line_to(point(origin.x + px(pt[0]), origin.y + px(pt[1])));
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
            if let Some(clip) = resolved_clip {
                let Some((ca, cb)) =
                    clamp_horizontal_stroke_to_rounded_clip(a, b, st.end_w[2], clip)
                else {
                    return;
                };
                a = ca;
                b = cb;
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
    let Ok(path) = builder.build() else {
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

/// Match Blood's Windows DirectWrite optical-size buckets (`win/text_win.c:570-584`) using the
/// DirectWrite WSS sub-family names exposed by `GetSystemFontCollection` on Windows 11.
/// On Windows 10 where `Segoe UI Variable *` is absent, GPUI's fallback stack falls back to
/// `"Segoe UI"` and `"Arial"`.
#[must_use]
pub const fn blood_windows_sans_family(size_pt: f32) -> &'static str {
    if size_pt < 12.0 {
        "Segoe UI Variable Small"
    } else if size_pt < 20.0 {
        "Segoe UI Variable Text"
    } else {
        "Segoe UI Variable Display"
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

/// Map a Blood `ui.FACE_*` slot and point size onto a GPUI [`Font`] matching Blood's native
/// DirectWrite / CoreText / FreeType system typography.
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
    let font = blood_font_for_gpui(window.text_style().font(), run.face, size_pt, mono_family);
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

    Some(
        div()
            .absolute()
            .left(px(cx))
            .top(px(cy))
            .w(px(cw))
            .h(px(ch))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
}
