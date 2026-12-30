//! Safe RAII [`BridgeSession`] over any [`BridgeTransport`] (live Blood cdylib or mock).

use std::marker::PhantomData;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use crate::abi::{
    A11Y_STRIDE_F32, A11Y_STRIDE_U32, A11yNode, BRIDGE_ABI_VERSION, BloodInput, BridgeEvent,
    BridgeHeader, CLIP_STRIDE_F32, ClipRect, CursorKind, EVENT_STRIDE_U32, EditOp, FLAG_ANIMATING,
    FLAG_CLIPBOARD_DIRTY, FLAG_HAS_DEADLINE, FLAG_QUIT, Frame, HEADER_WORDS, HostVTable, ImeState,
    NativeSlotRect, PixelFormat, PixelFrame, QUAD_STRIDE_F32, QUAD_STRIDE_U32, Quad,
    RUN_STRIDE_F32, RUN_STRIDE_U32, RenderTier, SLOT_STRIDE_F32, SLOT_STRIDE_U32,
    STROKE_STRIDE_F32, STROKE_STRIDE_U32, Stroke, TRI_STRIDE_F32, TRI_STRIDE_U32, TextRun, Tri,
    Wakeup,
};
use crate::dylib::{BridgeError, compare_schema};

/// The current time, where the platform has a clock.
fn monotonic() -> Option<Instant> {
    if cfg!(all(target_family = "wasm", target_os = "unknown")) {
        None
    } else {
        Some(Instant::now())
    }
}

/// Low-level transport backing a [`BridgeSession`].
pub trait BridgeTransport: Send + Sync {
    fn create(
        &self,
        width: f32,
        height: f32,
        scale: f32,
        flags: u32,
        init_payload: &[u8],
    ) -> Result<u64, BridgeError>;
    fn destroy(&self, handle: u64) -> bool;
    fn configure(
        &self,
        handle: u64,
        dark: bool,
        scale: f32,
        tier: u32,
        cfg_payload: &[u8],
    ) -> Result<(), BridgeError>;
    fn resize(&self, handle: u64, width: f32, height: f32) -> Result<(), BridgeError>;
    #[expect(
        clippy::too_many_arguments,
        reason = "matches flat C-ABI blood_bridge_step signature"
    )]
    fn step(
        &self,
        handle: u64,
        now_ns: u64,
        kind: u32,
        mods: u32,
        a: i32,
        b: i32,
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<(), BridgeError>;
    #[expect(
        clippy::too_many_arguments,
        reason = "matches flat C-ABI blood_bridge_edit signature"
    )]
    fn edit(
        &self,
        handle: u64,
        id: u64,
        now_ns: u64,
        basis: u64,
        cmd: u32,
        anchor: u32,
        caret: u32,
        data: &[u8],
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<bool, BridgeError>;
    fn set_preedit(
        &self,
        handle: u64,
        utf8: &[u8],
        cursor_start: u32,
        cursor_end: u32,
    ) -> Result<bool, BridgeError>;
    fn clear_preedit(&self, handle: u64) -> Result<bool, BridgeError>;
    fn set_clipboard(&self, handle: u64, text: &[u8]) -> Result<bool, BridgeError>;
    fn take_clipboard(&self, handle: u64, out: &mut [u8]) -> Result<usize, BridgeError>;
    fn dispatch_rpc(
        &self,
        handle: u64,
        now_ns: u64,
        op: u32,
        req: &[u8],
        reply_out: &mut [u8],
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<usize, BridgeError>;
    /// Copy the last RPC reply that did not fit its buffer. Returns its length, or 0 when the
    /// module keeps none.
    fn read_reply(&self, _handle: u64, _out: &mut [u8]) -> usize {
        0
    }
    /// Fingerprint of the schema the module was built from, when it reports one.
    fn schema_fingerprint(&self) -> Option<u64> {
        None
    }
    /// Run a background RPC to completion on the calling thread, without a session.
    fn run_background(&self, _op: u32, _req: &[u8]) -> Result<Vec<u8>, BridgeError> {
        Err(BridgeError::MissingSymbol {
            symbol: "blood_bridge_run_background",
        })
    }
    fn read_quads(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize;
    fn read_tris(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize;
    fn read_strokes(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize;
    fn read_clips(&self, handle: u64, out_f32: &mut [f32]) -> usize;
    fn read_runs(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize;
    fn read_text(&self, handle: u64, out: &mut [u8]) -> usize;
    fn read_names(&self, handle: u64, out: &mut [u8]) -> usize;
    fn read_a11y(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize;
    fn read_slots(&self, handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize;
    fn drain_events(&self, handle: u64, out_u32: &mut [u32], out_payload: &mut [u8]) -> usize;
    fn copy_pixels(&self, handle: u64, format: u32, out: &mut [u8]) -> usize;
}

/// Safe RAII Blood bridge session caching `Arc<Frame>` and `Arc<PixelFrame>`.
///
/// Field drop order matters: `handle` is destroyed inside `Drop` while `transport`
/// (and its underlying OS library handle) is still alive.
pub struct BridgeSession {
    handle: u64,
    width: f32,
    height: f32,
    scale: f32,
    tier: RenderTier,
    now_ns: u64,
    /// When the host last told the time, to keep Blood's clock going between its calls.
    clock_set: Option<Instant>,
    header: BridgeHeader,
    frame: Arc<Frame>,
    pixels: Option<Arc<PixelFrame>>,
    last_pixel_seq: u32,
    /// Added to pixel sequence numbers, so they keep growing when a reload restarts Blood's.
    pixel_epoch: u32,
    pending_events: Vec<BridgeEvent>,
    transport: Arc<dyn BridgeTransport>,
    schema: Option<u64>,
    /// Set when a call trapped: Blood cannot use the session any more.
    lost: Option<String>,
    // Blood ties a handle to the thread that created it, so the session must stay there.
    _not_send: PhantomData<*const ()>,
}

impl Drop for BridgeSession {
    fn drop(&mut self) {
        if self.handle != 0 && self.lost.is_none() {
            let _ = self.transport.destroy(self.handle);
            self.handle = 0;
        }
    }
}

impl BridgeSession {
    /// Open a new session over `transport` and perform the initial step (`t = 1ms`).
    pub fn open(
        transport: Arc<dyn BridgeTransport>,
        width: f32,
        height: f32,
        scale: f32,
        tier: RenderTier,
        init_payload: &[u8],
    ) -> Result<Self, BridgeError> {
        Self::open_from(
            transport,
            width,
            height,
            scale,
            tier,
            init_payload,
            0,
            1_000_000,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "`open` plus the state a reload carries over"
    )]
    fn open_from(
        transport: Arc<dyn BridgeTransport>,
        width: f32,
        height: f32,
        scale: f32,
        tier: RenderTier,
        init_payload: &[u8],
        pixel_epoch: u32,
        now_ns: u64,
    ) -> Result<Self, BridgeError> {
        let w = if width.is_finite() && width > 1.0 {
            width
        } else {
            640.0
        };
        let h = if height.is_finite() && height > 1.0 {
            height
        } else {
            420.0
        };
        let sc = if scale.is_finite() && (0.5..=4.0).contains(&scale) {
            scale
        } else {
            1.0
        };
        let handle = transport.create(w, h, sc, tier as u32, init_payload)?;
        let mut session = Self {
            handle,
            width: w,
            height: h,
            scale: sc,
            tier,
            now_ns,
            clock_set: monotonic(),
            header: BridgeHeader::default(),
            frame: Arc::new(Frame::default()),
            pixels: None,
            last_pixel_seq: 0,
            pixel_epoch,
            pending_events: Vec::new(),
            schema: transport.schema_fingerprint(),
            transport,
            lost: None,
            _not_send: PhantomData,
        };
        session.step_wire(session.now_ns, 0, 0, 0, 0)?;
        Ok(session)
    }

    /// Replace the Blood module behind this session with `transport`'s, keeping size, scale,
    /// theme, and render tier. The new model starts fresh; pass `init_payload` to a `create`
    /// hook to restore what matters. On failure the current module keeps running.
    pub fn reload(
        &mut self,
        transport: Arc<dyn BridgeTransport>,
        init_payload: &[u8],
    ) -> Result<(), BridgeError> {
        self.advance_clock();
        let mut next = Self::open_from(
            transport,
            self.width,
            self.height,
            self.scale,
            self.tier,
            init_payload,
            self.pixel_epoch.wrapping_add(self.last_pixel_seq),
            self.now_ns,
        )?;
        let dark = self.header.is_dark();
        if next.header.is_dark() != dark {
            let events = next.configure(dark, self.scale, self.tier, &[])?;
            next.requeue_events(events);
        }
        next.requeue_events(std::mem::take(&mut self.pending_events));
        *self = next;
        Ok(())
    }

    /// Start the same module again with a fresh model, for example after a trap.
    pub fn restart(&mut self, init_payload: &[u8]) -> Result<(), BridgeError> {
        self.reload(Arc::clone(&self.transport), init_payload)
    }

    /// Whether an earlier call trapped. Every call fails until [`Self::restart`].
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.lost.is_some()
    }

    /// Refuse to go on when the module was built from a schema other than `expected`.
    /// Generated clients call this; modules without a fingerprint are accepted.
    pub fn expect_schema(&self, expected: u64) -> Result<(), BridgeError> {
        compare_schema(self.schema, expected)
    }

    /// Events Blood discarded since the session opened because its outbox was full.
    #[must_use]
    pub fn dropped_events(&self) -> u32 {
        self.header.events_dropped
    }

    /// Take the host's time for a step.
    fn set_clock(&mut self, now_ns: u64) {
        self.now_ns = self.now_ns.max(now_ns);
        self.clock_set = monotonic();
    }

    /// Move Blood's clock to the present for calls that carry no time. Otherwise a timer that
    /// an RPC starts after an idle period would already have run out.
    fn advance_clock(&mut self) {
        let passed = self.clock_set.map_or(1_000_000, |at| {
            u64::try_from(at.elapsed().as_nanos()).unwrap_or(u64::MAX)
        });
        let now_ns = self.now_ns.saturating_add(passed);
        self.set_clock(now_ns);
    }

    fn check_alive(&self) -> Result<(), BridgeError> {
        match &self.lost {
            Some(cause) => Err(BridgeError::SessionLost {
                cause: cause.clone(),
            }),
            None => Ok(()),
        }
    }

    /// Remember a trap, and stop asking the host for more frames.
    fn track<T>(&mut self, result: Result<T, BridgeError>) -> Result<T, BridgeError> {
        if let Err(BridgeError::BloodTrap { message, .. }) = &result {
            self.lost = Some(message.clone());
            self.header.flags &= !(FLAG_ANIMATING | FLAG_HAS_DEADLINE | FLAG_CLIPBOARD_DIRTY);
        }
        result
    }

    #[must_use]
    pub fn handle(&self) -> u64 {
        self.handle
    }

    #[must_use]
    pub fn width(&self) -> f32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> f32 {
        self.height
    }

    #[must_use]
    pub fn scale(&self) -> f32 {
        self.scale
    }

    #[must_use]
    pub fn render_tier(&self) -> RenderTier {
        self.tier
    }

    #[must_use]
    pub fn header(&self) -> BridgeHeader {
        self.header
    }

    #[must_use]
    pub fn wakeup(&self) -> Wakeup {
        self.header.wakeup()
    }

    #[must_use]
    pub fn cursor(&self) -> CursorKind {
        self.header.cursor
    }

    #[must_use]
    pub fn ime_state(&self) -> ImeState {
        self.header.ime_state()
    }

    /// Measured intrinsic `(width, height)` bounding box of Blood's root content.
    #[must_use]
    pub fn measure(&self) -> (f32, f32) {
        (self.header.content_w, self.header.content_h)
    }

    #[must_use]
    pub fn frame(&self) -> Arc<Frame> {
        Arc::clone(&self.frame)
    }

    #[must_use]
    pub fn pixels(&self) -> Option<Arc<PixelFrame>> {
        self.pixels.clone()
    }

    /// Drain all semantic binary events accumulated since the previous drain.
    pub fn drain_events(&mut self) -> Vec<BridgeEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Put drained events back in front, for code that collects them in several steps.
    pub fn requeue_events(&mut self, mut events: Vec<BridgeEvent>) {
        events.append(&mut self.pending_events);
        self.pending_events = events;
    }

    /// Reconfigure dark mode, pixel scale, render tier, or module config bytes, then re-step.
    pub fn configure(
        &mut self,
        dark: bool,
        scale: f32,
        tier: RenderTier,
        cfg_payload: &[u8],
    ) -> Result<Vec<BridgeEvent>, BridgeError> {
        self.check_alive()?;
        self.scale = scale;
        self.tier = tier;
        let done = self
            .transport
            .configure(self.handle, dark, scale, tier as u32, cfg_payload);
        self.track(done)?;
        self.refresh()?;
        Ok(self.drain_events())
    }

    /// Resize the viewport in logical points and re-step.
    pub fn resize(&mut self, width: f32, height: f32) -> Result<Vec<BridgeEvent>, BridgeError> {
        if (self.width - width).abs() < 0.01 && (self.height - height).abs() < 0.01 {
            return Ok(Vec::new());
        }
        self.check_alive()?;
        self.width = width;
        self.height = height;
        let done = self.transport.resize(self.handle, width, height);
        self.track(done)?;
        self.refresh()?;
        Ok(self.drain_events())
    }

    /// Forward a host input event with a monotonic timestamp (ns) and refresh the frame.
    pub fn step(
        &mut self,
        now_ns: u64,
        input: &BloodInput,
    ) -> Result<Vec<BridgeEvent>, BridgeError> {
        self.set_clock(now_ns);
        if let BloodInput::Resize { width, height } = *input {
            self.width = width;
            self.height = height;
        }
        let (kind, mods, a, b) = input.to_wire();
        self.step_wire(self.now_ns, kind, mods, a, b)?;
        Ok(self.drain_events())
    }

    /// Forward a host input event and immediately synchronize all [`HostVTable`] hooks.
    pub fn step_with_host(
        &mut self,
        now_ns: u64,
        input: &BloodInput,
        host: &mut impl HostVTable,
    ) -> Result<Vec<BridgeEvent>, BridgeError> {
        let events = self.step(now_ns, input)?;
        self.sync_host(host)?;
        Ok(events)
    }

    /// Synchronize wakeup schedule, pointer cursor, IME anchor, and clipboard onto `host`.
    pub fn sync_host(&mut self, host: &mut impl HostVTable) -> Result<(), BridgeError> {
        host.schedule_wakeup(self.header.wakeup());
        host.set_cursor(self.header.cursor);
        host.set_ime_state(self.header.ime_state());
        if self.header.clipboard_dirty()
            && let Some(copied) = self.take_clipboard()?
        {
            host.write_clipboard(&copied);
        }
        Ok(())
    }

    /// Route a committed text edit (`EditOp`) into Blood's focused text field.
    pub fn edit(
        &mut self,
        now_ns: u64,
        op: EditOp,
        anchor: u32,
        caret: u32,
        text: &str,
    ) -> Result<bool, BridgeError> {
        self.check_alive()?;
        self.set_clock(now_ns);
        let mut raw_hdr = [0u32; HEADER_WORDS];
        let done = self.transport.edit(
            self.handle,
            self.header.focus_id,
            self.now_ns,
            self.header.focus_rev,
            op as u32,
            anchor,
            caret,
            text.as_bytes(),
            &mut raw_hdr,
        );
        let ok = self.track(done)?;
        if ok && raw_hdr[0] == BRIDGE_ABI_VERSION {
            self.ingest_header(&raw_hdr);
        }
        Ok(ok)
    }

    /// Focus the text field `id` and replace all of its text, for assistive technology. Returns
    /// `false` when Blood does not report the field's text or refuses the edit.
    pub fn set_field_text(
        &mut self,
        now_ns: u64,
        id: u64,
        text: &str,
    ) -> Result<bool, BridgeError> {
        self.clear_preedit()?;
        if self.header.focus_id != id {
            let action = crate::abi::A11yAction::Focus;
            let events = self.step(now_ns, &BloodInput::Accessibility { action, id })?;
            self.requeue_events(events);
        }
        let frame = self.frame();
        let Some(old) = frame.focused_text().filter(|_| self.header.focus_id == id) else {
            return Ok(false);
        };
        self.replace_text(now_ns, EditOp::Paste, 0, old.len() as u32, text)
    }

    /// Put `text` over the bytes `anchor..caret`. Blood ignores an edit that brings no text, so
    /// an empty one deletes them.
    fn replace_text(
        &mut self,
        now_ns: u64,
        op: EditOp,
        anchor: u32,
        caret: u32,
        text: &str,
    ) -> Result<bool, BridgeError> {
        let op = match text {
            "" if anchor == caret => return Ok(true),
            "" => EditOp::Backspace,
            _ => op,
        };
        self.edit(now_ns, op, anchor, caret, text)
    }

    /// End a composition and put `text` over the bytes `anchor..caret` of the focused field.
    /// Types it key by key when the module takes no edits. Events wait for the next drain.
    pub fn commit_text(
        &mut self,
        now_ns: u64,
        anchor: u32,
        caret: u32,
        text: &str,
    ) -> Result<(), BridgeError> {
        self.clear_preedit()?;
        if self.replace_text(now_ns, EditOp::Commit, anchor, caret, text)? {
            return Ok(());
        }
        for (at, ch) in (now_ns..).step_by(1_000).zip(text.chars()) {
            let scalar = ch as u32;
            let events = self.step(at, &BloodInput::Text { scalar, mods: 0 })?;
            self.requeue_events(events);
        }
        Ok(())
    }

    /// Update active OS IME preedit composition on the focused Blood field.
    pub fn set_preedit(
        &mut self,
        text: &str,
        cursor_start: u32,
        cursor_end: u32,
    ) -> Result<bool, BridgeError> {
        self.check_alive()?;
        let done =
            self.transport
                .set_preedit(self.handle, text.as_bytes(), cursor_start, cursor_end);
        let ok = self.track(done)?;
        if ok {
            self.refresh()?;
        }
        Ok(ok)
    }

    /// Clear active OS IME preedit composition.
    pub fn clear_preedit(&mut self) -> Result<bool, BridgeError> {
        self.check_alive()?;
        let done = self.transport.clear_preedit(self.handle);
        let ok = self.track(done)?;
        if ok {
            self.refresh()?;
        }
        Ok(ok)
    }

    /// Push OS clipboard text into Blood (call prior to paste shortcuts).
    pub fn set_clipboard(&mut self, text: &str) -> Result<bool, BridgeError> {
        self.check_alive()?;
        let done = self.transport.set_clipboard(self.handle, text.as_bytes());
        self.track(done)
    }

    /// Take pending clipboard text written by Blood (copy/cut), retrying with an exact buffer if needed.
    pub fn take_clipboard(&mut self) -> Result<Option<String>, BridgeError> {
        self.check_alive()?;
        let mut buf = vec![0u8; 65_536];
        let done = self.transport.take_clipboard(self.handle, &mut buf);
        let mut n = self.track(done)?;
        if n == 0 {
            return Ok(None);
        }
        if n > buf.len() {
            buf.resize(n, 0);
            let done = self.transport.take_clipboard(self.handle, &mut buf);
            n = self.track(done)?;
        }
        buf.truncate(n);
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }

    /// Invoke a typed Mode A / Mode B binary RPC on Blood using the default 64 KiB reply buffer.
    pub fn rpc(&mut self, op: u32, request: &[u8]) -> Result<Vec<u8>, BridgeError> {
        self.rpc_with_capacity(op, request, 65_536)
    }

    /// Invoke a typed Mode A / Mode B binary RPC with an explicit initial reply buffer.
    ///
    /// A longer reply is fetched with a second call, without repeating the operation. Only a
    /// module without `blood_bridge_read_reply` fails with [`BridgeError::ReplyTooLarge`].
    pub fn rpc_with_capacity(
        &mut self,
        op: u32,
        request: &[u8],
        reply_capacity: usize,
    ) -> Result<Vec<u8>, BridgeError> {
        self.check_alive()?;
        self.advance_clock();
        let mut reply = vec![0u8; reply_capacity];
        let mut raw_hdr = [0u32; HEADER_WORDS];
        let done = self.transport.dispatch_rpc(
            self.handle,
            self.now_ns,
            op,
            request,
            &mut reply,
            &mut raw_hdr,
        );
        let n = self.track(done)?;
        if raw_hdr[0] == BRIDGE_ABI_VERSION {
            self.ingest_header(&raw_hdr);
        }
        if n > reply.len() {
            let capacity = reply.len();
            reply.resize(n, 0);
            if self.transport.read_reply(self.handle, &mut reply) != n {
                return Err(BridgeError::ReplyTooLarge {
                    op,
                    needed: n,
                    capacity,
                });
            }
        }
        reply.truncate(n);
        Ok(reply)
    }

    /// Start background RPC `op` on a new thread, which calls `on_done` when it ends. Generated
    /// clients wrap this as `start_*`.
    pub fn start_background<R>(
        &self,
        op: u32,
        request: Vec<u8>,
        on_done: impl FnOnce() + Send + 'static,
    ) -> Result<BackgroundCall<R>, BridgeError> {
        let transport = Arc::clone(&self.transport);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("blood-rpc-{op}"))
            .spawn(move || {
                let _ = tx.send(transport.run_background(op, &request));
                on_done();
            })
            .map_err(|_| BridgeError::CallFailed("start a background thread"))?;
        Ok(BackgroundCall {
            op,
            rx,
            result: None,
            _reply: PhantomData,
        })
    }

    /// Wait for `call`, let the module apply its reply, and return the reply bytes. Generated
    /// clients wrap this as `finish_*`.
    pub fn finish_background<R>(
        &mut self,
        call: BackgroundCall<R>,
    ) -> Result<Vec<u8>, BridgeError> {
        let op = call.op;
        let reply = call.wait()?;
        self.rpc(op, &reply)?;
        Ok(reply)
    }

    /// Step without input, to see what another call changed.
    fn refresh(&mut self) -> Result<(), BridgeError> {
        self.advance_clock();
        self.step_wire(self.now_ns, 0, 0, 0, 0)
    }

    fn step_wire(
        &mut self,
        now_ns: u64,
        kind: u32,
        mods: u32,
        a: i32,
        b: i32,
    ) -> Result<(), BridgeError> {
        self.check_alive()?;
        let mut raw_hdr = [0u32; HEADER_WORDS];
        let done = self
            .transport
            .step(self.handle, now_ns, kind, mods, a, b, &mut raw_hdr);
        self.track(done)?;
        self.ingest_header(&raw_hdr);
        Ok(())
    }

    fn ingest_header(&mut self, raw_hdr: &[u32; HEADER_WORDS]) {
        let hdr = BridgeHeader::from_words(raw_hdr);
        self.header = hdr;
        // An operation that changes nothing answers with the frame of the step before it.
        if hdr.frame_seq != 0 && hdr.frame_seq == self.frame.header.frame_seq {
            Arc::make_mut(&mut self.frame).header = hdr;
        } else {
            self.read_frame(&hdr);
        }
        self.read_pixels(&hdr);
        self.read_events(&hdr);
    }

    /// Read the vector planes, which also come with pixels, for accessibility and slots.
    fn read_frame(&mut self, hdr: &BridgeHeader) {
        let quads = self.read_quads(hdr.quads as usize);
        let tris = self.read_tris(hdr.tris as usize);
        let strokes = self.read_strokes(hdr.strokes as usize);
        let clips = self.read_clips(hdr.clips as usize);
        let runs = self.read_runs(hdr.runs as usize);
        let text = self.read_utf8(hdr.text_bytes as usize, true);
        let a11y = self.read_a11y(hdr.a11y as usize);
        let names = self.read_utf8(hdr.name_bytes as usize, false);
        let slots = self.read_slots(hdr.slots as usize);

        self.frame = Arc::new(Frame {
            width: self.width,
            height: self.height,
            header: *hdr,
            quads,
            tris,
            strokes,
            clips,
            runs,
            text,
            a11y,
            names,
            slots,
        });
    }

    /// Copy the GPU pixels when they changed.
    fn read_pixels(&mut self, hdr: &BridgeHeader) {
        if hdr.gpu_pixels_ready() {
            let seq = if hdr.pixel_seq != 0 {
                hdr.pixel_seq
            } else {
                hdr.frame_seq
            };
            let need_copy = self.pixels.is_none() || seq != self.last_pixel_seq;
            if need_copy {
                let mut bytes = vec![0u8; hdr.pixel_bytes as usize];
                let fmt = hdr.pixel_format;
                let n = self
                    .transport
                    .copy_pixels(self.handle, fmt as u32, &mut bytes);
                if n == hdr.pixel_bytes as usize {
                    self.last_pixel_seq = seq;
                    self.pixels = Some(Arc::new(PixelFrame {
                        width: hdr.pixel_w,
                        height: hdr.pixel_h,
                        format: fmt,
                        bytes,
                        frame_seq: self.pixel_epoch.wrapping_add(seq),
                    }));
                }
            }
        } else if hdr.flags & FLAG_QUIT == 0 {
            // The vector planes show what is there now, for example after the GPU was lost.
            self.pixels = None;
        }
    }

    fn read_events(&mut self, hdr: &BridgeHeader) {
        if hdr.events > 0
            && let Some(meta_len) = (hdr.events as usize).checked_mul(EVENT_STRIDE_U32)
        {
            let count = hdr.events as usize;
            let payload_cap = (hdr.event_bytes as usize).max(64);
            let mut meta = vec![0u32; meta_len];
            let mut payload = vec![0u8; payload_cap];
            let drained = self
                .transport
                .drain_events(self.handle, &mut meta, &mut payload)
                .min(count);
            for i in 0..drained {
                let uo = i * EVENT_STRIDE_U32;
                let tag = meta[uo];
                let action_id = meta[uo + 1];
                let off = meta[uo + 2] as usize;
                let len = meta[uo + 3] as usize;
                let data = payload
                    .get(off..off.saturating_add(len))
                    .unwrap_or(&[])
                    .to_vec();
                self.pending_events.push(BridgeEvent {
                    tag,
                    action_id,
                    payload: data,
                });
            }
        }
    }

    fn read_quads(&self, n: usize) -> Vec<Quad> {
        let (Some(fl), Some(ul)) = (
            n.checked_mul(QUAD_STRIDE_F32),
            n.checked_mul(QUAD_STRIDE_U32),
        ) else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let mut u = vec![0u32; ul];
        let got = self
            .transport
            .read_quads(self.handle, &mut f, &mut u)
            .min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let o = i * QUAD_STRIDE_F32;
            let uo = i * QUAD_STRIDE_U32;
            out.push(Quad {
                rect: [f[o], f[o + 1], f[o + 2], f[o + 3]],
                clip: [f[o + 4], f[o + 5], f[o + 6], f[o + 7]],
                radii: [f[o + 8], f[o + 9], f[o + 10], f[o + 11]],
                border_w: f[o + 12],
                fill_premul: [f[o + 13], f[o + 14], f[o + 15], f[o + 16]],
                border_premul: [f[o + 17], f[o + 18], f[o + 19], f[o + 20]],
                shadow: [f[o + 21], f[o + 22]],
                flags: u[uo],
                kind: u[uo + 1],
            });
        }
        out
    }

    fn read_tris(&self, n: usize) -> Vec<Tri> {
        let (Some(fl), Some(ul)) = (n.checked_mul(TRI_STRIDE_F32), n.checked_mul(TRI_STRIDE_U32))
        else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let mut u = vec![0u32; ul];
        let got = self.transport.read_tris(self.handle, &mut f, &mut u).min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let o = i * TRI_STRIDE_F32;
            let uo = i * TRI_STRIDE_U32;
            out.push(Tri {
                a: [f[o], f[o + 1]],
                b: [f[o + 2], f[o + 3]],
                c: [f[o + 4], f[o + 5]],
                ink_a: [f[o + 6], f[o + 7], f[o + 8], f[o + 9]],
                ink_b: [f[o + 10], f[o + 11], f[o + 12], f[o + 13]],
                ink_c: [f[o + 14], f[o + 15], f[o + 16], f[o + 17]],
                clip_ix: u[uo],
                flags: u[uo + 1],
            });
        }
        out
    }

    fn read_strokes(&self, n: usize) -> Vec<Stroke> {
        let (Some(fl), Some(ul)) = (
            n.checked_mul(STROKE_STRIDE_F32),
            n.checked_mul(STROKE_STRIDE_U32),
        ) else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let mut u = vec![0u32; ul];
        let got = self
            .transport
            .read_strokes(self.handle, &mut f, &mut u)
            .min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let o = i * STROKE_STRIDE_F32;
            let uo = i * STROKE_STRIDE_U32;
            out.push(Stroke {
                ctrl: [f[o], f[o + 1], f[o + 2], f[o + 3]],
                end_w: [f[o + 4], f[o + 5], f[o + 6]],
                ink_premul: [f[o + 7], f[o + 8], f[o + 9], f[o + 10]],
                kind: u[uo],
                clip_ix: u[uo + 1],
                flags: u[uo + 2],
            });
        }
        out
    }

    fn read_clips(&self, n: usize) -> Vec<ClipRect> {
        let Some(fl) = n.checked_mul(CLIP_STRIDE_F32) else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let got = self.transport.read_clips(self.handle, &mut f).min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let o = i * CLIP_STRIDE_F32;
            out.push(ClipRect {
                rect: [f[o], f[o + 1], f[o + 2], f[o + 3]],
                radii: [f[o + 4], f[o + 5], f[o + 6], f[o + 7]],
            });
        }
        out
    }

    fn read_runs(&self, n: usize) -> Vec<TextRun> {
        let (Some(fl), Some(ul)) = (n.checked_mul(RUN_STRIDE_F32), n.checked_mul(RUN_STRIDE_U32))
        else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let mut u = vec![0u32; ul];
        let got = self.transport.read_runs(self.handle, &mut f, &mut u).min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let fo = i * RUN_STRIDE_F32;
            let uo = i * RUN_STRIDE_U32;
            let rgba_u = u[uo + 2];
            let face_align = u[uo + 3];
            out.push(TextRun {
                rect: [f[fo], f[fo + 1], f[fo + 2], f[fo + 3]],
                clip: [f[fo + 4], f[fo + 5], f[fo + 6], f[fo + 7]],
                shift: [f[fo + 8], f[fo + 9]],
                font_size: f[fo + 10],
                byte_off: u[uo],
                byte_len: u[uo + 1],
                rgba: [
                    ((rgba_u >> 24) & 0xff) as u8,
                    ((rgba_u >> 16) & 0xff) as u8,
                    ((rgba_u >> 8) & 0xff) as u8,
                    (rgba_u & 0xff) as u8,
                ],
                face: ((face_align >> 8) & 0xff) as u8,
                align: (face_align & 0xff) as u8,
                draw_band: ((face_align >> 16) & 0xff) as u8,
            });
        }
        out
    }

    fn read_utf8(&self, n: usize, is_text: bool) -> String {
        if n == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; n];
        let got = if is_text {
            self.transport.read_text(self.handle, &mut buf)
        } else {
            self.transport.read_names(self.handle, &mut buf)
        }
        .min(n);
        buf.truncate(got);
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn read_a11y(&self, n: usize) -> Vec<A11yNode> {
        let (Some(fl), Some(ul)) = (
            n.checked_mul(A11Y_STRIDE_F32),
            n.checked_mul(A11Y_STRIDE_U32),
        ) else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let mut u = vec![0u32; ul];
        let got = self.transport.read_a11y(self.handle, &mut f, &mut u).min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let fo = i * A11Y_STRIDE_F32;
            let uo = i * A11Y_STRIDE_U32;
            out.push(A11yNode {
                rect: [f[fo], f[fo + 1], f[fo + 2], f[fo + 3]],
                label_at: u[uo],
                label_len: u[uo + 1],
                value_at: u[uo + 2],
                value_len: u[uo + 3],
                role: u[uo + 4],
                flags: u[uo + 5],
                id: u64::from(u[uo + 6]) | (u64::from(u[uo + 7]) << 32),
                parent: u64::from(u[uo + 8]) | (u64::from(u[uo + 9]) << 32),
                pos_in_set: u[uo + 10],
                set_size: u[uo + 11],
            });
        }
        out
    }

    fn read_slots(&self, n: usize) -> Vec<NativeSlotRect> {
        let (Some(fl), Some(ul)) = (
            n.checked_mul(SLOT_STRIDE_F32),
            n.checked_mul(SLOT_STRIDE_U32),
        ) else {
            return Vec::new();
        };
        if n == 0 {
            return Vec::new();
        }
        let mut f = vec![0.0f32; fl];
        let mut u = vec![0u32; ul];
        let got = self
            .transport
            .read_slots(self.handle, &mut f, &mut u)
            .min(n);
        let mut out = Vec::with_capacity(got);
        for i in 0..got {
            let fo = i * SLOT_STRIDE_F32;
            let uo = i * SLOT_STRIDE_U32;
            out.push(NativeSlotRect {
                slot_id: u[uo],
                flags: u[uo + 1],
                rect: [f[fo], f[fo + 1], f[fo + 2], f[fo + 3]],
                radii: [f[fo + 4], f[fo + 5], f[fo + 6], f[fo + 7]],
                clip: [f[fo + 8], f[fo + 9], f[fo + 10], f[fo + 11]],
            });
        }
        out
    }
}

/// A background RPC in progress. `R` is the reply type a generated `finish_*` returns.
pub struct BackgroundCall<R> {
    op: u32,
    rx: mpsc::Receiver<Result<Vec<u8>, BridgeError>>,
    result: Option<Result<Vec<u8>, BridgeError>>,
    _reply: PhantomData<fn() -> R>,
}

impl<R> BackgroundCall<R> {
    /// Whether the reply has arrived, so finishing the call will not wait. True inside and
    /// after `on_done`.
    pub fn is_finished(&mut self) -> bool {
        if self.result.is_none() {
            self.result = match self.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(BACKGROUND_DIED)),
            };
        }
        self.result.is_some()
    }

    fn wait(self) -> Result<Vec<u8>, BridgeError> {
        match self.result {
            Some(result) => result,
            None => self.rx.recv().unwrap_or(Err(BACKGROUND_DIED)),
        }
    }
}

const BACKGROUND_DIED: BridgeError = BridgeError::CallFailed("blood_bridge_run_background");

/// Deterministic in-memory mock transport for unit testing host adapters without a cdylib.
#[derive(Default)]
pub struct MockTransport {
    state: Mutex<MockState>,
}

#[derive(Default)]
struct MockState {
    next_handle: u64,
    destroyed: Vec<u64>,
    clipboard: Option<String>,
    preedit: String,
    step_count: u32,
    steps: Vec<(u32, u32, i32, i32)>,
    last_rpc: Option<(u32, Vec<u8>)>,
    events: Vec<BridgeEvent>,
    quads: Vec<Quad>,
    runs: Vec<TextRun>,
    text: String,
    a11y: Vec<A11yNode>,
    names: String,
    slots: Vec<NativeSlotRect>,
    pixels: Option<(u32, u32, PixelFormat, Vec<u8>)>,
    cursor: CursorKind,
    wakeup_flags: u32,
    wakeup_deadline_ns: u64,
}

impl MockTransport {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn set_quads(&self, quads: Vec<Quad>) {
        self.state.lock().unwrap().quads = quads;
    }

    pub fn set_text_runs(&self, text: impl Into<String>, runs: Vec<TextRun>) {
        let mut s = self.state.lock().unwrap();
        s.text = text.into();
        s.runs = runs;
    }

    pub fn set_a11y(&self, names: impl Into<String>, nodes: Vec<A11yNode>) {
        let mut s = self.state.lock().unwrap();
        s.names = names.into();
        s.a11y = nodes;
    }

    pub fn set_slots(&self, slots: Vec<NativeSlotRect>) {
        self.state.lock().unwrap().slots = slots;
    }

    pub fn set_pixels(&self, width: u32, height: u32, format: PixelFormat, bytes: Vec<u8>) {
        self.state.lock().unwrap().pixels = Some((width, height, format, bytes));
    }

    pub fn set_cursor(&self, cursor: CursorKind) {
        self.state.lock().unwrap().cursor = cursor;
    }

    pub fn push_event(&self, event: BridgeEvent) {
        self.state.lock().unwrap().events.push(event);
    }

    pub fn set_wakeup(&self, wakeup: Wakeup) {
        let mut s = self.state.lock().unwrap();
        match wakeup {
            Wakeup::Idle => {
                s.wakeup_flags = 0;
                s.wakeup_deadline_ns = 0;
            }
            Wakeup::Now => {
                s.wakeup_flags = crate::abi::FLAG_BUSY | crate::abi::FLAG_ANIMATING;
                s.wakeup_deadline_ns = 0;
            }
            Wakeup::At(ns) => {
                s.wakeup_flags = crate::abi::FLAG_BUSY | crate::abi::FLAG_HAS_DEADLINE;
                s.wakeup_deadline_ns = ns;
            }
        }
    }

    #[must_use]
    pub fn last_rpc(&self) -> Option<(u32, Vec<u8>)> {
        self.state.lock().unwrap().last_rpc.clone()
    }

    #[must_use]
    pub fn destroyed_handles(&self) -> Vec<u64> {
        self.state.lock().unwrap().destroyed.clone()
    }

    /// Recorded `(kind, mods, a, b)` tuples passed to [`BridgeTransport::step`].
    #[must_use]
    pub fn recorded_steps(&self) -> Vec<(u32, u32, i32, i32)> {
        self.state.lock().unwrap().steps.clone()
    }

    fn fill_header(s: &mut MockState, out: &mut [u32; HEADER_WORDS]) {
        out.fill(0);
        s.step_count += 1;
        out[0] = BRIDGE_ABI_VERSION;
        let mut flags = s.wakeup_flags;
        if s.clipboard.is_some() {
            flags |= crate::abi::FLAG_CLIPBOARD_DIRTY;
        }
        if let Some((pw, ph, fmt, ref px)) = s.pixels {
            flags |= crate::abi::FLAG_GPU_PIXELS_READY;
            out[15] = pw;
            out[16] = ph;
            out[17] = px.len() as u32;
            out[18] = fmt as u32;
        }
        out[1] = flags;
        out[2] = s.quads.len() as u32;
        out[5] = s.runs.len() as u32;
        out[7] = s.a11y.len() as u32;
        out[8] = s.slots.len() as u32;
        out[9] = s.text.len() as u32;
        out[10] = s.names.len() as u32;
        out[11] = s.events.len() as u32;
        out[12] = s.events.iter().map(|e| e.payload.len() as u32).sum();
        out[19] = (s.wakeup_deadline_ns & 0xffff_ffff) as u32;
        out[20] = (s.wakeup_deadline_ns >> 32) as u32;
        out[21] = s.cursor as u32;
        out[34] = 320.0f32.to_bits();
        out[35] = 180.0f32.to_bits();
        out[38] = s.step_count;
    }
}

impl BridgeTransport for MockTransport {
    fn create(
        &self,
        _width: f32,
        _height: f32,
        _scale: f32,
        _flags: u32,
        _init_payload: &[u8],
    ) -> Result<u64, BridgeError> {
        let mut s = self.state.lock().unwrap();
        s.next_handle += 1;
        Ok(s.next_handle)
    }

    fn destroy(&self, handle: u64) -> bool {
        self.state.lock().unwrap().destroyed.push(handle);
        true
    }

    fn configure(
        &self,
        _handle: u64,
        _dark: bool,
        _scale: f32,
        _tier: u32,
        _cfg_payload: &[u8],
    ) -> Result<(), BridgeError> {
        Ok(())
    }

    fn resize(&self, _handle: u64, _width: f32, _height: f32) -> Result<(), BridgeError> {
        Ok(())
    }

    fn step(
        &self,
        _handle: u64,
        _now_ns: u64,
        kind: u32,
        mods: u32,
        a: i32,
        b: i32,
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<(), BridgeError> {
        let mut s = self.state.lock().unwrap();
        s.steps.push((kind, mods, a, b));
        Self::fill_header(&mut s, header_out);
        Ok(())
    }

    fn edit(
        &self,
        _handle: u64,
        _id: u64,
        _now_ns: u64,
        _basis: u64,
        _cmd: u32,
        _anchor: u32,
        _caret: u32,
        _data: &[u8],
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<bool, BridgeError> {
        let mut s = self.state.lock().unwrap();
        Self::fill_header(&mut s, header_out);
        Ok(true)
    }

    fn set_preedit(
        &self,
        _handle: u64,
        utf8: &[u8],
        _cursor_start: u32,
        _cursor_end: u32,
    ) -> Result<bool, BridgeError> {
        self.state.lock().unwrap().preedit = String::from_utf8_lossy(utf8).into_owned();
        Ok(true)
    }

    fn clear_preedit(&self, _handle: u64) -> Result<bool, BridgeError> {
        self.state.lock().unwrap().preedit.clear();
        Ok(true)
    }

    fn set_clipboard(&self, _handle: u64, text: &[u8]) -> Result<bool, BridgeError> {
        self.state.lock().unwrap().clipboard = Some(String::from_utf8_lossy(text).into_owned());
        Ok(true)
    }

    fn take_clipboard(&self, _handle: u64, out: &mut [u8]) -> Result<usize, BridgeError> {
        let Some(text) = self.state.lock().unwrap().clipboard.take() else {
            return Ok(0);
        };
        let n = text.len().min(out.len());
        out[..n].copy_from_slice(&text.as_bytes()[..n]);
        Ok(n)
    }

    fn dispatch_rpc(
        &self,
        _handle: u64,
        _now_ns: u64,
        op: u32,
        req: &[u8],
        reply_out: &mut [u8],
        header_out: &mut [u32; HEADER_WORDS],
    ) -> Result<usize, BridgeError> {
        let mut s = self.state.lock().unwrap();
        s.last_rpc = Some((op, req.to_vec()));
        let n = req.len().min(reply_out.len());
        reply_out[..n].copy_from_slice(&req[..n]);
        Self::fill_header(&mut s, header_out);
        Ok(n)
    }

    fn read_quads(&self, _handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        let s = self.state.lock().unwrap();
        let n = s
            .quads
            .len()
            .min(out_f32.len() / QUAD_STRIDE_F32)
            .min(out_u32.len() / QUAD_STRIDE_U32);
        for (i, q) in s.quads.iter().take(n).enumerate() {
            let o = i * QUAD_STRIDE_F32;
            out_f32[o..o + 4].copy_from_slice(&q.rect);
            out_f32[o + 4..o + 8].copy_from_slice(&q.clip);
            out_f32[o + 8..o + 12].copy_from_slice(&q.radii);
            out_f32[o + 12] = q.border_w;
            out_f32[o + 13..o + 17].copy_from_slice(&q.fill_premul);
            out_f32[o + 17..o + 21].copy_from_slice(&q.border_premul);
            out_f32[o + 21..o + 23].copy_from_slice(&q.shadow);
            let uo = i * QUAD_STRIDE_U32;
            out_u32[uo] = q.flags;
            out_u32[uo + 1] = q.kind;
        }
        n
    }

    fn read_tris(&self, _handle: u64, _out_f32: &mut [f32], _out_u32: &mut [u32]) -> usize {
        0
    }

    fn read_strokes(&self, _handle: u64, _out_f32: &mut [f32], _out_u32: &mut [u32]) -> usize {
        0
    }

    fn read_clips(&self, _handle: u64, _out_f32: &mut [f32]) -> usize {
        0
    }

    fn read_runs(&self, _handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        let s = self.state.lock().unwrap();
        let n = s
            .runs
            .len()
            .min(out_f32.len() / RUN_STRIDE_F32)
            .min(out_u32.len() / RUN_STRIDE_U32);
        for (i, r) in s.runs.iter().take(n).enumerate() {
            let fo = i * RUN_STRIDE_F32;
            out_f32[fo..fo + 4].copy_from_slice(&r.rect);
            out_f32[fo + 4..fo + 8].copy_from_slice(&r.clip);
            out_f32[fo + 8..fo + 10].copy_from_slice(&r.shift);
            out_f32[fo + 10] = r.font_size;
            let uo = i * RUN_STRIDE_U32;
            out_u32[uo] = r.byte_off;
            out_u32[uo + 1] = r.byte_len;
            out_u32[uo + 2] = u32::from_be_bytes(r.rgba);
            out_u32[uo + 3] =
                (u32::from(r.draw_band) << 16) | (u32::from(r.face) << 8) | u32::from(r.align);
        }
        n
    }

    fn read_text(&self, _handle: u64, out: &mut [u8]) -> usize {
        let s = self.state.lock().unwrap();
        let n = s.text.len().min(out.len());
        out[..n].copy_from_slice(&s.text.as_bytes()[..n]);
        n
    }

    fn read_names(&self, _handle: u64, out: &mut [u8]) -> usize {
        let s = self.state.lock().unwrap();
        let n = s.names.len().min(out.len());
        out[..n].copy_from_slice(&s.names.as_bytes()[..n]);
        n
    }

    fn read_a11y(&self, _handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        let s = self.state.lock().unwrap();
        let n = s
            .a11y
            .len()
            .min(out_f32.len() / A11Y_STRIDE_F32)
            .min(out_u32.len() / A11Y_STRIDE_U32);
        for (i, a) in s.a11y.iter().take(n).enumerate() {
            let fo = i * A11Y_STRIDE_F32;
            out_f32[fo..fo + 4].copy_from_slice(&a.rect);
            let uo = i * A11Y_STRIDE_U32;
            out_u32[uo] = a.label_at;
            out_u32[uo + 1] = a.label_len;
            out_u32[uo + 2] = a.value_at;
            out_u32[uo + 3] = a.value_len;
            out_u32[uo + 4] = a.role;
            out_u32[uo + 5] = a.flags;
            out_u32[uo + 6] = a.id as u32;
            out_u32[uo + 7] = (a.id >> 32) as u32;
            out_u32[uo + 8] = a.parent as u32;
            out_u32[uo + 9] = (a.parent >> 32) as u32;
            out_u32[uo + 10] = a.pos_in_set;
            out_u32[uo + 11] = a.set_size;
        }
        n
    }

    fn read_slots(&self, _handle: u64, out_f32: &mut [f32], out_u32: &mut [u32]) -> usize {
        let s = self.state.lock().unwrap();
        let n = s
            .slots
            .len()
            .min(out_f32.len() / SLOT_STRIDE_F32)
            .min(out_u32.len() / SLOT_STRIDE_U32);
        for (i, sl) in s.slots.iter().take(n).enumerate() {
            let fo = i * SLOT_STRIDE_F32;
            out_f32[fo..fo + 4].copy_from_slice(&sl.rect);
            out_f32[fo + 4..fo + 8].copy_from_slice(&sl.radii);
            out_f32[fo + 8..fo + 12].copy_from_slice(&sl.clip);
            let uo = i * SLOT_STRIDE_U32;
            out_u32[uo] = sl.slot_id;
            out_u32[uo + 1] = sl.flags;
        }
        n
    }

    fn drain_events(&self, _handle: u64, out_u32: &mut [u32], out_payload: &mut [u8]) -> usize {
        let mut s = self.state.lock().unwrap();
        let mut count = 0usize;
        let mut p_used = 0usize;
        let max_n = s.events.len().min(out_u32.len() / EVENT_STRIDE_U32);
        while count < max_n {
            let plen = s.events[count].payload.len();
            if p_used + plen > out_payload.len() {
                break;
            }
            out_payload[p_used..p_used + plen].copy_from_slice(&s.events[count].payload);
            let uo = count * EVENT_STRIDE_U32;
            out_u32[uo] = s.events[count].tag;
            out_u32[uo + 1] = s.events[count].action_id;
            out_u32[uo + 2] = p_used as u32;
            out_u32[uo + 3] = plen as u32;
            p_used += plen;
            count += 1;
        }
        s.events.drain(..count);
        count
    }

    fn copy_pixels(&self, _handle: u64, format: u32, out: &mut [u8]) -> usize {
        let s = self.state.lock().unwrap();
        let Some((_, _, src_fmt, ref bytes)) = s.pixels else {
            return 0;
        };
        if out.len() < bytes.len() {
            return 0;
        }
        if format == src_fmt as u32 {
            out[..bytes.len()].copy_from_slice(bytes);
        } else {
            for (dst, src) in out[..bytes.len()]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(bytes.as_chunks::<4>().0)
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
            }
        }
        bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct TestHost {
        wakeup: Wakeup,
        cursor: CursorKind,
        clipboard: Option<String>,
        ime_active: bool,
    }

    impl HostVTable for TestHost {
        fn schedule_wakeup(&mut self, wakeup: Wakeup) {
            self.wakeup = wakeup;
        }
        fn set_cursor(&mut self, cursor: CursorKind) {
            self.cursor = cursor;
        }
        fn set_ime_state(&mut self, ime: ImeState) {
            self.ime_active = ime.active;
        }
        fn write_clipboard(&mut self, text: &str) {
            self.clipboard = Some(text.to_owned());
        }
        fn read_clipboard(&mut self) -> Option<String> {
            self.clipboard.clone()
        }
    }

    #[test]
    fn session_lifecycle_rpc_events_pixels_and_host_vtable() {
        let mock = MockTransport::new();
        mock.set_cursor(CursorKind::Pointer);
        mock.set_wakeup(Wakeup::At(42_000_000));
        mock.set_pixels(2, 2, PixelFormat::Bgra8, [10, 20, 30, 255].repeat(4));
        mock.push_event(BridgeEvent {
            tag: 7,
            action_id: 99,
            payload: b"selected".to_vec(),
        });

        let mut session = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            640.0,
            400.0,
            1.0,
            RenderTier::GpuPixels,
            &[],
        )
        .unwrap();

        let events = session.drain_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].tag, 7);
        assert_eq!(events[0].payload_str(), Some("selected"));

        let px = session.pixels().expect("GPU pixels populated");
        assert_eq!(px.width, 2);
        assert_eq!(px.height, 2);
        assert_eq!(&px.to_rgba8()[..4], &[30, 20, 10, 255]);
        assert_eq!(session.measure(), (320.0, 180.0));

        let reply = session.rpc(3, b"ping").unwrap();
        assert_eq!(reply, b"ping");
        assert_eq!(mock.last_rpc(), Some((3, b"ping".to_vec())));

        let mut host = TestHost::default();
        session.set_clipboard("hello-clip").unwrap();
        session
            .step_with_host(2_000_000, &BloodInput::Tick, &mut host)
            .unwrap();
        assert_eq!(host.wakeup, Wakeup::At(42_000_000));
        assert_eq!(host.cursor, CursorKind::Pointer);
        assert_eq!(host.clipboard.as_deref(), Some("hello-clip"));

        let handle = session.handle();
        drop(session);
        assert_eq!(mock.destroyed_handles(), vec![handle]);
    }

    #[test]
    fn pixels_go_when_the_gpu_does_and_come_back() {
        let mock = MockTransport::new();
        mock.set_pixels(1, 1, PixelFormat::Bgra8, vec![10, 20, 30, 255]);
        let transport = Arc::clone(&mock) as Arc<dyn BridgeTransport>;
        let mut session =
            BridgeSession::open(transport, 64.0, 64.0, 1.0, RenderTier::GpuPixels, &[]).unwrap();
        let before = session.pixels().expect("pixels").frame_seq;
        let lost = mock.state.lock().unwrap().pixels.take();
        session.step(2_000_000, &BloodInput::Tick).unwrap();
        assert!(session.pixels().is_none(), "a picture of an earlier frame");
        mock.state.lock().unwrap().pixels = lost;
        session.step(3_000_000, &BloodInput::Tick).unwrap();
        let after = session.pixels().expect("pixels again").frame_seq;
        assert_ne!(after, before, "hosts see that it changed");
    }

    #[test]
    fn mock_transport_set_a11y_populates_frame_nodes_and_names() {
        let mock = MockTransport::new();
        mock.set_a11y(
            "Filteralpha",
            vec![A11yNode {
                rect: [12.0, 24.0, 180.0, 32.0],
                label_at: 0,
                label_len: 6,
                value_at: 6,
                value_len: 5,
                role: 8,
                flags: 1,
                id: 0x1_0000_0002,
                ..A11yNode::default()
            }],
        );
        let session = BridgeSession::open(
            Arc::clone(&mock) as Arc<dyn BridgeTransport>,
            320.0,
            200.0,
            1.0,
            RenderTier::VectorPod,
            &[],
        )
        .unwrap();
        let frame = session.frame();
        assert_eq!(frame.header.a11y, 1);
        assert_eq!(frame.header.name_bytes, 11);
        assert_eq!(frame.a11y.len(), 1);
        assert_eq!(frame.a11y[0].rect, [12.0, 24.0, 180.0, 32.0]);
        assert_eq!(frame.a11y[0].role, 8);
        assert_eq!(frame.a11y[0].flags, 1);
        assert_eq!(frame.a11y[0].id, 0x1_0000_0002);
        assert_eq!(frame.a11y[0].label(&frame.names), "Filter");
        assert_eq!(frame.a11y[0].value(&frame.names), "alpha");
    }
}
