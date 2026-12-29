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

use std::collections::BTreeMap;
use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;
use std::time::Duration;

use blood_bridge::abi::{STROKE_ARC, STROKE_QUAD};
use blood_bridge::{Quad, TextRun, keys, unpremul_linear};
use rune::{
    Align, Color, Cursor, Drag, El, Key, KeyEvent, Mods, OverlayTarget, Phase, Pixels,
    PointerEvent, Shape, Side, TextStyle, Tx, WakeKey, WheelEvent, canvas, el, text,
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
#[must_use]
pub const fn rune_mods_to_blood(mods: Mods) -> u32 {
    let mut out = 0u32;
    if mods.shift {
        out |= keys::MOD_SHIFT;
    }
    if mods.alt {
        out |= keys::MOD_ALT;
    }
    if mods.ctrl {
        out |= keys::MOD_CTRL;
    }
    if mods.logo {
        out |= keys::MOD_SUPER;
    }
    if mods.cmd && !mods.ctrl && !mods.logo {
        #[cfg(target_os = "macos")]
        {
            out |= keys::MOD_SUPER;
        }
        #[cfg(not(target_os = "macos"))]
        {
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
        Key::Command(c) => {
            let cmd_mods = if mods == 0 {
                #[cfg(target_os = "macos")]
                {
                    keys::MOD_SUPER
                }
                #[cfg(not(target_os = "macos"))]
                {
                    keys::MOD_CTRL
                }
            } else {
                mods
            };
            vec![(*c as u32, cmd_mods)]
        }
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
            dx: -ev.dx,
            dy: -ev.dy,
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
        let is_text = matches!(&ev.key, Key::Text(_));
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
                        let _ = get_surface(s).dispatch_input(
                            now_ns,
                            &BloodInput::PointerMove {
                                x: qx + ev.x,
                                y: qy + ev.y,
                                mods: 0,
                            },
                            Some(tx),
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
                        let _ = get_surface(s).dispatch_input(now_ns, &input, Some(tx));
                    })
                    .on_wheel(move |s: &mut S, ev: WheelEvent, tx: &mut Tx| {
                        let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
                        let _ = get_surface(s).handle_wheel(now_ns, &ev, Some(tx));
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
        attach_bridge_input(base, get_surface)
    }

    fn sync_after_step(&mut self, now_ns: u64, tx: Option<&mut Tx>) {
        self.sync_pixels_handle();
        if self.session.header().clipboard_dirty()
            && let Ok(Some(copied)) = self.session.take_clipboard()
        {
            self.clipboard_mirror = Some(copied);
        }
        if let Some(tx) = tx {
            apply_wakeup_to_tx(tx, self.wake_key, now_ns, self.session.wakeup());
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

#[allow(clippy::too_many_arguments)]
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

    for (idx, q) in frame.quads.iter().enumerate() {
        if q.is_overlay() {
            if paint_visuals && let Some(node) = paint_quad(key, idx, frame, q) {
                overlay = overlay.child(node);
            }
            if let Some(hit_el) = overlay_hit(idx, q) {
                overlay = overlay.child(hit_el);
            }
        }
    }
    if paint_visuals {
        for vec_layer in build_vector_layers(frame, &format!("{key}-vec-overlay"), true) {
            overlay = overlay.child(vec_layer);
        }
        for (idx, r) in frame.runs.iter().enumerate() {
            if r.is_overlay()
                && let Some(node) = paint_text_run(key, idx, r, &frame.text)
            {
                overlay = overlay.child(node);
            }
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

#[allow(clippy::too_many_arguments)]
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

    // Base pass: quads, clipped vector tris/strokes, text runs, base NativeSlots.
    for (idx, q) in frame.quads.iter().enumerate() {
        if !q.is_overlay()
            && let Some(node) = paint_quad(key, idx, frame, q)
        {
            root = root.child(node);
        }
    }
    for vec_layer in build_vector_layers(frame, &format!("{key}-vec-base"), false) {
        root = root.child(vec_layer);
    }
    for (idx, r) in frame.runs.iter().enumerate() {
        if !r.is_overlay()
            && let Some(node) = paint_text_run(key, idx, r, &frame.text)
        {
            root = root.child(node);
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
    for (idx, a) in frame.a11y.iter().enumerate() {
        if a.rect[2] <= 0.0 || a.rect[3] <= 0.0 {
            continue;
        }
        let label = a.label(&frame.names);
        let value = a.value(&frame.names);
        let mut target = el()
            .key(format!("{key}-a11y-{idx}"))
            .size(a.rect[2], a.rect[3])
            .absolute(a.rect[0], a.rect[1])
            .role(a11y_role_name(a.role));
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

/// Wire standard pointer, wheel, drag, and keyboard handlers from a Rune [`El`]
/// into a state-held [`RuneBridgeSurface`].
pub fn attach_bridge_input<S: 'static>(
    surface_el: El,
    get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
) -> El {
    surface_el
        .focusable(true)
        .on_pointer_move_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let _ = get_surface(s).handle_pointer(now_ns, &ev, 0, None, Some(tx));
        })
        .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let mods = rune_mods_to_blood(drag.press_mods);
            let input = match drag.phase {
                Phase::Down => BloodInput::PointerDown {
                    x: drag.x,
                    y: drag.y,
                    button: keys::BUTTON_LEFT,
                    mods,
                },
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
            let _ = get_surface(s).dispatch_input(now_ns, &input, Some(tx));
        })
        .on_wheel(move |s: &mut S, ev: WheelEvent, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let _ = get_surface(s).handle_wheel(now_ns, &ev, Some(tx));
            true
        })
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            let now_ns = (tx.clock().max(0.0) * 1_000_000_000.0) as u64;
            let surf = get_surface(s);
            let mapped = rune_key_events_to_blood(ev);
            if mapped.is_empty() {
                return false;
            }
            // Leave global OS Command-Q/W chords to the host unless Blood has an active modal/focus.
            if matches!(ev.key, Key::Command('q' | 'w')) && !surf.frame().header.has_modal() {
                return false;
            }
            let _ = surf.handle_key(now_ns, ev, Some(tx));
            true
        })
}

fn linear_color(rgba: [f32; 4]) -> Color {
    Color {
        r: rgba[0],
        g: rgba[1],
        b: rgba[2],
        a: rgba[3],
    }
}

fn wrap_clipped(key: String, clip: [f32; 4], child: El) -> El {
    el().key(key)
        .size(clip[2].max(0.0), clip[3].max(0.0))
        .absolute(clip[0], clip[1])
        .clip_rounded(0.0)
        .a11y_hidden()
        .child(child)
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
    let clip = q.effective_clip(&frame.clips);
    let (local_x, local_y) = if let Some(c) = clip {
        (x - c[0], y - c[1])
    } else {
        (x, y)
    };
    if let Some((start, end, vertical)) = q.gradient_stops_linear() {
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
    let fill = q.fill_linear();
    let border = q.border_linear();
    let has_fill = fill[3] > 0.001;
    let has_border = q.border_w > 0.0 && border[3] > 0.001;
    if !has_fill && !has_border {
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
    if q.radii.iter().any(|&r| r > 0.0) {
        node = node.corners(q.radii);
    }
    if let Some(c) = clip {
        Some(wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, node))
    } else {
        Some(node)
    }
}

/// Group vector tris/strokes by optional `clip_ix` so every clipped group honors `frame.clips`.
fn build_vector_layers(frame: &Frame, key: &str, overlay: bool) -> Vec<El> {
    struct Bucket {
        tri_pts: Vec<[f32; 2]>,
        tri_colors: Vec<Color>,
        strokes: Vec<(Vec<[f32; 2]>, f32, Color)>,
    }

    let mut buckets: BTreeMap<Option<usize>, Bucket> = BTreeMap::new();

    for tri in &frame.tris {
        if tri.is_overlay() != overlay {
            continue;
        }
        let max_alpha = tri.ink_a[3].max(tri.ink_b[3]).max(tri.ink_c[3]);
        if max_alpha <= 0.001 {
            continue;
        }
        let avg = unpremul_linear([
            (tri.ink_a[0] + tri.ink_b[0] + tri.ink_c[0]) / 3.0,
            (tri.ink_a[1] + tri.ink_b[1] + tri.ink_c[1]) / 3.0,
            (tri.ink_a[2] + tri.ink_b[2] + tri.ink_c[2]) / 3.0,
            (tri.ink_a[3] + tri.ink_b[3] + tri.ink_c[3]) / 3.0,
        ]);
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
        if st.is_overlay() != overlay {
            continue;
        }
        let col = st.color_linear();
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
            let bucket = buckets.entry(clip_key).or_insert_with(|| Bucket {
                tri_pts: Vec::new(),
                tri_colors: Vec::new(),
                strokes: Vec::new(),
            });
            bucket.strokes.push((pts, st.width(), linear_color(col)));
        }
    }

    let mut out = Vec::with_capacity(buckets.len());
    for (clip_key, bucket) in buckets {
        let mut shape = Shape::new();
        if !bucket.tri_colors.is_empty() {
            shape = shape.triangles(bucket.tri_pts, bucket.tri_colors);
        }
        for (pts, w, col) in bucket.strokes {
            shape = shape.stroke(pts, w, col);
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
            out.push(wrap_clipped(format!("{key}-clip-box-{ix}"), c.rect, node));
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

fn paint_text_run(prefix: &str, index: usize, r: &TextRun, text_buf: &str) -> Option<El> {
    let content = r.text(text_buf);
    if content.is_empty() || r.rgba[3] == 0 || r.rect[2] <= 0.0 || r.rect[3] <= 0.0 {
        return None;
    }
    let col = Color::srgba(u32::from_be_bytes(r.rgba));
    let align = match r.align_kind() {
        1 => Align::Center,
        2 => Align::End,
        _ => Align::Start,
    };
    let weight = match r.face {
        1 => 500.0,
        2 => 600.0,
        3 => 700.0,
        5 => 300.0,
        _ => 400.0,
    };
    let mut style = TextStyle::new(r.font_size.max(8.0), weight);
    if r.face == 4 {
        style = style.mono();
    }
    let x = r.rect[0] + r.shift[0];
    let y = r.rect[1] + r.shift[1];
    let (local_x, local_y) = if r.has_clip() {
        (x - r.clip[0], y - r.clip[1])
    } else {
        (x, y)
    };
    let node = el()
        .key(format!("{prefix}-run-{index}"))
        .size(r.rect[2], r.rect[3])
        .absolute(local_x, local_y)
        .a11y_hidden()
        .child(text(content).w_full().font(style).color(col).align(align));
    if r.has_clip() {
        Some(wrap_clipped(
            format!("{prefix}-run-clip-{index}"),
            r.clip,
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
}
