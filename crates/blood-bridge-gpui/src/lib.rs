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

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use blood_bridge::abi::{STROKE_ARC, STROKE_QUAD};
use blood_bridge::{Quad, Stroke, TextRun, Tri, keys, unpremul_srgb};
use gpui::{
    AnyElement, App, AvailableSpace, Background, BorderStyle, Bounds, ClipboardItem, ContentMask,
    Context, Corners, CursorStyle, DispatchPhase, Edges, Element, ElementId, ElementInputHandler,
    EntityInputHandler, FocusHandle, Focusable, FontWeight, GlobalElementId, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, IntoElement, KeyDownEvent, LayoutId, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render,
    RenderImage, Rgba, ScrollDelta, ScrollEvent, Size, Style, TextAlign, TextRun as GpuiRun,
    UTF16Selection, Window, bounds, canvas, deferred, div, linear_color_stop, linear_gradient,
    point, prelude::*, px, size,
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
#[must_use]
pub const fn gpui_mods_to_blood(mods: Modifiers) -> u32 {
    let mut out = 0u32;
    if mods.shift {
        out |= keys::MOD_SHIFT;
    }
    if mods.alt {
        out |= keys::MOD_ALT;
    }
    if mods.control {
        out |= keys::MOD_CTRL;
    }
    if mods.platform {
        out |= keys::MOD_SUPER;
    }
    out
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
            cb(&events, window, cx);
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
        self.marked_text.clear();
        self.marked_range_utf16 = None;
        let _ = self.session.clear_preedit();
        let now_ns = self.monotonic_now_ns();
        let ime = self.session.ime_state();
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
            let _ = self.entity.update(cx, |view, _| {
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
    for q in &frame.quads {
        if q.is_overlay() == overlay {
            paint_quad(origin, frame, q, window);
        }
    }
    for tri in &frame.tris {
        if tri.is_overlay() == overlay {
            paint_tri(origin, frame, tri, window);
        }
    }
    for st in &frame.strokes {
        if st.is_overlay() == overlay {
            paint_stroke(origin, frame, st, window);
        }
    }
    for run in &frame.runs {
        if run.is_overlay() == overlay {
            paint_text_run(origin, frame, run, window, cx);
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

fn paint_quad(origin: Point<Pixels>, frame: &Frame, q: &Quad, window: &mut Window) {
    if q.rect[2] <= 0.0 || q.rect[3] <= 0.0 {
        return;
    }
    let b = rect_to_bounds(origin, q.rect);
    let corners = Corners {
        top_left: px(q.radii[0]),
        top_right: px(q.radii[1]),
        bottom_right: px(q.radii[2]),
        bottom_left: px(q.radii[3]),
    };
    let clip = q.effective_clip(&frame.clips);

    if let Some((start_srgb, end_srgb, vertical)) = q.gradient_stops_srgb() {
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
                bounds: rect_to_bounds(origin, c),
            };
            window.with_content_mask(Some(mask), draw);
        } else {
            draw(window);
        }
        return;
    }

    let fill_rgba = q.fill_srgb();
    let border_rgba = q.border_srgb();
    let has_fill = fill_rgba[3] > 0.001;
    let has_border = q.border_w > 0.0 && border_rgba[3] > 0.001;
    if !has_fill && !has_border {
        return;
    }
    let border_widths = if has_border {
        Edges::all(px(q.border_w))
    } else {
        Edges::default()
    };
    let draw = |window: &mut Window| {
        window.paint_quad(gpui::quad(
            b,
            corners,
            srgb_to_hsla(fill_rgba),
            border_widths,
            srgb_to_hsla(border_rgba),
            BorderStyle::Solid,
        ));
    };
    if let Some(c) = clip {
        let mask = ContentMask {
            bounds: rect_to_bounds(origin, c),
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
    let color = srgb_to_hsla(unpremul_srgb(avg));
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
    let color = srgb_to_hsla(st.color_srgb());
    if color.a <= 0.001 || st.end_w[2] <= 0.0 {
        return;
    }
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
    if let Some(ix) = st.clip_index()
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

fn paint_text_run(
    origin: Point<Pixels>,
    frame: &Frame,
    run: &TextRun,
    window: &mut Window,
    cx: &mut App,
) {
    if run.rgba[3] == 0 {
        return;
    }
    let text = run.text(&frame.text);
    if text.is_empty() {
        return;
    }
    let mut font = window.text_style().font();
    font.weight = match run.face {
        1 => FontWeight::MEDIUM,
        2 => FontWeight::SEMIBOLD,
        3 => FontWeight::BOLD,
        5 => FontWeight::LIGHT,
        _ => FontWeight::NORMAL,
    };
    if run.face == 4 || run.face == 6 {
        font.family = "monospace".into();
    }
    let font_size = px(run.font_size.max(1.0));
    let color = srgb_to_hsla([
        f32::from(run.rgba[0]) / 255.0,
        f32::from(run.rgba[1]) / 255.0,
        f32::from(run.rgba[2]) / 255.0,
        f32::from(run.rgba[3]) / 255.0,
    ]);
    let gpui_run = GpuiRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped =
        window
            .text_system()
            .shape_line(text.to_owned().into(), font_size, &[gpui_run], None);
    let pos = point(
        origin.x + px(run.rect[0] + run.shift[0]),
        origin.y + px(run.rect[1] + run.shift[1]),
    );
    let line_height = px(run.rect[3].max(run.font_size * 1.2));
    let (align, align_width) = match run.align_kind() {
        1 => (TextAlign::Center, Some(px(run.rect[2].max(0.0)))),
        2 => (TextAlign::Right, Some(px(run.rect[2].max(0.0)))),
        _ => (TextAlign::Left, None),
    };
    if run.has_clip() {
        let mask = ContentMask {
            bounds: rect_to_bounds(origin, run.clip),
        };
        window.with_content_mask(Some(mask), |window| {
            let _ = shaped.paint(pos, line_height, align, align_width, window, cx);
        });
    } else {
        let _ = shaped.paint(pos, line_height, align, align_width, window, cx);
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
}
