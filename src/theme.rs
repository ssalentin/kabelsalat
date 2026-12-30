//! Hurricane design language (docs/design-reference-analysis.md) — editorial,
//! flat, hairline-structured. **All-dark chrome** (user pivot 2026-11-15):
//! the whole app lives on warm near-black surfaces; the rack is a slightly
//! lighter hero panel. One tomato accent for CTA/selection only.
//!
//! Central palette + painter helpers. Everything here is paint-only: no audio
//! state, no locks, no I/O on the frame path (font files are read once at
//! startup). Flat fills, 1px hairlines, one tomato accent — no gradients, no
//! glass, no glows. The only shadow is a soft ink one under floating sheets.
//!
//! Semantics: audio = cream (round terminals) · MIDI = blue (square) ·
//! selection/CTA = tomato · active/playing = teal · clip/danger = red.
//! Cable jackets: six-color CABLE_PALETTE (shape separates audio/MIDI).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{
    self, Color32, FontFamily, FontId, Pos2, Rect, Stroke, Vec2,
};

// ---------------------------------------------------------------------------
// Palette — Hurricane structure, all-dark surfaces (user pivot 2026-11-15).
// The legacy chrome names (PAPER/INK/…) are kept so call sites stay stable;
// their VALUES are now the dark side. Rack tokens (DARK_PANEL/CREAM/…) are
// unchanged — the rack reads one surface step above the window base.
// ---------------------------------------------------------------------------

// Chrome surfaces & text (dark side).
pub const PAPER: Color32 = Color32::from_rgb(0x15, 0x14, 0x12); // window base / panels (warm near-black)
pub const PAPER_SINK: Color32 = Color32::from_rgb(0x10, 0x0F, 0x0E); // recessed fields, chips
pub const INK: Color32 = Color32::from_rgb(0xEF, 0xEE, 0xE9); // primary text (= CREAM)
pub const INK_2: Color32 = Color32::from_rgb(0xB4, 0xB4, 0xB0); // secondary text (= CREAM_MID)
pub const HAIRLINE: Color32 = Color32::from_rgb(0x3A, 0x38, 0x35); // 1px rules on dark chrome
pub const MUTED: Color32 = Color32::from_rgb(0x9E, 0x99, 0x93); // small metadata on warm surfaces
pub const CONTROL_EDGE: Color32 = Color32::from_rgb(0x84, 0x80, 0x7B); // meaningful edges and slider rails
pub const KEY_IVORY: Color32 = Color32::from_rgb(0xEA, 0xEA, 0xE6);
pub const KEY_INK: Color32 = Color32::from_rgb(0x37, 0x34, 0x30);

// The inverted hero panel (dark side).
pub const DARK_PANEL: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1C); // rack chassis, help card
pub const DARK_PANEL_HI: Color32 = Color32::from_rgb(0x23, 0x21, 0x20); // plates, plugs
pub const RAIL_SLOT: Color32 = Color32::from_rgb(0x14, 0x13, 0x12); // rail channel, one step below the chassis
pub const RAIL_EDGE: Color32 = Color32::from_rgb(0x2E, 0x2C, 0x2A); // 1px edge of the rail channel
// Stepped Hurricane hardware & console tonal hierarchy (Stage 3 craft).
pub const RACK_BAY: Color32 = Color32::from_rgb(0x14, 0x13, 0x12); // recessed rack bay behind units
pub const UNIT_FACE: Color32 = Color32::from_rgb(0x1F, 0x1E, 0x1C); // active unit faceplate
pub const UNIT_FACE_HOVER: Color32 = Color32::from_rgb(0x25, 0x24, 0x21); // hovered faceplate
pub const UNIT_TOP_EDGE: Color32 = Color32::from_rgb(0x2F, 0x2D, 0x2A); // 1px top bezel highlight
pub const KNOB_WELL: Color32 = Color32::from_rgb(0x14, 0x13, 0x12); // recessed knob/jack/meter trough
pub const KNOB_CAP: Color32 = Color32::from_rgb(0x26, 0x24, 0x22); // raised machined knob cap
pub const KNOB_RIM: Color32 = Color32::from_rgb(0x3E, 0x3B, 0x37); // subtle metallic bushing/rim
pub const CAT_INSTRUMENT: Color32 = Color32::from_rgb(0xD8, 0xB5, 0x89); // warm brass instrument spine
pub const CAT_FX: Color32 = Color32::from_rgb(0xA6, 0x9F, 0x95); // matte pewter FX spine
pub const STRIP_BG: Color32 = Color32::from_rgb(0x1A, 0x19, 0x17); // mixer source strip bay
pub const STRIP_BUS_BG: Color32 = Color32::from_rgb(0x1D, 0x1B, 0x19); // mixer rig-bus bay
pub const STRIP_MASTER_BG: Color32 = Color32::from_rgb(0x22, 0x20, 0x1D); // mixer master strip bay
pub const SCRIM: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1C); // help backdrop (α 0.62)
pub const CREAM: Color32 = Color32::from_rgb(0xEF, 0xEE, 0xE9); // primary text on dark
pub const CREAM_META: Color32 = Color32::from_rgb(0xCC, 0xCB, 0xC6); // secondary metadata on dark (11.5:1 on PAPER, dimmer than CREAM)
pub const CREAM_MID: Color32 = Color32::from_rgb(0xB4, 0xB4, 0xB0); // rack micro-labels (crisp on near-black)
/// Engaged chip fill: a slightly warmed cream so ON chips read as part of the
/// dark language, not OS-white (DARK_PANEL text on it ≈ 13:1).
pub const CHIP_ON: Color32 = Color32::from_rgb(0xE6, 0xE4, 0xDC);
pub const CREAM_DIM: Color32 = Color32::from_rgb(0x99, 0x99, 0x96); // secondary text on dark
pub const HAIRLINE_DARK: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x8C); // 1px rules on dark
pub const METER_TRACK: Color32 = Color32::from_rgb(0x35, 0x35, 0x35); // unlit meter segments

// The one hot accent + its text-safe variants (§5 contrast table).
pub const ACCENT: Color32 = Color32::from_rgb(0xEF, 0x48, 0x25); // graphics / fills / large text
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(0xC0, 0x39, 0x1B); // small filled buttons, warn text on paper
pub const ACCENT_BRIGHT: Color32 = Color32::from_rgb(0xFF, 0x66, 0x40); // small orange text on dark
pub const ON_ACCENT: Color32 = Color32::from_rgb(0xFF, 0xFB, 0xFA); // text/glyphs on accent fills

// Semantic expansion, sampled from the reference imagery (§3).
pub const AUDIO_CREAM: Color32 = Color32::from_rgb(0xEF, 0xEE, 0xE9); // audio cables/jacks
pub const MIDI_BLUE: Color32 = Color32::from_rgb(0x5B, 0x8F, 0xD0); // MIDI on dark
pub const MIDI_BLUE_DEEP: Color32 = Color32::from_rgb(0x1C, 0x5A, 0x8B); // MIDI on paper / links
pub const LIVE_TEAL: Color32 = Color32::from_rgb(0x2E, 0x9E, 0x9B); // active / playing on dark
pub const LIVE_TEAL_DEEP: Color32 = Color32::from_rgb(0x1F, 0x7A, 0x70); // active text on paper
/// Semantic agent highlight (consistent across rack, cables, matrix, and assistant).
pub const AGENT_COLOR: Color32 = LIVE_TEAL;

/// Instrument geometry in the order of the CLAP model-display ink indices:
/// mesh, rim, air, motion, strike, return and focus.
pub const MODEL_INK: [Color32; 7] = [
    Color32::from_rgb(0x5F, 0x8F, 0xA2),
    Color32::from_rgb(0xB0, 0xD5, 0xE0),
    Color32::from_rgb(0x48, 0xE6, 0xC7),
    Color32::from_rgb(0x69, 0xB3, 0xFF),
    Color32::from_rgb(0xFF, 0xB8, 0x60),
    Color32::from_rgb(0xE9, 0x8B, 0xC3),
    Color32::from_rgb(0xE3, 0xF8, 0xFF),
];
pub const AGENT_TEXT: Color32 = Color32::from_rgb(0x72, 0xBA, 0xB5); // legible agent teal text on dark
pub const AGENT_COLOR_TEXT: Color32 = DARK_PANEL;
pub const CLIP_RED: Color32 = Color32::from_rgb(0xD9, 0x25, 0x1C); // clip graphics
/// Organ drawbar caps: the sub-octave bars (16', 5⅓') are brown on a tonewheel organ.
pub const DRAWBAR_BROWN: Color32 = Color32::from_rgb(0x7A, 0x4E, 0x2E);
pub const CLIP_TEXT: Color32 = Color32::from_rgb(0xB9, 0x1C, 0x14); // danger text on paper
pub const CLIP_BRIGHT: Color32 = Color32::from_rgb(0xFB, 0x66, 0x5D); // danger text on dark
pub const DANGER_BG: Color32 = Color32::from_rgb(0x2B, 0x18, 0x17); // outlined danger button fill

// Cable-salad palette (user request 2026-11-15): harmonious jacket colors for
// the back panel, split by family so the audio≠MIDI hue semantics survive:
// audio = warm/neutral jackets, MIDI = cool jackets. Terminal shape (round vs
// square) remains the primary separator; selection is the one tomato swap.
// All ≥ 5:1 on the near-black hero. CABLE_CYAN is deliberately cooler than
// LIVE_TEAL so a jacket never reads as "active/playing".
pub const CABLE_AMBER: Color32 = Color32::from_rgb(0xE2, 0xA6, 0x4E);
pub const CABLE_ROSE: Color32 = Color32::from_rgb(0xD9, 0x8B, 0xA0);
/// Warm sand (replaced a sage green: audio jackets stay warm/neutral, rule 3).
pub const CABLE_SAND: Color32 = Color32::from_rgb(0xCF, 0xB8, 0x96);
pub const CABLE_CYAN: Color32 = Color32::from_rgb(0x4F, 0xB0, 0xC6);
pub const CABLE_VIOLET: Color32 = Color32::from_rgb(0x9C, 0x8F, 0xD0);
pub const CABLE_AUDIO_PALETTE: [Color32; 4] = [AUDIO_CREAM, CABLE_AMBER, CABLE_ROSE, CABLE_SAND];
pub const CABLE_MIDI_PALETTE: [Color32; 3] = [MIDI_BLUE, CABLE_CYAN, CABLE_VIOLET];

// ---------------------------------------------------------------------------
// Color helpers (no allocation)
// ---------------------------------------------------------------------------

#[inline]
pub fn alpha(c: Color32, a: f32) -> Color32 {
    let [r, g, b, _] = c.to_array();
    Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0) as u8)
}

#[inline]
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, _] = a.to_array();
    let [br, bg, bb, _] = b.to_array();
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(l(ar, br), l(ag, bg), l(ab, bb))
}

#[cfg(test)]
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let lum = |c: Color32| {
        let ch = |u: u8| {
            let s = u as f32 / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    };
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

// ---------------------------------------------------------------------------
// Depth & atmosphere — flat fills, hairlines, one soft shadow (§2.4 / §4.1)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Brand mark — crossed patch cables (logo redesign 2026-11-15)
// ---------------------------------------------------------------------------
//
// One geometry, two renderers: `crossed_wires` (egui painter) and
// assets/logo.svg. Every proportion below is in units of `h` = half the CABLE
// box (cable endpoints sit at center ± (h, h)); the plugs extend outward
// beyond it along the 45° diagonals. SVG mapping: 512×512 tile, glyph box
// 392 (60 px padding each side) → h = 196 / MARK_EXT_FULL ≈ 120.8, so e.g.
// the over-cable is `M 135.2 135.2 C 231.8 328.5, 280.2 183.5, 376.8 376.8`.
// `mark_geometry_matches_logo_svg` (tests below) pins the two together.

/// Inner Bézier control offsets (x, y)·h — the S-curved sag. Both cables
/// pass exactly through the center at t = 0.5.
const MARK_CTRL: (f32, f32) = (0.2, 0.6);
const MARK_CABLE_W: f32 = 0.20;
/// Strain-relief boot: length along the plug axis, width.
const MARK_BOOT_LEN: f32 = 0.20;
const MARK_BOOT_W: f32 = 0.28;
/// Plug housing (dark rounded rect): length along the axis, width.
const MARK_HOUS_LEN: f32 = 0.34;
const MARK_HOUS_W: f32 = 0.34;
/// Tip ring + jack socket, centered MARK_TIP_D out along the diagonal.
const MARK_TIP_D: f32 = 0.64;
const MARK_TIP_R: f32 = 0.085;
const MARK_TIP_STROKE: f32 = 0.045;
const MARK_SOCK_HALF: f32 = 0.17;
const MARK_SOCK_RAD: f32 = 0.05;
/// Weave gap on each side of the over-cable, over t ∈ MARK_GAP_T.
const MARK_GAP: f32 = 0.07;
const MARK_GAP_T: std::ops::Range<f32> = 0.28..0.72;
/// Flat sheen line: width and offset toward the top edge, × cable width.
const MARK_SHEEN_W: f32 = 0.25;
const MARK_SHEEN_OFF: f32 = 0.19;
const MARK_PULSE_R: f32 = 0.12;
const MARK_RING_R: f32 = 0.24;
/// Below this glyph size the mark drops its fine detail (see crossed_wires).
const MARK_DETAIL_MIN: f32 = 32.0;
const MARK_SOCKET: Color32 = PAPER_SINK;

const DIAG: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// Glyph half-extent in h: cable box + plug run out to the socket's edge.
const MARK_EXT_FULL: f32 = 1.0 + MARK_TIP_D * DIAG + MARK_SOCK_HALF;
/// Small mode is the bare woven X: the cable ends (plus half a stroke)
/// bound the glyph.
const MARK_EXT_SMALL: f32 = 1.0 + MARK_CABLE_W * 0.5;

/// Pure geometry of the mark (shared by the painter and the SVG parity test).
struct MarkGeometry {
    h: f32,
    /// Tomato, top-left → bottom-right.
    over: [Pos2; 4],
    /// MIDI blue, bottom-left → top-right (left → right, like `over`, so
    /// the top-edge normal of both is (dy, −dx)).
    under: [Pos2; 4],
}

fn mark_geometry(center: Pos2, size: f32, detailed: bool) -> MarkGeometry {
    let ext = if detailed { MARK_EXT_FULL } else { MARK_EXT_SMALL };
    let h = size * 0.5 / ext;
    let (cx, cy) = MARK_CTRL;
    let at = |x: f32, y: f32| center + Vec2::new(x * h, y * h);
    MarkGeometry {
        h,
        over: [at(-1.0, -1.0), at(-cx, cy), at(cx, -cy), at(1.0, 1.0)],
        under: [at(-1.0, 1.0), at(-cx, -cy), at(cx, cy), at(1.0, -1.0)],
    }
}

/// Tiller–Hanson offset of a cubic: shift each control-polygon leg by `d`
/// along its (dy, −dx) normal and re-intersect. Good for the mark's gentle S.
fn offset_cubic(p: [Pos2; 4], d: f32) -> [Pos2; 4] {
    let leg = |a: Pos2, b: Pos2| {
        let t = (b - a).normalized();
        let n = Vec2::new(t.y, -t.x) * d;
        (a + n, b + n)
    };
    let l = [leg(p[0], p[1]), leg(p[1], p[2]), leg(p[2], p[3])];
    let meet = |(a, b): (Pos2, Pos2), (c, e): (Pos2, Pos2)| {
        let (r, s) = (b - a, e - c);
        let den = r.x * s.y - r.y * s.x;
        if den.abs() < 1e-6 { return b; }
        a + r * (((c - a).x * s.y - (c - a).y * s.x) / den)
    };
    [l[0].0, meet(l[0], l[1]), meet(l[1], l[2]), l[2].1]
}

/// Color treatment of [`crossed_wires`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MarkStyle {
    /// Full brand colors: tomato over MIDI blue, cream pulse (logo, icon,
    /// help card).
    Brand,
    /// Understated chrome treatment (masthead): cream over dim cream, the
    /// only color a tiny tomato pulse.
    Mono,
}

/// The brand mark (logo redesign 2026-11-15): two patch cables in a real
/// weave — over-cable on top of the under-cable with a `bg`-colored gap cut
/// where they cross — and a signal pulse at the crossing.
///
/// `size` is the whole glyph's square bounding box; `bg` is the surface under
/// the mark so the weave gap matches it.
///
/// Scale discipline: at `size >= MARK_DETAIL_MIN` (32 px) the craft is drawn
/// — each end a patch plug (jacket-colored two-step boot, dark housing with
/// hairline, cream tip ring in a jack socket), a flat sheen line per jacket,
/// one hairline pulse ring. Below that the mark is the bare woven X + pulse
/// (hardware would be sub-pixel mush): the cable box fills the freed space,
/// and stroke/gap widths get pixel floors so the weave still reads at 16 px.
pub fn crossed_wires(painter: &egui::Painter, center: Pos2, size: f32, bg: Color32, style: MarkStyle) {
    use egui::epaint::CubicBezierShape;
    let detailed = size >= MARK_DETAIL_MIN;
    let g = mark_geometry(center, size, detailed);
    let h = g.h;
    let hair = 1.0;
    let (over_c, under_c, pulse_c) = match style {
        MarkStyle::Brand => (ACCENT, MIDI_BLUE, ON_ACCENT),
        MarkStyle::Mono => (INK, CREAM_DIM, ACCENT),
    };
    let w = (MARK_CABLE_W * h).max(1.5);
    let gap = (MARK_GAP * h).max(if detailed { 0.0 } else { 1.0 });
    let bez = |p: [Pos2; 4], width: f32, col: Color32| {
        egui::Shape::CubicBezier(CubicBezierShape::from_points_stroke(
            p, false, Color32::TRANSPARENT, Stroke::new(width, col),
        ))
    };
    let sheen = |p: [Pos2; 4], jacket: Color32| {
        bez(offset_cubic(p, MARK_SHEEN_OFF * w), MARK_SHEEN_W * w, mix(jacket, CREAM, 0.35))
    };

    // Under-cable, then the weave gap (a bg stroke hugging the over-cable
    // through the crossing), then the over-cable on top.
    painter.add(bez(g.under, w, under_c));
    if detailed { painter.add(sheen(g.under, under_c)); }
    let over = CubicBezierShape::from_points_stroke(g.over, false, Color32::TRANSPARENT, Stroke::new(w + 2.0 * gap, bg));
    painter.add(egui::Shape::CubicBezier(over.split_range(MARK_GAP_T)));
    painter.add(bez(g.over, w, over_c));
    if detailed { painter.add(sheen(g.over, over_c)); }

    if detailed {
        for (end, jacket) in [(g.under[0], under_c), (g.under[3], under_c), (g.over[0], over_c), (g.over[3], over_c)] {
            mark_plug(painter, center, end, h, jacket, hair);
        }
        // One flat hairline ring around the pulse — no glow.
        painter.circle_stroke(center, MARK_RING_R * h, Stroke::new(hair, alpha(pulse_c, 0.35)));
    }
    painter.circle_filled(center, (MARK_PULSE_R * h).max(1.5), pulse_c);
}

/// One patch plug at cable end `end`, pointing outward along the diagonal:
/// jack socket, rounded housing, two-step boot, cream tip ring.
fn mark_plug(painter: &egui::Painter, center: Pos2, end: Pos2, h: f32, jacket: Color32, hair: f32) {
    let u = Vec2::new((end.x - center.x).signum(), (end.y - center.y).signum()) * DIAG;
    let n = Vec2::new(-u.y, u.x);
    let at = |d: f32| end + u * (d * h);
    let tip = at(MARK_TIP_D);
    let sock = Rect::from_center_size(tip, Vec2::splat(2.0 * MARK_SOCK_HALF * h));
    painter.rect_filled(sock, MARK_SOCK_RAD * h, MARK_SOCKET);
    painter.rect_stroke(sock, MARK_SOCK_RAD * h, Stroke::new(hair, HAIRLINE_DARK), egui::StrokeKind::Middle);
    // Housing: rotated rounded rect, corner radius 22% of its width.
    let hw = MARK_HOUS_W * h;
    let mid = at(MARK_BOOT_LEN + MARK_HOUS_LEN * 0.5);
    let (ax, ay) = (u * (MARK_HOUS_LEN * h * 0.5), n * (hw * 0.5));
    let rad = hw * 0.22;
    let mut pts = Vec::with_capacity(16);
    for (sx, sy) in [(1.0f32, 1.0f32), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
        let corner = mid + ax * sx + ay * sy;
        let c = corner - u * (rad * sx) - n * (rad * sy); // arc center
        let a0 = (corner - c).angle() - std::f32::consts::FRAC_PI_4;
        for k in 0..4 {
            pts.push(c + Vec2::angled(a0 + std::f32::consts::FRAC_PI_2 * k as f32 / 3.0) * rad);
        }
    }
    painter.add(egui::Shape::convex_polygon(pts, DARK_PANEL_HI, Stroke::new(hair, HAIRLINE_DARK)));
    // Boot: straight along the plug axis, two-step strain relief; the round
    // inner cap hides the cable's entry angle.
    let bw = MARK_BOOT_W * h;
    painter.line_segment([at(0.0), at(MARK_BOOT_LEN * 0.5)], Stroke::new(bw * 0.82, jacket));
    painter.circle_filled(at(0.0), bw * 0.41, jacket);
    painter.line_segment([at(MARK_BOOT_LEN * 0.45), at(MARK_BOOT_LEN + 0.02)], Stroke::new(bw, jacket));
    painter.circle_filled(tip, MARK_TIP_R * h, MARK_SOCKET);
    painter.circle_stroke(tip, MARK_TIP_R * h, Stroke::new(MARK_TIP_STROKE * h, CREAM));
}

/// Window background: flat warm near-black. No watermark — decoration must
/// never overlap panels or controls (AGENTS.md rule 5).
pub fn paper_bg(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, 0.0, PAPER);
}

/// The ONLY shadow: soft, large-blur, ink-based, under whole floating sheets.
/// Two stacked rounded rects approximate the blur. Paint BEFORE the sheet.
pub fn drop_shadow(painter: &egui::Painter, rect: Rect, radius: f32) {
    painter.rect_filled(rect.expand(4.0).translate(Vec2::new(0.0, 8.0)), radius + 4.0, alpha(INK, 0.08));
    painter.rect_filled(rect.expand(2.0).translate(Vec2::new(0.0, 5.0)), radius + 2.0, alpha(INK, 0.10));
}

/// The reference CTA's inner cream line — the universal focus/selection
/// treatment on dark: a stroke inset a few px inside the rect edge.
pub fn inset_keyline(painter: &egui::Painter, rect: Rect, radius: f32, color: Color32, width: f32, inset: f32) {
    let r = rect.expand(-inset);
    if r.width() <= 0.0 || r.height() <= 0.0 { return; }
    painter.rect_stroke(r, (radius - inset).max(0.0), Stroke::new(width, color), egui::StrokeKind::Inside);
}

// ---------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------

/// Knob value arc, flat (§4.6): hairline track α 0.35 at 2px, solid accent
/// value arc at 2.4px (no glow pass), flat end dot r 2.2. 270° sweep from
/// bottom-left; geometry unchanged. `map` carries the rack flip transform.
pub fn value_arc(
    painter: &egui::Painter,
    map: impl Fn(Vec2) -> Pos2,
    center: Vec2,
    r: f32,
    value: f32,
    accent: Color32,
) {
    value_arc_sized(painter, map, center, r, 4.5, 2.2, 2.0, 2.4, value, accent);
}

/// Precomputed 17-point unit circle LUT from 135° to 405° (step 16.875°).
const ARC_LUT: [(f32, f32); 17] = [
    (-0.7071068, 0.7071068),
    (-0.8819213, 0.4713967),
    (-0.9807853, 0.1950903),
    (-0.9951847, -0.0980171),
    (-0.9238795, -0.3826834),
    (-0.7730105, -0.6343933),
    (-0.5555702, -0.8314696),
    (-0.2902847, -0.9569403),
    (0.0, -1.0),
    (0.2902847, -0.9569403),
    (0.5555702, -0.8314696),
    (0.7730105, -0.6343933),
    (0.9238795, -0.3826834),
    (0.9951847, -0.0980171),
    (0.9807853, 0.1950903),
    (0.8819213, 0.4713967),
    (0.7071068, 0.7071068),
];

/// Scaled variant of [`value_arc`] for smaller knobs (e.g. mixer quick knobs).
#[allow(clippy::too_many_arguments)]
pub fn value_arc_sized(
    painter: &egui::Painter,
    map: impl Fn(Vec2) -> Pos2,
    center: Vec2,
    r: f32,
    arc_gap: f32,
    dot_r: f32,
    track_w: f32,
    arc_w: f32,
    value: f32,
    accent: Color32,
) {
    const A0: f32 = 135.0 * std::f32::consts::PI / 180.0;
    const SWEEP: f32 = 270.0 * std::f32::consts::PI / 180.0;
    let arc_r = r + arc_gap;
    let v = value.clamp(0.0, 1.0);
    // The value arc is opaque. Split the lookup table at the pointer
    // instead of tessellating a full track beneath every lit segment.
    let (sin, cos) = (A0 + SWEEP * v).sin_cos();
    let dot = map(center + Vec2::new(cos, sin) * arc_r);
    let split = (v * (ARC_LUT.len() - 1) as f32) as usize + 1;
    let point = |&(x, y): &(f32, f32)| map(center + Vec2::new(x, y) * arc_r);
    let mut val_pts = Vec::with_capacity(split + 1);
    val_pts.extend(ARC_LUT[..split].iter().map(point));
    if v > 0.001 && val_pts.last().is_some_and(|p| p.distance_sq(dot) > 0.25) {
        val_pts.push(dot);
    }
    if split < ARC_LUT.len() {
        let mut track_pts = Vec::with_capacity(ARC_LUT.len() - split + 1);
        track_pts.push(dot);
        track_pts.extend(ARC_LUT[split..].iter().map(point).filter(|p| p.distance_sq(dot) > 0.25));
        if track_pts.len() >= 2 {
            painter.add(egui::Shape::line(track_pts, Stroke::new(track_w, alpha(HAIRLINE_DARK, 0.35))));
        }
    }
    if val_pts.len() >= 2 {
        painter.add(egui::Shape::line(val_pts, Stroke::new(arc_w, accent)));
    }
    painter.circle_filled(dot, dot_r, accent);
}

/// Meter color, stepped — not a gradient (§4.8): cream → tomato → clip red.
/// `pos` is a position on the meters' −60…0 dBFS scale. Tomato starts at
/// −6 dBFS and red at the master's −1 dBFS ceiling: the stops were linear
/// fractions, so on the dB scale everything above −24 dBFS read hot.
pub fn meter_color(pos: f32) -> Color32 {
    let db = pos.clamp(0.0, 1.0) * 60.0 - 60.0;
    if db < -6.0 { CREAM } else if db < -1.0 { ACCENT } else { CLIP_RED }
}

// ---------------------------------------------------------------------------
// Typography: tracked micro-caps (§4.5) via single LayoutJob/Galley using
// epaint's native extra_letter_spacing. Color is delayed so cached labels can
// be painted in any tint in a single draw call.
// ---------------------------------------------------------------------------

/// A cached tracked label laid out as a single [`egui::Galley`].
/// Built once (in `ensure_galleys` for rack labels); painting is RT-safe.
pub struct TrackedLabel {
    pub galley: Arc<egui::Galley>,
    pub size: Vec2,
}

fn tracked_job(text: &str, font: FontId, tracking_em: f32) -> egui::text::LayoutJob {
    let tracking = if tracking_em < 0.0 {
        (tracking_em * font.size).max(-0.08 * font.size)
    } else {
        tracking_em * font.size
    };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font,
            extra_letter_spacing: tracking,
            color: Color32::PLACEHOLDER,
            ..Default::default()
        },
    );
    job
}

/// Lay out `text` with letter-spacing `tracking_em` (em fractions; negative
/// clamped to -0.08em so glyphs stay legible). Color is applied at paint time
/// via [`paint_tracked`].
pub fn layout_tracked(fonts: &mut egui::epaint::FontsView<'_>, text: &str, font: FontId, tracking_em: f32) -> TrackedLabel {
    let galley = fonts.layout_job(tracked_job(text, font, tracking_em));
    let size = galley.size();
    TrackedLabel { galley, size }
}

/// Paint a cached tracked label at `pos` (top-left).
pub fn paint_tracked(painter: &egui::Painter, pos: Pos2, label: &TrackedLabel, color: Color32) {
    painter.galley(pos, label.galley.clone(), color);
}

/// Tracked label as an egui widget (paper-side chrome). Hits egui's single
/// galley layout cache and emits one draw call.
/// IMPORTANT: layout happens under the fonts lock, painting AFTER it is
/// released — egui 0.37's Context is one RwLock, and Painter::add takes the
/// same write lock (painting inside fonts_mut deadlocks).
pub fn tracked_label(ui: &mut egui::Ui, text: &str, size: f32, tracking_em: f32, color: Color32) -> egui::Response {
    let job = tracked_job(text, FontId::proportional(size), tracking_em);
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let sz = galley.size();
    let (rect, resp) = ui.allocate_exact_size(sz, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().galley(rect.min, galley, color);
    }
    resp
}

/// Strict 3-tier Hurricane corner radius scale (shape scarcity):
/// - `RADIUS_CONTROL` (2px): buttons, chips, segmented controls, badges, inputs.
/// - `RADIUS_CARD` (4px): cards, nested frames, popovers, menus, tooltips, modals.
/// - `RADIUS_SHEET` (28px): stage hero sheets and overlays (chassis uses 36px).
pub const RADIUS_CONTROL: f32 = 2.0;
pub const RADIUS_CARD: f32 = 4.0;
pub const RADIUS_SHEET: f32 = 28.0;
/// Standard single-row chrome control height.
pub const CONTROL_H: f32 = 26.0;
/// Horizontal text padding of `primary_button`.
pub const PRIMARY_PAD_X: f32 = 12.0;
/// Horizontal text padding of `chip_button` and `danger_button` (12.5px text).
pub const CHIP_PAD_X: f32 = 10.0;
/// Standard horizontal padding inside a [`segmented_item`].
pub const SEGMENT_PAD_X: f32 = 10.0;
/// Inner padding of [`segmented_tray`].
pub const SEGMENT_TRAY_PAD: f32 = 2.0;
/// Gap between items inside [`segmented_tray`].
pub const SEGMENT_GAP: f32 = 2.0;

/// Which interior edge of a docked panel gets a 1px [`HAIRLINE`] divider.
#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PanelEdge {
    Top,
    Bottom,
    Left,
    Right,
}

/// Draw a single 1px [`HAIRLINE`] along one interior edge of a docked panel
/// (replacing 4-sided frame strokes that double up along outer window edges).
pub fn paint_panel_edge(painter: &egui::Painter, rect: Rect, edge: PanelEdge) {
    let s = Stroke::new(1.0, HAIRLINE);
    let [a, b] = match edge {
        PanelEdge::Top => [Pos2::new(rect.left(), rect.top() + 0.5), Pos2::new(rect.right(), rect.top() + 0.5)],
        PanelEdge::Bottom => [Pos2::new(rect.left(), rect.bottom() - 0.5), Pos2::new(rect.right(), rect.bottom() - 0.5)],
        PanelEdge::Left => [Pos2::new(rect.left() + 0.5, rect.top()), Pos2::new(rect.left() + 0.5, rect.bottom())],
        PanelEdge::Right => [Pos2::new(rect.right() - 0.5, rect.top()), Pos2::new(rect.right() - 0.5, rect.bottom())],
    };
    painter.line_segment([a, b], s);
}

/// Width `primary_button` takes for `text`.
pub fn primary_button_width(ui: &egui::Ui, text: &str) -> f32 {
    button_text_width(ui, egui::RichText::new(text)) + PRIMARY_PAD_X * 2.0
}

/// Width `chip_button` or `danger_button` takes for `text`.
pub fn chip_button_width(ui: &egui::Ui, text: &str) -> f32 {
    button_text_width(ui, egui::RichText::new(text).size(12.5)) + CHIP_PAD_X * 2.0
}

/// Width one [`segmented_item`] takes for `text` with `font` and `pad_x`.
pub fn segmented_item_width(ui: &egui::Ui, text: &str, font: FontId, pad_x: f32) -> f32 {
    (ui.painter().layout_no_wrap(text.to_owned(), font, CREAM).size().x + pad_x * 2.0).ceil()
}

/// Exact outer width of a [`segmented_tray`] containing segments of `item_widths`.
pub fn segmented_tray_width(item_widths: &[f32]) -> f32 {
    if item_widths.is_empty() {
        return 0.0;
    }
    SEGMENT_TRAY_PAD * 2.0
        + item_widths.iter().sum::<f32>()
        + SEGMENT_GAP * (item_widths.len() - 1) as f32
}

fn wrap_if_needed(ui: &mut egui::Ui, width: f32) {
    let left_of_line = ui.max_rect().right() - ui.cursor().min.x;
    if left_of_line < width && ui.cursor().min.x > ui.max_rect().left() + 0.5 {
        ui.end_row();
    }
}

fn button_text_width(ui: &egui::Ui, text: egui::RichText) -> f32 {
    egui::WidgetText::from(text)
        .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button)
        .size()
        .x
}

pub fn section_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    tracked_label(ui, &text.to_uppercase(), 10.0, 0.14, INK_2)
}

/// Visual contrast mode of a [`segmented_item`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SegmentStyle {
    /// Primary top-bar workspace navigation (`CHIP_ON` cream plate for active).
    Primary,
    /// Secondary sub-tabs/filters (`DARK_PANEL_HI` raised plate, never tomato).
    Quiet,
}

/// Single-bordered recessed tray (`PAPER_SINK` + 1px `HAIRLINE`) holding
/// borderless [`segmented_item`] controls without double outer strokes.
pub fn segmented_tray<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    egui::Frame::new()
        .fill(PAPER_SINK)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(RADIUS_CONTROL)
        .inner_margin(egui::Margin::same(SEGMENT_TRAY_PAD as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SEGMENT_GAP;
                add(ui)
            })
            .inner
        })
}

/// One clickable segment inside a [`segmented_tray`].
pub fn segmented_item(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    height: f32,
    font: FontId,
    active: bool,
    style: SegmentStyle,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, resp.enabled(), active, label));
    if ui.is_rect_visible(rect) {
        let hov = resp.hovered();
        let (fill, stroke, txt) = match (active, style) {
            (true, SegmentStyle::Primary) => (
                if hov { mix(CHIP_ON, DARK_PANEL, 0.08) } else { CHIP_ON },
                None,
                DARK_PANEL,
            ),
            (true, SegmentStyle::Quiet) => (
                mix(DARK_PANEL_HI, CREAM, if hov { 0.12 } else { 0.08 }),
                Some(mix(HAIRLINE, CREAM, 0.22)),
                INK,
            ),
            (false, _) => (
                if hov { mix(PAPER_SINK, CREAM, 0.06) } else { Color32::TRANSPARENT },
                None,
                if hov { CREAM } else { CREAM_MID },
            ),
        };
        let p = ui.painter();
        if fill != Color32::TRANSPARENT {
            p.rect_filled(rect, RADIUS_CONTROL, fill);
        }
        if let Some(sc) = stroke {
            p.rect_stroke(rect, RADIUS_CONTROL, Stroke::new(1.0, sc), egui::StrokeKind::Inside);
        }
        let max_w = (rect.width() - 6.0).max(12.0);
        let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, txt);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
        let g = ui.fonts_mut(|f| f.layout_job(job));
        p.galley(rect.center() - g.size() * 0.5, g, txt);
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Primary action button (Send, Load, Add, Install, Save): ACCENT_DEEP fill,
/// ON_ACCENT text (5.32:1), sharp 2px radius, no border; hover darkens.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.scope(|ui| {
        let base = egui::style::WidgetVisuals {
            bg_fill: ACCENT_DEEP,
            weak_bg_fill: ACCENT_DEEP,
            bg_stroke: Stroke::NONE,
            corner_radius: RADIUS_CONTROL.into(),
            fg_stroke: Stroke::new(1.0, ON_ACCENT),
            expansion: 0.0,
        };
        let hot = egui::style::WidgetVisuals {
            bg_fill: mix(ACCENT_DEEP, INK, 0.08),
            weak_bg_fill: mix(ACCENT_DEEP, INK, 0.08),
            ..base
        };
        let v = ui.visuals_mut();
        v.widgets.inactive = base;
        v.widgets.hovered = hot;
        v.widgets.active = hot;
        v.widgets.open = base;
        ui.spacing_mut().button_padding = egui::vec2(PRIMARY_PAD_X, 5.0);
        ui.add(
            egui::Button::new(egui::RichText::new(text).color(ON_ACCENT))
                .corner_radius(RADIUS_CONTROL)
                .min_size(egui::vec2(0.0, CONTROL_H)),
        )
    }).inner
}

/// Wrapped helper matching [`chip_button`] for `horizontal_wrapped` rows (rule 169).
pub fn wrapped_chip_button(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    wrap_if_needed(ui, chip_button_width(ui, text));
    chip_button(ui, text, on)
}

#[derive(Clone, Copy)]
struct StyledButtonColors {
    fill: Color32,
    hot_fill: Color32,
    stroke: Stroke,
    hot_stroke: Stroke,
    text: Color32,
    hot_text: Color32,
}

fn styled_chip_button(ui: &mut egui::Ui, text: &str, colors: StyledButtonColors, height: f32) -> egui::Response {
    ui.scope(|ui| {
        let base = egui::style::WidgetVisuals {
            bg_fill: colors.fill,
            weak_bg_fill: colors.fill,
            bg_stroke: colors.stroke,
            corner_radius: RADIUS_CONTROL.into(),
            fg_stroke: Stroke::new(1.0, colors.text),
            expansion: 0.0,
        };
        let hot = egui::style::WidgetVisuals {
            bg_fill: colors.hot_fill,
            weak_bg_fill: colors.hot_fill,
            bg_stroke: colors.hot_stroke,
            fg_stroke: Stroke::new(1.0, colors.hot_text),
            ..base
        };
        let v = ui.visuals_mut();
        v.widgets.inactive = base;
        v.widgets.hovered = hot;
        v.widgets.active = hot;
        v.widgets.open = base;
        ui.spacing_mut().button_padding = egui::vec2(CHIP_PAD_X, 5.0);
        ui.add(
            egui::Button::new(egui::RichText::new(text).size(12.5).color(colors.text))
                .corner_radius(RADIUS_CONTROL)
                .min_size(egui::vec2(0.0, height)),
        )
    }).inner
}

pub fn chip_button(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let (fill, hot_fill, stroke, hot_stroke, text_col, hot_text) = if on {
        let hf = mix(CHIP_ON, DARK_PANEL, 0.10);
        (CHIP_ON, hf, Stroke::new(1.0, CHIP_ON), Stroke::new(1.0, hf), DARK_PANEL, DARK_PANEL)
    } else {
        let hf = mix(DARK_PANEL_HI, CREAM, 0.07);
        (DARK_PANEL_HI, hf, Stroke::new(1.0, CONTROL_EDGE), Stroke::new(1.0, MUTED), CREAM, CREAM)
    };
    styled_chip_button(ui, text, StyledButtonColors { fill, hot_fill, stroke, hot_stroke, text: text_col, hot_text }, CONTROL_H)
}

/// Calm secondary filter chip: borderless at rest, subtle raised plate when active.
pub fn quiet_filter_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let colors = if on {
        StyledButtonColors {
            fill: mix(DARK_PANEL_HI, CREAM, 0.09),
            hot_fill: mix(DARK_PANEL_HI, CREAM, 0.13),
            stroke: Stroke::new(1.0, mix(HAIRLINE, CREAM, 0.22)),
            hot_stroke: Stroke::new(1.0, MUTED),
            text: INK,
            hot_text: INK,
        }
    } else {
        StyledButtonColors {
            fill: Color32::TRANSPARENT,
            hot_fill: DARK_PANEL_HI,
            stroke: Stroke::NONE,
            hot_stroke: Stroke::new(1.0, HAIRLINE),
            text: CREAM_DIM,
            hot_text: CREAM,
        }
    };
    styled_chip_button(ui, text, colors, 24.0)
}

/// Wrapped variant of [`quiet_filter_chip`] (rule 169).
pub fn wrapped_quiet_filter_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    wrap_if_needed(ui, chip_button_width(ui, text));
    quiet_filter_chip(ui, text, on)
}

/// Category navigation filter chip: borderless at rest, high-contrast `CHIP_ON`
/// cream pill only for the selected category (avoids a grid of inactive boxes).
pub fn nav_filter_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    if on {
        return chip_button(ui, text, true);
    }
    styled_chip_button(
        ui,
        text,
        StyledButtonColors {
            fill: Color32::TRANSPARENT,
            hot_fill: DARK_PANEL_HI,
            stroke: Stroke::NONE,
            hot_stroke: Stroke::new(1.0, HAIRLINE),
            text: CREAM_MID,
            hot_text: CREAM,
        },
        CONTROL_H,
    )
}

/// Wrapped variant of [`nav_filter_chip`] (rule 169).
pub fn wrapped_nav_filter_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    wrap_if_needed(ui, chip_button_width(ui, text));
    nav_filter_chip(ui, text, on)
}

/// Calm engaged boolean toggle: subtle bordered chip when off, muted `LIVE_TEAL`
/// surface + border when active so views with many engaged toggles stay restful.
pub fn live_toggle_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let colors = if on {
        StyledButtonColors {
            fill: mix(DARK_PANEL_HI, LIVE_TEAL, 0.17),
            hot_fill: mix(DARK_PANEL_HI, LIVE_TEAL, 0.24),
            stroke: Stroke::new(1.0, alpha(LIVE_TEAL, 0.72)),
            hot_stroke: Stroke::new(1.0, LIVE_TEAL),
            text: INK,
            hot_text: INK,
        }
    } else {
        StyledButtonColors {
            fill: DARK_PANEL,
            hot_fill: DARK_PANEL_HI,
            stroke: Stroke::new(1.0, HAIRLINE),
            hot_stroke: Stroke::new(1.0, MUTED),
            text: CREAM_DIM,
            hot_text: CREAM,
        }
    };
    styled_chip_button(ui, text, colors, CONTROL_H)
}

/// Wrapped variant of [`live_toggle_chip`] (rule 169).
pub fn wrapped_live_toggle_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    wrap_if_needed(ui, chip_button_width(ui, text));
    live_toggle_chip(ui, text, on)
}

/// Quiet utility icon button (`↑`, `↓`, `×`): borderless at rest, elevates on hover.
pub fn ghost_icon_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    if on {
        return chip_button(ui, text, true);
    }
    styled_chip_button(
        ui,
        text,
        StyledButtonColors {
            fill: Color32::TRANSPARENT,
            hot_fill: DARK_PANEL_HI,
            stroke: Stroke::NONE,
            hot_stroke: Stroke::new(1.0, HAIRLINE),
            text: CREAM_DIM,
            hot_text: CREAM,
        },
        CONTROL_H,
    )
}

/// Accent-outlined action button for repeated card CTAs.
/// spares solid tomato for singular primary CTAs while clearly signaling the primary card action.
pub fn accent_outline_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    styled_chip_button(
        ui,
        text,
        StyledButtonColors {
            fill: DARK_PANEL,
            hot_fill: alpha(ACCENT, 0.16),
            stroke: Stroke::new(1.0, mix(HAIRLINE, ACCENT, 0.48)),
            hot_stroke: Stroke::new(1.0, ACCENT),
            text: CREAM,
            hot_text: INK,
        },
        CONTROL_H,
    )
}

/// Destructive action button (Delete, Confirm delete): outlined uses
/// `DANGER_BG` + `CLIP_RED` border + `CLIP_BRIGHT` text so it never reads as
/// the solid tomato primary CTA (`ACCENT_DEEP`).
pub fn danger_button(ui: &mut egui::Ui, text: &str, filled: bool) -> egui::Response {
    ui.scope(|ui| {
        let (fill, stroke, txt) = if filled {
            (CLIP_RED, CLIP_RED, ON_ACCENT)
        } else {
            (DANGER_BG, CLIP_RED, CLIP_BRIGHT)
        };
        let base = egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: fill,
            bg_stroke: Stroke::new(1.0, stroke),
            corner_radius: RADIUS_CONTROL.into(),
            fg_stroke: Stroke::new(1.0, txt),
            expansion: 0.0,
        };
        let hot_fill = if filled {
            mix(CLIP_RED, INK, 0.08)
        } else {
            mix(DANGER_BG, PAPER_SINK, 0.25)
        };
        let hot = egui::style::WidgetVisuals {
            bg_fill: hot_fill,
            weak_bg_fill: hot_fill,
            bg_stroke: Stroke::new(1.0, if filled { hot_fill } else { CLIP_BRIGHT }),
            ..base
        };
        let v = ui.visuals_mut();
        v.widgets.inactive = base;
        v.widgets.hovered = hot;
        v.widgets.active = hot;
        v.widgets.open = base;
        ui.spacing_mut().button_padding = egui::vec2(CHIP_PAD_X, 5.0);
        ui.add(
            egui::Button::new(egui::RichText::new(text).size(12.5).color(txt))
                .corner_radius(RADIUS_CONTROL)
                .min_size(egui::vec2(0.0, CONTROL_H)),
        )
    })
    .inner
}

// ---------------------------------------------------------------------------
// egui shell (§4.17): light paper chrome around the dark rack hero.
// ---------------------------------------------------------------------------

/// Hurricane visuals for the egui chrome — all-dark (user pivot 2026-11-15).
/// Shape scarcity (§2.3): page sheets & controls are essentially sharp (2–4px),
/// the hero rack is the one generous radius, the flip CTA the one pill.
/// Shadows only under floating sheets (windows) — never panels/controls.
pub fn visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PAPER;
    v.window_fill = PAPER;
    v.window_corner_radius = RADIUS_CARD.into();
    v.window_stroke = Stroke::new(1.0, HAIRLINE);
    v.window_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: alpha(Color32::BLACK, 0.45) };
    v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 12, spread: 0, color: alpha(Color32::BLACK, 0.40) };
    v.override_text_color = Some(INK);
    v.hyperlink_color = MIDI_BLUE;
    v.selection.bg_fill = alpha(ACCENT, 0.30);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.extreme_bg_color = PAPER_SINK;
    v.code_bg_color = PAPER_SINK;
    v.warn_fg_color = ACCENT_BRIGHT;
    v.error_fg_color = CLIP_BRIGHT;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);

    let r = RADIUS_CONTROL;
    v.widgets.noninteractive.bg_fill = PAPER;
    v.widgets.noninteractive.weak_bg_fill = PAPER;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK_2);
    v.widgets.noninteractive.corner_radius = r.into();
    v.widgets.inactive.bg_fill = PAPER;
    v.widgets.inactive.weak_bg_fill = PAPER_SINK;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, CONTROL_EDGE);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.inactive.corner_radius = r.into();
    v.widgets.hovered.bg_fill = PAPER_SINK;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2A, 0x28, 0x26);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, MUTED);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.hovered.corner_radius = r.into();
    v.widgets.active.bg_fill = alpha(ACCENT, 0.20);
    v.widgets.active.weak_bg_fill = alpha(ACCENT, 0.12);
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.active.corner_radius = r.into();
    v.widgets.open.bg_fill = PAPER_SINK;
    v.widgets.open.weak_bg_fill = PAPER_SINK;
    v.widgets.open.bg_stroke = Stroke::new(1.0, CONTROL_EDGE);
    v.widgets.open.fg_stroke = Stroke::new(1.0, INK);
    v.widgets.open.corner_radius = r.into();
    v
}

// ---------------------------------------------------------------------------
// Typography (§4.19): Noto Sans Regular/Medium/Bold + JetBrains Mono for
// telemetry only, with the bundled egui fonts as fallback. Files are read
// once, at startup only. Medium carries display/headings/unit names; Bold is
// reserved for the flip-pill large label.
// ---------------------------------------------------------------------------

/// Which of the optional faces `install_fonts` bound in a context. Kept in
/// that context's own data: a face is a property of the context that draws,
/// and a process has several of them (every test builds its own).
#[derive(Clone, Copy, Default)]
struct Faces {
    medium: bool,
    bold: bool,
}

thread_local! {
    /// The faces of the context this thread is drawing with: set by
    /// `use_fonts_of` at the start of a frame and by `install_fonts`.
    static FACES: std::cell::Cell<Faces> = const { std::cell::Cell::new(Faces { medium: false, bold: false }) };
}

fn faces_id() -> egui::Id {
    egui::Id::new("kabelsalat_font_faces")
}

/// Draw with the faces `ctx` has. Call it first in every frame, before any
/// `medium_font`/`bold_font`: a font id naming a family the context never
/// bound is laid out in another face, with other widths.
pub fn use_fonts_of(ctx: &egui::Context) {
    FACES.set(ctx.data(|d| d.get_temp::<Faces>(faces_id())).unwrap_or_default());
}

fn load_font(fonts: &mut egui::FontDefinitions, name: &str, path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => {
            fonts.font_data.insert(name.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            true
        }
        Err(_) => false,
    }
}

/// Where distributions keep the Noto fonts: Arch (`noto-fonts`),
/// Debian/Ubuntu (`fonts-noto-core`), Fedora (`google-noto-*`).
const NOTO_DIRS: [&str; 4] = [
    "/usr/share/fonts/noto",
    "/usr/share/fonts/truetype/noto",
    "/usr/share/fonts/opentype/noto",
    "/usr/share/fonts/google-noto",
];

/// JetBrains Mono filenames in preference order (Nerd Font first, then plain).
const MONO_FILES: [&str; 3] = [
    "JetBrainsMonoNerdFont-Regular.ttf",
    "JetBrainsMonoNerdFontMono-Regular.ttf",
    "JetBrainsMono-Regular.ttf",
];

/// System directories where distributions and Flatpak mount JetBrains Mono:
/// Arch (`/usr/share/fonts/TTF`), Debian/Ubuntu (`truetype/jetbrains-mono`),
/// Fedora (`jetbrains-mono-fonts`), `/usr/local/share/fonts`, and Flatpak
/// `/run/host/...` mounts.
const MONO_DIRS: [&str; 12] = [
    "/usr/share/fonts/TTF",
    "/usr/share/fonts/truetype/jetbrains-mono",
    "/usr/share/fonts/jetbrains-mono-fonts",
    "/usr/share/fonts/jetbrains-mono",
    "/usr/local/share/fonts",
    "/usr/local/share/fonts/TTF",
    "/usr/local/share/fonts/truetype/jetbrains-mono",
    "/usr/local/share/fonts/jetbrains-mono",
    "/run/host/fonts/TTF",
    "/run/host/fonts/truetype/jetbrains-mono",
    "/run/host/fonts/jetbrains-mono-fonts",
    "/run/host/user-fonts",
];

fn noto_search_dirs(override_dir: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = override_dir.filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    dirs.extend(NOTO_DIRS.iter().map(PathBuf::from));
    dirs
}

fn user_font_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        roots.push(PathBuf::from(xdg).join("fonts"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        let local = PathBuf::from(home).join(".local/share/fonts");
        if !roots.contains(&local) {
            roots.push(local);
        }
    }
    roots
}

fn mono_search_dirs(override_dir: Option<&str>, user_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = override_dir.filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    dirs.extend(MONO_DIRS.iter().map(PathBuf::from));
    for root in user_roots {
        for sub in ["", "TTF", "JetBrainsMono", "jetbrains-mono", "NerdFonts"] {
            dirs.push(if sub.is_empty() { root.clone() } else { root.join(sub) });
        }
    }
    dirs
}

fn load_font_from_dirs(
    fonts: &mut egui::FontDefinitions,
    name: &str,
    dirs: &[PathBuf],
    files: &[&str],
) -> bool {
    for dir in dirs {
        for file in files {
            if load_font(fonts, name, &dir.join(file)) {
                return true;
            }
        }
    }
    false
}

/// Symbol faces behind Noto Sans, which has none of the UI's arrows,
/// shapes and marks (○ ● ◐ ▶ ✓ ← ⏎ ★ …; rule 170). Together they cover every
/// symbol the UI writes (`every_ui_symbol_has_a_glyph`).
const SYMBOL_FONTS: [(&str, &str); 3] = [
    ("noto-symbols2", "NotoSansSymbols2-Regular.ttf"),
    ("noto-math", "NotoSansMath-Regular.ttf"),
    ("noto-symbols", "NotoSansSymbols-Regular.ttf"),
];

/// Install the Hurricane typefaces. Missing files degrade gracefully to the
/// egui defaults (the app must never fail to start over a font).
/// Global breathing room for plain egui buttons / drag values (rule 7):
/// boxed text gets ≥8px horizontal and ≥4px vertical padding everywhere,
/// not just on the themed chips.
pub fn install_spacing(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
    });
}

fn build_font_definitions(noto_dirs: &[PathBuf], mono_dirs: &[PathBuf]) -> (egui::FontDefinitions, Faces) {
    let mut fonts = egui::FontDefinitions::default();
    let reg = load_font_from_dirs(&mut fonts, "noto", noto_dirs, &["NotoSans-Regular.ttf"]);
    let med = load_font_from_dirs(&mut fonts, "noto-medium", noto_dirs, &["NotoSans-Medium.ttf"]);
    let bold = load_font_from_dirs(&mut fonts, "noto-bold", noto_dirs, &["NotoSans-Bold.ttf"]);
    let mono = load_font_from_dirs(&mut fonts, "jbmono", mono_dirs, &MONO_FILES);
    let symbols: Vec<String> = SYMBOL_FONTS
        .iter()
        .filter(|(name, file)| load_font_from_dirs(&mut fonts, name, noto_dirs, &[file]))
        .map(|(name, _)| (*name).to_string())
        .collect();
    // egui's bundled faces stay last in every family, behind the symbols,
    // except that a true primary face (`Ubuntu-Light` / `Hack`) always sits
    // ahead of `SYMBOL_FONTS` because NotoSansSymbols2/Math carry ASCII
    // characters with wide/proportional advances (#327).
    let egui_fallback = fonts.families[&FontFamily::Proportional].clone();
    let family = |first: &[&str]| -> Vec<String> {
        first.iter().map(|s| (*s).to_string())
            .chain(symbols.iter().cloned())
            .chain(egui_fallback.iter().cloned())
            .collect()
    };
    if reg {
        fonts.families.insert(FontFamily::Proportional, family(&["noto"]));
    } else {
        let (prop_primary, prop_rest): (Vec<String>, Vec<String>) =
            egui_fallback.iter().cloned().partition(|f| f == "Ubuntu-Light");
        fonts.families.insert(
            FontFamily::Proportional,
            prop_primary.into_iter().chain(symbols.iter().cloned()).chain(prop_rest).collect(),
        );
    }
    let egui_mono = fonts.families[&FontFamily::Monospace].clone();
    let (mono_builtin, mono_rest): (Vec<String>, Vec<String>) =
        egui_mono.into_iter().partition(|f| f == "Hack");
    let mono_first: Vec<String> = if mono { vec!["jbmono".into()] } else { Vec::new() };
    fonts.families.insert(
        FontFamily::Monospace,
        mono_first
            .into_iter()
            .chain(mono_builtin)
            .chain(symbols.iter().cloned())
            .chain(mono_rest)
            .collect(),
    );
    if bold {
        let fam = if reg { family(&["noto-bold", "noto"]) } else { family(&["noto-bold"]) };
        fonts.families.insert(FontFamily::Name("bold".into()), fam);
    }
    if med {
        let fam = if reg { family(&["noto-medium", "noto"]) } else { family(&["noto-medium"]) };
        fonts.families.insert(FontFamily::Name("medium".into()), fam);
    }
    (fonts, Faces { medium: med, bold })
}

fn install_fonts_from(ctx: &egui::Context, noto_dirs: &[PathBuf], mono_dirs: &[PathBuf]) {
    let (fonts, faces) = build_font_definitions(noto_dirs, mono_dirs);
    ctx.set_fonts(fonts);
    ctx.data_mut(|d| d.insert_temp(faces_id(), faces));
    use_fonts_of(ctx);
}

pub fn install_fonts(ctx: &egui::Context) {
    let override_dir = std::env::var("KABELSALAT_FONT_DIR").ok();
    let noto_dirs = noto_search_dirs(override_dir.as_deref());
    let mono_dirs = mono_search_dirs(override_dir.as_deref(), &user_font_roots());
    install_fonts_from(ctx, &noto_dirs, &mono_dirs);
}

/// Bold proportional face (falls back to the regular proportional face when
/// the bold file was unavailable). Unused since the flip pill was removed;
/// kept installed for large-label emphasis.
#[allow(dead_code)]
pub fn bold_font(size: f32) -> FontId {
    if FACES.get().bold {
        FontId::new(size, FontFamily::Name("bold".into()))
    } else {
        FontId::proportional(size)
    }
}

/// Medium proportional face for display/headings/unit names (weight 500 ≈
/// the reference's 400–550). Falls back to regular when unavailable.
pub fn medium_font(size: f32) -> FontId {
    if FACES.get().medium {
        FontId::new(size, FontFamily::Name("medium".into()))
    } else {
        FontId::proportional(size)
    }
}

/// Popup frame for [`Dropdown`], matching the knob context menu
/// (`DARK_PANEL`, 1px `HAIRLINE`, 4px corner radius, soft drop shadow).
pub fn dropdown_popup_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(DARK_PANEL)
        .stroke(Stroke::new(1.0, HAIRLINE))
        .corner_radius(RADIUS_CARD)
        .inner_margin(egui::Margin::same(6))
        .shadow(egui::Shadow {
            offset: [0, 6],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(130),
        })
}

/// Contents builder passed to [`Dropdown::show_ui`].
pub struct DropdownMenu<'a> {
    ui: &'a mut egui::Ui,
    text_size: f32,
}

impl DropdownMenu<'_> {
    /// One selectable row. Selected rows show a `LIVE_TEAL` dot and raised
    /// `DARK_PANEL_HI` plate (tomato stays reserved for rack selection/CTAs).
    pub fn item(&mut self, selected: bool, label: &str) -> bool {
        self.row_inner(selected, true, false, label)
    }

    /// Context-menu / dropdown item with an enabled flag (dimmed when disabled).
    pub fn item_enabled(&mut self, selected: bool, enabled: bool, label: &str) -> bool {
        self.row_inner(selected, enabled, false, label)
    }

    /// Destructive context-menu item (`CLIP_BRIGHT` text, `DANGER_BG` hover).
    pub fn danger_item(&mut self, enabled: bool, label: &str) -> bool {
        self.row_inner(false, enabled, true, label)
    }

    /// Thin 1px horizontal divider inside a dropdown or context menu.
    pub fn separator(&mut self) {
        self.ui.add_space(2.0);
        let w = self.ui.available_width().max(1.0);
        let (r, _) = self.ui.allocate_exact_size(Vec2::new(w, 1.0), egui::Sense::hover());
        self.ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, HAIRLINE));
        self.ui.add_space(2.0);
    }

    fn row_inner(&mut self, selected: bool, enabled: bool, danger: bool, label: &str) -> bool {
        let pad_x = 8.0;
        let pad_y = 4.0;
        let mark_w = if selected { 14.0 } else { 0.0 };
        let row_w = self.ui.available_width().max(120.0);
        let max_text_w = (row_w - pad_x * 2.0 - mark_w).max(20.0);
        let font = if selected {
            medium_font(self.text_size)
        } else {
            FontId::proportional(self.text_size)
        };
        let txt_col = if !enabled {
            MUTED
        } else if danger {
            CLIP_BRIGHT
        } else {
            CREAM
        };
        let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, txt_col);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_text_w);
        let galley = self.ui.fonts_mut(|f| f.layout_job(job));
        let elided = galley.elided;
        let row_h = (galley.size().y + pad_y * 2.0).max(24.0);
        let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
        let (rect, mut resp) = self.ui.allocate_exact_size(Vec2::new(row_w, row_h), sense);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::MenuItem, enabled && resp.enabled(), selected, label));
        if self.ui.is_rect_visible(rect) {
            let hovered = enabled && resp.hovered();
            let fill = if hovered {
                if danger { DANGER_BG } else { mix(DARK_PANEL_HI, CREAM, 0.08) }
            } else if selected {
                DARK_PANEL_HI
            } else {
                Color32::TRANSPARENT
            };
            let painter = self.ui.painter();
            if fill != Color32::TRANSPARENT {
                painter.rect_filled(rect, RADIUS_CONTROL, fill);
            }
            if selected && !hovered {
                painter.rect_stroke(rect, RADIUS_CONTROL, Stroke::new(1.0, HAIRLINE), egui::StrokeKind::Inside);
            }
            if selected {
                painter.circle_filled(Pos2::new(rect.left() + pad_x + 4.0, rect.center().y), 3.0, LIVE_TEAL);
            }
            let text_pos = Pos2::new(rect.left() + pad_x + mark_w, rect.center().y - galley.size().y * 0.5);
            painter.galley(text_pos, galley, txt_col);
        }
        if elided {
            resp = resp.on_hover_text(label);
        }
        let picked = enabled && resp.clicked();
        if picked && !resp.clicked_by(egui::PointerButton::Primary) {
            // CloseOnClick only observes pointer clicks. Keyboard and
            // screen-reader selections must dismiss the menu as well.
            self.ui.close();
        }
        picked
    }

    /// Muted informational row (e.g. filter hint or empty state).
    pub fn note(&mut self, text: &str) {
        self.ui.add(
            egui::Label::new(egui::RichText::new(text).size(11.5).color(INK_2)).selectable(false),
        );
    }
}

/// Hurricane-themed dropdown replacing `egui::ComboBox`: chip-styled trigger
/// with chevron, `DARK_PANEL` popup matching the knob menu, scrollable list,
/// Esc-to-close, and truncation with full-text hover tooltips.
pub struct Dropdown {
    id_salt: egui::IdSalt,
    selected_text: String,
    width: Option<f32>,
    popup_min_width: Option<f32>,
    max_popup_height: f32,
    text_size: f32,
}

impl Dropdown {
    pub fn new(id_salt: impl egui::AsIdSalt, selected_text: impl Into<String>) -> Self {
        Self {
            id_salt: egui::IdSalt::new(id_salt),
            selected_text: selected_text.into(),
            width: None,
            popup_min_width: None,
            max_popup_height: 240.0,
            text_size: 12.5,
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn popup_min_width(mut self, width: f32) -> Self {
        self.popup_min_width = Some(width);
        self
    }

    pub fn text_size(mut self, size: f32) -> Self {
        self.text_size = size;
        self
    }

    pub fn show_ui(self, ui: &mut egui::Ui, add_contents: impl FnOnce(&mut DropdownMenu<'_>)) -> egui::Response {
        let pad_x = 10.0;
        let pad_y = 5.0;
        let gap = 6.0;
        let chevron_w = 10.0;
        let button_id = ui.make_persistent_id(self.id_salt);
        let popup_id = button_id.with("popup");
        let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);

        let font = FontId::proportional(self.text_size);
        let natural = ui.fonts_mut(|f| {
            let g = f.layout_no_wrap(self.selected_text.clone(), font.clone(), CREAM);
            g.size()
        });
        let avail_w = ui.available_width().max(80.0);
        let btn_w = match self.width {
            Some(w) => w.clamp(60.0, avail_w.max(60.0)),
            None => (natural.x + pad_x * 2.0 + gap + chevron_w).clamp(80.0, avail_w),
        };
        let btn_h = (natural.y + pad_y * 2.0).max(26.0);
        let (_, rect) = ui.allocate_space(Vec2::new(btn_w, btn_h));
        let mut resp = ui.interact(rect, button_id, egui::Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, resp.enabled(), &self.selected_text));
        ui.ctx().accesskit_node_builder(button_id, |node| node.set_expanded(is_open));

        let max_text_w = (rect.width() - pad_x * 2.0 - gap - chevron_w).max(12.0);
        let mut job = egui::text::LayoutJob::simple_singleline(self.selected_text.clone(), font, CREAM);
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_text_w);
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let elided = galley.elided;

        if ui.is_rect_visible(rect) {
            let hovered = resp.hovered();
            let (fill, stroke_col, chev_col) = if is_open {
                (mix(DARK_PANEL_HI, CREAM, 0.10), HAIRLINE_DARK, CREAM)
            } else if hovered {
                (mix(DARK_PANEL_HI, CREAM, 0.07), MUTED, CREAM)
            } else {
                (DARK_PANEL_HI, HAIRLINE, CREAM_MID)
            };
            let painter = ui.painter();
            painter.rect_filled(rect, 2.0, fill);
            painter.rect_stroke(rect, 2.0, Stroke::new(1.0, stroke_col), egui::StrokeKind::Inside);
            let text_pos = Pos2::new(rect.left() + pad_x, rect.center().y - galley.size().y * 0.5);
            painter.galley(text_pos, galley, CREAM);

            let cx = rect.right() - pad_x - chevron_w * 0.5;
            let cy = rect.center().y;
            let dy = if is_open { 1.8 } else { -1.8 };
            let pts = [
                Pos2::new(cx - 3.5, cy + dy),
                Pos2::new(cx, cy - dy),
                Pos2::new(cx + 3.5, cy + dy),
            ];
            let s = Stroke::new(1.4, chev_col);
            painter.line_segment([pts[0], pts[1]], s);
            painter.line_segment([pts[1], pts[2]], s);
        }

        if elided {
            resp = resp.on_hover_text(&self.selected_text);
        }

        let popup_w = self.popup_min_width.unwrap_or(0.0).max(rect.width()).clamp(140.0, 380.0);
        show_dropdown_popup(
            egui::Popup::menu(&resp),
            popup_id,
            popup_w,
            self.max_popup_height,
            self.text_size,
            add_contents,
        );

        resp
    }

    /// Open the same dropdown from an existing icon button.
    pub fn show_button_menu(self, anchor: &egui::Response, add_contents: impl FnOnce(&mut DropdownMenu<'_>)) {
        show_dropdown_popup(
            egui::Popup::menu(anchor),
            anchor.id.with("button_menu"),
            self.popup_min_width.unwrap_or(200.0).clamp(140.0, 380.0),
            self.max_popup_height,
            self.text_size,
            add_contents,
        );
    }

    /// Open a context menu (right-click or Shift+F10) using the same Hurricane
    /// dropdown frame, scroll list and `DropdownMenu` rows.
    pub fn show_context_menu(self, anchor: &egui::Response, add_contents: impl FnOnce(&mut DropdownMenu<'_>)) {
        let popup_id = anchor.id.with("context_menu");
        let popup_w = self.popup_min_width.unwrap_or(180.0).clamp(140.0, 380.0);
        if anchor.has_focus() && anchor.ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10)) {
            egui::Popup::open_id(&anchor.ctx, popup_id);
        }
        let mut popup = egui::Popup::context_menu(anchor);
        // A keyboard invocation has no pointer position. Keep the menu
        // attached to the focused control while Tab moves into its rows.
        if !anchor.secondary_clicked() && egui::Popup::position_of_id(&anchor.ctx, popup_id).is_none() {
            popup = popup.anchor(anchor);
        }
        show_dropdown_popup(
            popup,
            popup_id,
            popup_w,
            self.max_popup_height,
            self.text_size,
            add_contents,
        );
    }
}

fn show_dropdown_popup<'a>(
    popup: egui::Popup<'a>,
    popup_id: egui::Id,
    popup_w: f32,
    max_height: f32,
    text_size: f32,
    add_contents: impl FnOnce(&mut DropdownMenu<'_>),
) {
    popup
        .id(popup_id)
        .width(popup_w)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
        .frame(dropdown_popup_frame())
        .show(|ui| {
            let inner_w = (popup_w - 12.0).max(120.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(368.0);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let mut menu = DropdownMenu { ui, text_size };
                    add_contents(&mut menu);
                });
        });
}

#[cfg(test)]
mod font_coverage_tests {
    use super::*;

    /// Every non-ASCII character in a string or char literal of `src`
    /// (comments skipped), with the line it was first seen on.
    fn literal_symbols(src: &str) -> Vec<(char, usize)> {
        let mut out: Vec<(char, usize)> = Vec::new();
        let mut add = |c: char, line: usize| {
            if !c.is_ascii() && !out.iter().any(|(o, _)| *o == c) { out.push((c, line)); }
        };
        let b: Vec<char> = src.chars().collect();
        let (mut i, mut line) = (0, 1);
        while i < b.len() {
            let c = b[i];
            if c == '\n' { line += 1; i += 1; continue; }
            if c == '/' && b.get(i + 1) == Some(&'/') {
                while i < b.len() && b[i] != '\n' { i += 1; }
                continue;
            }
            if c == '"' {
                i += 1;
                while i < b.len() && b[i] != '"' {
                    if b[i] == '\\' { i += 1; } else if b[i] == '\n' { line += 1; } else { add(b[i], line); }
                    i += 1;
                }
                i += 1;
                continue;
            }
            // A char literal of one non-ASCII character ('●'); lifetimes never match.
            if c == '\'' && b.get(i + 2) == Some(&'\'') {
                add(b[i + 1], line);
                i += 3;
                continue;
            }
            i += 1;
        }
        out
    }

    #[test]
    fn literal_symbols_reads_strings_and_chars_but_not_comments() {
        let src = "// ◧ comment\nlet a = \"● REC\"; let b = '✓'; fn f<'a>(x: &'a str) {}\n";
        let got: Vec<char> = literal_symbols(src).into_iter().map(|(c, _)| c).collect();
        assert_eq!(got, vec!['●', '✓']);
    }

    /// The UI's symbols (○ ● ◐ ▶ ✓ ← ⏎ ★ …) were boxes: Noto Sans has none
    /// of them and egui's bundled faces only some (rule 170). With the
    /// symbol faces installed, every one has a glyph in the regular, medium
    /// and monospace families. Runs wherever the Noto fonts are installed
    /// (CI installs `fonts-noto-core`); CI fails without them.
    /// A face belongs to the context that bound it. The flag was one per
    /// process, so one test's `install_fonts` switched every other test's
    /// context to a family it never bound (#137).
    #[test]
    fn the_medium_face_is_used_only_in_a_context_that_bound_it() {
        let bound = egui::Context::default();
        bound.data_mut(|d| d.insert_temp(faces_id(), Faces { medium: true, bold: false }));
        let plain = egui::Context::default();
        use_fonts_of(&plain);
        assert_eq!(medium_font(13.0), FontId::proportional(13.0));
        // Another thread draws with a context that has the face.
        let other = bound.clone();
        std::thread::spawn(move || {
            use_fonts_of(&other);
            assert_eq!(medium_font(13.0), FontId::new(13.0, FontFamily::Name("medium".into())));
        }).join().unwrap();
        assert_eq!(medium_font(13.0), FontId::proportional(13.0), "this thread's context still has no medium face");
        // One thread, two contexts: each frame draws with its own.
        use_fonts_of(&bound);
        assert_eq!(medium_font(13.0), FontId::new(13.0, FontFamily::Name("medium".into())));
        use_fonts_of(&plain);
        assert_eq!(medium_font(13.0), FontId::proportional(13.0));
    }

    #[test]
    fn every_ui_symbol_has_a_glyph() {
        let missing_files: Vec<&str> = std::iter::once("NotoSans-Regular.ttf")
            .chain(SYMBOL_FONTS.iter().map(|(_, f)| *f))
            .filter(|f| !NOTO_DIRS.iter().any(|d| std::path::Path::new(d).join(f).exists()))
            .collect();
        if !missing_files.is_empty() {
            assert!(std::env::var_os("CI").is_none(), "CI must install the Noto fonts: missing {missing_files:?}");
            eprintln!("skipped: Noto fonts not installed ({missing_files:?})");
            return;
        }
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear(); // rule 11
        let mut missing = Vec::new();
        for (file, src) in [
            ("ui.rs", include_str!("ui.rs")),
            ("theme.rs", include_str!("theme.rs")),
            ("rope.rs", include_str!("rope.rs")),
            ("audio_doctor.rs", include_str!("audio_doctor.rs")),
            ("ui/audio_doctor.rs", include_str!("ui/audio_doctor.rs")),
            ("ui/show_controls.rs", include_str!("ui/show_controls.rs")),
            ("ui/show_mode.rs", include_str!("ui/show_mode.rs")),
            ("ui/plugin_folders.rs", include_str!("ui/plugin_folders.rs")),
            ("ui/quick_add.rs", include_str!("ui/quick_add.rs")),
            ("ui/fx_chain.rs", include_str!("ui/fx_chain.rs")),
        ] {
            for (c, line) in literal_symbols(src) {
                for font in [FontId::proportional(12.0), medium_font(12.0), FontId::monospace(12.0)] {
                    if !ctx.fonts_mut(|f| f.has_glyph(&font, c)) {
                        missing.push(format!("{c} U+{:04X} ({file}:{line}, {:?})", c as u32, font.family));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "symbols without a glyph:\n{}", missing.join("\n"));
    }

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kabelsalat-theme-test-{}-{}-{n}",
                tag,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn monospace_digits_come_from_mono_face_without_jetbrains_mono() {
        let default_ctx = egui::Context::default();
        let mut out = default_ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear(); // rule 11
        let hack_galley = default_ctx.fonts_mut(|f| {
            f.layout_no_wrap("CC 64".to_owned(), FontId::monospace(12.0), CREAM)
        });
        let hack_glyphs = &hack_galley.rows[0].glyphs;
        assert_eq!(hack_glyphs.len(), 5);
        let hack_adv = hack_glyphs[0].advance_width;
        assert!(hack_adv > 0.0);
        for g in hack_glyphs {
            assert!(
                (g.advance_width - hack_adv).abs() < 1e-3,
                "Hack baseline glyph {:?} advance {} != {}",
                g.chr,
                g.advance_width,
                hack_adv
            );
        }

        let system_noto = noto_search_dirs(std::env::var("KABELSALAT_FONT_DIR").ok().as_deref());
        let empty_noto: Vec<PathBuf> = Vec::new();
        let mut saw_system_symbols = false;

        for (label, noto_dirs) in [("system_noto", &system_noto), ("no_noto", &empty_noto)] {
            let (fonts, _) = build_font_definitions(noto_dirs, &[]);
            assert!(!fonts.font_data.contains_key("jbmono"), "{label}: jbmono must not be loaded");
            let mono_fam = &fonts.families[&FontFamily::Monospace];
            assert_eq!(
                mono_fam.first().map(String::as_str),
                Some("Hack"),
                "{label}: Hack must precede fallbacks in Monospace: {mono_fam:?}"
            );
            let hack_pos = mono_fam.iter().position(|f| f == "Hack").unwrap();
            for (sym, _) in SYMBOL_FONTS {
                if let Some(sym_pos) = mono_fam.iter().position(|f| f == sym) {
                    assert!(
                        hack_pos < sym_pos,
                        "{label}: Hack ({hack_pos}) must precede {sym} ({sym_pos}): {mono_fam:?}"
                    );
                    if label == "system_noto" {
                        saw_system_symbols = true;
                    }
                }
            }

            let ctx = egui::Context::default();
            install_fonts_from(&ctx, noto_dirs, &[]);
            let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
            out.textures_delta.clear(); // rule 11
            let cc64 = ctx.fonts_mut(|f| {
                f.layout_no_wrap("CC 64".to_owned(), FontId::monospace(12.0), CREAM)
            });
            let digits = ctx.fonts_mut(|f| {
                f.layout_no_wrap("0123456789".to_owned(), FontId::monospace(12.0), CREAM)
            });
            let cc64_chars: Vec<char> = cc64.rows[0].glyphs.iter().map(|g| g.chr).collect();
            assert_eq!(cc64_chars, vec!['C', 'C', ' ', '6', '4']);
            let c_adv = cc64.rows[0].glyphs[0].advance_width;
            assert!((c_adv - hack_adv).abs() < 1e-3);
            for g in cc64.rows[0].glyphs.iter().chain(digits.rows[0].glyphs.iter()) {
                assert!(
                    (g.advance_width - c_adv).abs() < 1e-3,
                    "{label}: glyph {:?} advance {} != 'C' advance {}",
                    g.chr,
                    g.advance_width,
                    c_adv
                );
                assert!(
                    (g.advance_width - hack_adv).abs() < 1e-3,
                    "{label}: glyph {:?} advance {} != Hack advance {}",
                    g.chr,
                    g.advance_width,
                    hack_adv
                );
            }
        }

        if std::env::var_os("CI").is_some() {
            assert!(saw_system_symbols, "CI must have Noto symbol fonts installed");
        }
        if saw_system_symbols {
            // Negative control: reproduce the pre-#327 order (symbols ahead of Hack)
            // and verify digits/letters no longer match Hack's monospace advance.
            let (mut broken_fonts, _) = build_font_definitions(&system_noto, &[]);
            let sym_names: Vec<String> = SYMBOL_FONTS
                .iter()
                .filter(|(name, _)| broken_fonts.font_data.contains_key(*name))
                .map(|(name, _)| (*name).to_string())
                .collect();
            let rest: Vec<String> = broken_fonts.families[&FontFamily::Monospace]
                .iter()
                .filter(|f| !sym_names.contains(f))
                .cloned()
                .collect();
            broken_fonts.families.insert(
                FontFamily::Monospace,
                sym_names.into_iter().chain(rest).collect(),
            );
            let broken_ctx = egui::Context::default();
            broken_ctx.set_fonts(broken_fonts);
            let mut out = broken_ctx.run_ui(egui::RawInput::default(), |_| {});
            out.textures_delta.clear(); // rule 11
            let broken = broken_ctx.fonts_mut(|f| {
                f.layout_no_wrap("CC 64".to_owned(), FontId::monospace(12.0), CREAM)
            });
            assert!(
                broken.rows[0]
                    .glyphs
                    .iter()
                    .any(|g| (g.advance_width - hack_adv).abs() > 0.1),
                "expected pre-#327 symbol-first order to diverge from Hack advance {hack_adv}: {:?}",
                broken.rows[0]
                    .glyphs
                    .iter()
                    .map(|g| (g.chr, g.advance_width))
                    .collect::<Vec<_>>()
            );
        }

        // Missing NotoSans-Regular with a symbol font present: Proportional must
        // still put egui's Ubuntu-Light ahead of symbol fallbacks.
        let sym_only_dir = TempDirGuard::new("sym-only");
        std::fs::write(sym_only_dir.0.join("NotoSansSymbols2-Regular.ttf"), b"sym2").unwrap();
        let (prop_fonts, _) = build_font_definitions(&[sym_only_dir.0.clone()], &[]);
        let prop_fam = &prop_fonts.families[&FontFamily::Proportional];
        assert_eq!(prop_fam.first().map(String::as_str), Some("Ubuntu-Light"));
        let ubuntu_pos = prop_fam.iter().position(|f| f == "Ubuntu-Light").unwrap();
        let sym2_pos = prop_fam.iter().position(|f| f == "noto-symbols2").unwrap();
        assert!(ubuntu_pos < sym2_pos, "Ubuntu-Light ({ubuntu_pos}) must precede noto-symbols2 ({sym2_pos})");
    }

    #[test]
    fn jetbrains_mono_probes_distro_override_and_user_paths() {
        let dirs = mono_search_dirs(
            Some("/override/fonts"),
            &[PathBuf::from("/home/u/.local/share/fonts")],
        );
        assert_eq!(dirs.first(), Some(&PathBuf::from("/override/fonts")));
        for expected in [
            "/usr/share/fonts/TTF",
            "/usr/share/fonts/truetype/jetbrains-mono",
            "/usr/share/fonts/jetbrains-mono-fonts",
            "/usr/local/share/fonts",
            "/run/host/fonts/truetype/jetbrains-mono",
            "/home/u/.local/share/fonts",
            "/home/u/.local/share/fonts/TTF",
        ] {
            assert!(
                dirs.contains(&PathBuf::from(expected)),
                "mono_search_dirs missing {expected}: {dirs:?}"
            );
        }

        let tmp = TempDirGuard::new("jbmono");
        std::fs::write(tmp.0.join("JetBrainsMono-Regular.ttf"), b"jbmono-regular").unwrap();
        let (fonts, _) = build_font_definitions(&[], &[tmp.0.clone()]);
        assert_eq!(
            fonts.font_data.get("jbmono").map(|d| d.as_ref()),
            Some(&egui::FontData::from_static(b"jbmono-regular"))
        );
        assert_eq!(
            fonts.families[&FontFamily::Monospace].iter().take(2).map(String::as_str).collect::<Vec<_>>(),
            vec!["jbmono", "Hack"]
        );

        std::fs::write(tmp.0.join("JetBrainsMonoNerdFont-Regular.ttf"), b"jbmono-nerd").unwrap();
        let (fonts, _) = build_font_definitions(&[], &[tmp.0.clone()]);
        assert_eq!(
            fonts.font_data.get("jbmono").map(|d| d.as_ref()),
            Some(&egui::FontData::from_static(b"jbmono-nerd"))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers of the `d` (or any) attribute of the element with `id`.
    fn svg_numbers(svg: &str, id: &str, attr: &str) -> Vec<f32> {
        let el = &svg[svg.find(&format!("id=\"{id}\"")).expect(id)..];
        let el = &el[..el.find('>').unwrap()];
        let v = &el[el.find(&format!(" {attr}=\"")).expect(attr) + attr.len() + 3..];
        let v = &v[..v.find('"').unwrap()];
        v.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().unwrap())
            .collect()
    }

    fn flat(p: [Pos2; 4]) -> Vec<f32> {
        p.iter().flat_map(|q| [q.x, q.y]).collect()
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 0.06)
    }

    /// assets/logo.svg is the full-detail mark in a 392 px glyph box centered
    /// on the 512 tile — same control points and proportions as the painter.
    #[test]
    fn hurricane_contrast_covers_text_controls_focus_and_routing() {
        let check = |fg, bg, minimum| {
            let ratio = contrast_ratio(fg, bg);
            assert!(ratio >= minimum, "{fg:?} on {bg:?} has {ratio:.3}:1, needs {minimum}:1");
        };
        let v = visuals();
        for bg in [PAPER_SINK, PAPER, DARK_PANEL, DARK_PANEL_HI, UNIT_FACE, UNIT_FACE_HOVER,
                   STRIP_BG, STRIP_BUS_BG, STRIP_MASTER_BG] {
            for fg in [INK, INK_2, CREAM_META, CREAM_DIM, MUTED, MIDI_BLUE, LIVE_TEAL,
                       ACCENT_BRIGHT, CLIP_BRIGHT, AGENT_TEXT] {
                check(fg, bg, 4.5);
            }
            for fg in [CONTROL_EDGE, v.widgets.inactive.bg_stroke.color, v.widgets.hovered.bg_stroke.color,
                       v.widgets.open.bg_stroke.color, ACCENT, CLIP_RED, CREAM] {
                check(fg, bg, 3.);
            }
            for fg in CABLE_AUDIO_PALETTE.into_iter().chain(CABLE_MIDI_PALETTE) {
                check(fg, bg, 3.);
            }
        }
        for bg in [ACCENT_DEEP, CLIP_RED] {
            check(ON_ACCENT, bg, 4.5);
            check(ON_ACCENT, mix(bg, INK, 0.08), 4.5);
        }
        for bg in [CHIP_ON, mix(CHIP_ON, DARK_PANEL, 0.10), LIVE_TEAL, ACCENT] {
            check(DARK_PANEL, bg, 4.5);
        }
        check(CLIP_BRIGHT, DANGER_BG, 4.5);
        check(KEY_INK, KEY_IVORY, 4.5);
        check(KEY_INK, mix(KEY_IVORY, LIVE_TEAL, 0.22), 4.5);
        check(PAPER_SINK, mix(KEY_IVORY, PAPER, 0.44), 4.5);
        check(CREAM, CONTROL_EDGE, 3.);
    }

    #[test]
    fn mark_geometry_matches_logo_svg() {
        let svg = include_str!("../assets/logo.svg");
        let g = mark_geometry(Pos2::new(256.0, 256.0), 392.0, true);
        assert!(close(&svg_numbers(svg, "cable-over", "d"), &flat(g.over)));
        assert!(close(&svg_numbers(svg, "cable-under", "d"), &flat(g.under)));
        let gap = egui::epaint::CubicBezierShape::from_points_stroke(
            g.over, false, Color32::TRANSPARENT, Stroke::NONE,
        )
        .split_range(MARK_GAP_T);
        assert!(close(&svg_numbers(svg, "weave-gap", "d"), &flat(gap.points)));
        let w = MARK_CABLE_W * g.h;
        assert!(close(&svg_numbers(svg, "cable-over", "stroke-width"), &[w]));
        assert!(close(&svg_numbers(svg, "weave-gap", "stroke-width"), &[w + 2.0 * MARK_GAP * g.h]));
        assert!(close(&svg_numbers(svg, "pulse", "r"), &[MARK_PULSE_R * g.h]));
    }

    /// Both detail levels keep the whole glyph (plugs included) inside `size`.
    #[test]
    fn mark_stays_inside_its_box() {
        for (size, detailed) in [(16.0, false), (392.0, true)] {
            let g = mark_geometry(Pos2::ZERO, size, detailed);
            let ext = if detailed { MARK_EXT_FULL } else { MARK_EXT_SMALL };
            assert!((g.h * ext - size * 0.5).abs() < 1e-3);
            assert_eq!(g.over[0], Pos2::new(-g.h, -g.h));
        }
    }

    #[test]
    fn dropdown_opens_uses_palette_fill_selects_and_closes_on_escape() {
        fn collect(shape: &egui::Shape, texts: &mut Vec<(String, Rect)>, rects: &mut Vec<(Rect, Color32)>) {
            match shape {
                egui::Shape::Text(t) => texts.push((t.galley.text().to_owned(), t.galley.rect.translate(t.pos.to_vec2()))),
                egui::Shape::Rect(r) => rects.push((r.rect, r.fill)),
                egui::Shape::Vec(v) => for s in v { collect(s, texts, rects); },
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        ctx.set_visuals(visuals());
        let items = ["Alpha", "Beta", "Gamma", "Very-long-label-that-should-truncate-cleanly-on-narrow-buttons"];
        let mut selected = 0usize;

        let step = |selected: &mut usize, events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0)));
            // Past egui's area fade-in, which paints a new popup alpha-scaled.
            raw.time = Some(ctx.input(|i| i.time) + 0.25);
            raw.events = events;
            let mut btn_rect = Rect::NOTHING;
            let mut out = ctx.run_ui(raw, |ui| {
                egui::Panel::top("dd_test_bar").show(ui, |ui| {
                    let resp = Dropdown::new("test_dd", items[*selected])
                        .width(160.0)
                        .show_ui(ui, |menu| {
                            for (i, label) in items.iter().enumerate() {
                                if menu.item(*selected == i, label) {
                                    *selected = i;
                                }
                            }
                        });
                    btn_rect = resp.rect;
                });
            });
            out.textures_delta.clear();
            let mut texts = Vec::new();
            let mut rects = Vec::new();
            for cs in &out.shapes {
                collect(&cs.shape, &mut texts, &mut rects);
            }
            let fg_open = ctx.memory(|m| {
                m.areas().visible_layer_ids().into_iter().any(|l| l.order == egui::Order::Foreground)
            });
            (texts, rects, fg_open, btn_rect)
        };

        let (texts, rects, fg_open, btn_rect) = step(&mut selected, vec![]);
        assert!(texts.iter().any(|(t, _)| t == "Alpha"));
        assert!(!fg_open);
        assert!(!rects.iter().any(|(_, fill)| *fill == DARK_PANEL));

        let pos = btn_rect.center();
        let click_ev = |p: Pos2| vec![
            egui::Event::PointerMoved(p),
            egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ];
        let _ = step(&mut selected, click_ev(pos));
        let (texts, rects, fg_open, _) = step(&mut selected, vec![]);
        assert!(egui::Popup::is_any_open(&ctx) && fg_open);
        assert!(rects.iter().any(|(_, fill)| *fill == DARK_PANEL), "popup uses DARK_PANEL fill: {rects:?}");
        assert!(!rects.iter().any(|(_, fill)| *fill == Color32::BLACK));
        assert!(texts.iter().any(|(t, _)| t == "Gamma"));

        let _ = step(&mut selected, vec![
            egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE },
        ]);
        assert!(!egui::Popup::is_any_open(&ctx));
        assert_eq!(selected, 0);

        step(&mut selected, vec![egui::Event::PointerMoved(pos)]);
        step(&mut selected, vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }]);
        step(&mut selected, vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]);
        let (texts, _, _, _) = step(&mut selected, vec![]);
        assert!(egui::Popup::is_any_open(&ctx), "trigger reopens the dropdown after Esc");
        let gamma_pos = texts.iter().find(|(t, _)| t == "Gamma").unwrap().1.center();
        step(&mut selected, vec![egui::Event::PointerMoved(gamma_pos)]);
        step(&mut selected, vec![egui::Event::PointerButton { pos: gamma_pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE }]);
        step(&mut selected, vec![egui::Event::PointerButton { pos: gamma_pos, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE }]);
        assert_eq!(selected, 2);
        assert!(!egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn segmented_tray_width_matches_items_gaps_and_margins() {
        assert_eq!(segmented_tray_width(&[]), 0.0);
        assert_eq!(segmented_tray_width(&[40.0]), SEGMENT_TRAY_PAD * 2.0 + 40.0);
        assert_eq!(
            segmented_tray_width(&[40.0, 60.0]),
            SEGMENT_TRAY_PAD * 2.0 + 40.0 + SEGMENT_GAP + 60.0
        );
    }
}
