//! Canonical `blood-bridge` ABI types, POD frame primitives, and `HostVTable`.
//!
//! Layout and constants match `bindings/blood/packages/bridge/abi.blood` exactly.

pub const BRIDGE_ABI_VERSION: u32 = 1;
pub const HEADER_WORDS: usize = 48;

// Header flag bits (`header[1]`)
pub const FLAG_BUSY: u32 = 1 << 0;
pub const FLAG_RING: u32 = 1 << 1;
pub const FLAG_ANIMATING: u32 = 1 << 2;
pub const FLAG_HAS_DEADLINE: u32 = 1 << 3;
pub const FLAG_QUIT: u32 = 1 << 4;
pub const FLAG_HAS_FOCUS_VALUE: u32 = 1 << 5;
pub const FLAG_MODAL: u32 = 1 << 6;
pub const FLAG_CLIPBOARD_DIRTY: u32 = 1 << 7;
pub const FLAG_IME_ACTIVE: u32 = 1 << 8;
pub const FLAG_IME_CANCEL: u32 = 1 << 9;
pub const FLAG_GPU_PIXELS_READY: u32 = 1 << 10;

// POD plane strides
pub const QUAD_STRIDE_F32: usize = 23;
pub const QUAD_STRIDE_U32: usize = 2;
pub const TRI_STRIDE_F32: usize = 18;
pub const TRI_STRIDE_U32: usize = 2;
pub const STROKE_STRIDE_F32: usize = 11;
pub const STROKE_STRIDE_U32: usize = 3;
pub const RUN_STRIDE_F32: usize = 11;
pub const RUN_STRIDE_U32: usize = 4;
pub const CLIP_STRIDE_F32: usize = 8;
pub const A11Y_STRIDE_F32: usize = 4;
pub const A11Y_STRIDE_U32: usize = 6;
pub const SLOT_STRIDE_F32: usize = 12;
pub const SLOT_STRIDE_U32: usize = 2;
pub const EVENT_STRIDE_U32: usize = 4;

// Quad kind discriminants (`ui.engine.QuadInst.kind`)
pub const QUAD_KIND_RECT: u32 = 0;
pub const QUAD_KIND_VIBRANCY: u32 = 1;
pub const QUAD_KIND_GLASS: u32 = 2;
pub const QUAD_KIND_GLASS_PILL: u32 = 3;
pub const QUAD_KIND_GLOW: u32 = 4;
pub const QUAD_KIND_GRADIENT: u32 = 5;

// Quad flag bits (matching `ui.engine.QuadInst.flags`)
pub const QUAD_SQUIRCLE: u32 = 1;
pub const QUAD_OVERLAY: u32 = 4;
pub const QUAD_FROST: u32 = 16;
pub const QUAD_CLIP_INDEX: u32 = 32;
pub const QUAD_FIELD_MARK: u32 = 64;
pub const QUAD_DRAW_BAND_SHIFT: u32 = 8;
pub const QUAD_DRAW_BAND_MASK: u32 = 0xFF00;

// Stroke kind discriminants (`ui.engine.StrokeInst.meta[3]`)
pub const STROKE_LINE: u32 = 0;
pub const STROKE_QUAD: u32 = 1;
pub const STROKE_ARC: u32 = 2;

// Surface/NativeSlot flags (`SurfaceWire.flags`)
pub const SURFACE_VISIBLE: u32 = 1;
pub const SURFACE_OVERLAY: u32 = 2;

// A11y control flags (`ui.engine.A11yNode.flags`)
pub const A11Y_DISABLED: u32 = 1;
pub const A11Y_CHECKED: u32 = 2;
pub const A11Y_EXPANDED: u32 = 4;
pub const CTRL_OVERLAY: u8 = 128;

// `TextRun.align` bit masks
pub const RUN_ALIGN_MASK: u8 = 0x03;
pub const RUN_OVERLAY_BIT: u8 = 0x80;

/// Blood `ui.engine` wire key codes and modifier flags (`ui.engine.mac_mods`).
pub mod keys {
    pub const MOD_SUPER: u32 = 1;
    pub const MOD_SHIFT: u32 = 2;
    pub const MOD_ALT: u32 = 4;
    pub const MOD_CTRL: u32 = 8;
    pub const MOD_REPEAT: u32 = 16;

    pub const BUTTON_SHIFT: u32 = 16;
    pub const BUTTON_LEFT: u32 = 0;
    pub const BUTTON_RIGHT: u32 = 1;
    pub const BUTTON_MIDDLE: u32 = 2;

    pub const KEY_TAB: u32 = 9;
    pub const KEY_ENTER: u32 = 13;
    pub const KEY_ESCAPE: u32 = 27;
    pub const KEY_SPACE: u32 = 32;
    pub const KEY_BACKSPACE: u32 = 127;
    pub const KEY_UP: u32 = 63_232;
    pub const KEY_DOWN: u32 = 63_233;
    pub const KEY_LEFT: u32 = 63_234;
    pub const KEY_RIGHT: u32 = 63_235;
    pub const KEY_F1: u32 = 63_236;
    pub const KEY_F12: u32 = 63_247;
    pub const KEY_INSERT: u32 = 63_271;
    pub const KEY_DELETE: u32 = 63_272;
    pub const KEY_HOME: u32 = 63_273;
    pub const KEY_END: u32 = 63_275;
    pub const KEY_PAGE_UP: u32 = 63_276;
    pub const KEY_PAGE_DOWN: u32 = 63_277;
    pub const KEY_MENU: u32 = 63_280;
}

/// Host event kinds matching `ui.engine.EV_*`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostEventKind {
    None = 0,
    Tick = 1,
    Resize = 2,
    Move = 3,
    Down = 4,
    Up = 5,
    Scroll = 6,
    Key = 7,
    Text = 8,
    Menu = 9,
    Quit = 10,
    Hotkey = 11,
    Blur = 12,
    Focus = 13,
    Mods = 14,
    Preedit = 15,
    Commit = 16,
    A11yAction = 17,
    KeyUp = 18,
}

/// Committed text editing operations matching `ui.web.EDIT_*`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOp {
    Select = 0,
    Type = 1,
    Paste = 2,
    Backspace = 3,
    ForwardDelete = 4,
    Cut = 5,
    Undo = 6,
    Redo = 7,
    Commit = 8,
}

/// OS mouse pointer cursor shape matching `blood.bridge.CURSOR_*`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorKind {
    #[default]
    Default = 0,
    Pointer = 1,
    Text = 2,
    ResizeEW = 3,
    ResizeNS = 4,
}

impl CursorKind {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Pointer,
            2 => Self::Text,
            3 => Self::ResizeEW,
            4 => Self::ResizeNS,
            _ => Self::Default,
        }
    }
}

/// Push-based frame scheduling wakeup reported by Blood (`ui.Wakeup`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wakeup {
    /// No animation or timer pending (0% idle CPU).
    #[default]
    Idle,
    /// Wake once at the given monotonic nanosecond deadline.
    At(u64),
    /// Request the very next display refresh frame immediately.
    Now,
}

/// Rendering tier selector.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderTier {
    /// Tier 2: Platform-independent POD vector display list (`Quad`/`Tri`/`Stroke`/`TextRun`).
    #[default]
    VectorPod = 0,
    /// Tier 1: Offscreen native Blood GPU pixel buffer (`BGRA8` / `RGBA8`).
    GpuPixels = 1,
}

/// Pixel buffer memory layout.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PixelFormat {
    #[default]
    None = 0,
    Bgra8 = 1,
    Rgba8 = 2,
}

impl PixelFormat {
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Bgra8,
            2 => Self::Rgba8,
            _ => Self::None,
        }
    }
}

/// Active OS IME candidate-window anchor and selection state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImeState {
    pub active: bool,
    pub cancel_requested: bool,
    pub rect: [f32; 4],
    pub sel_start: u32,
    pub sel_end: u32,
    pub focus_id: u64,
    pub focus_rev: u64,
    pub selection_anchor: u32,
    pub selection_caret: u32,
}

/// High-level input event forwarded from any host framework into `BridgeSession`.
#[derive(Clone, Debug, PartialEq)]
pub enum BloodInput {
    Tick,
    PointerMove {
        x: f32,
        y: f32,
        mods: u32,
    },
    PointerDown {
        x: f32,
        y: f32,
        button: u32,
        mods: u32,
    },
    PointerUp {
        x: f32,
        y: f32,
        button: u32,
        mods: u32,
    },
    Scroll {
        dx: f32,
        dy: f32,
        mods: u32,
    },
    Key {
        code: u32,
        mods: u32,
    },
    Text {
        scalar: u32,
        mods: u32,
    },
    Focus,
    Blur,
    Resize {
        width: f32,
        height: f32,
    },
}

impl BloodInput {
    /// Convert to Blood wire `(kind, mods, a, b)`.
    #[must_use]
    pub fn to_wire(&self) -> (u32, u32, i32, i32) {
        match *self {
            Self::Tick => (HostEventKind::Tick as u32, 0, 0, 0),
            Self::PointerMove { x, y, mods } => (
                HostEventKind::Move as u32,
                mods,
                (x * 16.0).round() as i32,
                (y * 16.0).round() as i32,
            ),
            Self::PointerDown { x, y, button, mods } => (
                HostEventKind::Down as u32,
                mods | ((button & 3) << keys::BUTTON_SHIFT),
                (x * 16.0).round() as i32,
                (y * 16.0).round() as i32,
            ),
            Self::PointerUp { x, y, button, mods } => (
                HostEventKind::Up as u32,
                mods | ((button & 3) << keys::BUTTON_SHIFT),
                (x * 16.0).round() as i32,
                (y * 16.0).round() as i32,
            ),
            Self::Scroll { dx, dy, mods } => (
                HostEventKind::Scroll as u32,
                mods,
                (dx * 16.0).round() as i32,
                (dy * 16.0).round() as i32,
            ),
            Self::Key { code, mods } => (HostEventKind::Key as u32, mods, code as i32, 0),
            Self::Text { scalar, mods } => (HostEventKind::Text as u32, mods, 0, scalar as i32),
            Self::Focus => (HostEventKind::Focus as u32, 0, 0, 0),
            Self::Blur => (HostEventKind::Blur as u32, 0, 0, 0),
            Self::Resize { width, height } => (
                HostEventKind::Resize as u32,
                0,
                (width * 16.0).round() as i32,
                (height * 16.0).round() as i32,
            ),
        }
    }
}

/// Decoded 48-word `BridgeHeader` returned from Blood after every step/edit/rpc.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BridgeHeader {
    pub abi_version: u32,
    pub flags: u32,
    pub quads: u32,
    pub tris: u32,
    pub strokes: u32,
    pub runs: u32,
    pub clips: u32,
    pub a11y: u32,
    pub slots: u32,
    pub text_bytes: u32,
    pub name_bytes: u32,
    pub events: u32,
    pub event_bytes: u32,
    pub glass_layers: u32,
    pub glyph_layers: u32,
    pub pixel_w: u32,
    pub pixel_h: u32,
    pub pixel_bytes: u32,
    pub pixel_format: PixelFormat,
    pub wakeup_deadline_ns: u64,
    pub cursor: CursorKind,
    pub focus_id: u64,
    pub focus_rev: u64,
    pub selection_anchor: u32,
    pub selection_caret: u32,
    pub ime_rect: [f32; 4],
    pub ime_sel_start: u32,
    pub ime_sel_end: u32,
    pub content_w: f32,
    pub content_h: f32,
    pub focus_value_at: u32,
    pub focus_value_len: u32,
    pub frame_seq: u32,
    pub pixel_seq: u32,
}

impl BridgeHeader {
    /// Decode a raw 48-word `[u32; 48]` header written by Blood.
    #[must_use]
    pub fn from_words(w: &[u32; HEADER_WORDS]) -> Self {
        Self {
            abi_version: w[0],
            flags: w[1],
            quads: w[2],
            tris: w[3],
            strokes: w[4],
            runs: w[5],
            clips: w[6],
            a11y: w[7],
            slots: w[8],
            text_bytes: w[9],
            name_bytes: w[10],
            events: w[11],
            event_bytes: w[12],
            glass_layers: w[13],
            glyph_layers: w[14],
            pixel_w: w[15],
            pixel_h: w[16],
            pixel_bytes: w[17],
            pixel_format: PixelFormat::from_raw(w[18]),
            wakeup_deadline_ns: u64::from(w[19]) | (u64::from(w[20]) << 32),
            cursor: CursorKind::from_raw(w[21]),
            focus_id: u64::from(w[22]) | (u64::from(w[23]) << 32),
            focus_rev: u64::from(w[24]) | (u64::from(w[25]) << 32),
            selection_anchor: w[26],
            selection_caret: w[27],
            ime_rect: [
                f32::from_bits(w[28]),
                f32::from_bits(w[29]),
                f32::from_bits(w[30]),
                f32::from_bits(w[31]),
            ],
            ime_sel_start: w[32],
            ime_sel_end: w[33],
            content_w: f32::from_bits(w[34]),
            content_h: f32::from_bits(w[35]),
            focus_value_at: w[36],
            focus_value_len: w[37],
            frame_seq: w[38],
            pixel_seq: w[39],
        }
    }

    #[must_use]
    pub const fn wakeup(&self) -> Wakeup {
        if (self.flags & FLAG_QUIT) != 0 {
            Wakeup::Idle
        } else if (self.flags & FLAG_ANIMATING) != 0 {
            Wakeup::Now
        } else if (self.flags & FLAG_HAS_DEADLINE) != 0 {
            Wakeup::At(self.wakeup_deadline_ns)
        } else {
            Wakeup::Idle
        }
    }

    #[must_use]
    pub const fn has_modal(&self) -> bool {
        (self.flags & FLAG_MODAL) != 0
    }

    #[must_use]
    pub const fn clipboard_dirty(&self) -> bool {
        (self.flags & FLAG_CLIPBOARD_DIRTY) != 0
    }

    #[must_use]
    pub const fn gpu_pixels_ready(&self) -> bool {
        (self.flags & FLAG_GPU_PIXELS_READY) != 0
            && self.pixel_w > 0
            && self.pixel_h > 0
            && self.pixel_bytes > 0
    }

    #[must_use]
    pub const fn ime_state(&self) -> ImeState {
        ImeState {
            active: (self.flags & FLAG_IME_ACTIVE) != 0,
            cancel_requested: (self.flags & FLAG_IME_CANCEL) != 0,
            rect: self.ime_rect,
            sel_start: self.ime_sel_start,
            sel_end: self.ime_sel_end,
            focus_id: self.focus_id,
            focus_rev: self.focus_rev,
            selection_anchor: self.selection_anchor,
            selection_caret: self.selection_caret,
        }
    }
}

/// Host capability callback contract driven from `BridgeHeader` after each step.
pub trait HostVTable {
    /// Schedule the next wakeup (`Idle` cancels pending timers -> 0% idle CPU).
    fn schedule_wakeup(&mut self, wakeup: Wakeup);
    /// Synchronize the OS pointer cursor shape.
    fn set_cursor(&mut self, cursor: CursorKind);
    /// Update the OS IME candidate anchor rectangle and active state.
    fn set_ime_state(&mut self, ime: ImeState);
    /// Write text copied/cut inside Blood to the host OS clipboard.
    fn write_clipboard(&mut self, text: &str);
    /// Read text from the host OS clipboard on demand (e.g. before Paste).
    fn read_clipboard(&mut self) -> Option<String>;
}

/// Convert linear sRGB `[0, 1]` to encoded sRGB `[0, 1]`.
#[must_use]
pub fn linear_to_srgb_channel(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// Un-premultiply linear RGBA to straight linear RGBA.
#[must_use]
pub fn unpremul_linear(rgba: [f32; 4]) -> [f32; 4] {
    let a = rgba[3].clamp(0.0, 1.0);
    if a <= 1e-6 {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        [
            (rgba[0] / a).clamp(0.0, 1.0),
            (rgba[1] / a).clamp(0.0, 1.0),
            (rgba[2] / a).clamp(0.0, 1.0),
            a,
        ]
    }
}

/// Un-premultiply linear RGBA and encode to straight sRGB `[0, 1]`.
#[must_use]
pub fn unpremul_srgb(rgba: [f32; 4]) -> [f32; 4] {
    let lin = unpremul_linear(rgba);
    [
        linear_to_srgb_channel(lin[0]),
        linear_to_srgb_channel(lin[1]),
        linear_to_srgb_channel(lin[2]),
        lin[3],
    ]
}

/// One rounded/squircler rectangle or linear gradient quad emitted by Blood.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub radii: [f32; 4],
    pub border_w: f32,
    pub fill_premul: [f32; 4],
    pub border_premul: [f32; 4],
    pub shadow: [f32; 2],
    pub flags: u32,
    pub kind: u32,
}

impl Quad {
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        (self.flags & QUAD_OVERLAY) != 0
    }

    #[must_use]
    pub fn has_clip(&self) -> bool {
        self.clip[2] > 0.0 && self.clip[3] > 0.0
    }

    #[must_use]
    pub fn fill_linear(&self) -> [f32; 4] {
        unpremul_linear(self.fill_premul)
    }

    #[must_use]
    pub fn border_linear(&self) -> [f32; 4] {
        unpremul_linear(self.border_premul)
    }

    #[must_use]
    pub fn fill_srgb(&self) -> [f32; 4] {
        unpremul_srgb(self.fill_premul)
    }

    #[must_use]
    pub fn border_srgb(&self) -> [f32; 4] {
        unpremul_srgb(self.border_premul)
    }

    #[must_use]
    pub const fn draw_band(&self) -> u8 {
        ((self.flags & QUAD_DRAW_BAND_MASK) >> QUAD_DRAW_BAND_SHIFT) as u8
    }

    /// Resolve effective clip rect (`frame.clips[flags >> 16]` under `QUAD_CLIP_INDEX`,
    /// falling back to inline `self.clip`).
    #[must_use]
    pub fn effective_clip(&self, clips: &[ClipRect]) -> Option<[f32; 4]> {
        if (self.flags & QUAD_CLIP_INDEX) != 0 {
            let slot = (self.flags >> 16) as usize;
            if let Some(c) = clips.get(slot)
                && c.rect[2] > 0.0
                && c.rect[3] > 0.0
            {
                return Some(c.rect);
            }
        }
        if self.has_clip() {
            Some(self.clip)
        } else {
            None
        }
    }

    #[must_use]
    pub fn is_gradient(&self) -> bool {
        self.kind == QUAD_KIND_GRADIENT
    }

    #[must_use]
    pub fn gradient_stops_linear(&self) -> Option<([f32; 4], [f32; 4], bool)> {
        if !self.is_gradient() {
            return None;
        }
        Some((
            unpremul_linear(self.fill_premul),
            unpremul_linear(self.border_premul),
            self.shadow[0] > 0.5,
        ))
    }

    #[must_use]
    pub fn gradient_stops_srgb(&self) -> Option<([f32; 4], [f32; 4], bool)> {
        if !self.is_gradient() {
            return None;
        }
        Some((
            unpremul_srgb(self.fill_premul),
            unpremul_srgb(self.border_premul),
            self.shadow[0] > 0.5,
        ))
    }
}

/// One Gouraud-shaded triangle emitted by Blood (charts, rings, icons).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tri {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub c: [f32; 2],
    pub ink_a: [f32; 4],
    pub ink_b: [f32; 4],
    pub ink_c: [f32; 4],
    pub clip_ix: u32,
    pub flags: u32,
}

impl Tri {
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        (self.flags & QUAD_OVERLAY) != 0
    }

    #[must_use]
    pub const fn clip_index(&self) -> Option<usize> {
        if self.clip_ix == u32::MAX {
            None
        } else {
            Some(self.clip_ix as usize)
        }
    }
}

/// One stroke primitive (line, quadratic Bezier, or circular arc).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub ctrl: [f32; 4],
    pub end_w: [f32; 3],
    pub ink_premul: [f32; 4],
    pub kind: u32,
    pub clip_ix: u32,
    pub flags: u32,
}

impl Stroke {
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        (self.flags & QUAD_OVERLAY) != 0
    }

    #[must_use]
    pub const fn clip_index(&self) -> Option<usize> {
        if self.clip_ix == u32::MAX {
            None
        } else {
            Some(self.clip_ix as usize)
        }
    }

    /// Full stroke width in logical points (`end_w[2]` carries Blood's half-width).
    #[must_use]
    pub fn width(&self) -> f32 {
        (self.end_w[2] * 2.0).max(1.0)
    }

    #[must_use]
    pub fn color_linear(&self) -> [f32; 4] {
        unpremul_linear(self.ink_premul)
    }

    #[must_use]
    pub fn color_srgb(&self) -> [f32; 4] {
        unpremul_srgb(self.ink_premul)
    }

    /// Sample arc stroke points along `[start_rad..=end_rad]` when `kind == STROKE_ARC`.
    /// Blood encodes `STROKE_ARC` as `ctrl = [cx, cy, start_rad, end_rad]`, `end_w = [radius, 0, half_width]`.
    #[must_use]
    pub fn sample_arc(&self, segments: usize) -> Vec<[f32; 2]> {
        let cx = self.ctrl[0];
        let cy = self.ctrl[1];
        let a0 = self.ctrl[2];
        let a1 = self.ctrl[3];
        let r = self.end_w[0].max(0.0);
        let steps = segments.max(4);
        let mut pts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let ang = a0 + (a1 - a0) * t;
            pts.push([cx + r * ang.cos(), cy + r * ang.sin()]);
        }
        pts
    }
}

/// One rounded clip rectangle referenced by `Tri::clip_ix` or `Stroke::clip_ix`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipRect {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
}

/// One UTF-8 text run emitted by Blood.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRun {
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub shift: [f32; 2],
    pub font_size: f32,
    pub byte_off: u32,
    pub byte_len: u32,
    pub rgba: [u8; 4],
    pub face: u8,
    pub align: u8,
}

impl TextRun {
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        (self.align & RUN_OVERLAY_BIT) != 0
    }

    #[must_use]
    pub const fn align_kind(&self) -> u8 {
        self.align & RUN_ALIGN_MASK
    }

    #[must_use]
    pub fn has_clip(&self) -> bool {
        self.clip[2] > 0.0 && self.clip[3] > 0.0
    }

    #[must_use]
    pub fn text<'a>(&self, buf: &'a str) -> &'a str {
        let start = self.byte_off as usize;
        let end = start.saturating_add(self.byte_len as usize);
        buf.get(start..end).unwrap_or("")
    }
}

/// One semantic accessibility control emitted by Blood.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct A11yNode {
    pub rect: [f32; 4],
    pub label_at: u32,
    pub label_len: u32,
    pub value_at: u32,
    pub value_len: u32,
    pub role: u32,
    pub flags: u32,
}

impl A11yNode {
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        (self.flags & (CTRL_OVERLAY as u32)) != 0
    }

    #[must_use]
    pub const fn is_disabled(&self) -> bool {
        (self.flags & A11Y_DISABLED) != 0
    }

    #[must_use]
    pub const fn is_checked(&self) -> bool {
        (self.flags & A11Y_CHECKED) != 0
    }

    #[must_use]
    pub const fn is_expanded(&self) -> bool {
        (self.flags & A11Y_EXPANDED) != 0
    }

    #[must_use]
    pub fn label<'a>(&self, names: &'a str) -> &'a str {
        let start = self.label_at as usize;
        let end = start.saturating_add(self.label_len as usize);
        names.get(start..end).unwrap_or("")
    }

    #[must_use]
    pub fn value<'a>(&self, names: &'a str) -> &'a str {
        let start = self.value_at as usize;
        let end = start.saturating_add(self.value_len as usize);
        names.get(start..end).unwrap_or("")
    }
}

/// Host-owned native child placement computed by Blood (`ui.View.surface`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeSlotRect {
    pub slot_id: u32,
    pub flags: u32,
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub clip: [f32; 4],
}

impl NativeSlotRect {
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        (self.flags & SURFACE_VISIBLE) != 0
    }

    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        (self.flags & SURFACE_OVERLAY) != 0
    }

    #[must_use]
    pub fn has_clip(&self) -> bool {
        self.clip[2] > 0.0 && self.clip[3] > 0.0
    }

    /// Return the visible rectangle intersected with `clip`, or `None` if hidden/empty.
    #[must_use]
    pub fn clipped_bounds(&self) -> Option<[f32; 4]> {
        if !self.is_visible() || self.rect[2] <= 0.0 || self.rect[3] <= 0.0 {
            return None;
        }
        if !self.has_clip() {
            return Some(self.rect);
        }
        let x0 = self.rect[0].max(self.clip[0]);
        let y0 = self.rect[1].max(self.clip[1]);
        let x1 = (self.rect[0] + self.rect[2]).min(self.clip[0] + self.clip[2]);
        let y1 = (self.rect[1] + self.rect[3]).min(self.clip[1] + self.clip[3]);
        if x1 > x0 && y1 > y0 {
            Some([x0, y0, x1 - x0, y1 - y0])
        } else {
            None
        }
    }
}

/// One typed binary event drained from Blood's `EventOutbox`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeEvent {
    pub tag: u32,
    pub action_id: u32,
    pub payload: Vec<u8>,
}

impl BridgeEvent {
    #[must_use]
    pub fn payload_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.payload).ok()
    }
}

/// Tier 1 offscreen GPU pixel frame read back from Blood.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PixelFrame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub bytes: Vec<u8>,
    pub frame_seq: u32,
}

impl PixelFrame {
    /// Convert BGRA8 bytes to RGBA8 (or clone if already RGBA8).
    #[must_use]
    pub fn to_rgba8(&self) -> Vec<u8> {
        if self.format == PixelFormat::Rgba8 {
            return self.bytes.clone();
        }
        let mut out = self.bytes.clone();
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        out
    }

    /// Convert RGBA8 bytes to BGRA8 (or clone if already BGRA8).
    #[must_use]
    pub fn to_bgra8(&self) -> Vec<u8> {
        if self.format == PixelFormat::Bgra8 {
            return self.bytes.clone();
        }
        let mut out = self.bytes.clone();
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        out
    }
}

/// Complete POD vector frame snapshot exported by Blood for one step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub width: f32,
    pub height: f32,
    pub header: BridgeHeader,
    pub quads: Vec<Quad>,
    pub tris: Vec<Tri>,
    pub strokes: Vec<Stroke>,
    pub clips: Vec<ClipRect>,
    pub runs: Vec<TextRun>,
    pub text: String,
    pub a11y: Vec<A11yNode>,
    pub names: String,
    pub slots: Vec<NativeSlotRect>,
}

impl Frame {
    /// Bounding union of all overlay quads/runs (used to block host clicks beneath popups/modals).
    #[must_use]
    pub fn overlay_bounds(&self) -> Option<[f32; 4]> {
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for q in &self.quads {
            if q.is_overlay() && q.rect[2] > 0.0 && q.rect[3] > 0.0 {
                min_x = min_x.min(q.rect[0]);
                min_y = min_y.min(q.rect[1]);
                max_x = max_x.max(q.rect[0] + q.rect[2]);
                max_y = max_y.max(q.rect[1] + q.rect[3]);
            }
        }
        if min_x.is_finite() && max_x > min_x && max_y > min_y {
            Some([min_x, min_y, max_x - min_x, max_y - min_y])
        } else {
            None
        }
    }

    #[must_use]
    pub fn has_overlay(&self) -> bool {
        self.header.has_modal()
            || self.quads.iter().any(Quad::is_overlay)
            || self.tris.iter().any(Tri::is_overlay)
            || self.strokes.iter().any(Stroke::is_overlay)
            || self.runs.iter().any(TextRun::is_overlay)
    }
}
