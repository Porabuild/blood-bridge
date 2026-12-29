//! Generic Rune adapter for [`blood_bridge`].
//!
//! Renders any Blood [`BridgeSession`] inside Rune with:
//! - **Tier 1 (`RenderTier::GpuPixels`)**: O(1) live-updating [`rune::Pixels`]
//!   backing Blood's offscreen native GPU frame (`El::pixels(&pixels)` —
//!   updates in-place without view rebuilds).
//! - **Tier 2 (`RenderTier::VectorPod`)**: Native vector POD display-list
//!   painter (`Quad` with indexed rounded clips & linear gradients, `Tri` &
//!   `Stroke` clipped by `clip_ix`, `TextRun`, full `A11yNode` roles/states)
//!   with optional window-root [`rune::OverlayTarget`] portal escape.
//! - **`HostVTable` parity**: Push-based [`rune::WakeKey`] deadlines
//!   (`Wakeup::Idle` cancels pending wakes for 0% idle CPU), OS [`rune::Cursor`]
//!   sync, pointer/wheel/key/IME/clipboard forwarding (including inside
//!   overlay portals), and host-owned `NativeSlot` mounting.

pub use blood_bridge as bridge;
pub use blood_bridge::{
    BloodInput, BridgeEvent, BridgeSession, CursorKind, EditOp, Frame, ImeState, NativeSlotRect,
    PixelFrame, RenderTier, Wakeup,
};

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;
use std::time::Duration;

use blood_bridge::abi::{STROKE_ARC, STROKE_QUAD};
use blood_bridge::{ClipRect, Quad, TextRun, keys, linear_premul_to_rune_srgb_blend};
use rune::{
    Align, ClipboardContent, Color, Cursor, Drag, El, Family, Key, KeyEvent, LineCap,
    LineHeightMode, Mods, OverlayTarget, Phase, Pixels, PointerEvent, Shape, Side, TextEdit,
    TextStyle, Tx, WakeKey, WheelEvent, canvas, el, text, text_input,
};

/// Convert [`CursorKind`] into Rune's OS [`Cursor`].
#[must_use]
pub const fn blood_cursor_to_rune(cursor: CursorKind) -> Cursor {
    match cursor {
        CursorKind::Default => Cursor::Default,
        CursorKind::Pointer => Cursor::Pointer,
        CursorKind::Text => Cursor::Text,
        CursorKind::ResizeEW => Cursor::ResizeEw,
        CursorKind::ResizeNS => Cursor::ResizeNs,
    }
}

/// Convert Rune [`Mods`] into Blood's `keys::MOD_*` bitmask (`ui.engine.mac_mods`).
///
/// On non-macOS platforms Blood's native hosts map physical `Ctrl` (`mods.cmd` / `mods.ctrl`)
/// exclusively to `MOD_SUPER` (`ui.Mods.cmd = true, ctrl = false`) and `Logo` to `MOD_CTRL`,
/// because Blood's `ui.edit_key` requires `mods.cmd && !mods.ctrl`.
#[must_use]
pub const fn rune_mods_to_blood(mods: Mods) -> u32 {
    let mut out = 0u32;
    if mods.shift {
        out |= keys::MOD_SHIFT;
    }
    if mods.alt {
        out |= keys::MOD_ALT;
    }
    #[cfg(target_os = "macos")]
    {
        if mods.ctrl {
            out |= keys::MOD_CTRL;
        }
        if mods.logo || mods.cmd {
            out |= keys::MOD_SUPER;
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if mods.ctrl || mods.cmd {
            out |= keys::MOD_SUPER;
        }
        if mods.logo {
            out |= keys::MOD_CTRL;
        }
    }
    out
}

/// Translate a Rune [`KeyEvent`] into one or more Blood `(key_code, mods)` pairs.
#[must_use]
pub fn rune_key_events_to_blood(ev: &KeyEvent) -> Vec<(u32, u32)> {
    let mods = rune_mods_to_blood(ev.mods);
    match &ev.key {
        Key::Tab => vec![(keys::KEY_TAB, mods)],
        Key::Enter => vec![(keys::KEY_ENTER, mods)],
        Key::Escape => vec![(keys::KEY_ESCAPE, mods)],
        Key::Backspace => vec![(keys::KEY_BACKSPACE, mods)],
        Key::Delete => vec![(keys::KEY_DELETE, mods)],
        Key::Insert => vec![(keys::KEY_INSERT, mods)],
        Key::Left => vec![(keys::KEY_LEFT, mods)],
        Key::Right => vec![(keys::KEY_RIGHT, mods)],
        Key::Up => vec![(keys::KEY_UP, mods)],
        Key::Down => vec![(keys::KEY_DOWN, mods)],
        Key::Home => vec![(keys::KEY_HOME, mods)],
        Key::End => vec![(keys::KEY_END, mods)],
        Key::PageUp => vec![(keys::KEY_PAGE_UP, mods)],
        Key::PageDown => vec![(keys::KEY_PAGE_DOWN, mods)],
        Key::ContextMenu => vec![(keys::KEY_MENU, mods)],
        Key::Function(n) if (1..=12).contains(n) => {
            vec![(keys::KEY_F1 + u32::from(*n - 1), mods)]
        }
        Key::Text(s) => s.chars().map(|ch| (ch as u32, mods)).collect(),
        Key::Command(c) => vec![(*c as u32, mods | keys::MOD_SUPER)],
        _ => Vec::new(),
    }
}

/// Apply a Blood [`Wakeup`] schedule onto a Rune [`Tx`] using a keyed wake slot.
///
/// `Wakeup::Idle` cancels any pending wake (guaranteeing 0% idle CPU).
pub fn apply_wakeup_to_tx(tx: &mut Tx, wake_key: WakeKey, now_ns: u64, wakeup: Wakeup) {
    match wakeup {
        Wakeup::Idle => {
            tx.cancel_wake(wake_key);
        }
        Wakeup::Now => {
            tx.wake_after_key(wake_key, Duration::from_millis(1));
        }
        Wakeup::At(deadline_ns) => {
            let delay_ns = deadline_ns.saturating_sub(now_ns);
            tx.wake_after_key(wake_key, Duration::from_nanos(delay_ns.max(1_000_000)));
        }
    }
}

/// Stateful Rune surface controller managing a [`BridgeSession`], live Tier 1
/// [`rune::Pixels`], cached [`Arc<Frame>`], and push-based [`WakeKey`].
pub struct RuneBridgeSurface {
    session: BridgeSession,
    pixels: Pixels,
    last_pixel_seq: u32,
    wake_key: WakeKey,
    overlay_target: Option<OverlayTarget>,
    use_intrinsic_measure: bool,
    clipboard_mirror: Option<String>,
    last_now_ns: u64,
    pending_events: Vec<BridgeEvent>,
}

impl RuneBridgeSurface {
    /// Wrap an open [`BridgeSession`] for rendering inside Rune.
    #[must_use]
    pub fn new(session: BridgeSession, wake_key_id: u64) -> Self {
        let mut this = Self {
            session,
            pixels: Pixels::new(),
            last_pixel_seq: 0,
            wake_key: WakeKey::new(wake_key_id),
            overlay_target: None,
            use_intrinsic_measure: false,
            clipboard_mirror: None,
            last_now_ns: 1_000_000,
            pending_events: Vec::new(),
        };
        this.sync_pixels_handle();
        this
    }

    /// Attach a window-root [`OverlayTarget`] so Blood popups, menus, tooltips,
    /// and modals escape clipped parent containers via `El::portal`.
    #[must_use]
    pub fn with_overlay_target(mut self, target: OverlayTarget) -> Self {
        self.overlay_target = Some(target);
        self
    }

    /// Enable intrinsic measurement mode for Mode B single-widget embedding:
    /// sizes the inline Rune root to Blood's measured base-layer `(content_w, content_h)`
    /// while letting overlays escape via `El::portal` without shifting sibling layout.
    #[must_use]
    pub fn with_intrinsic_measure(mut self, enabled: bool) -> Self {
        self.use_intrinsic_measure = enabled;
        self
    }

    /// Toggle intrinsic measurement mode dynamically.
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

    /// Live O(1) Rune [`Pixels`] handle updated automatically whenever Tier 1
    /// GPU pixels advance.
    #[must_use]
    pub fn pixels_handle(&self) -> &Pixels {
        &self.pixels
    }

    #[must_use]
    pub fn wake_key(&self) -> WakeKey {
        self.wake_key
    }

    #[must_use]
    pub fn frame(&self) -> Arc<Frame> {
        self.session.frame()
    }

    #[must_use]
    pub fn measure(&self) -> (f32, f32) {
        self.session.measure()
    }

    #[must_use]
    pub fn cursor(&self) -> Cursor {
        blood_cursor_to_rune(self.session.cursor())
    }

    #[must_use]
    pub fn wakeup(&self) -> Wakeup {
        self.session.wakeup()
    }

    #[must_use]
    pub fn last_clipboard_write(&self) -> Option<&str> {
        self.clipboard_mirror.as_deref()
    }

    /// Drain all queued [`BridgeEvent`]s captured from [`Self::view_interactive`] /
    /// [`attach_bridge_input`] handlers plus any unread events still buffered in Blood's outbox.
    pub fn drain_events(&mut self) -> Vec<BridgeEvent> {
        let mut out = std::mem::take(&mut self.pending_events);
        out.extend(self.session.drain_events());
        out
    }

    fn queue_interactive_events(&mut self, events: Vec<BridgeEvent>, tx: &mut Tx) {
        if !events.is_empty() {
            self.pending_events.extend(events);
            tx.wake_after_key(self.wake_key, Duration::from_millis(1));
        }
    }

    fn dispatch_interactive_input(&mut self, now_ns: u64, input: &BloodInput, tx: &mut Tx) {
        if let Ok(events) = self.dispatch_input(now_ns, input, Some(tx)) {
            self.queue_interactive_events(events, tx);
        }
    }

    fn handle_interactive_pointer(
        &mut self,
        now_ns: u64,
        ev: &PointerEvent,
        mods: u32,
        is_down: Option<bool>,
        tx: &mut Tx,
    ) {
        if let Ok(events) = self.handle_pointer(now_ns, ev, mods, is_down, Some(tx)) {
            self.queue_interactive_events(events, tx);
        }
    }

    fn handle_interactive_wheel(&mut self, now_ns: u64, ev: &WheelEvent, tx: &mut Tx) {
        if let Ok(events) = self.handle_wheel(now_ns, ev, Some(tx)) {
            self.queue_interactive_events(events, tx);
        }
    }

    fn handle_interactive_key(&mut self, now_ns: u64, ev: &KeyEvent, tx: &mut Tx) {
        if let Ok(events) = self.handle_key(now_ns, ev, Some(tx)) {
            self.queue_interactive_events(events, tx);
        }
    }

    /// Reconfigure appearance, scale, render tier, or module payload and sync host state.
    pub fn configure(
        &mut self,
        dark: bool,
        scale: f32,
        tier: RenderTier,
        cfg_payload: &[u8],
        tx: Option<&mut Tx>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let events = self.session.configure(dark, scale, tier, cfg_payload)?;
        self.sync_after_step(self.last_now_ns, tx);
        Ok(events)
    }

    /// Resize logical viewport bounds in points and sync host state.
    pub fn resize(
        &mut self,
        width: f32,
        height: f32,
        tx: Option<&mut Tx>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let events = self.session.resize(width, height)?;
        self.sync_after_step(self.last_now_ns, tx);
        Ok(events)
    }

    /// Forward an input event, sync Tier 1 pixels, and synchronize [`WakeKey`] + clipboard.
    pub fn dispatch_input(
        &mut self,
        now_ns: u64,
        input: &BloodInput,
        tx: Option<&mut Tx>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        self.last_now_ns = self.last_now_ns.max(now_ns);
        let events = self.session.step(self.last_now_ns, input)?;
        self.sync_after_step(self.last_now_ns, tx);
        Ok(events)
    }

    /// Dispatch a typed binary RPC to Blood and refresh Tier 1 pixels / wakeup / clipboard.
    pub fn rpc(&mut self, op: u32, request: &[u8]) -> Result<Vec<u8>, blood_bridge::BridgeError> {
        let reply = self.session.rpc(op, request)?;
        self.sync_after_step(self.last_now_ns, None);
        Ok(reply)
    }

    /// Dispatch a typed binary RPC and return both the reply bytes and drained events.
    pub fn rpc_with_tx(
        &mut self,
        op: u32,
        request: &[u8],
        tx: Option<&mut Tx>,
    ) -> Result<(Vec<u8>, Vec<BridgeEvent>), blood_bridge::BridgeError> {
        let reply = self.session.rpc(op, request)?;
        self.sync_after_step(self.last_now_ns, tx);
        let events = self.session.drain_events();
        Ok((reply, events))
    }

    /// Forward a Rune [`PointerEvent`] into Blood.
    pub fn handle_pointer(
        &mut self,
        now_ns: u64,
        ev: &PointerEvent,
        mods: u32,
        is_down: Option<bool>,
        tx: Option<&mut Tx>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let input = match is_down {
            Some(true) => BloodInput::PointerDown {
                x: ev.x,
                y: ev.y,
                button: keys::BUTTON_LEFT,
                mods,
            },
            Some(false) => BloodInput::PointerUp {
                x: ev.x,
                y: ev.y,
                button: keys::BUTTON_LEFT,
                mods,
            },
            None => BloodInput::PointerMove {
                x: ev.x,
                y: ev.y,
                mods,
            },
        };
        self.dispatch_input(now_ns, &input, tx)
    }

    /// Forward a Rune [`WheelEvent`] into Blood.
    pub fn handle_wheel(
        &mut self,
        now_ns: u64,
        ev: &WheelEvent,
        tx: Option<&mut Tx>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let input = BloodInput::Scroll {
            dx: ev.dx,
            dy: ev.dy,
            mods: rune_mods_to_blood(ev.mods),
        };
        self.dispatch_input(now_ns, &input, tx)
    }

    /// Forward a Rune [`KeyEvent`] into Blood (preserving multi-char IME commits).
    pub fn handle_key(
        &mut self,
        now_ns: u64,
        ev: &KeyEvent,
        tx: Option<&mut Tx>,
    ) -> Result<Vec<BridgeEvent>, blood_bridge::BridgeError> {
        let mut all = Vec::new();
        let pairs = rune_key_events_to_blood(ev);
        let mut t = now_ns;
        let is_text = matches!(&ev.key, Key::Text(_))
            && !ev.mods.ctrl
            && !ev.mods.cmd
            && !ev.mods.logo
            && !ev.mods.alt;
        let mut tx = tx;
        for (code, mods) in pairs {
            let input = if is_text {
                BloodInput::Text { scalar: code, mods }
            } else {
                BloodInput::Key { code, mods }
            };
            all.extend(self.dispatch_input(t, &input, tx.as_deref_mut())?);
            t = t.saturating_add(1_000);
        }
        Ok(all)
    }

    /// Build a static/non-interactive Rune [`El`] for this surface, selecting Tier 1
    /// O(1) `El::pixels` when GPU pixels are active or Tier 2 native vector POD otherwise.
    #[must_use]
    pub fn view<F>(&self, key: &str, slot_builder: F) -> El
    where
        F: FnMut(&NativeSlotRect) -> Option<El>,
    {
        let frame = self.session.frame();
        if self.session.render_tier() == RenderTier::GpuPixels && self.session.pixels().is_some() {
            return render_gpu_pixel_surface_inner(
                key,
                &frame,
                &self.pixels,
                self.cursor(),
                self.overlay_target.clone(),
                self.use_intrinsic_measure,
                slot_builder,
                |_, _| None,
            );
        }
        render_bridge_frame_inner(
            key,
            &frame,
            self.cursor(),
            self.overlay_target.clone(),
            self.use_intrinsic_measure,
            slot_builder,
            |_, _| None,
        )
    }

    /// Build a fully interactive Rune [`El`] wired to `get_surface` on both the
    /// root element AND every per-overlay-quad hit target (including inside `El::portal`).
    #[must_use]
    pub fn view_interactive<S: 'static, F>(
        &self,
        key: &str,
        get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
        slot_builder: F,
    ) -> El
    where
        F: FnMut(&NativeSlotRect) -> Option<El>,
    {
        let frame = self.session.frame();
        let focus_key = key.to_owned();
        let frame_for_hit = Arc::clone(&frame);
        let make_overlay_hit = move |idx: usize, q: &Quad| -> Option<El> {
            let [qx, qy, qw, qh] = clipped_quad_rect(&frame_for_hit, q)?;
            let fk = focus_key.clone();
            Some(
                el().key(format!("{focus_key}-ov-hit-{idx}"))
                    .size(qw, qh)
                    .absolute(qx, qy)
                    .hit()
                    .a11y_hidden()
                    .on_press(|_: &mut S| {})
                    .on_pointer_move_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
                        let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
                        get_surface(s).dispatch_interactive_input(
                            now_ns,
                            &BloodInput::PointerMove {
                                x: qx + ev.x,
                                y: qy + ev.y,
                                mods: 0,
                            },
                            tx,
                        );
                    })
                    .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
                        let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
                        let mods = rune_mods_to_blood(drag.press_mods);
                        let input = match drag.phase {
                            Phase::Down => {
                                tx.focus(fk.clone(), false);
                                BloodInput::PointerDown {
                                    x: qx + drag.x,
                                    y: qy + drag.y,
                                    button: keys::BUTTON_LEFT,
                                    mods,
                                }
                            }
                            Phase::Move => BloodInput::PointerMove {
                                x: qx + drag.x,
                                y: qy + drag.y,
                                mods,
                            },
                            Phase::Up => BloodInput::PointerUp {
                                x: qx + drag.x,
                                y: qy + drag.y,
                                button: keys::BUTTON_LEFT,
                                mods,
                            },
                        };
                        get_surface(s).dispatch_interactive_input(now_ns, &input, tx);
                    })
                    .on_wheel(move |s: &mut S, ev: WheelEvent, tx: &mut Tx| {
                        let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
                        get_surface(s).handle_interactive_wheel(now_ns, &ev, tx);
                        true
                    }),
            )
        };

        let base = if self.session.render_tier() == RenderTier::GpuPixels
            && self.session.pixels().is_some()
        {
            render_gpu_pixel_surface_inner(
                key,
                &frame,
                &self.pixels,
                self.cursor(),
                self.overlay_target.clone(),
                self.use_intrinsic_measure,
                slot_builder,
                make_overlay_hit,
            )
        } else {
            render_bridge_frame_inner(
                key,
                &frame,
                self.cursor(),
                self.overlay_target.clone(),
                self.use_intrinsic_measure,
                slot_builder,
                make_overlay_hit,
            )
        };
        attach_bridge_input_keyed(base, Some(key.to_owned()), get_surface)
    }

    fn sync_after_step(&mut self, now_ns: u64, mut tx: Option<&mut Tx>) {
        self.sync_pixels_handle();
        if self.session.header().clipboard_dirty()
            && let Ok(Some(copied)) = self.session.take_clipboard()
        {
            if let Some(tx) = tx.as_deref_mut() {
                tx.copy(copied.clone());
            }
            self.clipboard_mirror = Some(copied);
        }
        if let Some(tx) = tx {
            let wakeup = if !self.pending_events.is_empty() && self.session.wakeup() == Wakeup::Idle
            {
                Wakeup::Now
            } else {
                self.session.wakeup()
            };
            apply_wakeup_to_tx(tx, self.wake_key, now_ns, wakeup);
        }
    }

    fn sync_pixels_handle(&mut self) {
        let Some(px) = self.session.pixels() else {
            if self.last_pixel_seq != 0 {
                self.pixels = Pixels::new();
                self.last_pixel_seq = 0;
            }
            return;
        };
        if px.frame_seq == self.last_pixel_seq {
            return;
        }
        let rgba = px.to_rgba8();
        if rgba.len() == (px.width as usize) * (px.height as usize) * 4 {
            self.pixels.set(px.width, px.height, rgba);
            self.last_pixel_seq = px.frame_seq;
        }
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

fn surface_layout_size(frame: &Frame, use_intrinsic_measure: bool) -> (f32, f32) {
    if use_intrinsic_measure {
        // Purely overlay or closed widgets report (0, 0) base bounds and reserve 0 inline space.
        (
            frame.header.content_w.max(0.0),
            frame.header.content_h.max(0.0),
        )
    } else {
        (frame.width.max(1.0), frame.height.max(1.0))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal overlay layer builder forwards surface layout, portal target, and render/hit callbacks"
)]
fn attach_overlay_layer<F, H>(
    mut root: El,
    key: &str,
    frame: &Frame,
    layout_h: f32,
    overlay_target: Option<OverlayTarget>,
    paint_visuals: bool,
    mut slot_builder: F,
    mut overlay_hit: H,
) -> El
where
    F: FnMut(&NativeSlotRect) -> Option<El>,
    H: FnMut(usize, &Quad) -> Option<El>,
{
    if !(frame.has_overlay() || frame.slots.iter().any(NativeSlotRect::is_overlay)) {
        return root;
    }
    let mut overlay = el()
        .key(format!("{key}-overlay-layer"))
        .size(frame.width.max(1.0), frame.height.max(1.0));
    if overlay_target.is_some() {
        // Anchor portal directly at `root`'s resolved window origin `(ox, oy)` regardless
        // of nesting/scroll offset so Blood local coordinates stay 1:1 with `root`.
        overlay = overlay
            .anchored(key.to_owned(), Side::Bottom, Align::Start, -layout_h)
            .anchored_flip(false)
            .anchored_flip_align(false)
            .anchored_shift(false);
    } else {
        overlay = overlay.absolute(0.0, 0.0);
    }

    if paint_visuals {
        for band in collect_draw_bands(frame, true) {
            for (idx, q) in frame.quads.iter().enumerate() {
                if q.is_overlay()
                    && q.draw_band() == band
                    && let Some(node) = paint_quad(key, idx, frame, q)
                {
                    overlay = overlay.child(node);
                }
            }
            for vec_layer in
                build_vector_layers(frame, &format!("{key}-vec-overlay-b{band}"), true, band)
            {
                overlay = overlay.child(vec_layer);
            }
            for (idx, r) in frame.runs.iter().enumerate() {
                if r.is_overlay()
                    && r.draw_band() == band
                    && let Some(node) = paint_text_run(key, idx, r, &frame.text)
                {
                    overlay = overlay.child(node);
                }
            }
        }
    }
    for (idx, q) in frame.quads.iter().enumerate() {
        if q.is_overlay()
            && let Some(hit_el) = overlay_hit(idx, q)
        {
            overlay = overlay.child(hit_el);
        }
    }
    for slot in frame.slots.iter().filter(|s| s.is_overlay()) {
        if let Some(child) = slot_builder(slot)
            && let Some(mounted) = mount_native_slot(key, slot, child)
        {
            overlay = overlay.child(mounted);
        }
    }
    if let Some(target) = overlay_target {
        root = root.portal(target, overlay);
    } else {
        root = root.child(overlay);
    }
    root
}

/// Render Tier 1 offscreen Blood GPU pixels in an O(1) Rune [`El::pixels`] node,
/// with host-owned `NativeSlot` children and full semantic accessibility overlays.
#[must_use]
pub fn render_gpu_pixel_surface<F>(
    key: &str,
    frame: &Frame,
    pixels: &Pixels,
    cursor: Cursor,
    slot_builder: F,
) -> El
where
    F: FnMut(&NativeSlotRect) -> Option<El>,
{
    render_gpu_pixel_surface_inner(
        key,
        frame,
        pixels,
        cursor,
        None,
        false,
        slot_builder,
        |_, _| None,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal Tier 1 GPU surface builder threads portal, measure, slot, and overlay-hit config"
)]
fn render_gpu_pixel_surface_inner<F, H>(
    key: &str,
    frame: &Frame,
    pixels: &Pixels,
    cursor: Cursor,
    overlay_target: Option<OverlayTarget>,
    use_intrinsic_measure: bool,
    mut slot_builder: F,
    overlay_hit: H,
) -> El
where
    F: FnMut(&NativeSlotRect) -> Option<El>,
    H: FnMut(usize, &Quad) -> Option<El>,
{
    let (layout_w, layout_h) = surface_layout_size(frame, use_intrinsic_measure);
    let mut root = el()
        .key(key.to_owned())
        .size(layout_w, layout_h)
        .hit()
        .cursor(cursor);
    if !use_intrinsic_measure {
        root = root.clip_rounded(0.0);
    }
    if layout_w > 0.0 && layout_h > 0.0 {
        let mut gpu_wrap = el()
            .key(format!("{key}-gpu-pixels-wrap"))
            .size(layout_w, layout_h)
            .absolute(0.0, 0.0)
            .clip_rounded(0.0)
            .a11y_hidden();
        gpu_wrap = gpu_wrap.child(
            el().key(format!("{key}-gpu-pixels"))
                .size(frame.width.max(1.0), frame.height.max(1.0))
                .absolute(0.0, 0.0)
                .pixels(pixels)
                .a11y_hidden(),
        );
        root = root.child(gpu_wrap);
    }

    let mut has_base_slot = false;
    for slot in frame.slots.iter().filter(|s| !s.is_overlay()) {
        if let Some(child) = slot_builder(slot)
            && let Some(mounted) = mount_native_slot(key, slot, child)
        {
            has_base_slot = true;
            root = root.child(mounted);
        }
    }

    let paint_overlay_visuals = use_intrinsic_measure || has_base_slot;
    root = attach_overlay_layer(
        root,
        key,
        frame,
        layout_h,
        overlay_target,
        paint_overlay_visuals,
        slot_builder,
        overlay_hit,
    );
    root = append_a11y_nodes(root, key, frame);
    root
}

/// Render a Tier 2 POD vector [`Frame`] into Rune [`El`]s, optionally escaping
/// overlay layers into `overlay_target` via [`El::portal`].
#[must_use]
pub fn render_bridge_frame<F>(
    key: &str,
    frame: &Frame,
    cursor: Cursor,
    overlay_target: Option<OverlayTarget>,
    slot_builder: F,
) -> El
where
    F: FnMut(&NativeSlotRect) -> Option<El>,
{
    render_bridge_frame_inner(
        key,
        frame,
        cursor,
        overlay_target,
        false,
        slot_builder,
        |_, _| None,
    )
}

fn render_bridge_frame_inner<F, H>(
    key: &str,
    frame: &Frame,
    cursor: Cursor,
    overlay_target: Option<OverlayTarget>,
    use_intrinsic_measure: bool,
    mut slot_builder: F,
    overlay_hit: H,
) -> El
where
    F: FnMut(&NativeSlotRect) -> Option<El>,
    H: FnMut(usize, &Quad) -> Option<El>,
{
    let (layout_w, layout_h) = surface_layout_size(frame, use_intrinsic_measure);
    let mut root = el()
        .key(key.to_owned())
        .size(layout_w, layout_h)
        .hit()
        .cursor(cursor);
    if !use_intrinsic_measure {
        root = root.clip_rounded(0.0);
    }

    // Base pass: paint quads, clipped vector tris/strokes, and text runs in Blood draw-band order, then base NativeSlots.
    for band in collect_draw_bands(frame, false) {
        for (idx, q) in frame.quads.iter().enumerate() {
            if !q.is_overlay()
                && q.draw_band() == band
                && let Some(node) = paint_quad(key, idx, frame, q)
            {
                root = root.child(node);
            }
        }
        for vec_layer in build_vector_layers(frame, &format!("{key}-vec-base-b{band}"), false, band)
        {
            root = root.child(vec_layer);
        }
        for (idx, r) in frame.runs.iter().enumerate() {
            if !r.is_overlay()
                && r.draw_band() == band
                && let Some(node) = paint_text_run(key, idx, r, &frame.text)
            {
                root = root.child(node);
            }
        }
    }
    for slot in frame.slots.iter().filter(|s| !s.is_overlay()) {
        if let Some(child) = slot_builder(slot)
            && let Some(mounted) = mount_native_slot(key, slot, child)
        {
            root = root.child(mounted);
        }
    }

    // Overlay pass: mounted via anchored `El::portal` at `root`'s resolved window origin `(ox, oy)`
    // or inline when no `OverlayTarget` is attached.
    root = attach_overlay_layer(
        root,
        key,
        frame,
        layout_h,
        overlay_target,
        true,
        slot_builder,
        overlay_hit,
    );

    root = append_a11y_nodes(root, key, frame);
    root
}

fn a11y_role_name(role: u32) -> &'static str {
    match role {
        1 => "grid",
        2 => "region",
        3 => "list",
        4 => "listitem",
        5 => "heading",
        6 => "label",
        7 => "button",
        8 => "textbox",
        9 => "switch",
        10 => "dialog",
        12 => "radio",
        13 => "img",
        _ => "group",
    }
}

fn append_a11y_nodes(mut root: El, key: &str, frame: &Frame) -> El {
    let empty_edit = TextEdit::new("");
    for (idx, a) in frame.a11y.iter().enumerate() {
        if a.rect[2] <= 0.0 || a.rect[3] <= 0.0 {
            continue;
        }
        let label = a.label(&frame.names);
        let value = a.value(&frame.names);
        // For Blood textboxes (`role == 8`), use Rune's delegated text proxy (`text_input` +
        // `a11y_text_actions`) so AccessKit advertises `Role::TextInput` without registering an
        // opaque pointer hit-target that would swallow mouse clicks meant for Blood.
        let mut target = if a.role == 8 {
            text_input(&empty_edit, TextStyle::new(1.0, 400.0))
                .key(format!("{key}-a11y-{idx}"))
                .size(a.rect[2], a.rect[3])
                .absolute(a.rect[0], a.rect[1])
                .color(Color::TRANSPARENT)
                .focusable(false)
                .a11y_text_actions(&[rune::a11y::Action::SetValue])
        } else {
            el().key(format!("{key}-a11y-{idx}"))
                .size(a.rect[2], a.rect[3])
                .absolute(a.rect[0], a.rect[1])
                .role(a11y_role_name(a.role))
        };
        if !label.is_empty() {
            target = target.label(label.to_owned());
        }
        if !value.is_empty() && value != label {
            target = target.a11y_value(value.to_owned());
        }
        if a.is_disabled() {
            target = target.disabled(true);
        }
        if a.is_checked() {
            target = target.checked(true);
        }
        if a.is_expanded() {
            target = target.expanded(true);
        }
        root = root.child(target);
    }
    root
}

/// Wire standard pointer, wheel, drag, clipboard, and keyboard handlers from a Rune [`El`]
/// into a state-held [`RuneBridgeSurface`].
pub fn attach_bridge_input<S: 'static>(
    surface_el: El,
    get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
) -> El {
    attach_bridge_input_keyed(surface_el, None, get_surface)
}

fn is_rune_paste_shortcut(ev: &KeyEvent) -> bool {
    let has_cmd = ev.mods.ctrl || ev.mods.cmd || ev.mods.logo;
    match &ev.key {
        Key::Command('v' | 'V') => true,
        Key::Text(s) if has_cmd && s.eq_ignore_ascii_case("v") => true,
        _ => false,
    }
}

fn attach_bridge_input_keyed<S: 'static>(
    surface_el: El,
    focus_key: Option<String>,
    get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
) -> El {
    surface_el
        .focusable(true)
        .on_pointer_move_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            get_surface(s).handle_interactive_pointer(now_ns, &ev, 0, None, tx);
        })
        .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let mods = rune_mods_to_blood(drag.press_mods);
            let input = match drag.phase {
                Phase::Down => {
                    if let Some(fk) = &focus_key {
                        tx.focus(fk.clone(), false);
                    }
                    BloodInput::PointerDown {
                        x: drag.x,
                        y: drag.y,
                        button: keys::BUTTON_LEFT,
                        mods,
                    }
                }
                Phase::Move => BloodInput::PointerMove {
                    x: drag.x,
                    y: drag.y,
                    mods,
                },
                Phase::Up => BloodInput::PointerUp {
                    x: drag.x,
                    y: drag.y,
                    button: keys::BUTTON_LEFT,
                    mods,
                },
            };
            get_surface(s).dispatch_interactive_input(now_ns, &input, tx);
        })
        .on_wheel(move |s: &mut S, ev: WheelEvent, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            get_surface(s).handle_interactive_wheel(now_ns, &ev, tx);
            true
        })
        .on_paste(move |s: &mut S, pasted: &str, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let surf = get_surface(s);
            let _ = surf.session_mut().set_clipboard(pasted);
            surf.dispatch_interactive_input(
                now_ns,
                &BloodInput::Key {
                    code: u32::from(b'v'),
                    mods: keys::MOD_SUPER,
                },
                tx,
            );
        })
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let surf = get_surface(s);
            if is_rune_paste_shortcut(ev) {
                tx.read_clipboard(move |s: &mut S, content: &ClipboardContent, tx: &mut Tx| {
                    let cb_now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
                    let surf = get_surface(s);
                    let _ = surf.session_mut().set_clipboard(content.text());
                    surf.dispatch_interactive_input(
                        cb_now_ns,
                        &BloodInput::Key {
                            code: u32::from(b'v'),
                            mods: keys::MOD_SUPER,
                        },
                        tx,
                    );
                });
                return true;
            }
            let mapped = rune_key_events_to_blood(ev);
            if mapped.is_empty() {
                return false;
            }
            // Leave global OS Command-Q/W chords to the host unless Blood has an active modal/focus.
            if matches!(ev.key, Key::Command('q' | 'w')) && !surf.frame().header.has_modal() {
                return false;
            }
            surf.handle_interactive_key(now_ns, ev, tx);
            true
        })
}

fn collect_draw_bands(frame: &Frame, overlay: bool) -> Vec<u8> {
    let mut bands = BTreeSet::new();
    for q in &frame.quads {
        if q.is_overlay() == overlay {
            bands.insert(q.draw_band());
        }
    }
    for t in &frame.tris {
        if t.is_overlay() == overlay {
            bands.insert(t.draw_band());
        }
    }
    for s in &frame.strokes {
        if s.is_overlay() == overlay {
            bands.insert(s.draw_band());
        }
    }
    for r in &frame.runs {
        if r.is_overlay() == overlay {
            bands.insert(r.draw_band());
        }
    }
    bands.into_iter().collect()
}

fn linear_color(rgba: [f32; 4]) -> Color {
    Color {
        r: rgba[0],
        g: rgba[1],
        b: rgba[2],
        a: rgba[3],
    }
}

fn wrap_clipped(key: String, clip: ClipRect, child: El) -> El {
    let mut box_el = el()
        .key(key)
        .size(clip.rect[2].max(0.0), clip.rect[3].max(0.0))
        .absolute(clip.rect[0], clip.rect[1])
        .a11y_hidden();
    box_el = if clip.radii.iter().any(|&r| r > 0.0) {
        box_el.clip_corners(clip.radii)
    } else {
        box_el.clip_rounded(0.0)
    };
    box_el.child(child)
}

fn mount_native_slot(key: &str, slot: &NativeSlotRect, child: El) -> Option<El> {
    let [cx, cy, cw, ch] = slot.clipped_bounds()?;
    let [x, y, w, h] = slot.rect;
    let mut inner = el()
        .key(format!("{key}-slot-inner-{}", slot.slot_id))
        .size(w, h)
        .absolute(x - cx, y - cy);
    inner = if slot.radii.iter().any(|&r| r > 0.0) {
        inner.clip_corners(slot.radii)
    } else {
        inner.clip_rounded(0.0)
    };
    Some(
        el().key(format!("{key}-slot-{}", slot.slot_id))
            .size(cw, ch)
            .absolute(cx, cy)
            .clip_rounded(0.0)
            .child(inner.child(child)),
    )
}

fn paint_quad(prefix: &str, index: usize, frame: &Frame, q: &Quad) -> Option<El> {
    let [x, y, w, h] = q.rect;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let dark = frame.header.is_dark();
    let clip = q.effective_clip_rect(&frame.clips);
    let (local_x, local_y) = if let Some(c) = clip {
        (x - c.rect[0], y - c.rect[1])
    } else {
        (x, y)
    };
    if let Some((start, end, vertical)) = q.gradient_stops_rune_blended(dark) {
        if start[3] <= 0.001 && end[3] <= 0.001 {
            return None;
        }
        let angle = if vertical { PI } else { FRAC_PI_2 };
        let mut node = el()
            .key(format!("{prefix}-quad-{index}"))
            .size(w, h)
            .absolute(local_x, local_y)
            .linear_gradient(
                angle,
                [(0.0, linear_color(start)), (1.0, linear_color(end))],
            )
            .a11y_hidden();
        if q.radii.iter().any(|&r| r > 0.0) {
            node = node.corners(q.radii);
        }
        return Some(if let Some(c) = clip {
            wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, node)
        } else {
            node
        });
    }
    let fill = q.fill_rune_blended(dark);
    let border = q.border_rune_blended(dark);
    let has_fill = fill[3] > 0.001;
    let has_border = q.border_w > 0.0 && border[3] > 0.001;
    let sh_alpha = q.shadow_alpha(dark);
    let has_shadow = sh_alpha > 0.001;
    if !has_fill && !has_border && !has_shadow {
        return None;
    }
    let mut node = el()
        .key(format!("{prefix}-quad-{index}"))
        .size(w, h)
        .absolute(local_x, local_y)
        .a11y_hidden();
    if has_fill {
        node = node.fill(linear_color(fill));
    }
    if has_border {
        node = node.border(q.border_w, linear_color(border));
    }
    if has_shadow {
        node = node.shadow(
            q.shadow[1],
            q.shadow[0],
            Color {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: sh_alpha,
            },
        );
    }
    if q.radii.iter().any(|&r| r > 0.0) {
        node = node.corners(q.radii);
    }
    if let Some(c) = clip {
        Some(wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, node))
    } else {
        Some(node)
    }
}

/// Group vector tris/strokes for a single draw band by optional `clip_ix` so every
/// clipped group honors `frame.clips` and exact Blood draw-band z-order.
fn build_vector_layers(frame: &Frame, key: &str, overlay: bool, band: u8) -> Vec<El> {
    struct Bucket {
        tri_pts: Vec<[f32; 2]>,
        tri_colors: Vec<Color>,
        strokes: Vec<(Vec<[f32; 2]>, f32, LineCap, Color)>,
    }

    let dark = frame.header.is_dark();
    let mut buckets: BTreeMap<Option<usize>, Bucket> = BTreeMap::new();

    for tri in &frame.tris {
        if tri.is_overlay() != overlay || tri.draw_band() != band {
            continue;
        }
        let max_alpha = tri.ink_a[3].max(tri.ink_b[3]).max(tri.ink_c[3]);
        if max_alpha <= 0.001 {
            continue;
        }
        let avg = linear_premul_to_rune_srgb_blend(
            [
                (tri.ink_a[0] + tri.ink_b[0] + tri.ink_c[0]) / 3.0,
                (tri.ink_a[1] + tri.ink_b[1] + tri.ink_c[1]) / 3.0,
                (tri.ink_a[2] + tri.ink_b[2] + tri.ink_c[2]) / 3.0,
                (tri.ink_a[3] + tri.ink_b[3] + tri.ink_c[3]) / 3.0,
            ],
            dark,
        );
        if avg[3] <= 0.001 {
            continue;
        }
        let clip_key = tri.clip_index().filter(|&ix| {
            frame
                .clips
                .get(ix)
                .is_some_and(|c| c.rect[2] > 0.0 && c.rect[3] > 0.0)
        });
        let (ox, oy) = clip_key
            .and_then(|ix| frame.clips.get(ix))
            .map_or((0.0, 0.0), |c| (c.rect[0], c.rect[1]));
        let bucket = buckets.entry(clip_key).or_insert_with(|| Bucket {
            tri_pts: Vec::new(),
            tri_colors: Vec::new(),
            strokes: Vec::new(),
        });
        bucket.tri_pts.push([tri.a[0] - ox, tri.a[1] - oy]);
        bucket.tri_pts.push([tri.b[0] - ox, tri.b[1] - oy]);
        bucket.tri_pts.push([tri.c[0] - ox, tri.c[1] - oy]);
        bucket.tri_colors.push(linear_color(avg));
    }

    for st in &frame.strokes {
        if st.is_overlay() != overlay || st.draw_band() != band {
            continue;
        }
        let col = st.color_rune_blended(dark);
        if col[3] <= 0.001 || st.end_w[2] <= 0.0 {
            continue;
        }
        let clip_key = st.clip_index().filter(|&ix| {
            frame
                .clips
                .get(ix)
                .is_some_and(|c| c.rect[2] > 0.0 && c.rect[3] > 0.0)
        });
        let (ox, oy) = clip_key
            .and_then(|ix| frame.clips.get(ix))
            .map_or((0.0, 0.0), |c| (c.rect[0], c.rect[1]));

        // Butt-capped circular arcs (PieChart, DonutChart) must render as solid annular
        // sectors rather than unjoined butt polyline chords that leave radial wedge seams.
        if st.kind == STROKE_ARC && !st.is_round_cap() {
            let cx = st.ctrl[0] - ox;
            let cy = st.ctrl[1] - oy;
            let a0 = st.ctrl[2];
            let a1 = st.ctrl[3];
            let r = st.end_w[0].max(0.0);
            let half_w = st.width() * 0.5;
            let r_in = (r - half_w).max(0.0);
            let r_out = r + half_w;
            if r_out > 0.0 && (a1 - a0).abs() > 1e-5 {
                let steps = (((a1 - a0).abs() / (PI / 24.0)).ceil() as usize).clamp(8, 64);
                let bucket = buckets.entry(clip_key).or_insert_with(|| Bucket {
                    tri_pts: Vec::new(),
                    tri_colors: Vec::new(),
                    strokes: Vec::new(),
                });
                let c = linear_color(col);
                for i in 0..steps {
                    let t0 = i as f32 / steps as f32;
                    let t1 = (i + 1) as f32 / steps as f32;
                    let ang0 = a0 + (a1 - a0) * t0;
                    let ang1 = a0 + (a1 - a0) * t1;
                    let (s0, c0) = ang0.sin_cos();
                    let (s1, c1) = ang1.sin_cos();
                    let o0 = [cx + r_out * c0, cy + r_out * s0];
                    let o1 = [cx + r_out * c1, cy + r_out * s1];
                    if r_in <= 1e-3 {
                        bucket.tri_pts.push([cx, cy]);
                        bucket.tri_pts.push(o0);
                        bucket.tri_pts.push(o1);
                        bucket.tri_colors.push(c);
                    } else {
                        let i0 = [cx + r_in * c0, cy + r_in * s0];
                        let i1 = [cx + r_in * c1, cy + r_in * s1];
                        bucket.tri_pts.push(i0);
                        bucket.tri_pts.push(o0);
                        bucket.tri_pts.push(o1);
                        bucket.tri_colors.push(c);
                        bucket.tri_pts.push(i0);
                        bucket.tri_pts.push(o1);
                        bucket.tri_pts.push(i1);
                        bucket.tri_colors.push(c);
                    }
                }
            }
            continue;
        }

        let mut pts = match st.kind {
            STROKE_QUAD => {
                let p0 = [st.ctrl[0], st.ctrl[1]];
                let c = [st.ctrl[2], st.ctrl[3]];
                let p1 = [st.end_w[0], st.end_w[1]];
                let mut v = Vec::with_capacity(13);
                for i in 0..=12 {
                    let t = i as f32 / 12.0;
                    let mt = 1.0 - t;
                    v.push([
                        mt * mt * p0[0] + 2.0 * mt * t * c[0] + t * t * p1[0],
                        mt * mt * p0[1] + 2.0 * mt * t * c[1] + t * t * p1[1],
                    ]);
                }
                v
            }
            STROKE_ARC => st.sample_arc(24),
            _ => vec![[st.ctrl[0], st.ctrl[1]], [st.end_w[0], st.end_w[1]]],
        };
        for pt in &mut pts {
            pt[0] -= ox;
            pt[1] -= oy;
        }
        if pts.len() >= 2 {
            let cap = if st.is_round_cap() {
                LineCap::Round
            } else {
                LineCap::Butt
            };
            let bucket = buckets.entry(clip_key).or_insert_with(|| Bucket {
                tri_pts: Vec::new(),
                tri_colors: Vec::new(),
                strokes: Vec::new(),
            });
            bucket
                .strokes
                .push((pts, st.width(), cap, linear_color(col)));
        }
    }

    let mut out = Vec::with_capacity(buckets.len());
    for (clip_key, bucket) in buckets {
        let mut shape = Shape::new();
        if !bucket.tri_colors.is_empty() {
            shape = shape.triangles(bucket.tri_pts, bucket.tri_colors);
        }
        for (pts, w, cap, col) in bucket.strokes {
            shape = shape.stroke_with(pts, false, w, cap, col);
        }
        if shape.is_empty() {
            continue;
        }
        if let Some(ix) = clip_key
            && let Some(c) = frame.clips.get(ix)
        {
            let node = canvas(shape)
                .key(format!("{key}-clip-{ix}"))
                .size(c.rect[2].max(1.0), c.rect[3].max(1.0))
                .absolute(0.0, 0.0)
                .a11y_hidden();
            out.push(wrap_clipped(format!("{key}-clip-box-{ix}"), *c, node));
        } else {
            out.push(
                canvas(shape)
                    .key(key.to_owned())
                    .size(frame.width.max(1.0), frame.height.max(1.0))
                    .absolute(0.0, 0.0)
                    .a11y_hidden(),
            );
        }
    }
    out
}

/// `TextRun.align` bit 2 (`UI_RUN_TRIM_CAP` in Blood `ui`): vertically center on cap height.
const RUN_TRIM_CAP: u8 = 0x04;
/// Blood's Windows DirectWrite default sans (`Segoe UI Variable Text`) vertical metrics
/// divided by `unitsPerEm` (`2048`). Identical for `Segoe UI`.
const BLOOD_SANS_ASCENT_RATIO: f32 = 2210.0 / 2048.0;
const BLOOD_SANS_DESCENT_RATIO: f32 = 514.0 / 2048.0;
const BLOOD_SANS_CAP_RATIO: f32 = 1434.0 / 2048.0;
/// `(ascent 2210 + descent 514) / upm 2048`.
const BLOOD_SANS_LINE_RATIO: f32 = 2724.0 / 2048.0;
/// Blood's Windows DirectWrite default mono (`Cascadia Mono`) vertical metrics
/// divided by `unitsPerEm` (`2048`). Note `1900 - 480 == 1420 == capHeight`.
const BLOOD_MONO_ASCENT_RATIO: f32 = 1900.0 / 2048.0;
const BLOOD_MONO_DESCENT_RATIO: f32 = 480.0 / 2048.0;
const BLOOD_MONO_CAP_RATIO: f32 = 1420.0 / 2048.0;
/// `(ascent 1900 + descent 480) / upm 2048`.
const BLOOD_MONO_LINE_RATIO: f32 = 2380.0 / 2048.0;

#[must_use]
const fn blood_face_is_mono(face: u8) -> bool {
    face == 4 || face == 6
}

/// Exact `(ascent, descent, cap_height)` in logical pixels for Blood's Windows default face.
#[must_use]
pub const fn blood_face_metrics_px(face: u8, size_pt: f32) -> (f32, f32, f32) {
    if blood_face_is_mono(face) {
        (
            size_pt * BLOOD_MONO_ASCENT_RATIO,
            size_pt * BLOOD_MONO_DESCENT_RATIO,
            size_pt * BLOOD_MONO_CAP_RATIO,
        )
    } else {
        (
            size_pt * BLOOD_SANS_ASCENT_RATIO,
            size_pt * BLOOD_SANS_DESCENT_RATIO,
            size_pt * BLOOD_SANS_CAP_RATIO,
        )
    }
}

/// Match Blood's `slot_opsz_bucket` (`win/text_win.c:645-650`) for `Segoe UI Variable`:
/// `< 12 pt` -> `8.0` (Small), `12 ..< 20 pt` -> `10.5` (Text), `>= 20 pt` -> `36.0` (Display).
#[must_use]
pub const fn blood_optical_size_pt(size_pt: f32) -> f32 {
    if size_pt < 12.0 {
        8.0
    } else if size_pt < 20.0 {
        10.5
    } else {
        36.0
    }
}

#[must_use]
const fn blood_natural_line_height(face: u8, size_pt: f32) -> f32 {
    if blood_face_is_mono(face) {
        size_pt * BLOOD_MONO_LINE_RATIO
    } else {
        size_pt * BLOOD_SANS_LINE_RATIO
    }
}

/// Difference between Blood's `RUN_TRIM_CAP` baseline `(h + cap)/2` and normal
/// `(h + asc - desc)/2` in logical pixels. Zero for `Cascadia Mono` (`1900 - 480 == 1420`).
#[must_use]
pub const fn blood_cap_trim_offset_y(face: u8, size_pt: f32) -> f32 {
    let (asc, desc, cap) = blood_face_metrics_px(face, size_pt);
    (cap - (asc - desc)) * 0.5
}

/// Exact single-line baseline Y matching Blood's `emit_line` (`win/text_win.c:1857-1861`).
#[must_use]
pub const fn blood_single_line_baseline_y(
    rect_y: f32,
    rect_h: f32,
    face: u8,
    size_pt: f32,
    is_trim_cap: bool,
) -> f32 {
    let (asc, desc, _) = blood_face_metrics_px(face, size_pt);
    let base = rect_y + (rect_h + asc - desc) * 0.5;
    if is_trim_cap {
        base + blood_cap_trim_offset_y(face, size_pt)
    } else {
        base
    }
}

/// Exact top Y for a single-line Rune `text()` using [`LineHeightMode::FontMetrics`].
///
/// With `LineHeightMode::FontMetrics`, Rune sets `half_leading == 0` and places the baseline at
/// `top_y + ascent.round()`, avoiding the `-1 px` shift caused by `half_leading.floor()` when an
/// explicit `Absolute` line height is slightly smaller than `ascent.round() + descent.round()`
/// (`rune-text/src/engine/spans.rs:379-386`).
#[must_use]
pub fn blood_single_line_top_y(
    rect_y: f32,
    rect_h: f32,
    face: u8,
    size_pt: f32,
    is_trim_cap: bool,
) -> f32 {
    let (asc, _, _) = blood_face_metrics_px(face, size_pt);
    let baseline = blood_single_line_baseline_y(rect_y, rect_h, face, size_pt, is_trim_cap);
    baseline.round() - asc.round()
}

/// Map a Blood `ui.FACE_*` slot and point size into a Rune [`TextStyle`] matching Blood's native
/// host typography (system UI sans + optical size on Windows/macOS/Linux, system mono for
/// `FACE_MONO`/`FACE_TABULAR_MONO`, and `tnum` for `FACE_TABULAR_MONO`).
#[must_use]
pub const fn blood_text_style_for_rune(face: u8, font_size: f32) -> TextStyle {
    let size = if font_size < 6.0 { 6.0 } else { font_size };
    let weight = match face {
        1 => 500.0,
        2 => 600.0,
        3 => 700.0,
        5 => 300.0,
        _ => 400.0,
    };
    let mut style = TextStyle::new(size, weight).lh(blood_natural_line_height(face, size));
    if blood_face_is_mono(face) {
        style = style.family(Family::SystemMono);
        if face == 6 {
            style = style.features("'tnum' 1");
        }
    } else {
        #[cfg(target_os = "windows")]
        {
            style = style
                .family(Family::Named("Segoe UI Variable, Segoe UI, Arial"))
                .optical_size(blood_optical_size_pt(size));
        }
        #[cfg(target_os = "macos")]
        {
            style = style.family(Family::Named("System Font"));
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            style = style.family(Family::Named("DejaVu Sans, Noto Sans, Inter"));
        }
    }
    style
}

fn paint_text_run(prefix: &str, index: usize, r: &TextRun, text_buf: &str) -> Option<El> {
    let content = r.text(text_buf);
    if content.is_empty()
        || r.rgba[3] == 0
        || !r.font_size.is_finite()
        || r.font_size <= 0.0
        || r.rect[2] <= 0.0
        || r.rect[3] <= 0.0
    {
        return None;
    }
    let size = r.font_size.max(6.0);
    let col = Color::srgba(u32::from_be_bytes(r.rgba));
    let align = match r.align_kind() {
        1 => Align::Center,
        2 => Align::End,
        _ => Align::Start,
    };
    let style = blood_text_style_for_rune(r.face, size);
    let is_trim_cap = (r.align & RUN_TRIM_CAP) != 0;
    let is_multiline = (!is_trim_cap && r.rect[3] > size * 2.2) || content.contains('\n');
    let x = r.rect[0] + r.shift[0];
    let y = r.rect[1] + r.shift[1];
    let node = if is_multiline {
        let (local_x, local_y) = if r.has_clip() {
            (x - r.clip[0], y - r.clip[1])
        } else {
            (x, y)
        };
        let label = text(content)
            .w_full()
            .font(style)
            .color(col)
            .align(align)
            .wrap();
        el().key(format!("{prefix}-run-{index}"))
            .size(r.rect[2], r.rect[3])
            .absolute(local_x, local_y)
            .a11y_hidden()
            .child(label)
    } else {
        #[cfg(target_os = "windows")]
        {
            let top_y = blood_single_line_top_y(y, r.rect[3], r.face, size, is_trim_cap);
            let (local_x, local_y) = if r.has_clip() {
                (x - r.clip[0], top_y - r.clip[1])
            } else {
                (x, top_y)
            };
            text(content)
                .key(format!("{prefix}-run-{index}"))
                .w(r.rect[2])
                .absolute(local_x, local_y)
                .font(style)
                .line_height_mode(LineHeightMode::FontMetrics)
                .color(col)
                .align(align)
                .a11y_hidden()
        }
        #[cfg(not(target_os = "windows"))]
        {
            let adj_y = if is_trim_cap {
                y + blood_cap_trim_offset_y(r.face, size)
            } else {
                y
            };
            let (local_x, local_y) = if r.has_clip() {
                (x - r.clip[0], adj_y - r.clip[1])
            } else {
                (x, adj_y)
            };
            let label = text(content)
                .w_full()
                .font(style)
                .line_height_mode(LineHeightMode::FontMetrics)
                .color(col)
                .align(align);
            el().key(format!("{prefix}-run-{index}"))
                .size(r.rect[2], r.rect[3])
                .absolute(local_x, local_y)
                .center_y()
                .a11y_hidden()
                .child(label)
        }
    };
    if r.has_clip() {
        Some(wrap_clipped(
            format!("{prefix}-run-clip-{index}"),
            ClipRect {
                rect: r.clip,
                radii: [0.0; 4],
            },
            node,
        ))
    } else {
        Some(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blood_bridge::{BridgeTransport, MockTransport, PixelFormat};

    #[test]
    fn rune_bridge_renders_both_tier1_gpu_pixels_and_tier2_pod_with_portal() {
        let mock = MockTransport::new();
        mock.set_cursor(CursorKind::Text);
        mock.set_quads(vec![
            Quad {
                rect: [8.0, 8.0, 120.0, 36.0],
                clip: [0.0; 4],
                radii: [8.0; 4],
                border_w: 1.0,
                fill_premul: [0.2, 0.3, 0.8, 1.0],
                border_premul: [0.1, 0.1, 0.1, 1.0],
                shadow: [0.0, 0.0],
                flags: 0,
                kind: 0,
            },
            Quad {
                rect: [20.0, 48.0, 180.0, 90.0],
                clip: [0.0; 4],
                radii: [10.0; 4],
                border_w: 1.0,
                fill_premul: [0.95, 0.95, 0.95, 1.0],
                border_premul: [0.7, 0.7, 0.7, 1.0],
                shadow: [0.0, 0.0],
                flags: blood_bridge::abi::QUAD_OVERLAY,
                kind: 0,
            },
        ]);
        mock.set_slots(vec![NativeSlotRect {
            slot_id: 1,
            flags: blood_bridge::abi::SURFACE_VISIBLE,
            rect: [16.0, 60.0, 100.0, 40.0],
            radii: [6.0; 4],
            clip: [0.0; 4],
        }]);

        let session = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            360.0,
            240.0,
            1.0,
            RenderTier::VectorPod,
            &[],
        )
        .unwrap();
        let surf = RuneBridgeSurface::new(session, 1)
            .with_overlay_target(OverlayTarget::new("root-overlay"));
        assert_eq!(surf.cursor(), Cursor::Text);
        let _pod_el = surf.view("pod", |slot| {
            Some(el().key(format!("slot-{}", slot.slot_id)).size(100.0, 40.0))
        });

        mock.set_pixels(4, 4, PixelFormat::Bgra8, [40, 80, 120, 255].repeat(16));
        let session_gpu = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            360.0,
            240.0,
            1.0,
            RenderTier::GpuPixels,
            &[],
        )
        .unwrap();
        let surf_gpu = RuneBridgeSurface::new(session_gpu, 2);
        assert_eq!(surf_gpu.pixels_handle().size(), (4, 4));
        let rgba = surf_gpu.pixels_handle().rgba();
        assert_eq!(&rgba[..4], &[120, 80, 40, 255]);
        let _gpu_el = surf_gpu.view("gpu", |_| None);
    }

    #[test]
    fn rune_ctrl_maps_to_blood_super_on_non_macos_and_draw_bands_sort() {
        let mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        let mapped = rune_mods_to_blood(mods);
        #[cfg(target_os = "macos")]
        assert_eq!(mapped, keys::MOD_CTRL);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(mapped, keys::MOD_SUPER);

        let mut frame = Frame::default();
        frame.quads.push(Quad {
            rect: [0.0, 0.0, 20.0, 20.0],
            clip: [0.0; 4],
            radii: [0.0; 4],
            border_w: 0.0,
            fill_premul: [1.0; 4],
            border_premul: [0.0; 4],
            shadow: [0.0; 2],
            flags: 2 << blood_bridge::abi::QUAD_DRAW_BAND_SHIFT,
            kind: 0,
        });
        frame.strokes.push(blood_bridge::Stroke {
            ctrl: [0.0, 0.0, 0.0, 0.0],
            end_w: [10.0, 0.0, 2.0],
            ink_premul: [0.5, 0.5, 0.5, 1.0],
            kind: 0,
            clip_ix: u32::MAX,
            flags: 0,
        });
        frame.runs.push(TextRun {
            rect: [0.0, 0.0, 40.0, 16.0],
            clip: [0.0; 4],
            shift: [0.0; 2],
            font_size: 13.0,
            byte_off: 0,
            byte_len: 0,
            rgba: [0, 0, 0, 255],
            face: 0,
            align: 0,
            draw_band: 1,
        });
        assert_eq!(collect_draw_bands(&frame, false), vec![0, 1, 2]);
    }

    #[test]
    fn rune_runtime_click_focuses_surface_and_delivers_keys() {
        struct AppState {
            surf: RuneBridgeSurface,
        }
        let mock = MockTransport::new();
        // Include a textbox A11yNode directly under the click point to verify delegated
        // a11y textboxes never steal pointer clicks from the Blood surface!
        mock.set_a11y(
            "Filter",
            vec![blood_bridge::A11yNode {
                rect: [16.0, 62.0, 200.0, 36.0],
                label_at: 0,
                label_len: 6,
                value_at: 0,
                value_len: 0,
                role: 8,
                flags: 0,
            }],
        );
        let session = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            400.0,
            240.0,
            1.0,
            RenderTier::VectorPod,
            &[],
        )
        .unwrap();
        let state = AppState {
            surf: RuneBridgeSurface::new(session, 1),
        };
        fn view(s: &AppState, _cx: &mut rune::Cx<AppState>) -> El {
            el().key("root")
                .w_full()
                .h_full()
                .child(s.surf.view_interactive(
                    "blood-surf",
                    |st: &mut AppState| &mut st.surf,
                    |_| None,
                ))
        }
        let mut rt = rune::Runtime::new(state, view, (400.0, 240.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.pointer_down(115.0, 82.0);
        rt.pointer_up(115.0, 82.0);
        rt.frame(0.05);
        rt.key(KeyEvent {
            key: Key::Text("a".to_owned()),
            mods: Mods::default(),
        });
        rt.frame(0.10);
        let steps = mock.recorded_steps();
        assert!(
            steps
                .iter()
                .any(|&(k, _, _, _)| k == blood_bridge::HostEventKind::Text as u32),
            "expected Blood Text event after click + Key::Text, steps={steps:?}"
        );
    }

    #[test]
    fn blood_text_style_maps_faces_sizes_optical_buckets_and_tabular_mono() {
        let regular = blood_text_style_for_rune(0, 14.0);
        assert_eq!(regular.size, 14.0);
        assert_eq!(regular.weight, 400.0);
        assert!((regular.line_height - 14.0 * BLOOD_SANS_LINE_RATIO).abs() < 1e-4);
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                regular.family,
                Family::Named("Segoe UI Variable, Segoe UI, Arial")
            );
            assert_eq!(regular.optical_size, rune::OpticalSize::Fixed(10.5));
        }

        let small = blood_text_style_for_rune(5, 4.0);
        assert_eq!(small.size, 6.0);
        assert_eq!(small.weight, 300.0);
        #[cfg(target_os = "windows")]
        assert_eq!(small.optical_size, rune::OpticalSize::Fixed(8.0));

        let display = blood_text_style_for_rune(3, 24.0);
        assert_eq!(display.weight, 700.0);
        #[cfg(target_os = "windows")]
        assert_eq!(display.optical_size, rune::OpticalSize::Fixed(36.0));

        assert_eq!(blood_text_style_for_rune(1, 14.0).weight, 500.0);
        assert_eq!(blood_text_style_for_rune(2, 14.0).weight, 600.0);

        let mono = blood_text_style_for_rune(4, 13.0);
        assert_eq!(mono.family, Family::SystemMono);
        assert_eq!(mono.features, "");
        assert!((mono.line_height - 13.0 * BLOOD_MONO_LINE_RATIO).abs() < 1e-4);

        let tmono = blood_text_style_for_rune(6, 13.0);
        assert_eq!(tmono.family, Family::SystemMono);
        assert_eq!(tmono.features, "'tnum' 1");
    }

    #[test]
    fn paint_text_run_handles_single_line_trim_cap_wrapped_and_zero_size() {
        let buf = "Workspace\nAll clusters healthy and wrapped";
        let zero = TextRun {
            rect: [0.0, 0.0, 100.0, 20.0],
            clip: [0.0; 4],
            shift: [0.0; 2],
            font_size: 0.0,
            byte_off: 0,
            byte_len: 9,
            rgba: [20, 20, 20, 255],
            face: 1,
            align: 0,
            draw_band: 0,
        };
        assert!(paint_text_run("t", 0, &zero, buf).is_none());

        let trim_cap = TextRun {
            rect: [8.0, 10.0, 90.0, 28.0],
            clip: [0.0; 4],
            shift: [0.0; 2],
            font_size: 14.0,
            byte_off: 0,
            byte_len: 9,
            rgba: [20, 20, 20, 255],
            face: 1,
            align: RUN_TRIM_CAP,
            draw_band: 0,
        };
        assert!(paint_text_run("t", 1, &trim_cap, buf).is_some());

        let wrapped = TextRun {
            rect: [8.0, 44.0, 120.0, 60.0],
            clip: [0.0; 4],
            shift: [0.0; 2],
            font_size: 14.0,
            byte_off: 10,
            byte_len: 32,
            rgba: [80, 80, 80, 255],
            face: 0,
            align: 0,
            draw_band: 0,
        };
        assert!(paint_text_run("t", 2, &wrapped, buf).is_some());
    }

    #[test]
    fn single_line_baseline_matches_blood_for_normal_trim_cap_sans_and_mono() {
        // Exact match across small (10/11), text (12..18), and display (20..30) sizes,
        // both normal and RUN_TRIM_CAP, sans (faces 0..3,5) and mono (faces 4,6).
        for face in [0u8, 1, 2, 3, 4, 5, 6] {
            for size in [
                10.0f32, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 18.0, 20.0, 22.0, 24.0, 30.0,
            ] {
                let (asc, desc, cap) = blood_face_metrics_px(face, size);
                for rect_y in [0.0f32, 16.0, 452.0] {
                    for rect_h in [16.0f32, 20.0, 24.0, 28.0, 32.0, 36.0, 40.0] {
                        for is_trim_cap in [false, true] {
                            let expected_base = if is_trim_cap {
                                rect_y + (rect_h + cap) * 0.5
                            } else {
                                rect_y + (rect_h + asc - desc) * 0.5
                            };
                            let got_base = blood_single_line_baseline_y(
                                rect_y,
                                rect_h,
                                face,
                                size,
                                is_trim_cap,
                            );
                            assert!(
                                (got_base - expected_base).abs() < 1e-4,
                                "face={face} size={size} h={rect_h} trim={is_trim_cap}: got {got_base}, expected {expected_base}"
                            );
                            let top_y =
                                blood_single_line_top_y(rect_y, rect_h, face, size, is_trim_cap);
                            let rune_base = top_y + asc.round();
                            assert_eq!(
                                rune_base.round(),
                                expected_base.round(),
                                "face={face} size={size} y={rect_y} h={rect_h} trim={is_trim_cap}"
                            );
                        }
                    }
                }
            }
        }
        // Cascadia Mono has ascent - descent == capHeight (1900 - 480 == 1420), so trim offset is 0.
        assert_eq!(blood_cap_trim_offset_y(4, 13.0), 0.0);
        assert_eq!(blood_cap_trim_offset_y(6, 14.0), 0.0);
        // Segoe UI Variable Text at 14pt shifts RUN_TRIM_CAP upward by (1434 - 1696) / 4096 * 14.
        let sans_shift_14 = blood_cap_trim_offset_y(1, 14.0);
        assert!((sans_shift_14 - (-262.0 / 4096.0 * 14.0)).abs() < 1e-5);
    }

    #[test]
    fn rune_interactive_view_queues_events_and_wheel_preserves_sign() {
        struct AppState {
            surf: RuneBridgeSurface,
        }
        let mock = MockTransport::new();
        let session = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            400.0,
            240.0,
            1.0,
            RenderTier::VectorPod,
            &[],
        )
        .unwrap();
        let mut state = AppState {
            surf: RuneBridgeSurface::new(session, 1),
        };
        // Direct dispatch_input returns events without double-queuing into pending_events.
        mock.push_event(BridgeEvent {
            tag: 1,
            action_id: 42,
            payload: b"direct".to_vec(),
        });
        let direct = state
            .surf
            .dispatch_input(2_000_000, &BloodInput::Tick, None)
            .unwrap();
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].action_id, 42);
        assert!(state.surf.drain_events().is_empty());

        // Wheel-down (`dy < 0` matching Windows/macOS native scroll delta) forwards negative `dy`
        // into `BloodInput::Scroll` without double-negating.
        let _ = state
            .surf
            .handle_wheel(
                3_000_000,
                &WheelEvent::new(0.0, -36.0).at(100.0, 100.0),
                None,
            )
            .unwrap();
        let steps = mock.recorded_steps();
        let scroll = steps
            .iter()
            .rev()
            .find(|&&(k, _, _, _)| k == blood_bridge::HostEventKind::Scroll as u32)
            .expect("expected recorded Scroll event");
        assert!(
            scroll.3 < 0,
            "expected negative scroll dy for wheel-down, got {scroll:?}"
        );

        fn view(s: &AppState, _cx: &mut rune::Cx<AppState>) -> El {
            el().key("root")
                .w_full()
                .h_full()
                .child(s.surf.view_interactive(
                    "blood-surf",
                    |st: &mut AppState| &mut st.surf,
                    |_| None,
                ))
        }
        let mut rt = rune::Runtime::new(state, view, (400.0, 240.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);

        // Events emitted inside `view_interactive` handlers are queued and returned by `drain_events`.
        mock.push_event(BridgeEvent {
            tag: 2,
            action_id: 1001,
            payload: b"increment".to_vec(),
        });
        rt.pointer_down(120.0, 60.0);
        rt.pointer_up(120.0, 60.0);
        rt.frame(0.05);
        let drained = rt.state.surf.drain_events();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].action_id, 1001);
        assert_eq!(drained[0].payload_str(), Some("increment"));
        assert!(rt.state.surf.drain_events().is_empty());
    }

    #[test]
    fn rune_overlay_target_portal_renders_and_hits_on_frame_1() {
        struct AppState {
            surf: RuneBridgeSurface,
        }
        let mock = MockTransport::new();
        mock.set_quads(vec![
            Quad {
                rect: [0.0, 0.0, 80.0, 30.0],
                clip: [0.0; 4],
                radii: [4.0; 4],
                border_w: 0.0,
                fill_premul: [0.2, 0.2, 0.8, 1.0],
                border_premul: [0.0; 4],
                shadow: [0.0; 2],
                flags: 0,
                kind: 0,
            },
            // Overlay extends below the clipped parent (parent height = 50, overlay y = 80..120).
            Quad {
                rect: [10.0, 80.0, 120.0, 40.0],
                clip: [0.0; 4],
                radii: [8.0; 4],
                border_w: 1.0,
                fill_premul: [0.95, 0.95, 0.95, 1.0],
                border_premul: [0.7, 0.7, 0.7, 1.0],
                shadow: [0.0; 2],
                flags: blood_bridge::abi::QUAD_OVERLAY,
                kind: 0,
            },
        ]);
        let session = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            400.0,
            300.0,
            1.0,
            RenderTier::VectorPod,
            &[],
        )
        .unwrap();
        let state = AppState {
            surf: RuneBridgeSurface::new(session, 1)
                .with_overlay_target(OverlayTarget::new("root-overlay"))
                .with_intrinsic_measure(true),
        };
        fn view(s: &AppState, _cx: &mut rune::Cx<AppState>) -> El {
            el().key("root")
                .w_full()
                .h_full()
                .child(
                    el().key("clipped-host")
                        .size(100.0, 50.0)
                        .absolute(20.0, 40.0)
                        .clip_rounded(0.0)
                        .child(s.surf.view_interactive(
                            "blood-surf",
                            |st: &mut AppState| &mut st.surf,
                            |_| None,
                        )),
                )
                .child(
                    el().key("root-overlay")
                        .absolute(0.0, 0.0)
                        .w_full()
                        .h_full()
                        .overlay_target(OverlayTarget::new("root-overlay")),
                )
        }
        let mut rt = rune::Runtime::new(state, view, (400.0, 300.0), rune::Env::new(true, 1.0));
        // Frame 1 only: verify portal resolves cleanly with zero warnings and exact window coords
        // immediately (before any second frame).
        rt.frame(0.0);
        assert!(
            rt.portal_warnings().is_empty(),
            "unexpected portal warnings: {:?}",
            rt.portal_warnings()
        );
        // Surface origin is (20, 40) with MockTransport content size (320, 180) -> center (180, 130).
        assert_eq!(rt.find("blood-surf"), Some((180.0, 130.0)));
        // Overlay layer matches surface origin (20, 40) with frame size (400, 300) -> center (220, 190).
        assert_eq!(rt.find("blood-surf-overlay-layer"), Some((220.0, 190.0)));
        // Overlay quad is blood-local (10, 80, 120, 40) -> window (30..150, 120..160) -> center (90, 140),
        // completely outside clipped-host (20..120, 40..90).
        assert_eq!(rt.find("blood-surf-ov-hit-1"), Some((90.0, 140.0)));
        rt.pointer_down(90.0, 140.0);
        rt.pointer_up(90.0, 140.0);
        rt.frame(0.05);
        let steps = mock.recorded_steps();
        let down = steps
            .iter()
            .find(|&&(k, _, _, _)| k == blood_bridge::HostEventKind::Down as u32)
            .copied()
            .expect("expected portaled overlay PointerDown on frame 1");
        let got_x = down.2 as f32 / 16.0;
        let got_y = down.3 as f32 / 16.0;
        assert!(
            (got_x - 70.0).abs() <= 1.0 && (got_y - 100.0).abs() <= 1.0,
            "expected Blood-local (70, 100) on frame 1, got ({got_x}, {got_y}), steps={steps:?}"
        );
    }
}
