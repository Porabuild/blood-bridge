//! Canonical `blood-bridge` ABI types, POD frame primitives, and `HostVTable`.
//!
//! Layout and constants match `blood/bridge/abi.blood` exactly.

pub const BRIDGE_ABI_VERSION: u32 = 2;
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
pub const FLAG_DARK: u32 = 1 << 11;
pub const FLAG_SCROLLED: u32 = 1 << 12;
pub const FLAG_POPUP: u32 = 1 << 13;
pub const FLAG_TAB_OUT: u32 = 1 << 14;

// `blood_bridge_dispatch_rpc` results at or above `RPC_STATUS_MIN` are failures, not lengths.
pub const RPC_STATUS_MIN: u32 = 0xFFFF_FF00;
/// The module has no operation with this number.
pub const RPC_UNKNOWN_OP: u32 = 0xFFFF_FFFF;
/// The request bytes do not decode; the model is unchanged.
pub const RPC_BAD_REQUEST: u32 = 0xFFFF_FFFE;
/// No live session has this handle on the calling thread.
pub const RPC_NO_SESSION: u32 = 0xFFFF_FFFD;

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
pub const A11Y_STRIDE_U32: usize = 12;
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

// Stroke flag bits (`ui.engine.StrokeInst.meta[2]`)
pub const STROKE_CAP_ROUND: u32 = 1;

// Surface/NativeSlot flags (`SurfaceWire.flags`)
pub const SURFACE_VISIBLE: u32 = 1;
pub const SURFACE_OVERLAY: u32 = 2;

// Accessibility flags (`ui.CHECKED`, ..., and `A11Y_CLICKABLE` of `abi.blood`)
pub const A11Y_CHECKED: u32 = 1;
pub const A11Y_EXPANDED: u32 = 2;
pub const A11Y_SELECTED: u32 = 4;
pub const A11Y_DISABLED: u32 = 8;
pub const A11Y_SELECTABLE: u32 = 16;
pub const A11Y_READ_ONLY: u32 = 32;
pub const A11Y_CLICKABLE: u32 = 256;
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

    pub const WHEEL_PHASE_NONE: u32 = 0;
    pub const WHEEL_PHASE_MAY_BEGIN: u32 = 1;
    pub const WHEEL_PHASE_BEGAN: u32 = 2;
    pub const WHEEL_PHASE_CHANGED: u32 = 3;
    pub const WHEEL_PHASE_STATIONARY: u32 = 4;
    pub const WHEEL_PHASE_ENDED: u32 = 5;
    pub const WHEEL_PHASE_CANCELLED: u32 = 6;
    pub const WHEEL_PHASE_SHIFT: u32 = 16;
    pub const WHEEL_MOMENTUM_SHIFT: u32 = 19;
    pub const WHEEL_PHASE_MASK: u32 = 0x7 << WHEEL_PHASE_SHIFT;
    pub const WHEEL_MOMENTUM_MASK: u32 = 0x7 << WHEEL_MOMENTUM_SHIFT;
    pub const WHEEL_PRECISE: u32 = 1 << 22;
    pub const WHEEL_NOTCH: u32 = 1 << 23;
    pub const WHEEL_PAGE: u32 = 1 << 24;

    /// Pack `EV_SCROLL` keyboard modifiers (`bits 0..4`) with Blood `0.0.30` wheel gesture
    /// phases and source flags (`bits 16..24`).
    #[must_use]
    pub const fn pack_wheel_mods(
        mods: u32,
        phase: u32,
        momentum_phase: u32,
        precise: bool,
        notch: bool,
        page: bool,
    ) -> u32 {
        (mods & 0xFFFF)
            | ((phase & 0x7) << WHEEL_PHASE_SHIFT)
            | ((momentum_phase & 0x7) << WHEEL_MOMENTUM_SHIFT)
            | if precise { WHEEL_PRECISE } else { 0 }
            | if notch { WHEEL_NOTCH } else { 0 }
            | if page { WHEEL_PAGE } else { 0 }
    }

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

    /// Whether Ctrl or Cmd with this letter edits text: select all, copy, cut, paste, redo, undo.
    /// Blood keeps those. The host may want any other shortcut.
    #[must_use]
    pub const fn edits_text(letter: char) -> bool {
        matches!(
            letter.to_ascii_lowercase(),
            'a' | 'c' | 'v' | 'x' | 'y' | 'z'
        )
    }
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
    /// Of the bridge, not of Blood's own windows.
    PressOutside = 512,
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

/// OS mouse pointer cursor shape matching `blood_bridge.CURSOR_*`.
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

/// What assistive technology asked Blood to do with a control (`ui.engine.A11Y_ACT_*`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yAction {
    Press = 1,
    Focus = 2,
}

/// What an [`A11yNode`] is (`ui.engine.Role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yRole {
    Group,
    Grid,
    ScrollView,
    List,
    ListItem,
    Heading,
    /// Plain text, in the node's label.
    Label,
    Button,
    TextField,
    Switch,
    Dialog,
    /// A [`NativeSlotRect`], which describes itself.
    Embed,
    RadioButton,
    Image,
}

impl A11yRole {
    /// Roles this crate does not know become [`Self::Group`].
    #[must_use]
    pub const fn from_wire(role: u32) -> Self {
        match role {
            1 => Self::Grid,
            2 => Self::ScrollView,
            3 => Self::List,
            4 => Self::ListItem,
            5 => Self::Heading,
            6 => Self::Label,
            7 => Self::Button,
            8 => Self::TextField,
            9 => Self::Switch,
            10 => Self::Dialog,
            11 => Self::Embed,
            12 => Self::RadioButton,
            13 => Self::Image,
            _ => Self::Group,
        }
    }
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
    /// Like [`Self::Focus`], but the Tab key brought focus here: it goes to the first control, or
    /// with `reverse` (Shift+Tab) to the last.
    FocusByTab {
        reverse: bool,
    },
    Blur,
    /// The user pressed something of the host's. While [`BridgeHeader::has_popup`] says so, this
    /// closes a popup.
    PressOutside,
    Resize {
        width: f32,
        height: f32,
    },
    /// Press or focus the control with this [`A11yNode::id`].
    Accessibility {
        action: A11yAction,
        id: u64,
    },
}

impl BloodInput {
    /// The pointer left the surface: Blood's own windows move it here.
    pub const POINTER_AWAY: Self = Self::PointerMove {
        x: -16.0,
        y: -16.0,
        mods: 0,
    };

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
            Self::FocusByTab { reverse } => {
                (HostEventKind::Focus as u32, 0, 1 + i32::from(reverse), 0)
            }
            Self::Blur => (HostEventKind::Blur as u32, 0, 0, 0),
            Self::PressOutside => (HostEventKind::PressOutside as u32, 0, 0, 0),
            Self::Resize { width, height } => (
                HostEventKind::Resize as u32,
                0,
                (width * 16.0).round() as i32,
                (height * 16.0).round() as i32,
            ),
            Self::Accessibility { action, id } => (
                HostEventKind::A11yAction as u32,
                action as u32,
                id as u32 as i32,
                (id >> 32) as u32 as i32,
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
    /// Events lost since the session opened because Blood's outbox was full.
    pub events_dropped: u32,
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
            events_dropped: w[40],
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
    pub const fn is_dark(&self) -> bool {
        (self.flags & FLAG_DARK) != 0
    }

    /// Whether a popup is open that closes when the user presses outside it. Tell it about presses
    /// in the host with [`BloodInput::PressOutside`].
    #[must_use]
    pub const fn has_popup(&self) -> bool {
        (self.flags & FLAG_POPUP) != 0
    }

    /// Whether the last event was a Tab key that went past the last control, or Shift+Tab past the
    /// first. Nothing in Blood has focus anymore; move on to the host's next control.
    #[must_use]
    pub const fn tab_left(&self) -> bool {
        (self.flags & FLAG_TAB_OUT) != 0
    }

    /// Whether the last event was a wheel event that scrolled something in Blood. If not, the
    /// host can scroll its own content.
    #[must_use]
    pub const fn scrolled(&self) -> bool {
        (self.flags & FLAG_SCROLLED) != 0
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

/// Convert encoded sRGB `[0, 1]` to linear sRGB `[0, 1]`.
#[must_use]
pub fn srgb_to_linear_channel(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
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

/// Convert a linear-premultiplied ink authored for Blood's linear GPU blender into
/// an equivalent straight sRGB `[r, g, b, a]` for sRGB-blending Tier 2 hosts
/// (such as GPUI D3D11 / Windows sRGB surfaces).
///
/// Opaque colors (`a >= 0.999`) bypass untouched via [`unpremul_srgb`]. Translucent
/// colors keep their true straight sRGB hue `lin_to_srgb(premul / a)` un-distorted
/// and solve for the scalar sRGB alpha `a_srgb` whose blend over the active theme
/// ground best matches Blood's linear blend — smoothly approaching `a` as
/// `src_srgb -> g_srgb` so ground-colored fades (such as `ScrollShadow`) never hit
/// a divide-by-near-zero singularity or lose fade opacity.
#[must_use]
pub fn linear_premul_to_srgb_blend(rgba: [f32; 4], dark_ground: bool) -> [f32; 4] {
    let a = rgba[3].clamp(0.0, 1.0);
    if a <= 1e-5 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    if a >= 0.999 {
        return unpremul_srgb(rgba);
    }
    let src_lin = [
        (rgba[0] / a).clamp(0.0, 1.0),
        (rgba[1] / a).clamp(0.0, 1.0),
        (rgba[2] / a).clamp(0.0, 1.0),
    ];
    let src_srgb = [
        linear_to_srgb_channel(src_lin[0]),
        linear_to_srgb_channel(src_lin[1]),
        linear_to_srgb_channel(src_lin[2]),
    ];
    let g_lin = if dark_ground { 0.018_f32 } else { 0.960_f32 };
    let g_srgb = linear_to_srgb_channel(g_lin);
    let out_srgb = [
        linear_to_srgb_channel(src_lin[0] * a + g_lin * (1.0 - a)),
        linear_to_srgb_channel(src_lin[1] * a + g_lin * (1.0 - a)),
        linear_to_srgb_channel(src_lin[2] * a + g_lin * (1.0 - a)),
    ];
    let mut dot = 0.0_f32;
    let mut norm2 = 0.0_f32;
    for i in 0..3 {
        let ds = src_srgb[i] - g_srgb;
        let do_ = out_srgb[i] - g_srgb;
        dot += do_ * ds;
        norm2 += ds * ds;
    }
    // By L'Hopital's rule, `(f(g + a*e) - f(g)) / (f(g + e) - f(g)) -> a` as `e -> 0`,
    // so blending smoothly toward `a` when `norm2` is tiny eliminates any singularity
    // without introducing a discontinuity.
    let a_srgb = if norm2 > 1e-6 {
        let matched = (dot / norm2).clamp(0.0, 1.0);
        let weight = norm2 / (norm2 + 1e-5);
        (a * (1.0 - weight) + matched * weight).clamp(0.0, 1.0)
    } else {
        a
    };
    [src_srgb[0], src_srgb[1], src_srgb[2], a_srgb]
}

/// Variant of [`linear_premul_to_srgb_blend`] returning linear RGB channels paired
/// with the sRGB-compensated alpha for hosts that accept linear RGB inputs and
/// encode to sRGB prior to sRGB alpha blending.
#[must_use]
pub fn linear_premul_to_rune_srgb_blend(rgba: [f32; 4], dark_ground: bool) -> [f32; 4] {
    let s = linear_premul_to_srgb_blend(rgba, dark_ground);
    [
        srgb_to_linear_channel(s[0]),
        srgb_to_linear_channel(s[1]),
        srgb_to_linear_channel(s[2]),
        s[3],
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
    pub fn fill_srgb_blended(&self, dark_ground: bool) -> [f32; 4] {
        linear_premul_to_srgb_blend(self.fill_premul, dark_ground)
    }

    #[must_use]
    pub fn border_srgb_blended(&self, dark_ground: bool) -> [f32; 4] {
        linear_premul_to_srgb_blend(self.border_premul, dark_ground)
    }

    #[must_use]
    pub fn fill_rune_blended(&self, dark_ground: bool) -> [f32; 4] {
        linear_premul_to_rune_srgb_blend(self.fill_premul, dark_ground)
    }

    #[must_use]
    pub fn border_rune_blended(&self, dark_ground: bool) -> [f32; 4] {
        linear_premul_to_rune_srgb_blend(self.border_premul, dark_ground)
    }

    /// Subtle elevation shadow alpha matching Blood's theme elevation layers.
    #[must_use]
    pub fn shadow_alpha(&self, dark_ground: bool) -> f32 {
        if self.is_gradient() || self.shadow[0] <= 0.5 {
            return 0.0;
        }
        if dark_ground {
            if self.is_overlay() { 0.0 } else { 0.36 }
        } else if self.is_overlay() || self.shadow[0] > 4.0 {
            0.08
        } else {
            0.04
        }
    }

    #[must_use]
    pub const fn draw_band(&self) -> u8 {
        ((self.flags & QUAD_DRAW_BAND_MASK) >> QUAD_DRAW_BAND_SHIFT) as u8
    }

    /// Resolve effective clip rectangle and corner radii (`frame.clips[flags >> 16]`
    /// under `QUAD_CLIP_INDEX`, falling back to inline `self.clip` with square corners).
    #[must_use]
    pub fn effective_clip_rect(&self, clips: &[ClipRect]) -> Option<ClipRect> {
        if (self.flags & QUAD_CLIP_INDEX) != 0 {
            let slot = (self.flags >> 16) as usize;
            if let Some(&c) = clips.get(slot)
                && c.rect[2] > 0.0
                && c.rect[3] > 0.0
            {
                return Some(c);
            }
        }
        if self.has_clip() {
            Some(ClipRect {
                rect: self.clip,
                radii: [0.0; 4],
            })
        } else {
            None
        }
    }

    /// Resolve effective clip rect (`frame.clips[flags >> 16]` under `QUAD_CLIP_INDEX`,
    /// falling back to inline `self.clip`).
    #[must_use]
    pub fn effective_clip(&self, clips: &[ClipRect]) -> Option<[f32; 4]> {
        self.effective_clip_rect(clips).map(|c| c.rect)
    }

    /// The part of the quad its clip leaves visible, or `None` if that is empty.
    #[must_use]
    pub fn clipped_bounds(&self, clips: &[ClipRect]) -> Option<[f32; 4]> {
        if self.rect[2] <= 0.0 || self.rect[3] <= 0.0 {
            return None;
        }
        match self.effective_clip(clips) {
            Some(clip) => intersect(self.rect, clip),
            None => Some(self.rect),
        }
    }

    #[must_use]
    pub fn is_gradient(&self) -> bool {
        self.kind == QUAD_KIND_GRADIENT
    }

    /// True for pure-black alpha shade ramps (e.g. `ColorArea` vertical shade overlays)
    /// painted atop bright opaque content, where dark-ground alpha compensation would
    /// over-darken the ramp.
    #[must_use]
    pub fn is_pure_black_gradient(&self) -> bool {
        self.is_gradient()
            && self.fill_premul[..3].iter().all(|&c| c <= 1e-5)
            && self.border_premul[..3].iter().all(|&c| c <= 1e-5)
            && (self.fill_premul[3] > 1e-5 || self.border_premul[3] > 1e-5)
    }

    #[must_use]
    pub fn gradient_stops_linear(&self) -> Option<([f32; 4], [f32; 4], bool)> {
        if !self.is_gradient() {
            return None;
        }
        let (start, end) = match_transparent_gradient_stop(
            unpremul_linear(self.fill_premul),
            unpremul_linear(self.border_premul),
        );
        Some((start, end, self.shadow[0] > 0.5))
    }

    #[must_use]
    pub fn gradient_stops_srgb(&self) -> Option<([f32; 4], [f32; 4], bool)> {
        if !self.is_gradient() {
            return None;
        }
        let (start, end) = match_transparent_gradient_stop(
            unpremul_srgb(self.fill_premul),
            unpremul_srgb(self.border_premul),
        );
        Some((start, end, self.shadow[0] > 0.5))
    }

    #[must_use]
    pub fn gradient_stops_srgb_blended(
        &self,
        dark_ground: bool,
    ) -> Option<([f32; 4], [f32; 4], bool)> {
        if !self.is_gradient() {
            return None;
        }
        let eff_dark = dark_ground && !self.is_pure_black_gradient();
        let (start, end) = match_transparent_gradient_stop(
            linear_premul_to_srgb_blend(self.fill_premul, eff_dark),
            linear_premul_to_srgb_blend(self.border_premul, eff_dark),
        );
        Some((start, end, self.shadow[0] > 0.5))
    }

    #[must_use]
    pub fn gradient_stops_rune_blended(
        &self,
        dark_ground: bool,
    ) -> Option<([f32; 4], [f32; 4], bool)> {
        if !self.is_gradient() {
            return None;
        }
        let eff_dark = dark_ground && !self.is_pure_black_gradient();
        let (start, end) = match_transparent_gradient_stop(
            linear_premul_to_rune_srgb_blend(self.fill_premul, eff_dark),
            linear_premul_to_rune_srgb_blend(self.border_premul, eff_dark),
        );
        Some((start, end, self.shadow[0] > 0.5))
    }
}

/// Preserve the visible endpoint's RGB hue on a fully transparent gradient stop so
/// straight-alpha / HSLA host gradient interpolators match premultiplied fades cleanly
/// without mid-ramp darkening (e.g. `ScrollShadow` transparent-to-white fades).
fn match_transparent_gradient_stop(mut a: [f32; 4], mut b: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    if a[3] <= 1e-4 && b[3] > 1e-4 {
        a[0] = b[0];
        a[1] = b[1];
        a[2] = b[2];
    } else if b[3] <= 1e-4 && a[3] > 1e-4 {
        b[0] = a[0];
        b[1] = a[1];
        b[2] = a[2];
    }
    (a, b)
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
    pub const fn draw_band(&self) -> u8 {
        ((self.flags & QUAD_DRAW_BAND_MASK) >> QUAD_DRAW_BAND_SHIFT) as u8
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
    pub const fn is_round_cap(&self) -> bool {
        (self.flags & STROKE_CAP_ROUND) != 0
    }

    #[must_use]
    pub const fn draw_band(&self) -> u8 {
        ((self.flags & QUAD_DRAW_BAND_MASK) >> QUAD_DRAW_BAND_SHIFT) as u8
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

    #[must_use]
    pub fn color_srgb_blended(&self, dark_ground: bool) -> [f32; 4] {
        linear_premul_to_srgb_blend(self.ink_premul, dark_ground)
    }

    #[must_use]
    pub fn color_rune_blended(&self, dark_ground: bool) -> [f32; 4] {
        linear_premul_to_rune_srgb_blend(self.ink_premul, dark_ground)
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
    pub draw_band: u8,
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
    pub const fn draw_band(&self) -> u8 {
        self.draw_band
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

/// One node of Blood's accessibility tree: a control, text, or a container. Parents come before
/// their children, and `rect` is relative to the surface.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct A11yNode {
    pub rect: [f32; 4],
    pub label_at: u32,
    pub label_len: u32,
    pub value_at: u32,
    pub value_len: u32,
    pub role: u32,
    pub flags: u32,
    /// Stable across frames. Equals [`BridgeHeader::focus_id`] while the control has focus.
    pub id: u64,
    /// Id of the enclosing node, or 0.
    pub parent: u64,
    /// 1-based position among `set_size` siblings, or 0.
    pub pos_in_set: u32,
    pub set_size: u32,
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
    pub const fn is_selected(&self) -> bool {
        (self.flags & A11Y_SELECTED) != 0
    }

    #[must_use]
    pub const fn is_selectable(&self) -> bool {
        (self.flags & A11Y_SELECTABLE) != 0
    }

    /// Whether it is on, for what can be: a switch, a radio button, and anything checked.
    #[must_use]
    pub const fn checked(&self) -> Option<bool> {
        let can_be = matches!(self.kind(), A11yRole::Switch | A11yRole::RadioButton);
        if can_be || self.is_checked() {
            Some(self.is_checked())
        } else {
            None
        }
    }

    /// Whether it is selected, for what can be.
    #[must_use]
    pub const fn selected(&self) -> Option<bool> {
        if self.is_selectable() || self.is_selected() {
            Some(self.is_selected())
        } else {
            None
        }
    }

    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        (self.flags & A11Y_READ_ONLY) != 0
    }

    /// Whether [`A11yAction::Press`] does something.
    #[must_use]
    pub const fn is_clickable(&self) -> bool {
        (self.flags & A11Y_CLICKABLE) != 0 && !self.is_disabled()
    }

    #[must_use]
    pub const fn kind(&self) -> A11yRole {
        A11yRole::from_wire(self.role)
    }

    /// Whether assistive technology can learn anything from this node.
    #[must_use]
    pub const fn is_meaningful(&self) -> bool {
        let named = self.label_len > 0 || self.value_len > 0;
        match self.kind() {
            A11yRole::Embed => false,
            A11yRole::Group | A11yRole::Label => named,
            _ => true,
        }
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
        intersect(self.rect, self.clip)
    }
}

/// The part of `rect` inside `clip`, both as `[x, y, width, height]`.
fn intersect(rect: [f32; 4], clip: [f32; 4]) -> Option<[f32; 4]> {
    let x0 = rect[0].max(clip[0]);
    let y0 = rect[1].max(clip[1]);
    let x1 = (rect[0] + rect[2]).min(clip[0] + clip[2]);
    let y1 = (rect[1] + rect[3]).min(clip[1] + clip[3]);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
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
    /// Text of the focused single-line field, without an unfinished composition. `None` when no
    /// field has focus or Blood does not report its text, as for multi-line editors.
    #[must_use]
    pub fn focused_text(&self) -> Option<&str> {
        let hdr = &self.header;
        if hdr.flags & FLAG_HAS_FOCUS_VALUE != 0 {
            let start = hdr.focus_value_at as usize;
            let end = start.checked_add(hdr.focus_value_len as usize)?;
            return self.text.get(start..end);
        }
        let is_field = |n: &&A11yNode| n.id == hdr.focus_id && n.kind() == A11yRole::TextField;
        self.a11y
            .iter()
            .find(is_field)
            .map(|n| n.value(&self.names))
    }

    /// Whether the point lies on a popup. It can lie outside the surface.
    #[must_use]
    pub fn popup_at(&self, x: f32, y: f32) -> bool {
        let hit =
            |[left, top, w, h]: [f32; 4]| x >= left && x < left + w && y >= top && y < top + h;
        let mut quads = self.quads.iter().filter(|q| q.is_overlay());
        let mut slots = self.slots.iter().filter(|s| s.is_overlay());
        quads.any(|q| q.clipped_bounds(&self.clips).is_some_and(hit))
            || slots.any(|s| s.clipped_bounds().is_some_and(hit))
    }

    /// Whether a press at the point, in the host's own content, closes an open popup.
    #[must_use]
    pub fn press_closes_popup(&self, x: f32, y: f32) -> bool {
        self.header.has_popup() && !self.popup_at(x, y)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_premul_to_srgb_blend_inverts_linear_scrim_for_srgb_hosts() {
        // Opaque color stays identical to unpremul_srgb.
        let opaque = [0.25, 0.05, 0.12, 1.0];
        assert_eq!(
            linear_premul_to_srgb_blend(opaque, false),
            unpremul_srgb(opaque)
        );

        // Modal black scrim authored with linear alpha = 0.78 (matching sRGB 50% over white).
        let scrim = linear_premul_to_srgb_blend([0.0, 0.0, 0.0, 0.78], false);
        assert!(
            scrim[3] > 0.45 && scrim[3] < 0.56,
            "expected ~0.50 sRGB scrim alpha, got {}",
            scrim[3]
        );

        // Rune linear RGB + sRGB-compensated alpha keeps matching alpha.
        let rune_scrim = linear_premul_to_rune_srgb_blend([0.0, 0.0, 0.0, 0.78], false);
        assert!((rune_scrim[3] - scrim[3]).abs() < 1e-5);
    }

    #[test]
    fn scroll_shadow_ground_fade_preserves_neutral_chroma_and_opacity() {
        // Light theme background (`[0.927, 0.921, 0.909]` linear) faded across
        // ScrollShadow stops `a = 0.0, 0.56, 0.89, 1.0`.
        let bg = [0.927_f32, 0.921_f32, 0.909_f32];
        let expected_srgb = [
            linear_to_srgb_channel(bg[0]),
            linear_to_srgb_channel(bg[1]),
            linear_to_srgb_channel(bg[2]),
        ];

        let zero = linear_premul_to_srgb_blend([0.0, 0.0, 0.0, 0.0], false);
        assert_eq!(zero, [0.0, 0.0, 0.0, 0.0]);

        for a in [0.56_f32, 0.89_f32, 1.0_f32] {
            let premul = [bg[0] * a, bg[1] * a, bg[2] * a, a];
            let out = linear_premul_to_srgb_blend(premul, false);
            for ch in 0..3 {
                assert!(
                    (out[ch] - expected_srgb[ch]).abs() < 1e-4,
                    "expected neutral sRGB channel {ch}={} at a={a}, got {}",
                    expected_srgb[ch],
                    out[ch]
                );
            }
            assert!(
                (out[3] - a).abs() < 0.03,
                "expected fade alpha near {a}, got {}",
                out[3]
            );
            let chroma_spread = out[0].max(out[1]).max(out[2]) - out[0].min(out[1]).min(out[2]);
            assert!(
                chroma_spread < 0.02,
                "expected neutral off-white (no brown tint), spread={chroma_spread} out={out:?}"
            );
        }

        // Exact ground-luminance match (`src_lin == g_lin = 0.960`) must not collapse to zero alpha.
        let exact_ground =
            linear_premul_to_srgb_blend([0.960 * 0.65, 0.960 * 0.65, 0.960 * 0.65, 0.65], false);
        assert!((exact_ground[3] - 0.65).abs() < 1e-3);
        assert!(exact_ground[0] > 0.95 && exact_ground[2] > 0.95);
    }

    #[test]
    fn match_transparent_gradient_stop_preserves_visible_endpoint_rgb() {
        let off_white = [0.967, 0.964, 0.958, 0.56];
        let (a, b) = match_transparent_gradient_stop([0.0, 0.0, 0.0, 0.0], off_white);
        assert_eq!(a, [0.967, 0.964, 0.958, 0.0]);
        assert_eq!(b, off_white);

        let (a2, b2) = match_transparent_gradient_stop(off_white, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(a2, off_white);
        assert_eq!(b2, [0.967, 0.964, 0.958, 0.0]);

        let other = [0.967, 0.964, 0.958, 0.89];
        assert_eq!(
            match_transparent_gradient_stop(off_white, other),
            (off_white, other)
        );
    }

    #[test]
    fn quad_effective_clip_rect_preserves_indexed_radii() {
        let clips = [ClipRect {
            rect: [10.0, 20.0, 200.0, 20.0],
            radii: [9.5, 9.5, 9.5, 9.5],
        }];
        let q = Quad {
            rect: [10.0, 20.0, 40.0, 20.0],
            clip: [0.0; 4],
            radii: [0.0; 4],
            border_w: 0.0,
            fill_premul: [1.0, 0.0, 0.0, 1.0],
            border_premul: [0.0; 4],
            shadow: [0.0; 2],
            flags: QUAD_CLIP_INDEX,
            kind: QUAD_KIND_RECT,
        };
        assert_eq!(q.effective_clip_rect(&clips), Some(clips[0]));
        assert_eq!(q.effective_clip(&clips), Some(clips[0].rect));
    }

    #[test]
    fn stroke_cap_and_draw_band_bits_decode_cleanly() {
        let butt = Stroke {
            ctrl: [0.0; 4],
            end_w: [10.0, 0.0, 4.0],
            ink_premul: [1.0, 0.0, 0.0, 1.0],
            kind: STROKE_ARC,
            clip_ix: u32::MAX,
            flags: 2 << QUAD_DRAW_BAND_SHIFT,
        };
        assert!(!butt.is_round_cap());
        assert_eq!(butt.draw_band(), 2);

        let round = Stroke {
            flags: STROKE_CAP_ROUND | (3 << QUAD_DRAW_BAND_SHIFT),
            ..butt
        };
        assert!(round.is_round_cap());
        assert_eq!(round.draw_band(), 3);
    }

    #[test]
    fn dark_pure_black_gradient_matches_light_without_regressing_shadows_or_scrims() {
        // ColorArea vertical black shade overlay: pure RGB=0 with alpha ramp painted over
        // bright HSV saturation plane must match Light behavior in Dark mode.
        let shade = Quad {
            rect: [400.0, 500.0, 200.0, 200.0],
            clip: [0.0; 4],
            radii: [0.0; 4],
            border_w: 0.0,
            fill_premul: [0.0, 0.0, 0.0, 0.2],
            border_premul: [0.0, 0.0, 0.0, 0.8],
            shadow: [1.0, 0.0],
            flags: 0,
            kind: QUAD_KIND_GRADIENT,
        };
        assert!(shade.is_pure_black_gradient());
        assert_eq!(
            shade.gradient_stops_srgb_blended(true),
            shade.gradient_stops_srgb_blended(false)
        );
        assert_eq!(
            shade.gradient_stops_rune_blended(true),
            shade.gradient_stops_rune_blended(false)
        );
        // Verify mid-stop isn't over-darkened toward dark_ground alpha.
        let (start, end, vertical) = shade.gradient_stops_srgb_blended(true).unwrap();
        assert!(vertical);
        assert!(
            start[3] < 0.20,
            "expected light-ground compensated top alpha, got {}",
            start[3]
        );
        assert!(
            end[3] < 0.65,
            "expected light-ground compensated bottom alpha, got {}",
            end[3]
        );

        // Dark ScrollShadow uses non-zero Obsidian background RGB (~0.018 linear), so it keeps
        // dark_ground = true.
        let bg = [0.018_f32, 0.018_f32, 0.020_f32];
        let a = 0.56_f32;
        let dark_scroll = Quad {
            fill_premul: [0.0; 4],
            border_premul: [bg[0] * a, bg[1] * a, bg[2] * a, a],
            ..shade
        };
        assert!(!dark_scroll.is_pure_black_gradient());
        let expected_dark_stop = linear_premul_to_srgb_blend(dark_scroll.border_premul, true);
        let (_, ds_end, _) = dark_scroll.gradient_stops_srgb_blended(true).unwrap();
        assert_eq!(ds_end, expected_dark_stop);
        assert_ne!(
            dark_scroll.gradient_stops_srgb_blended(true),
            dark_scroll.gradient_stops_srgb_blended(false)
        );

        // Dark modal scrim is QUAD_KIND_RECT, never classified as a gradient.
        let scrim = Quad {
            fill_premul: [0.0, 0.0, 0.0, 0.78],
            border_premul: [0.0; 4],
            shadow: [0.0; 2],
            kind: QUAD_KIND_RECT,
            ..shade
        };
        assert!(!scrim.is_pure_black_gradient());
        assert_ne!(
            scrim.fill_srgb_blended(true),
            scrim.fill_srgb_blended(false)
        );
    }

    #[test]
    fn wheel_mod_packing_matches_blood_0_0_28_bit_layout() {
        assert_eq!(keys::WHEEL_PHASE_MASK, 0x0007_0000);
        assert_eq!(keys::WHEEL_MOMENTUM_MASK, 0x0038_0000);
        assert_eq!(keys::WHEEL_PRECISE, 1 << 22);
        assert_eq!(keys::WHEEL_NOTCH, 1 << 23);
        assert_eq!(keys::WHEEL_PAGE, 1 << 24);

        let packed = keys::pack_wheel_mods(
            keys::MOD_SHIFT | keys::MOD_CTRL | 0xFFFF_0000,
            keys::WHEEL_PHASE_BEGAN,
            keys::WHEEL_PHASE_CANCELLED,
            true,
            false,
            true,
        );
        assert_eq!(packed & 0xFFFF, keys::MOD_SHIFT | keys::MOD_CTRL);
        assert_eq!(
            (packed & keys::WHEEL_PHASE_MASK) >> keys::WHEEL_PHASE_SHIFT,
            keys::WHEEL_PHASE_BEGAN
        );
        assert_eq!(
            (packed & keys::WHEEL_MOMENTUM_MASK) >> keys::WHEEL_MOMENTUM_SHIFT,
            keys::WHEEL_PHASE_CANCELLED
        );
        assert_ne!(packed & keys::WHEEL_PRECISE, 0);
        assert_eq!(packed & keys::WHEEL_NOTCH, 0);
        assert_ne!(packed & keys::WHEEL_PAGE, 0);

        assert_eq!(
            keys::pack_wheel_mods(0, 0, 0, false, true, false),
            keys::WHEEL_NOTCH
        );
    }
}
