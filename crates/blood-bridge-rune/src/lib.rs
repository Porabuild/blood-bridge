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
use blood_bridge::{
    A11yAction, A11yNode, A11yRole, ClipRect, Quad, TextRun, keys, linear_premul_to_rune_srgb_blend,
};
use rune::a11y::Action;
use rune::{
    A11yTextAction, Align, ClipboardContent, Color, Cursor, Drag, El, Family, GesturePhase, Ime,
    Key, KeyEvent, LineCap, LineHeightMode, Mods, OverlayTarget, Phase, Pixels, PointerButton,
    PointerEvent, Shape, Side, Spring, TextEdit, TextStyle, Transition, Tx, WakeKey, WheelEvent,
    canvas, el, text, text_input,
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

/// Convert a Rune [`WheelEvent`]'s modifiers, gesture phase, momentum, and source flags into
/// Blood `0.0.28`'s `EV_SCROLL` `mods` bitfield (`ui.engine.WHEEL_*`).
#[must_use]
pub const fn rune_wheel_mods_to_blood(ev: &WheelEvent) -> u32 {
    let base = rune_mods_to_blood(ev.mods);
    let phase = match ev.phase {
        GesturePhase::Began => keys::WHEEL_PHASE_BEGAN,
        GesturePhase::Moved => keys::WHEEL_PHASE_CHANGED,
        GesturePhase::Ended if ev.cancelled => keys::WHEEL_PHASE_CANCELLED,
        GesturePhase::Ended => keys::WHEEL_PHASE_ENDED,
    };
    let precise = ev.precise || ev.touch;
    let (direct_phase, momentum_phase) = if ev.momentum {
        (keys::WHEEL_PHASE_NONE, phase)
    } else if precise
        || ev.cancelled
        || matches!(ev.phase, GesturePhase::Began | GesturePhase::Ended)
    {
        (phase, keys::WHEEL_PHASE_NONE)
    } else {
        (keys::WHEEL_PHASE_NONE, keys::WHEEL_PHASE_NONE)
    };
    keys::pack_wheel_mods(
        base,
        direct_phase,
        momentum_phase,
        precise,
        ev.notch && !precise,
        ev.page,
    )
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
///
/// Blood's animations and timers wake the app's `poll` hook. Step Blood there, or they stand still:
///
/// ```no_run
/// # use blood_bridge_rune::{BloodInput, RuneBridgeSurface};
/// # use rune::Tx;
/// # struct MyApp { surface: RuneBridgeSurface }
/// fn poll(app: &mut MyApp, _now: f64, tx: &mut Tx) -> bool {
///     let now_ns = (tx.clock() * 1e9) as u64;
///     app.surface.dispatch_input(now_ns, &BloodInput::Tick, Some(tx)).is_ok()
/// }
/// ```
pub struct RuneBridgeSurface {
    session: BridgeSession,
    pixels: Pixels,
    last_pixel_seq: u32,
    wake_key: WakeKey,
    overlay_target: Option<OverlayTarget>,
    use_intrinsic_measure: bool,
    last_now_ns: u64,
    pending_events: Vec<BridgeEvent>,
    focused: bool,
    /// Where the pointer was last, because Rune reports a move to every element under it.
    pointer_at: Option<(f32, f32)>,
    input_method: bool,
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
            last_now_ns: 1_000_000,
            pending_events: Vec::new(),
            focused: false,
            pointer_at: None,
            input_method: false,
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

    /// Turn the OS input method on while a Blood text field has the keyboard: dead keys, CJK,
    /// the emoji picker, and dictation. Rune then sends the text to `App::on_ime` instead of
    /// the keyboard handler, so the app must pass it on with [`Self::handle_ime`]:
    ///
    /// ```ignore
    /// app.on_ime(|state, event, tx| state.surface.handle_ime(event, tx))
    /// ```
    #[must_use]
    pub fn with_input_method(mut self, enabled: bool) -> Self {
        self.input_method = enabled;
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
        let events = self.dispatch_input(now_ns, input, Some(tx));
        self.queue_interactive_events(events.unwrap_or_default(), tx);
    }

    /// The pointer left one part of the surface. End hover unless it is over another part.
    fn pointer_left(&mut self, key: &str, tx: &mut Tx) {
        // Popups lie on layers over the whole surface, whose empty parts are not it.
        let empty = tx.hovered().and_then(|h| h.strip_prefix(key));
        if tx.is_hovered(key) && !matches!(empty, Some(OVERLAY_SLOTS_KEY | OVERLAY_LAYER_KEY)) {
            return;
        }
        self.pointer_at = None;
        self.dispatch_interactive_input(clock_ns(tx), &BloodInput::POINTER_AWAY, tx);
    }

    fn focus_changed(&mut self, focused: bool, tx: &mut Tx) {
        self.focused = focused;
        // The user moved here with a key, or the host handed the focus back, such as when its menu
        // closes. Then the control that had it keeps it. Only a key arrives at a time; a runtime
        // that gets its keys without one goes by the focus, which Tab clears on its way out.
        let by_key = tx.input_time().is_some() || self.session.header().focus_id == 0;
        let input = match focused {
            true if by_key && tx.focus_visible() => BloodInput::FocusByTab {
                reverse: tx.mods().shift,
            },
            true => BloodInput::Focus,
            false => BloodInput::Blur,
        };
        self.dispatch_interactive_input(clock_ns(tx), &input, tx);
    }

    /// Paste `text` into what has the keyboard.
    fn paste(&mut self, text: &str, tx: &mut Tx) {
        let _ = self.session.set_clipboard(text);
        let (code, mods) = (u32::from(b'v'), keys::MOD_SUPER);
        self.dispatch_interactive_input(clock_ns(tx), &BloodInput::Key { code, mods }, tx);
    }

    /// Give Blood a key. Returns whether the host must not use it too.
    fn take_key<S: 'static>(
        &mut self,
        ev: &KeyEvent,
        tx: &mut Tx,
        get_surface: impl Fn(&mut S) -> &mut Self + 'static,
    ) -> bool {
        // Rune also brings the keys of the host's controls inside the surface.
        if !self.focused || self.session.is_lost() {
            return false;
        }
        if is_rune_paste_shortcut(ev) {
            tx.read_clipboard(move |s: &mut S, content: &ClipboardContent, tx: &mut Tx| {
                get_surface(s).paste(content.text(), tx);
            });
            return true;
        }
        let has_modal = self.session.header().has_modal();
        // Leave global OS Command-Q/W chords to the host unless Blood has an active modal/focus.
        if rune_key_events_to_blood(ev).is_empty()
            || (matches!(ev.key, Key::Command('q' | 'w')) && !has_modal)
        {
            return false;
        }
        let events = self.handle_key(clock_ns(tx), ev, Some(tx));
        self.queue_interactive_events(events.unwrap_or_default(), tx);
        let header = self.session.header();
        !header.tab_left() && (header.has_modal() || !is_host_chord(ev))
    }

    /// A key came up. After a Tab that left Blood, the surface still has the focus only when the
    /// host has nothing else to focus. Then Tab goes round inside Blood.
    fn key_up(&mut self, ev: &KeyEvent, tx: &mut Tx) {
        let header = self.session.header();
        if ev.key == Key::Tab && self.focused && header.tab_left() && header.focus_id == 0 {
            let reverse = ev.mods.shift;
            self.dispatch_interactive_input(clock_ns(tx), &BloodInput::FocusByTab { reverse }, tx);
        }
    }

    /// Where the input method shows its window, in surface points.
    fn input_method_caret(&self) -> Option<[f32; 4]> {
        let ime = self.session.ime_state();
        (self.input_method && self.focused && ime.active).then_some(ime.rect)
    }

    /// Returns whether Blood had something to scroll.
    fn handle_interactive_wheel(&mut self, now_ns: u64, ev: &WheelEvent, tx: &mut Tx) -> bool {
        let events = self.handle_wheel(now_ns, ev, Some(tx));
        self.queue_interactive_events(events.unwrap_or_default(), tx);
        self.session.header().scrolled()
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

    /// Use the session directly, for example through a generated `RpcClient`, and then refresh
    /// pixels, clipboard, and the wake timer. [`Self::drain_events`] returns its events.
    pub fn with_session<R>(&mut self, tx: &mut Tx, f: impl FnOnce(&mut BridgeSession) -> R) -> R {
        self.last_now_ns = self.last_now_ns.max(clock_ns(tx));
        let result = f(&mut self.session);
        let events = self.session.drain_events();
        self.sync_after_step(self.last_now_ns, Some(tx));
        self.queue_interactive_events(events, tx);
        result
    }

    /// Pass an input method event from `App::on_ime` to Blood's focused text field. Returns
    /// whether a field took it. See [`Self::with_input_method`].
    pub fn handle_ime(&mut self, event: &Ime, tx: &mut Tx) -> bool {
        let ime = self.session.ime_state();
        if !ime.active || matches!(event, Ime::Enabled) {
            return false;
        }
        let now_ns = clock_ns(tx);
        self.with_session(tx, |session| match event {
            Ime::Preedit(text, selected, _) if !text.is_empty() => {
                let end = text.len();
                let (from, to) = selected.unwrap_or((end, end));
                session.set_preedit(text, from as u32, to as u32)
            }
            Ime::Commit(text) => session
                .commit_text(now_ns, ime.selection_anchor, ime.selection_caret, text)
                .map(|()| true),
            Ime::Select(range) => {
                let (from, to) = (range.start as u32, range.end as u32);
                session.edit(now_ns, EditOp::Select, from, to, "")
            }
            _ => session.clear_preedit(),
        })
        .is_ok()
    }

    /// Dispatch a typed binary RPC to Blood and refresh Tier 1 pixels and clipboard. This has
    /// no [`Tx`], so it cannot start the wake timer for an animation the call began: inside a
    /// handler use [`Self::with_session`].
    pub fn rpc(&mut self, op: u32, request: &[u8]) -> Result<Vec<u8>, blood_bridge::BridgeError> {
        let reply = self.session.rpc(op, request)?;
        self.sync_after_step(self.last_now_ns, None);
        Ok(reply)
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
            mods: rune_wheel_mods_to_blood(ev),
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
        // Option on macOS and AltGr elsewhere type characters, so they are not shortcuts.
        let is_text = matches!(&ev.key, Key::Text(_)) && !ev.is_command_chord();
        let repeat = match &tx {
            Some(tx) if tx.key_repeat() => keys::MOD_REPEAT,
            _ => 0,
        };
        let mut tx = tx;
        for (code, mods) in pairs {
            let input = if is_text {
                let mods = mods & keys::MOD_SHIFT;
                BloodInput::Text { scalar: code, mods }
            } else {
                let mods = mods | repeat;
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
        let root = self.render_surface(key, slot_builder, |_, _| None);
        append_a11y_nodes(root, key, &self.session.frame(), |node, _| node)
    }

    /// What the surface shows, from pixels or as vectors, without its accessibility tree.
    fn render_surface<F, H>(&self, key: &str, slot_builder: F, overlay_hit: H) -> El
    where
        F: FnMut(&NativeSlotRect) -> Option<El>,
        H: FnMut(usize, &Quad) -> Option<El>,
    {
        let frame = self.session.frame();
        if self.session.render_tier() == RenderTier::GpuPixels && self.session.pixels().is_some() {
            render_gpu_pixel_surface_inner(
                key,
                &frame,
                &self.pixels,
                self.cursor(),
                self.overlay_target.clone(),
                self.use_intrinsic_measure,
                slot_builder,
                overlay_hit,
            )
        } else {
            render_bridge_frame_inner(
                key,
                &frame,
                self.cursor(),
                self.overlay_target.clone(),
                self.use_intrinsic_measure,
                slot_builder,
                overlay_hit,
            )
        }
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
        let surface_key = key.to_owned();
        let frame_for_hit = Arc::clone(&frame);
        let make_overlay_hit = move |idx: usize, q: &Quad| -> Option<El> {
            let [qx, qy, qw, qh] = q.clipped_bounds(&frame_for_hit.clips)?;
            let hit = el()
                .key(format!("{surface_key}-ov-hit-{idx}"))
                .size(qw, qh)
                .absolute(qx, qy)
                .hit()
                .a11y_hidden()
                .on_press(|_: &mut S| {});
            Some(attach_pointer(hit, (qx, qy), &surface_key, get_surface))
        };
        let focus_id = if self.focused {
            frame.header.focus_id
        } else {
            0
        };
        let surface_key = key.to_owned();
        let decorate = move |node: El, a: &A11yNode| -> El {
            let node = if a.id != 0 && a.id == focus_id {
                node.a11y_focused()
            } else {
                node
            };
            if !a.is_clickable() {
                return node;
            }
            if a.kind() != A11yRole::TextField {
                return node.a11y_actions(&[Action::Click, Action::Focus]);
            }
            let node = node.a11y_actions(&[Action::Focus]);
            if a.is_read_only() {
                return node;
            }
            let (id, surface_key) = (a.id, surface_key.clone());
            node.a11y_text_actions(&[Action::SetValue])
                .on_a11y_text_action(move |s: &mut S, action, tx: &mut Tx| {
                    let A11yTextAction::SetValue { value } = action else {
                        return false;
                    };
                    tx.focus(surface_key.clone(), false);
                    let now_ns = clock_ns(tx);
                    get_surface(s)
                        .with_session(tx, |session| session.set_field_text(now_ns, id, &value))
                        .unwrap_or(false)
                })
        };

        let base = self.render_surface(key, slot_builder, make_overlay_hit);
        let base = append_a11y_nodes(base, key, &frame, decorate);
        let base = match self.input_method_caret() {
            Some([x, y, w, h]) => base.child(
                el().key(format!("{key}-ime"))
                    .size(w.max(1.0), h.max(1.0))
                    .absolute(x, y)
                    .a11y_hidden()
                    .ime_cursor(),
            ),
            None => base,
        };
        attach_bridge_input(base, key, get_surface)
    }

    fn sync_after_step(&mut self, now_ns: u64, tx: Option<&mut Tx>) {
        self.sync_pixels_handle();
        let Some(tx) = tx else { return };
        if self.session.header().clipboard_dirty()
            && let Ok(Some(copied)) = self.session.take_clipboard()
        {
            tx.copy(copied);
        }
        let wakeup = match self.session.wakeup() {
            Wakeup::Idle if !self.pending_events.is_empty() => Wakeup::Now,
            wakeup => wakeup,
        };
        apply_wakeup_to_tx(tx, self.wake_key, now_ns, wakeup);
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

/// Disable Rune's implicit layout, color, opacity, and presence animations on Blood-owned
/// surfaces so positional POD index shifts never fly, spring, or fade across rerenders
/// while Blood's own internal springs animate smoothly at 60fps.
fn disable_rune_motion(node: El) -> El {
    node.instant_changes()
        .instant_entrances()
        .motion(Spring::NONE)
        .transition(Transition::none())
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
    let anchor_layer = |layer: El| -> El {
        if overlay_target.is_some() {
            // Anchor portal directly at `root`'s resolved window origin `(ox, oy)` regardless
            // of nesting/scroll offset so Blood local coordinates stay 1:1 with `root`.
            layer
                .anchored(key.to_owned(), Side::Bottom, Align::Start, -layout_h)
                .anchored_flip(false)
                .anchored_flip_align(false)
                .anchored_shift(false)
        } else {
            layer.absolute(0.0, 0.0)
        }
    };
    let mount_layer = |mut r: El, layer: El| -> El {
        if let Some(target) = overlay_target.clone() {
            r = r.portal(target, layer);
        } else {
            r = r.child(layer);
        }
        r
    };

    if paint_visuals {
        // Wrap Blood-owned overlay POD visuals in their own `disable_rune_motion` portal/layer
        // so new overlays mount immediately at opacity 1.0 with zero entrance fade, without
        // suppressing Rune transitions/entrances inside host-mounted overlay `NativeSlot`s.
        let mut pod_overlay = disable_rune_motion(
            el().key(format!("{key}{OVERLAY_LAYER_KEY}"))
                .size(frame.width.max(1.0), frame.height.max(1.0))
                .a11y_hidden(),
        );
        for band in collect_draw_bands(frame, true) {
            for (idx, q) in frame.quads.iter().enumerate() {
                if q.is_overlay()
                    && q.draw_band() == band
                    && let Some(node) = paint_quad(key, idx, frame, q)
                {
                    pod_overlay = pod_overlay.child(node);
                }
            }
            for vec_layer in
                build_vector_layers(frame, &format!("{key}-vec-overlay-b{band}"), true, band)
            {
                pod_overlay = pod_overlay.child(vec_layer);
            }
            for (idx, r) in frame.runs.iter().enumerate() {
                if r.is_overlay()
                    && r.draw_band() == band
                    && let Some(node) = paint_text_run(key, idx, r, &frame.text)
                {
                    pod_overlay = pod_overlay.child(node);
                }
            }
        }
        root = mount_layer(root, anchor_layer(pod_overlay));
    }

    let mut has_slot_or_hit = false;
    let mut slot_overlay = el()
        .key(format!("{key}{OVERLAY_SLOTS_KEY}"))
        .size(frame.width.max(1.0), frame.height.max(1.0));
    // Counted among popups only, so a change elsewhere does not end a press on one of them.
    for (idx, q) in frame.quads.iter().filter(|q| q.is_overlay()).enumerate() {
        if let Some(hit_el) = overlay_hit(idx, q) {
            has_slot_or_hit = true;
            slot_overlay = slot_overlay.child(hit_el);
        }
    }
    for slot in frame.slots.iter().filter(|s| s.is_overlay()) {
        if let Some(child) = slot_builder(slot)
            && let Some(mounted) = mount_native_slot(key, slot, child)
        {
            has_slot_or_hit = true;
            slot_overlay = slot_overlay.child(mounted);
        }
    }
    if has_slot_or_hit {
        root = mount_layer(root, anchor_layer(slot_overlay));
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
    let root = render_gpu_pixel_surface_inner(
        key,
        frame,
        pixels,
        cursor,
        None,
        false,
        slot_builder,
        |_, _| None,
    );
    append_a11y_nodes(root, key, frame, |node, _| node)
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
        let mut gpu_wrap = disable_rune_motion(
            el().key(format!("{key}-gpu-pixels-wrap"))
                .size(layout_w, layout_h)
                .absolute(0.0, 0.0)
                .clip_rounded(0.0)
                .a11y_hidden(),
        );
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
    let root = render_bridge_frame_inner(
        key,
        frame,
        cursor,
        overlay_target,
        false,
        slot_builder,
        |_, _| None,
    );
    append_a11y_nodes(root, key, frame, |node, _| node)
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

    // Base pass: wrap only Blood-owned POD visuals in `disable_rune_motion` so host-mounted
    // `NativeSlot` children keep their own Rune transitions/entrance fades.
    let mut pod_base = disable_rune_motion(
        el().key(format!("{key}-pod-base"))
            .size(frame.width.max(1.0), frame.height.max(1.0))
            .absolute(0.0, 0.0)
            .a11y_hidden(),
    );
    for band in collect_draw_bands(frame, false) {
        for (idx, q) in frame.quads.iter().enumerate() {
            if !q.is_overlay()
                && q.draw_band() == band
                && let Some(node) = paint_quad(key, idx, frame, q)
            {
                pod_base = pod_base.child(node);
            }
        }
        for vec_layer in build_vector_layers(frame, &format!("{key}-vec-base-b{band}"), false, band)
        {
            pod_base = pod_base.child(vec_layer);
        }
        for (idx, r) in frame.runs.iter().enumerate() {
            if !r.is_overlay()
                && r.draw_band() == band
                && let Some(node) = paint_text_run(key, idx, r, &frame.text)
            {
                pod_base = pod_base.child(node);
            }
        }
    }
    root = root.child(pod_base);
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

    root
}

fn a11y_role_name(role: A11yRole) -> &'static str {
    match role {
        A11yRole::Group | A11yRole::Embed => "group",
        A11yRole::Grid => "grid",
        A11yRole::ScrollView => "region",
        A11yRole::List => "list",
        A11yRole::ListItem => "listitem",
        A11yRole::Heading => "heading",
        A11yRole::Label => "label",
        A11yRole::Button => "button",
        A11yRole::TextField => "textbox",
        A11yRole::Switch => "switch",
        A11yRole::Dialog => "dialog",
        A11yRole::RadioButton => "radio",
        A11yRole::Image => "img",
    }
}

/// Between a surface's key and a Blood node's id in the key of its accessibility element.
const A11Y_KEY: &str = "-a11y-";
/// After a surface's key, in the keys of the layers that hold its popups and what they contain.
const OVERLAY_LAYER_KEY: &str = "-overlay-layer";
const OVERLAY_SLOTS_KEY: &str = "-overlay-slots";

fn append_a11y_nodes(
    mut root: El,
    key: &str,
    frame: &Frame,
    mut decorate: impl FnMut(El, &A11yNode) -> El,
) -> El {
    let mut used = BTreeSet::new();
    for (idx, a) in frame.a11y.iter().enumerate() {
        if a.rect[2] <= 0.0 || a.rect[3] <= 0.0 || !a.is_meaningful() {
            continue;
        }
        // The id keeps an element the same one when others come and go, and names it in actions.
        let known = a.id != 0 && used.insert(a.id);
        let node_key = if known {
            format!("{key}{A11Y_KEY}{}", a.id)
        } else {
            format!("{key}-a11y-extra-{idx}")
        };
        let kind = a.kind();
        let (mut label, mut value) = (a.label(&frame.names), a.value(&frame.names));
        if kind == A11yRole::Label && label.is_empty() {
            (label, value) = (value, "");
        }
        // For Blood textboxes, use Rune's delegated text proxy (`text_input` +
        // `a11y_text_actions`) so AccessKit advertises `Role::TextInput` without registering an
        // opaque pointer hit-target that would swallow mouse clicks meant for Blood.
        let mut target = if kind == A11yRole::TextField {
            let mut edit = TextEdit::new(value);
            if a.id == frame.header.focus_id {
                // Screen readers speak what the caret passes.
                let ime = frame.header.ime_state();
                edit.set_selection(ime.selection_anchor as usize, ime.selection_caret as usize);
            }
            text_input(&edit, TextStyle::new(1.0, 400.0))
                .single_line()
                .color(Color::TRANSPARENT)
                .focusable(false)
                .read_only(a.is_read_only())
        } else {
            el().role(a11y_role_name(kind))
        };
        target = target
            .key(node_key)
            .size(a.rect[2], a.rect[3])
            .absolute(a.rect[0], a.rect[1]);
        if !label.is_empty() {
            target = target.label(label.to_owned());
        }
        if kind == A11yRole::Label {
            // Screen readers take the words of plain text from its value.
            target = target.a11y_value(label.to_owned());
        } else if kind != A11yRole::TextField && !value.is_empty() && value != label {
            target = target.a11y_value(value.to_owned());
        }
        if a.is_disabled() {
            target = target.disabled(true);
        }
        if let Some(checked) = a.checked() {
            target = target.checked(checked);
        }
        if a.is_expanded() {
            target = target.expanded(true);
        }
        if let Some(selected) = a.selected() {
            target = target.a11y_selected(selected);
        }
        root = root.child(if known { decorate(target, a) } else { target });
    }
    root
}

/// Rune's clock on the time line of `BridgeSession::step`.
fn clock_ns(tx: &Tx) -> u64 {
    (tx.clock().max(0.0) * 1_000_000_000.0) as u64
}

/// Send the pointer to Blood from an element that lies at `origin` of the surface.
fn attach_pointer<S: 'static>(
    target: El,
    origin: (f32, f32),
    surface_key: &str,
    get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
) -> El {
    let (ox, oy) = origin;
    let left_key = surface_key.to_owned();
    let (drag_key, secondary_key) = (left_key.clone(), left_key.clone());
    target
        .pointer_buttons([PointerButton::Middle])
        .on_pointer_move_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
            let (x, y, mods) = (ox + ev.x, oy + ev.y, 0);
            let surf = get_surface(s);
            if surf.pointer_at.replace((x, y)) != Some((x, y)) {
                let input = BloodInput::PointerMove { x, y, mods };
                surf.dispatch_interactive_input(clock_ns(tx), &input, tx);
            }
        })
        .on_hover_change(move |s: &mut S, inside: bool, tx: &mut Tx| {
            if !inside {
                get_surface(s).pointer_left(&left_key, tx);
            }
        })
        .on_drag(move |s: &mut S, drag: &mut Drag, tx: &mut Tx| {
            let mods = rune_mods_to_blood(drag.press_mods);
            let (x, y) = (ox + drag.x, oy + drag.y);
            let button = match tx.button() {
                PointerButton::Middle => keys::BUTTON_MIDDLE,
                _ => keys::BUTTON_LEFT,
            };
            let input = match drag.phase {
                Phase::Down => {
                    tx.focus(drag_key.clone(), false);
                    BloodInput::PointerDown { x, y, button, mods }
                }
                Phase::Move => BloodInput::PointerMove { x, y, mods },
                // Something else took the gesture over: this must not count as a click.
                Phase::Up if drag.cancelled() => BloodInput::Blur,
                Phase::Up => BloodInput::PointerUp { x, y, button, mods },
            };
            let surf = get_surface(s);
            surf.pointer_at = Some((x, y));
            surf.dispatch_interactive_input(clock_ns(tx), &input, tx);
        })
        // Rune reports a right click as a whole, once it is over.
        .on_secondary_press_local(move |s: &mut S, ev: PointerEvent, tx: &mut Tx| {
            tx.focus(secondary_key.clone(), false);
            let (x, y) = (ox + ev.x, oy + ev.y);
            let (button, mods) = (keys::BUTTON_RIGHT, 0);
            let surf = get_surface(s);
            let now_ns = clock_ns(tx);
            for input in [
                BloodInput::PointerDown { x, y, button, mods },
                BloodInput::PointerUp { x, y, button, mods },
            ] {
                surf.dispatch_interactive_input(now_ns, &input, tx);
            }
        })
        .on_wheel(move |s: &mut S, ev: WheelEvent, tx: &mut Tx| {
            get_surface(s).handle_interactive_wheel(clock_ns(tx), &ev, tx)
        })
}

/// Send what assistive technology asks of an element of [`append_a11y_nodes`] to Blood.
fn attach_a11y<S: 'static>(
    root: El,
    surface_key: &str,
    get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
) -> El {
    let surface_key = surface_key.to_owned();
    root.on_a11y_action(move |s: &mut S, target, action, tx: &mut Tx| {
        let action = match action {
            Action::Click => A11yAction::Press,
            Action::Focus => A11yAction::Focus,
            _ => return false,
        };
        let id = target.rsplit_once(A11Y_KEY).and_then(|t| t.1.parse().ok());
        let Some(id) = id else {
            return false;
        };
        tx.focus(surface_key.clone(), false);
        let input = BloodInput::Accessibility { action, id };
        get_surface(s).dispatch_interactive_input(clock_ns(tx), &input, tx);
        true
    })
}

fn is_rune_paste_shortcut(ev: &KeyEvent) -> bool {
    let has_cmd = ev.mods.ctrl || ev.mods.cmd || ev.mods.logo;
    match &ev.key {
        Key::Command('v' | 'V') => true,
        Key::Text(s) if has_cmd && s.eq_ignore_ascii_case("v") => true,
        _ => false,
    }
}

/// Whether the host may want this key too: a shortcut other than those that edit text.
fn is_host_chord(ev: &KeyEvent) -> bool {
    let letter = match &ev.key {
        Key::Command(c) => Some(*c),
        Key::Text(s) if ev.is_command_chord() => s.chars().next(),
        _ => None,
    };
    letter.is_some_and(|c| !keys::edits_text(c))
}

/// Wire standard pointer, wheel, drag, clipboard, and keyboard handlers from a Rune [`El`],
/// keyed `key`, into a state-held [`RuneBridgeSurface`].
pub fn attach_bridge_input<S: 'static>(
    surface_el: El,
    key: &str,
    get_surface: impl Fn(&mut S) -> &mut RuneBridgeSurface + Copy + 'static,
) -> El {
    let surface_el = attach_a11y(surface_el, key, get_surface);
    attach_pointer(surface_el, (0.0, 0.0), key, get_surface)
        .focusable(true)
        .on_focus_change(move |s: &mut S, focused: bool, tx: &mut Tx| {
            get_surface(s).focus_changed(focused, tx);
        })
        // A popup closes when the user presses the host's own content, which still gets the press.
        .on_any_press(move |s: &mut S, _, at: PointerEvent, tx: &mut Tx| {
            let surf = get_surface(s);
            let inside = at.x >= 0.0 && at.x < at.w && at.y >= 0.0 && at.y < at.h;
            if !inside && surf.frame().press_closes_popup(at.x, at.y) {
                surf.dispatch_interactive_input(clock_ns(tx), &BloodInput::PressOutside, tx);
            }
        })
        .on_paste(move |s: &mut S, pasted: &str, tx: &mut Tx| {
            let surf = get_surface(s);
            if surf.focused {
                surf.paste(pasted, tx);
            }
        })
        .on_key(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            get_surface(s).take_key(ev, tx, get_surface)
        })
        .on_key_up(move |s: &mut S, ev: &KeyEvent, tx: &mut Tx| {
            get_surface(s).key_up(ev, tx);
            false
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

fn sample_rounded_rect_perimeter(
    rect: [f32; 4],
    radii: [f32; 4],
    corner_steps: usize,
) -> Vec<[f32; 2]> {
    let [x, y, w, h] = rect;
    let [tl, tr, br, bl] = clamped_radii(rect, radii);
    let mut pts = Vec::with_capacity(4 * (corner_steps + 1));
    let push_corner = |pts: &mut Vec<[f32; 2]>, cx: f32, cy: f32, r: f32, a0: f32, a1: f32| {
        if r <= 0.01 {
            pts.push([cx, cy]);
            return;
        }
        let steps = corner_steps.max(4);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let (s, c) = (a0 + (a1 - a0) * t).sin_cos();
            pts.push([cx + r * c, cy + r * s]);
        }
    };
    push_corner(&mut pts, x + w - tr, y + tr, tr, -FRAC_PI_2, 0.0);
    push_corner(&mut pts, x + w - br, y + h - br, br, 0.0, FRAC_PI_2);
    push_corner(&mut pts, x + bl, y + h - bl, bl, FRAC_PI_2, PI);
    push_corner(&mut pts, x + tl, y + tl, tl, PI, PI + FRAC_PI_2);
    pts
}

/// Build a subpixel-exact rounded border ring matching Blood's inset border SDF without
/// Rune's `pixel_snap::line_width` truncating fractional widths (e.g. `1.5pt` focus ring -> `1.0px`).
fn build_rounded_ring_shape(rect: [f32; 4], radii: [f32; 4], border_w: f32, color: Color) -> Shape {
    let [x, y, w, h] = rect;
    if w <= 0.0 || h <= 0.0 || border_w <= 0.0 {
        return Shape::new();
    }
    let outer_r = clamped_radii(rect, radii);
    let corner_steps = 12;
    let outer = sample_rounded_rect_perimeter(rect, outer_r, corner_steps);
    let inner_w = w - 2.0 * border_w;
    let inner_h = h - 2.0 * border_w;
    let mut tri_pts = Vec::new();
    let mut tri_colors = Vec::new();
    if inner_w <= 0.01 || inner_h <= 0.01 {
        let center = [x + w * 0.5, y + h * 0.5];
        let n = outer.len();
        tri_pts.reserve(n * 3);
        tri_colors.reserve(n);
        for i in 0..n {
            tri_pts.push(center);
            tri_pts.push(outer[i]);
            tri_pts.push(outer[(i + 1) % n]);
            tri_colors.push(color);
        }
        return Shape::new().triangles(tri_pts, tri_colors);
    }
    let inner_rect = [x + border_w, y + border_w, inner_w, inner_h];
    let inner_r = clamped_radii(inner_rect, outer_r.map(|r| (r - border_w).max(0.0)));
    // Both perimeters share the exact same vertex count when we match per-corner step choice
    // against `outer_r`, keeping quad strips aligned cleanly even when `inner_r` hits 0.
    let mut inner_aligned = Vec::with_capacity(outer.len());
    let push_aligned_corner =
        |pts: &mut Vec<[f32; 2]>, cx: f32, cy: f32, ro: f32, ri: f32, a0: f32, a1: f32| {
            if ro <= 0.01 {
                pts.push([cx, cy]);
                return;
            }
            let steps = corner_steps.max(4);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let (s, c) = (a0 + (a1 - a0) * t).sin_cos();
                pts.push([cx + ri * c, cy + ri * s]);
            }
        };
    push_aligned_corner(
        &mut inner_aligned,
        inner_rect[0] + inner_rect[2] - inner_r[1],
        inner_rect[1] + inner_r[1],
        outer_r[1],
        inner_r[1],
        -FRAC_PI_2,
        0.0,
    );
    push_aligned_corner(
        &mut inner_aligned,
        inner_rect[0] + inner_rect[2] - inner_r[2],
        inner_rect[1] + inner_rect[3] - inner_r[2],
        outer_r[2],
        inner_r[2],
        0.0,
        FRAC_PI_2,
    );
    push_aligned_corner(
        &mut inner_aligned,
        inner_rect[0] + inner_r[3],
        inner_rect[1] + inner_rect[3] - inner_r[3],
        outer_r[3],
        inner_r[3],
        FRAC_PI_2,
        PI,
    );
    push_aligned_corner(
        &mut inner_aligned,
        inner_rect[0] + inner_r[0],
        inner_rect[1] + inner_r[0],
        outer_r[0],
        inner_r[0],
        PI,
        PI + FRAC_PI_2,
    );
    let mut dedup_outer: Vec<[f32; 2]> = Vec::with_capacity(outer.len());
    let mut dedup_inner: Vec<[f32; 2]> = Vec::with_capacity(inner_aligned.len());
    for (o, i) in outer.into_iter().zip(inner_aligned) {
        if let (Some(&prev_o), Some(&prev_i)) = (dedup_outer.last(), dedup_inner.last())
            && (o[0] - prev_o[0]).abs() < 1e-4
            && (o[1] - prev_o[1]).abs() < 1e-4
            && (i[0] - prev_i[0]).abs() < 1e-4
            && (i[1] - prev_i[1]).abs() < 1e-4
        {
            continue;
        }
        dedup_outer.push(o);
        dedup_inner.push(i);
    }
    if dedup_outer.len() >= 2
        && let (Some(&first_o), Some(&last_o), Some(&first_i), Some(&last_i)) = (
            dedup_outer.first(),
            dedup_outer.last(),
            dedup_inner.first(),
            dedup_inner.last(),
        )
        && (first_o[0] - last_o[0]).abs() < 1e-4
        && (first_o[1] - last_o[1]).abs() < 1e-4
        && (first_i[0] - last_i[0]).abs() < 1e-4
        && (first_i[1] - last_i[1]).abs() < 1e-4
    {
        dedup_outer.pop();
        dedup_inner.pop();
    }
    let n = dedup_outer.len();
    tri_pts.reserve(n * 6);
    tri_colors.reserve(n * 2);
    let mut push_tri = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        let area2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        if area2.abs() <= 1e-5 {
            return;
        }
        tri_pts.push(a);
        tri_pts.push(b);
        tri_pts.push(c);
        tri_colors.push(color);
    };
    for i in 0..n {
        let j = (i + 1) % n;
        let o0 = dedup_outer[i];
        let o1 = dedup_outer[j];
        let i0 = dedup_inner[i];
        let i1 = dedup_inner[j];
        // Adjacent capsule corner arcs share exact seam vertices at 0/90/180/270 deg; skipping
        // coincident edges and zero-area triangles prevents Rune's AA edge shader from drawing
        // 1px dark horizontal ticks at 9/3 o'clock.
        if (o0[0] - o1[0]).abs() < 1e-4
            && (o0[1] - o1[1]).abs() < 1e-4
            && (i0[0] - i1[0]).abs() < 1e-4
            && (i0[1] - i1[1]).abs() < 1e-4
        {
            continue;
        }
        push_tri(o0, o1, i1);
        push_tri(o0, i1, i0);
    }
    Shape::new().triangles(tri_pts, tri_colors)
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
    let eff_radii = clamped_radii(q.rect, q.radii);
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
        if eff_radii.iter().any(|&r| r > 0.0) {
            node = node.corners(eff_radii);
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
    // Rune's `pixel_snap::line_width` floors fractional border widths (turning Blood's 1.5pt
    // focus ring or badge border into 1.0px) and snaps `.5pt` origins. Paint any fractional
    // border as exact subpixel vector geometry, layered over the borderless base fill/shadow
    // quad when present (e.g. a filled pill badge).
    if has_border && q.border_w.fract().abs() > 0.01 {
        let shape = build_rounded_ring_shape(
            [local_x, local_y, w, h],
            eff_radii,
            q.border_w,
            linear_color(border),
        );
        let (cw, ch) = clip.map_or((frame.width.max(1.0), frame.height.max(1.0)), |c| {
            (c.rect[2].max(1.0), c.rect[3].max(1.0))
        });
        if !has_fill && !has_shadow {
            if shape.is_empty() {
                return None;
            }
            let node = canvas(shape)
                .key(format!("{prefix}-quad-{index}"))
                .size(cw, ch)
                .absolute(0.0, 0.0)
                .a11y_hidden();
            return Some(if let Some(c) = clip {
                wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, node)
            } else {
                node
            });
        }
        let mut base = el()
            .key(format!("{prefix}-quad-base-{index}"))
            .size(w, h)
            .absolute(local_x, local_y)
            .a11y_hidden();
        if has_fill {
            base = base.fill(linear_color(fill));
        }
        if has_shadow {
            base = base.shadow(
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
        if eff_radii.iter().any(|&r| r > 0.0) {
            base = base.corners(eff_radii);
        }
        let mut group = el()
            .key(format!("{prefix}-quad-{index}"))
            .size(cw, ch)
            .absolute(0.0, 0.0)
            .a11y_hidden()
            .child(base);
        if !shape.is_empty() {
            group = group.child(
                canvas(shape)
                    .key(format!("{prefix}-quad-ring-{index}"))
                    .size(cw, ch)
                    .absolute(0.0, 0.0)
                    .a11y_hidden(),
            );
        }
        return Some(if let Some(c) = clip {
            wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, group)
        } else {
            group
        });
    }
    // Rune's `pixel_snap::snap_with` caps out-of-flow thin bars (`0.5 <= dim <= 1.5`) to `1px`
    // (`pixel_snap.rs:142-145`), turning Blood's `1.5pt` text caret or horizontal rule into `1px`.
    // Paint narrow fractional-width or fractional-height solid quads as exact vector polygons.
    let thin_frac_w = (0.5..=2.5).contains(&w) && w.fract().abs() > 0.01;
    let thin_frac_h = (0.5..=2.5).contains(&h) && h.fract().abs() > 0.01;
    if has_fill && !has_border && !has_shadow && (thin_frac_w || thin_frac_h) {
        let pts = if eff_radii.iter().any(|&r| r > 0.01) {
            sample_rounded_rect_perimeter([local_x, local_y, w, h], eff_radii, 6)
        } else {
            vec![
                [local_x, local_y],
                [local_x + w, local_y],
                [local_x + w, local_y + h],
                [local_x, local_y + h],
            ]
        };
        let shape = Shape::new().fill(pts, linear_color(fill));
        let (cw, ch) = clip.map_or((frame.width.max(1.0), frame.height.max(1.0)), |c| {
            (c.rect[2].max(1.0), c.rect[3].max(1.0))
        });
        let node = canvas(shape)
            .key(format!("{prefix}-quad-{index}"))
            .size(cw, ch)
            .absolute(0.0, 0.0)
            .a11y_hidden();
        return Some(if let Some(c) = clip {
            wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, node)
        } else {
            node
        });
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
    if eff_radii.iter().any(|&r| r > 0.0) {
        node = node.corners(eff_radii);
    }
    if let Some(c) = clip {
        Some(wrap_clipped(format!("{prefix}-quad-clip-{index}"), c, node))
    } else {
        Some(node)
    }
}

fn adaptive_arc_steps(radius: f32, sweep: f32) -> usize {
    let abs_sweep = sweep.abs();
    let angle_steps = (abs_sweep / (PI / 32.0)).ceil() as usize;
    let arc_len_steps = (radius.max(0.0) * abs_sweep / 2.0).ceil() as usize;
    angle_steps.max(arc_len_steps).clamp(12, 128)
}

fn tessellate_stroke_polyline(st: &blood_bridge::Stroke) -> (Vec<[f32; 2]>, bool) {
    match st.kind {
        STROKE_QUAD => {
            let p0 = [st.ctrl[0], st.ctrl[1]];
            let c = [st.ctrl[2], st.ctrl[3]];
            let p1 = [st.end_w[0], st.end_w[1]];
            let mut v = Vec::with_capacity(25);
            for i in 0..=24 {
                let t = i as f32 / 24.0;
                let mt = 1.0 - t;
                v.push([
                    mt * mt * p0[0] + 2.0 * mt * t * c[0] + t * t * p1[0],
                    mt * mt * p0[1] + 2.0 * mt * t * c[1] + t * t * p1[1],
                ]);
            }
            (v, false)
        }
        STROKE_ARC => {
            let r = st.end_w[0].max(0.0);
            let sweep = st.ctrl[3] - st.ctrl[2];
            let is_full_circle = sweep.abs() >= 2.0 * PI - 1e-3;
            let steps = adaptive_arc_steps(r, sweep);
            let mut v = st.sample_arc(steps);
            if is_full_circle && v.len() >= 2 {
                v.pop();
            }
            (v, is_full_circle)
        }
        _ => (
            vec![[st.ctrl[0], st.ctrl[1]], [st.end_w[0], st.end_w[1]]],
            false,
        ),
    }
}

/// Group vector tris/strokes for a single draw band by optional `clip_ix` so every
/// clipped group honors `frame.clips` and exact Blood draw-band z-order.
fn build_vector_layers(frame: &Frame, key: &str, overlay: bool, band: u8) -> Vec<El> {
    type StrokeItem = (Vec<[f32; 2]>, bool, f32, LineCap, Color);
    struct Bucket {
        tri_pts: Vec<[f32; 2]>,
        tri_colors: Vec<Color>,
        strokes: Vec<StrokeItem>,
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
                let steps = adaptive_arc_steps(r_out, a1 - a0);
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

        let (mut pts, closed) = tessellate_stroke_polyline(st);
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
                .push((pts, closed, st.width(), cap, linear_color(col)));
        }
    }

    let mut out = Vec::with_capacity(buckets.len());
    for (clip_key, bucket) in buckets {
        let mut shape = Shape::new();
        if !bucket.tri_colors.is_empty() {
            shape = shape.triangles(bucket.tri_pts, bucket.tri_colors);
        }
        for (pts, closed, w, cap, col) in bucket.strokes {
            shape = shape.stroke_with(pts, closed, w, cap, col);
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
                id: 7,
                ..Default::default()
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
        let quads = vec![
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
        ];
        mock.set_quads(quads.clone());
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
        assert_eq!(rt.find("blood-surf-ov-hit-0"), Some((90.0, 140.0)));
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
        // A quad that goes away elsewhere must not end a press on the popup, whatever button.
        for (button, wire) in [
            (rune::PointerButton::Primary, keys::BUTTON_LEFT),
            (rune::PointerButton::Middle, keys::BUTTON_MIDDLE),
        ] {
            mock.set_quads(quads.clone());
            rt.frame(0.05);
            rt.button_down(90.0, 140.0, button);
            mock.set_quads(vec![quads[1]]);
            rt.pointer_move(91.0, 140.0);
            rt.frame(0.05);
            rt.button_up(91.0, 140.0, button);
            rt.frame(0.05);
            let steps = mock.recorded_steps();
            let ends = steps.iter().rev().find(|s| {
                s.0 == blood_bridge::HostEventKind::Up as u32
                    || s.0 == blood_bridge::HostEventKind::Blur as u32
            });
            let &(kind, mods, _, _) = ends.expect("an end of the press");
            assert_eq!(kind, blood_bridge::HostEventKind::Up as u32);
            assert_eq!(mods >> keys::BUTTON_SHIFT & 3, wire);
        }
        mock.set_quads(quads);
        rt.frame(0.05);
        // Hover goes on from the surface to its popup, and ends only outside both.
        let mut pointer_at = |x: f32, y: f32| {
            rt.pointer_move(x, y);
            rt.frame(0.05);
            let steps = mock.recorded_steps();
            let mut moves = steps.iter().rev();
            let last = moves.find(|s| s.0 == blood_bridge::HostEventKind::Move as u32);
            last.map(|&(_, _, x, y)| (x / 16, y / 16))
        };
        assert_eq!(pointer_at(40.0, 60.0), Some((20, 20)));
        assert_eq!(pointer_at(90.0, 140.0), Some((70, 100)));
        assert_eq!(pointer_at(390.0, 290.0), Some((-16, -16)));
        assert_eq!(pointer_at(90.0, 140.0), Some((70, 100)));
        assert_eq!(pointer_at(40.0, 60.0), Some((20, 20)));
        assert_eq!(pointer_at(390.0, 290.0), Some((-16, -16)));
    }

    #[test]
    fn rune_pod_index_shift_does_not_fly_or_fade_on_animated_commit() {
        struct AppState {
            surf: RuneBridgeSurface,
        }
        let mock = MockTransport::new();
        let pill = Quad {
            rect: [20.0, 20.0, 124.0, 36.0],
            clip: [0.0; 4],
            radii: [18.0; 4],
            border_w: 0.0,
            fill_premul: [0.6, 0.05, 0.1, 1.0],
            border_premul: [0.0; 4],
            shadow: [0.0; 2],
            flags: 0,
            kind: 0,
        };
        let shifted_pill = Quad {
            rect: [220.0, 90.0, 124.0, 36.0],
            fill_premul: [0.05, 0.25, 0.7, 1.0],
            ..pill
        };
        let focus_ring = Quad {
            rect: [16.5, 16.5, 131.0, 43.0],
            clip: [0.0; 4],
            radii: [21.5; 4],
            border_w: 1.5,
            fill_premul: [0.0; 4],
            border_premul: [0.1, 0.1, 0.1, 0.8],
            shadow: [0.0; 2],
            flags: 0,
            kind: 0,
        };
        let overlay_quad = Quad {
            rect: [180.0, 120.0, 100.0, 44.0],
            flags: blood_bridge::abi::QUAD_OVERLAY,
            ..pill
        };
        mock.set_quads(vec![pill]);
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
                .with_overlay_target(OverlayTarget::new("root-overlay")),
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
                .child(
                    el().key("root-overlay")
                        .absolute(0.0, 0.0)
                        .w_full()
                        .h_full()
                        .overlay_target(OverlayTarget::new("root-overlay")),
                )
        }
        let mut rt = rune::Runtime::new(state, view, (400.0, 300.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        // Trigger a normal (non-`tx.instant()`) animated commit inserting a quad at index 0
        // and shifting `quad-0` to a totally different location + mounting a portaled overlay.
        mock.set_quads(vec![focus_ring, shifted_pill, overlay_quad]);
        rt.update(|s, _tx| {
            let _ = s.surf.dispatch_input(16_000_000, &BloodInput::Tick, None);
        });
        rt.frame(0.016);
        let rects: Vec<[f32; 4]> = rt
            .instances
            .iter()
            .filter(|q| q.kind() == Some(rune::render::Kind::Rect) && q.fill[3] > 0.5)
            .map(|q| q.rect)
            .collect();
        assert!(
            rects
                .iter()
                .any(|r| (r[0] - 220.0).abs() <= 0.5 && (r[1] - 90.0).abs() <= 0.5),
            "expected shifted pill immediately at (220, 90) with zero interpolation, got rects={rects:?}"
        );
        assert!(
            !rects
                .iter()
                .any(|r| (r[0] - 20.0).abs() <= 1.0 && (r[1] - 20.0).abs() <= 1.0),
            "expected old quad at (20, 20) to unmount immediately with zero lingering fade, got rects={rects:?}"
        );
        assert!(
            rects
                .iter()
                .any(|r| (r[0] - 180.0).abs() <= 0.5 && (r[1] - 120.0).abs() <= 0.5),
            "expected portaled overlay immediately at (180, 120), got rects={rects:?}"
        );
        assert!(
            rt.instances
                .iter()
                .filter(|q| q.kind() == Some(rune::render::Kind::Rect) && q.fill[3] > 0.5)
                .all(|q| (q.fill[3] - 1.0).abs() < 0.01),
            "expected zero entrance/exit opacity fade on Blood POD quads"
        );
        // Remove the overlay and restore the pill in another non-instant commit; verify zero ghost quads.
        mock.set_quads(vec![pill]);
        rt.update(|s, _tx| {
            let _ = s.surf.dispatch_input(32_000_000, &BloodInput::Tick, None);
        });
        rt.frame(0.032);
        let after_remove: Vec<[f32; 4]> = rt
            .instances
            .iter()
            .filter(|q| q.kind() == Some(rune::render::Kind::Rect) && q.fill[3] > 0.1)
            .map(|q| q.rect)
            .collect();
        assert_eq!(
            after_remove.len(),
            1,
            "expected only 1 quad immediately after removal (zero exit ghosts), got {after_remove:?}"
        );
        assert!(
            (after_remove[0][0] - 20.0).abs() <= 0.5 && (after_remove[0][1] - 20.0).abs() <= 0.5
        );
    }

    #[test]
    fn rune_focus_ring_uses_exact_fractional_subpixel_geometry_and_clamped_radii() {
        assert_eq!(
            clamped_radii([0.0, 0.0, 100.0, 36.0], [999.0, -5.0, f32::NAN, 12.0]),
            [18.0, 0.0, 0.0, 12.0]
        );
        let color = Color {
            r: 0.1,
            g: 0.1,
            b: 0.1,
            a: 0.8,
        };
        // Capsule focus rings for Button, ToggleButton, and Switch + sharp-inner-corner edge case.
        let cases = [
            ([15.5f32, 16.5, 131.0, 43.0], [21.5; 4], 1.5f32), // Button
            ([28.5, 130.5, 130.0, 35.0], [17.5; 4], 1.5),      // Button at live-QA coords
            ([172.5, 127.5, 103.0, 42.0], [21.0; 4], 1.5),     // ToggleButton
            ([206.5, 206.5, 51.0, 31.0], [15.5; 4], 1.5),      // Switch
            ([10.0, 10.0, 40.0, 40.0], [20.0; 4], 1.5),        // Circle (all 4 seams coincident)
            ([0.0, 0.0, 20.0, 12.0], [1.0; 4], 1.5),           // inner_r hits 0 while outer_r > 0
        ];
        for (rect, radii, bw) in cases {
            let shape = build_rounded_ring_shape(rect, radii, bw, color);
            assert!(!shape.is_empty());
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
            );
            let mut tri_count = 0usize;
            for op in &shape.ops {
                if let rune::shape::Op::Tris(tris) = op {
                    let (chunks, rem) = tris.points.as_chunks::<3>();
                    assert!(rem.is_empty());
                    for &[a, b, c] in chunks {
                        let area2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                        assert!(
                            area2.abs() > 1e-5,
                            "degenerate zero-area triangle ({a:?}, {b:?}, {c:?}) for rect={rect:?} radii={radii:?}"
                        );
                        for &[px, py] in &[a, b, c] {
                            min_x = min_x.min(px);
                            max_x = max_x.max(px);
                            min_y = min_y.min(py);
                            max_y = max_y.max(py);
                        }
                        tri_count += 1;
                    }
                }
            }
            assert!(tri_count > 0);
            assert!((min_x - rect[0]).abs() < 1e-3);
            assert!((max_x - (rect[0] + rect[2])).abs() < 1e-3);
            assert!((min_y - rect[1]).abs() < 1e-3);
            assert!((max_y - (rect[1] + rect[3])).abs() < 1e-3);
        }
        // Also check inner cutout symmetry at 9/3/12/6 o'clock on the live-QA Button capsule.
        let btn = build_rounded_ring_shape([28.5, 130.5, 130.0, 35.0], [17.5; 4], 1.5, color);
        let mid_y = 148.0f32;
        let left_xs: Vec<f32> = btn
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Tris(t) => Some(&t.points),
                _ => None,
            })
            .flatten()
            .filter(|p| (p[1] - mid_y).abs() < 0.05 && p[0] < 40.0)
            .map(|p| p[0])
            .collect();
        let left_outer = left_xs.iter().copied().fold(f32::INFINITY, f32::min);
        let left_inner = left_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!((left_outer - 28.5).abs() < 1e-3);
        assert!((left_inner - 30.0).abs() < 1e-3);
    }

    #[test]
    fn rune_wakeup_schedules_now_and_at_and_cancels_on_idle() {
        struct WakeState {
            mode: u8,
            key: WakeKey,
        }
        let state = WakeState {
            mode: 0,
            key: WakeKey::new(77),
        };
        fn view(_s: &WakeState, _cx: &mut rune::Cx<WakeState>) -> El {
            el().key("root").size(100.0, 100.0)
        }
        let mut rt = rune::Runtime::new(state, view, (100.0, 100.0), rune::Env::new(true, 1.0));
        rt.frame(1.0);
        assert_eq!(rt.wake_deadline(), None);

        rt.update(|s, tx| {
            s.mode = 1;
            apply_wakeup_to_tx(tx, s.key, 1_000_000_000, Wakeup::Now);
        });
        rt.schedule_pending_wakes();
        let now_due = rt
            .wake_deadline()
            .expect("Wakeup::Now must arm an immediate wake");
        assert!(now_due <= 1.01, "expected immediate wake, got {now_due}");

        rt.update(|s, tx| {
            s.mode = 2;
            apply_wakeup_to_tx(tx, s.key, 1_000_000_000, Wakeup::At(1_250_000_000));
        });
        rt.schedule_pending_wakes();
        let at_due = rt
            .wake_deadline()
            .expect("Wakeup::At must arm a deadline wake");
        assert!(
            (at_due - 1.25).abs() < 0.02,
            "expected wake near 1.25s, got {at_due}"
        );

        rt.update(|s, tx| {
            s.mode = 3;
            apply_wakeup_to_tx(tx, s.key, 1_000_000_000, Wakeup::Idle);
        });
        rt.schedule_pending_wakes();
        assert_eq!(
            rt.wake_deadline(),
            None,
            "Wakeup::Idle must cancel pending wake for 0% idle CPU"
        );
    }

    #[test]
    fn rune_narrow_fractional_caret_quad_preserves_full_width() {
        let mut frame = Frame {
            width: 240.0,
            height: 60.0,
            ..Frame::default()
        };
        let caret = Quad {
            rect: [42.0, 18.0, 1.5, 18.0],
            clip: [0.0; 4],
            radii: [0.0; 4],
            border_w: 0.0,
            fill_premul: [0.6, 0.05, 0.1, 1.0],
            border_premul: [0.0; 4],
            shadow: [0.0; 2],
            flags: 0,
            kind: 0,
        };
        let hbar = Quad {
            rect: [10.0, 48.0, 120.0, 1.5],
            ..caret
        };
        let hairline = Quad {
            rect: [10.0, 54.0, 120.0, 0.5],
            ..caret
        };
        frame.quads.extend([caret, hbar, hairline]);
        let mut rt = rune::Runtime::new(
            frame,
            |f, _| render_bridge_frame("caret-test", f, Cursor::Default, None, |_| None),
            (240.0, 60.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        // Vertical caret AND horizontal 1.5pt / 0.5pt rules must all bypass Rune's `cap_thin` rect path.
        assert!(paint_quad("caret-test", 0, &rt.state, &caret).is_some());
        assert!(paint_quad("caret-test", 1, &rt.state, &hbar).is_some());
        assert!(paint_quad("caret-test", 2, &rt.state, &hairline).is_some());
        let has_capped_rect = rt.instances.iter().any(|q| {
            q.kind() == Some(rune::render::Kind::Rect) && (q.rect[3] >= 17.0 || q.rect[2] >= 100.0)
        });
        assert!(
            !has_capped_rect,
            "expected fractional caret and horizontal bars to bypass Rune's cap_thin box rect path"
        );
    }

    #[test]
    fn rune_filled_fractional_border_badge_layers_ring_over_borderless_fill() {
        let mut frame = Frame {
            width: 160.0,
            height: 60.0,
            ..Frame::default()
        };
        let badge = Quad {
            rect: [16.0, 16.0, 64.0, 22.0],
            clip: [0.0; 4],
            radii: [11.0; 4],
            border_w: 1.5,
            fill_premul: [0.8, 0.1, 0.2, 1.0],
            border_premul: [0.1, 0.1, 0.1, 1.0],
            shadow: [0.0; 2],
            flags: 0,
            kind: 0,
        };
        frame.quads.push(badge);
        let mut rt = rune::Runtime::new(
            frame,
            |f, _| render_bridge_frame("badge-test", f, Cursor::Default, None, |_| None),
            (160.0, 60.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        // Base filled rect must NOT emit Rune's floored 1px border (`border_width` stays 0),
        // while the exact 1.5pt ring renders as triangle geometry spanning the full badge bounds.
        let fill_rect = rt
            .instances
            .iter()
            .find(|q| q.kind() == Some(rune::render::Kind::Rect) && q.fill[3] > 0.5)
            .expect("badge fill rect present");
        assert!(
            fill_rect.border[3] == 0.0,
            "expected borderless fill base quad under fractional ring, got border={:?}",
            fill_rect.border
        );
        let has_ring_tris = rt
            .instances
            .iter()
            .any(|q| q.kind() == Some(rune::render::Kind::Triangle));
        assert!(
            has_ring_tris,
            "expected exact subpixel ring triangles over badge fill"
        );
    }

    #[test]
    fn rune_full_circle_arc_closes_without_duplicate_and_quad_uses_24_segments() {
        let full_arc = blood_bridge::Stroke {
            ctrl: [100.0, 100.0, 0.0, 2.0 * PI],
            end_w: [80.0, 0.0, 4.0],
            ink_premul: [0.4, 0.2, 0.8, 1.0],
            kind: STROKE_ARC,
            clip_ix: u32::MAX,
            flags: blood_bridge::abi::STROKE_CAP_ROUND,
        };
        let (arc_pts, closed) = tessellate_stroke_polyline(&full_arc);
        assert!(closed, "full-circle round-capped arc must pass closed=true");
        let expected_steps = adaptive_arc_steps(80.0, 2.0 * PI);
        assert!(expected_steps >= 64);
        assert_eq!(
            arc_pts.len(),
            expected_steps,
            "closed full-circle arc must drop duplicate closing vertex"
        );

        let partial_arc = blood_bridge::Stroke {
            ctrl: [100.0, 100.0, 0.0, PI],
            ..full_arc
        };
        let (partial_pts, partial_closed) = tessellate_stroke_polyline(&partial_arc);
        assert!(!partial_closed);
        assert_eq!(partial_pts.len(), adaptive_arc_steps(80.0, PI) + 1);

        let quad = blood_bridge::Stroke {
            ctrl: [0.0, 0.0, 50.0, 80.0],
            end_w: [100.0, 0.0, 2.0],
            kind: STROKE_QUAD,
            ..full_arc
        };
        let (quad_pts, quad_closed) = tessellate_stroke_polyline(&quad);
        assert!(!quad_closed);
        assert_eq!(
            quad_pts.len(),
            25,
            "STROKE_QUAD must tessellate into 24 segments"
        );
    }

    #[test]
    fn rune_native_slot_is_not_wrapped_in_disable_rune_motion() {
        let mut frame = Frame {
            width: 240.0,
            height: 120.0,
            ..Frame::default()
        };
        frame.quads.push(Quad {
            rect: [8.0, 8.0, 40.0, 24.0],
            clip: [0.0; 4],
            radii: [0.0; 4],
            border_w: 0.0,
            fill_premul: [0.0, 0.0, 1.0, 1.0],
            border_premul: [0.0; 4],
            shadow: [0.0; 2],
            flags: 0,
            kind: 0,
        });
        frame.slots.push(NativeSlotRect {
            slot_id: 1,
            rect: [60.0, 10.0, 120.0, 40.0],
            clip: [0.0; 4],
            radii: [0.0; 4],
            flags: blood_bridge::abi::SURFACE_VISIBLE,
        });
        // Verify Blood POD quads snap immediately on a normal non-instant commit while the
        // host `NativeSlot` child retains Rune motion (is NOT inside `disable_rune_motion`).
        struct MotionSlotState {
            frame: Frame,
            slot_x: f32,
        }
        let state = MotionSlotState {
            frame,
            slot_x: 10.0,
        };
        fn view(s: &MotionSlotState, _cx: &mut rune::Cx<MotionSlotState>) -> El {
            render_bridge_frame("slot-motion-rt", &s.frame, Cursor::Default, None, |slot| {
                Some(
                    el().key(format!("host-slot-{}", slot.slot_id))
                        .size(40.0, 30.0)
                        .absolute(s.slot_x, 0.0)
                        .fill(Color {
                            r: 0.0,
                            g: 1.0,
                            b: 0.0,
                            a: 1.0,
                        }),
                )
            })
        }
        let mut rt = rune::Runtime::new(state, view, (240.0, 120.0), rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _tx| {
            s.frame.quads[0].rect[0] = 160.0;
            s.slot_x = 50.0;
        });
        rt.frame(0.016);
        let pod_x = rt
            .instances
            .iter()
            .find(|q| {
                q.kind() == Some(rune::render::Kind::Rect) && q.fill[2] > 0.9 && q.fill[1] < 0.1
            })
            .expect("Blood POD blue quad")
            .rect[0];
        let slot_x = rt
            .instances
            .iter()
            .find(|q| {
                q.kind() == Some(rune::render::Kind::Rect) && q.fill[1] > 0.9 && q.fill[2] < 0.1
            })
            .expect("Host slot green rect")
            .rect[0];
        assert!(
            (pod_x - 160.0).abs() <= 0.5,
            "Blood POD quad must snap immediately to x=160, got {pod_x}"
        );
        // Host slot moves from 60 + 10 = 70 toward 60 + 50 = 110 (not suppressed by instant_changes).
        assert!(
            slot_x > 70.0 && slot_x < 109.0,
            "Host NativeSlot must retain Rune motion (interpolating 70 -> 110), got {slot_x}"
        );
    }

    #[test]
    fn rune_wheel_mods_preserve_legacy_and_pack_0_0_28_flags() {
        assert_eq!(rune_wheel_mods_to_blood(&WheelEvent::new(0.0, -36.0)), 0);
        assert_eq!(
            rune_wheel_mods_to_blood(&WheelEvent::new(0.0, -40.0).notch(true)),
            keys::WHEEL_NOTCH
        );
        assert_eq!(
            rune_wheel_mods_to_blood(&WheelEvent::new(0.0, -120.0).notch(true).page(true)),
            keys::WHEEL_NOTCH | keys::WHEEL_PAGE
        );

        let precise_ev = WheelEvent::new(0.0, -12.0)
            .precise(true)
            .phase(GesturePhase::Began);
        assert_eq!(
            rune_wheel_mods_to_blood(&precise_ev),
            keys::WHEEL_PRECISE | (keys::WHEEL_PHASE_BEGAN << keys::WHEEL_PHASE_SHIFT)
        );

        let momentum_ev = WheelEvent::new(0.0, -8.0)
            .precise(true)
            .momentum(true)
            .phase(GesturePhase::Moved);
        assert_eq!(
            rune_wheel_mods_to_blood(&momentum_ev),
            keys::WHEEL_PRECISE | (keys::WHEEL_PHASE_CHANGED << keys::WHEEL_MOMENTUM_SHIFT)
        );

        let cancelled_ev = WheelEvent::new(0.0, 0.0)
            .precise(true)
            .phase(GesturePhase::Ended)
            .cancelled(true);
        assert_eq!(
            rune_wheel_mods_to_blood(&cancelled_ev),
            keys::WHEEL_PRECISE | (keys::WHEEL_PHASE_CANCELLED << keys::WHEEL_PHASE_SHIFT)
        );

        // Precise takes precedence over notch if both are set.
        let both_ev = WheelEvent::new(0.0, -10.0).precise(true).notch(true);
        let both_mods = rune_wheel_mods_to_blood(&both_ev);
        assert_ne!(both_mods & keys::WHEEL_PRECISE, 0);
        assert_eq!(both_mods & keys::WHEEL_NOTCH, 0);
    }
}
