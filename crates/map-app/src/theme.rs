use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Margin, Shadow, Stroke, Style, TextStyle, Vec2,
    Visuals,
};
use map_domain::world::DealTier;

// ── Surface elevation ladder (obsidian-slate tactical palette) ───────────────
/// Deepest space canvas background (2D map void & 3D skybox base).
pub const BG_VOID: Color32 = Color32::from_rgb(6, 9, 16);
/// Recessed wells, text inputs, subtle inset panels.
pub const BG_DARK: Color32 = Color32::from_rgb(9, 13, 22);
/// Primary chrome panels (top command bar, right inspector panel).
pub const BG_PANEL: Color32 = Color32::from_rgb(14, 19, 31);
/// Elevated cards, floating HUDs, popovers, detail blocks.
pub const BG_SURFACE: Color32 = Color32::from_rgb(20, 27, 43);
/// Interactive widget resting surface (buttons, chips, pills).
pub const BG_WIDGET: Color32 = Color32::from_rgb(26, 35, 56);
/// Interactive widget hover surface.
pub const BG_HOVER: Color32 = Color32::from_rgb(35, 48, 77);
/// Interactive widget pressed/active surface.
pub const BG_ACTIVE: Color32 = Color32::from_rgb(43, 59, 94);

// ── Borders & hairline dividers ────────────────────────────────────────────
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(28, 38, 60);
pub const BORDER: Color32 = Color32::from_rgb(41, 55, 84);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(64, 86, 128);

// ── Typography hierarchy (WCAG AA/AAA verified on BG_PANEL & BG_SURFACE) ───
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(237, 242, 250);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(176, 189, 212);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(122, 139, 168);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(82, 98, 126);

// ── Accent & unified selection language ────────────────────────────────────
/// Primary interactive accent — Luminous Tactical Cyan (~9.5:1 on BG_PANEL).
pub const ACCENT: Color32 = Color32::from_rgb(56, 189, 248);
/// Subdued cyan surface for hovered/active chips.
pub const ACCENT_DIM: Color32 = Color32::from_rgb(28, 56, 86);
/// Soft translucent cyan fill for active filter/tab backgrounds (premultiplied: r,g,b <= a).
pub const ACCENT_SOFT: Color32 = Color32::from_rgba_premultiplied(7, 25, 33, 34);

/// Unified selection highlight across 2D hexes, 3D reticles, and Inspector.
pub const SELECTION: Color32 = Color32::from_rgb(251, 191, 36);
/// Soft translucent amber fill for selected list rows and target highlights (premultiplied: r,g,b <= a).
pub const SELECTION_SOFT: Color32 = Color32::from_rgba_premultiplied(31, 24, 5, 32);

// ── Semantic & domain colours ──────────────────────────────────────────────
/// Standard jumpgate route & 3D portal colour.
pub const GATE_BLUE: Color32 = Color32::from_rgb(96, 148, 244);
/// Superhighway route & 3D portal colour.
pub const GATE_GREEN: Color32 = Color32::from_rgb(45, 212, 191);
/// Active filter match highlight colour.
pub const FILTER_MATCH: Color32 = Color32::from_rgb(56, 189, 248);
/// Player ship / player beacon accent.
pub const PLAYER_CYAN: Color32 = Color32::from_rgb(34, 211, 238);
/// Buy offers, live connected status, positive richness.
pub const SUCCESS_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
/// Sell offers, medium richness, cautions.
pub const WARN_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
/// Errors, hostile alerts, critical shortages.
pub const DANGER_RED: Color32 = Color32::from_rgb(248, 113, 113);
/// Wreck / derelict neutral slate.
pub const WRECK_SLATE: Color32 = Color32::from_rgb(148, 163, 184);
/// Unopened / closed Data Vault or Erlking Vault (vibrant treasure amber-gold).
pub const VAULT_CLOSED: Color32 = Color32::from_rgb(255, 168, 38);
/// Opened / looted Data Vault or Erlking Vault (muted patina slate-teal).
pub const VAULT_OPENED: Color32 = Color32::from_rgb(108, 154, 152);

// ── Colour utilities ───────────────────────────────────────────────────────
/// Return `c` with a new unmultiplied alpha byte (always valid RGBA).
#[inline]
pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Linearly blend two opaque colours (`t = 0.0` → `a`, `t = 1.0` → `b`).
#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let r = (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t).round() as u8;
    let g = (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t).round() as u8;
    let bl = (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t).round() as u8;
    Color32::from_rgb(r, g, bl)
}

/// Return a high-contrast foreground colour (dark ink or bright white) for `bg`.
#[inline]
pub fn contrast_text(bg: Color32) -> Color32 {
    let lum = 0.299 * (bg.r() as f32) + 0.587 * (bg.g() as f32) + 0.114 * (bg.b() as f32);
    if lum > 155.0 {
        Color32::from_rgb(12, 16, 24)
    } else {
        Color32::from_rgb(244, 247, 252)
    }
}

// ── Reusable frame & chrome builders ───────────────────────────────────────
/// Elevated card container for inspector sections and selected-entity summaries.
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
}

/// Highlighted card container (e.g. pinned selected object in 3D inspector).
pub fn selected_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0, with_alpha(SELECTION, 140)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 9))
}

/// Translucent floating HUD pill/bar layered over 2D map or 3D viewport.
pub fn hud_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(with_alpha(BG_PANEL, 244))
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(8, 6))
        .shadow(Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 120),
        })
}

/// Fully opaque elevated popover container (Omni-Search, Settings, Shortcuts).
/// Uses solid `BG_SURFACE` so underlying panels never bleed through on sRGB Vulkan.
pub fn popover_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0, BORDER_STRONG))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, 165),
        })
}

/// Render a crisp uppercase section header with subtle muted tracking.
pub fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .size(10.5)
            .strong()
            .color(TEXT_MUTED),
    );
}

/// Render a compact rounded pill badge with tinted fill and crisp stroke.
///
/// Allocates an exact widget size from the shaped text galley so
/// `ui.horizontal_wrapped` wraps pills cleanly onto the next line before
/// overflowing narrow panels.
pub fn pill_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    let font = FontId::proportional(10.5);
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let pad = Vec2::new(7.0, 2.0);
    let size = galley.size() + pad * 2.0;
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let cr = CornerRadius::same(10);
        let painter = ui.painter();
        painter.rect_filled(rect, cr, with_alpha(color, 30));
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, with_alpha(color, 110)),
            egui::StrokeKind::Inside,
        );
        let text_pos = egui::Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, color);
    }
}

// ── Shared formatting helpers ──────────────────────────────────────────────
/// Format X4 in-game elapsed seconds as `1d 10h 17m`, `10h 17m`, or `42m`.
pub fn format_game_time(seconds: f64) -> String {
    let total_mins = (seconds.max(0.0) / 60.0).floor() as u64;
    let days = total_mins / (24 * 60);
    let hours = (total_mins / 60) % 24;
    let mins = total_mins % 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{mins}m")
    }
}

/// Format an integer credit amount with thousands commas and `Cr` suffix.
pub fn format_credits(amount: i64) -> String {
    let neg = amount < 0;
    let digits = amount.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 4);
    if neg {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out.push_str(" Cr");
    out
}

/// Format an exact centi-credit (`1/100 Cr`) price cleanly: whole credits when
/// `price_cents % 100 == 0` (e.g. `"22 Cr"`, `"8,279 Cr"`), otherwise 2 decimal
/// places with thousands separators on the whole part (e.g. `"11.01 Cr"`,
/// `"8,807.84 Cr"`). Handles negative values including `i64::MIN` safely.
pub fn format_credits_exact(price_cents: i64) -> String {
    let sign = if price_cents < 0 { "-" } else { "" };
    let abs_cents = price_cents.unsigned_abs();
    let whole = fmt_thousands(abs_cents / 100);
    let frac = abs_cents % 100;
    if frac == 0 {
        format!("{sign}{whole} Cr")
    } else {
        format!("{sign}{whole}.{frac:02} Cr")
    }
}

/// Format a signed percentage rounded to the nearest whole percent without
/// producing `"-0%"` (e.g. `"+38%"`, `"-31%"`, `"0%"`).
pub fn format_signed_pct_rounded(pct: f64) -> String {
    let rounded = pct.round() as i64;
    if rounded > 0 {
        format!("+{rounded}%")
    } else if rounded < 0 {
        format!("{rounded}%")
    } else {
        "0%".to_string()
    }
}

/// Format a signed percentage to one decimal place without producing `"-0.0%"`
/// (e.g. `"+37.5%"`, `"-31.2%"`, `"0.0%"`).
pub fn format_signed_pct_tenths(pct: f64) -> String {
    let tenths = (pct * 10.0).round() as i64;
    if tenths == 0 {
        return "0.0%".to_string();
    }
    let sign = if tenths > 0 { "+" } else { "-" };
    let abs = tenths.unsigned_abs();
    format!("{sign}{}.{}%", abs / 10, abs % 10)
}

/// Semantic colour for a player-perspective trade deal tier (WCAG AA+ on
/// `BG_DARK`, `BG_PANEL`, and `BG_SURFACE`).
pub fn deal_tier_color(tier: DealTier) -> Color32 {
    match tier {
        DealTier::Great => SUCCESS_GREEN,
        DealTier::Good => GATE_GREEN,
        DealTier::Average => TEXT_MUTED,
        DealTier::BelowAverage => WARN_AMBER,
        DealTier::Poor => DANGER_RED,
    }
}

/// Short human-readable label for a trade deal tier (tests only; UI uses `Tr::deal_tier`).
#[cfg(test)]
pub fn deal_tier_label(tier: DealTier) -> &'static str {
    match tier {
        DealTier::Great => "Great",
        DealTier::Good => "Good",
        DealTier::Average => "Avg",
        DealTier::BelowAverage => "Low",
        DealTier::Poor => "Poor",
    }
}

/// Compact directional glyph for a trade deal tier (all glyphs verified present
/// in the bundled `assets/font.ttf` fallback font).
pub fn deal_tier_glyph(tier: DealTier) -> &'static str {
    match tier {
        DealTier::Great => "▲▲",
        DealTier::Good => "▲",
        DealTier::Average => "·",
        DealTier::BelowAverage => "▼",
        DealTier::Poor => "▼▼",
    }
}

/// Smooth 5-stop profitability heat map colour for a normalized deal score in
/// `[-1.0, +1.0]` (`-1.0` = poor crimson, `0.0` = average warm gold,
/// `+1.0` = great emerald). Non-finite values fall back to `0.0` (gold).
pub fn heatmap_color(score: f32) -> Color32 {
    const STOPS: [(f32, [u8; 3]); 5] = [
        (-1.0, [220, 68, 72]),  // Poor — crimson
        (-0.5, [232, 130, 56]), // Low — warm orange
        (0.0, [218, 188, 74]),  // Average — warm gold
        (0.5, [66, 204, 152]),  // Good — teal-mint
        (1.0, [44, 224, 136]),  // Great — vibrant emerald
    ];
    let s = if score.is_finite() {
        score.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    for pair in STOPS.windows(2) {
        let (x0, c0) = pair[0];
        let (x1, c1) = pair[1];
        if s <= x1 {
            let t = ((s - x0) / (x1 - x0)).clamp(0.0, 1.0);
            let lerp = |a: u8, b: u8| -> u8 {
                (a as f32 + (b as f32 - a as f32) * t)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            return Color32::from_rgb(lerp(c0[0], c1[0]), lerp(c0[1], c1[1]), lerp(c0[2], c1[2]));
        }
    }
    let last = STOPS[STOPS.len() - 1].1;
    Color32::from_rgb(last[0], last[1], last[2])
}

/// Format a non-negative integer with thousands separators.
pub fn fmt_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Layout single-line `text` truncated with `"…"` so its rendered width fits
/// within `max_width` px, returning the ready-to-paint [`egui::Galley`].
///
/// Shapes `text` once; if it already fits (or `max_width` is non-positive or
/// non-finite), returns that galley directly. Otherwise inspects the first
/// row's glyph positions in O(L) with no binary-search re-shaping loop and
/// lays out `prefix + "…"` once (with at most one defensive step-back if
/// kerning or GUI rounding nudges the width slightly past `max_width`).
pub fn layout_truncated_text(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if !max_width.is_finite() || max_width <= 0.0 || full.size().x <= max_width {
        return full;
    }

    let mut ellipsis_w = painter.fonts_mut(|f| f.glyph_width(&font, '…'));
    if !ellipsis_w.is_finite() || ellipsis_w <= 0.0 {
        ellipsis_w = painter
            .layout_no_wrap("…".to_string(), font.clone(), color)
            .size()
            .x;
    }
    let budget = (max_width - ellipsis_w).max(0.0);

    let mut keep_chars = if budget <= 0.0 {
        0
    } else if let Some(row) = full.rows.first() {
        let mut n = 0usize;
        for glyph in &row.glyphs {
            if glyph.max_x() <= budget {
                n += 1;
            } else {
                break;
            }
        }
        n
    } else {
        0
    };

    let total_chars = text.chars().count();
    if full.rows.len() <= 1 && keep_chars >= total_chars && total_chars > 0 {
        keep_chars = total_chars - 1;
    }

    let build_candidate = |n_chars: usize| -> String {
        let byte_end = text
            .char_indices()
            .nth(n_chars)
            .map_or(text.len(), |(idx, _)| idx);
        let mut out = String::with_capacity(byte_end + '…'.len_utf8());
        out.push_str(&text[..byte_end]);
        out.push('…');
        out
    };

    let cand = build_candidate(keep_chars);
    let galley = painter.layout_no_wrap(cand, font.clone(), color);
    if galley.size().x <= max_width || keep_chars == 0 {
        return galley;
    }

    let stepped = build_candidate(keep_chars - 1);
    painter.layout_no_wrap(stepped, font, color)
}

/// Truncate `text` with `"…"` so its rendered width fits within `max_width` px.
pub fn truncate_text_to_width(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    max_width: f32,
) -> String {
    if !max_width.is_finite() || max_width <= 0.0 {
        return text.to_string();
    }
    layout_truncated_text(painter, text, font, Color32::WHITE, max_width)
        .text()
        .to_string()
}

/// Truncate `text` to at most `max_chars` Unicode scalar values, appending `"…"`
/// when truncated.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut iter = text.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match iter.next() {
            Some(c) => out.push(c),
            None => return text.to_string(),
        }
    }
    if iter.next().is_some() {
        out.pop();
        out.push('…');
        out
    } else {
        text.to_string()
    }
}

// ── Cross-platform Unicode & locale-aware CJK font loading ─────────────────

/// Bundled DejaVuSansMono fallback font providing all geometric UI symbols
/// (arrows, search reticle, close marks, deal-tier triangles, etc.).
static DEJAVU_MONO_ICONS_BYTES: &[u8] = include_bytes!("../assets/font.ttf");

const DEJAVU_MONO_ICONS_KEY: &str = "dejavu_mono_icons";
const ACTIVE_FONT_BUCKET_ID: &str = "foundations_map_active_font_bucket";
const CJK_PROVIDER_INSTALLED_ID: &str = "foundations_map_cjk_provider_installed";

/// CJK regional font variants corresponding to X4: Foundations locale IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CjkRegion {
    /// Japanese (`81`)
    Japanese,
    /// Korean (`82`)
    Korean,
    /// Simplified Chinese (`86`)
    SimplifiedChinese,
    /// Traditional Chinese (`88`)
    TraditionalChinese,
}

impl CjkRegion {
    fn from_locale_id(locale_id: u32) -> Option<Self> {
        match locale_id {
            81 => Some(Self::Japanese),
            82 => Some(Self::Korean),
            86 => Some(Self::SimplifiedChinese),
            88 => Some(Self::TraditionalChinese),
            _ => None,
        }
    }

    fn locale_id(self) -> u32 {
        match self {
            Self::Japanese => 81,
            Self::Korean => 82,
            Self::SimplifiedChinese => 86,
            Self::TraditionalChinese => 88,
        }
    }

    fn font_key(self) -> &'static str {
        match self {
            Self::Japanese => "cjk_system_jp",
            Self::Korean => "cjk_system_kr",
            Self::SimplifiedChinese => "cjk_system_sc",
            Self::TraditionalChinese => "cjk_system_tc",
        }
    }

    fn lazy_font_key(self) -> &'static str {
        match self {
            Self::Japanese => "lazy_cjk_system_jp",
            Self::Korean => "lazy_cjk_system_kr",
            Self::SimplifiedChinese => "lazy_cjk_system_sc",
            Self::TraditionalChinese => "lazy_cjk_system_tc",
        }
    }

    /// Face index inside the standard `NotoSansCJK-Regular.ttc` super-TTC.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn noto_super_ttc_index(self) -> u32 {
        match self {
            Self::Japanese => 0,
            Self::Korean => 1,
            Self::SimplifiedChinese => 2,
            Self::TraditionalChinese => 3,
        }
    }
}

/// Active font-configuration bucket stored per `egui::Context` so switching
/// between non-CJK locales (e.g. English ↔ German) does not trigger redundant
/// `ctx.set_fonts(...)` calls or glyph-atlas rebuilds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FontLocaleBucket {
    Default,
    Cjk(CjkRegion),
}

impl FontLocaleBucket {
    fn from_locale_id(locale_id: u32) -> Self {
        match CjkRegion::from_locale_id(locale_id) {
            Some(region) => Self::Cjk(region),
            None => Self::Default,
        }
    }
}

/// Shared cache of raw font file bytes keyed by path so switching between
/// SC/TC/JP/KR faces inside a `.ttc` super-collection performs zero redundant
/// disk I/O and shares one `Arc<Vec<u8>>` blob across face indices.
fn font_blob_cache() -> &'static Mutex<HashMap<PathBuf, Arc<Vec<u8>>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Vec<u8>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

type ResolvedFontFace = (PathBuf, u32);
type CjkResolutionCache = Mutex<HashMap<CjkRegion, Option<ResolvedFontFace>>>;

/// Cached resolved `(path, face_index)` per `CjkRegion` so repeated lookups
/// avoid re-running `fc-match` or scanning font directories.
fn cjk_resolution_cache() -> &'static CjkResolutionCache {
    static CACHE: OnceLock<CjkResolutionCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Validate an SFNT font face starting at `face_offset` inside `bytes`.
///
/// Checks SFNT magic (`0x00010000`, `OTTO`, `true`), non-zero table count,
/// in-bounds table directory, in-bounds table payloads, and presence of
/// required `head` and `cmap` tables.
fn validate_sfnt_face(bytes: &[u8], face_offset: usize) -> bool {
    let Some(header_end) = face_offset.checked_add(12) else {
        return false;
    };
    if header_end > bytes.len() {
        return false;
    }
    let tag = &bytes[face_offset..face_offset + 4];
    if tag != [0x00, 0x01, 0x00, 0x00] && tag != b"OTTO" && tag != b"true" {
        return false;
    }
    let num_tables = u16::from_be_bytes([bytes[face_offset + 4], bytes[face_offset + 5]]) as usize;
    if num_tables == 0 {
        return false;
    }
    let Some(records_end) = num_tables
        .checked_mul(16)
        .and_then(|n| header_end.checked_add(n))
    else {
        return false;
    };
    if records_end > bytes.len() {
        return false;
    }

    let mut has_head = false;
    let mut has_cmap = false;
    for i in 0..num_tables {
        let rec = header_end + i * 16;
        let rec_tag = &bytes[rec..rec + 4];
        let offset = u32::from_be_bytes([
            bytes[rec + 8],
            bytes[rec + 9],
            bytes[rec + 10],
            bytes[rec + 11],
        ]) as usize;
        let length = u32::from_be_bytes([
            bytes[rec + 12],
            bytes[rec + 13],
            bytes[rec + 14],
            bytes[rec + 15],
        ]) as usize;
        let Some(end) = offset.checked_add(length) else {
            return false;
        };
        if end > bytes.len() {
            return false;
        }
        if rec_tag == b"head" {
            has_head = true;
        } else if rec_tag == b"cmap" {
            has_cmap = true;
        }
    }
    has_head && has_cmap
}

/// Validate raw TrueType/OpenType font bytes and face `index` before passing
/// them to `egui::FontDefinitions` (where invalid bytes would panic `Family::new`).
///
/// Accepts single-face SFNT fonts (`0x00010000`, `OTTO`, `true` with `index == 0`)
/// and TrueType/OpenType Collections (`ttcf` v1/v2 with `index < num_fonts`).
fn validate_font_bytes(bytes: &[u8], index: u32) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    if &bytes[0..4] == b"ttcf" {
        let major = u16::from_be_bytes([bytes[4], bytes[5]]);
        let minor = u16::from_be_bytes([bytes[6], bytes[7]]);
        if !((major == 1 || major == 2) && minor == 0) {
            return false;
        }
        let num_fonts = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if num_fonts == 0 || index >= num_fonts {
            return false;
        }
        let Some(offsets_end) = (num_fonts as usize)
            .checked_mul(4)
            .and_then(|n| 12usize.checked_add(n))
        else {
            return false;
        };
        if offsets_end > bytes.len() {
            return false;
        }
        let pos = 12 + (index as usize) * 4;
        let face_offset =
            u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                as usize;
        validate_sfnt_face(bytes, face_offset)
    } else {
        index == 0 && validate_sfnt_face(bytes, 0)
    }
}

/// Read (or retrieve from cache) `path`, validate `(bytes, index)`, and wrap
/// the shared `Arc<Vec<u8>>` into an [`egui::FontData`].
fn load_validated_font_data(path: &Path, index: u32) -> Option<egui::FontData> {
    let cached = {
        let guard = font_blob_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.get(path).cloned()
    };
    let blob = if let Some(existing) = cached {
        existing
    } else {
        let bytes = std::fs::read(path).ok()?;
        if !validate_font_bytes(&bytes, index) {
            return None;
        }
        let arc = Arc::new(bytes);
        let mut guard = font_blob_cache().lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(guard.entry(path.to_path_buf()).or_insert(arc))
    };
    if !validate_font_bytes(&blob, index) {
        return None;
    }
    Some(egui::FontData::from_blob(blob, index))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn run_fc_match(query: &str) -> Option<(PathBuf, u32, String, String)> {
    use std::process::Command;

    let output = Command::new("fc-match")
        .args(["-f", "%{file}\t%{index}\t%{family}\t%{lang}\n", query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let line = stdout.lines().find(|l| !l.trim().is_empty())?;
    let mut parts = line.split('\t');
    let file = parts.next()?.trim();
    let index_str = parts.next()?.trim();
    let families = parts.next()?.trim().to_string();
    let langs = parts.next().unwrap_or("").trim().to_string();
    if file.is_empty() {
        return None;
    }
    let index = index_str.parse::<u32>().ok()?;
    Some((PathBuf::from(file), index, families, langs))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_cjk_region_uncached(region: CjkRegion) -> Option<(PathBuf, u32)> {
    // 1. Named fontconfig queries (verified by exact family match so fontconfig's
    //    default fallback cannot silently substitute the wrong CJK region or a
    //    non-CJK Latin font).
    let named_queries: &[(&str, &str)] = match region {
        CjkRegion::SimplifiedChinese => &[
            ("Noto Sans CJK SC:style=Regular", "Noto Sans CJK SC"),
            ("Noto Sans SC:style=Regular", "Noto Sans SC"),
            ("Source Han Sans SC:style=Regular", "Source Han Sans SC"),
            ("Source Han Sans CN:style=Regular", "Source Han Sans CN"),
            ("WenQuanYi Micro Hei:style=Regular", "WenQuanYi Micro Hei"),
            ("WenQuanYi Zen Hei:style=Regular", "WenQuanYi Zen Hei"),
            ("Droid Sans Fallback", "Droid Sans Fallback"),
        ],
        CjkRegion::TraditionalChinese => &[
            ("Noto Sans CJK TC:style=Regular", "Noto Sans CJK TC"),
            ("Noto Sans TC:style=Regular", "Noto Sans TC"),
            ("Source Han Sans TC:style=Regular", "Source Han Sans TC"),
            ("Source Han Sans TW:style=Regular", "Source Han Sans TW"),
            ("Noto Sans CJK HK:style=Regular", "Noto Sans CJK HK"),
            ("WenQuanYi Micro Hei:style=Regular", "WenQuanYi Micro Hei"),
            ("WenQuanYi Zen Hei:style=Regular", "WenQuanYi Zen Hei"),
            ("Droid Sans Fallback", "Droid Sans Fallback"),
        ],
        CjkRegion::Japanese => &[
            ("Noto Sans CJK JP:style=Regular", "Noto Sans CJK JP"),
            ("Noto Sans JP:style=Regular", "Noto Sans JP"),
            ("Source Han Sans JP:style=Regular", "Source Han Sans JP"),
            ("Source Han Sans:style=Regular", "Source Han Sans"),
            ("IPAexGothic", "IPAexGothic"),
            ("IPAGothic", "IPAGothic"),
            ("VL Gothic", "VL Gothic"),
            ("TakaoPGothic", "TakaoPGothic"),
        ],
        CjkRegion::Korean => &[
            ("Noto Sans CJK KR:style=Regular", "Noto Sans CJK KR"),
            ("Noto Sans KR:style=Regular", "Noto Sans KR"),
            ("Source Han Sans KR:style=Regular", "Source Han Sans KR"),
            ("Source Han Sans K:style=Regular", "Source Han Sans K"),
            ("NanumGothic:style=Regular", "NanumGothic"),
            ("UnDotum", "UnDotum"),
        ],
    };

    for &(query, expected_family) in named_queries {
        if let Some((path, index, families, _langs)) = run_fc_match(query)
            && families
                .split(',')
                .any(|f| f.trim().eq_ignore_ascii_case(expected_family))
            && load_validated_font_data(&path, index).is_some()
        {
            return Some((path, index));
        }
    }

    // 2. Direct filesystem scan across standard Linux font directories (handles
    //    environments without `fc-match` and preserves exact super-TTC indices).
    let mut roots = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(user_fonts) = dirs::font_dir()
        && !roots.contains(&user_fonts)
    {
        roots.push(user_fonts);
    }

    let super_ttc_idx = region.noto_super_ttc_index();
    let super_ttc_rel_paths = [
        "noto-cjk/NotoSansCJK-Regular.ttc",
        "opentype/noto/NotoSansCJK-Regular.ttc",
        "google-noto-cjk/NotoSansCJK-Regular.ttc",
        "noto/NotoSansCJK-Regular.ttc",
        "NotoSansCJK-Regular.ttc",
    ];
    for root in &roots {
        for rel in super_ttc_rel_paths {
            let path = root.join(rel);
            if path.is_file() && load_validated_font_data(&path, super_ttc_idx).is_some() {
                return Some((path, super_ttc_idx));
            }
        }
    }

    let direct_rel_paths: &[&str] = match region {
        CjkRegion::SimplifiedChinese => &[
            "noto-cjk/NotoSansSC-Regular.otf",
            "noto-cjk/NotoSansSC-Regular.ttf",
            "opentype/noto/NotoSansSC-Regular.otf",
            "truetype/noto/NotoSansSC-Regular.ttf",
            "noto/NotoSansSC-Regular.otf",
            "noto/NotoSansSC-Regular.ttf",
            "wenquanyi/wqy-microhei/wqy-microhei.ttc",
            "truetype/wqy/wqy-microhei.ttc",
            "wqy-microhei/wqy-microhei.ttc",
            "wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
            "truetype/wqy/wqy-zenhei.ttc",
            "truetype/droid/DroidSansFallbackFull.ttf",
            "droid/DroidSansFallbackFull.ttf",
        ],
        CjkRegion::TraditionalChinese => &[
            "noto-cjk/NotoSansTC-Regular.otf",
            "noto-cjk/NotoSansTC-Regular.ttf",
            "opentype/noto/NotoSansTC-Regular.otf",
            "truetype/noto/NotoSansTC-Regular.ttf",
            "noto/NotoSansTC-Regular.otf",
            "noto/NotoSansTC-Regular.ttf",
            "wenquanyi/wqy-microhei/wqy-microhei.ttc",
            "truetype/wqy/wqy-microhei.ttc",
            "wqy-microhei/wqy-microhei.ttc",
            "truetype/droid/DroidSansFallbackFull.ttf",
            "droid/DroidSansFallbackFull.ttf",
        ],
        CjkRegion::Japanese => &[
            "noto-cjk/NotoSansJP-Regular.otf",
            "noto-cjk/NotoSansJP-Regular.ttf",
            "opentype/noto/NotoSansJP-Regular.otf",
            "truetype/noto/NotoSansJP-Regular.ttf",
            "noto/NotoSansJP-Regular.otf",
            "noto/NotoSansJP-Regular.ttf",
            "opentype/ipafont-gothic/ipagp.ttf",
            "ipaexfont/ipaexg.ttf",
            "truetype/fonts-japanese-gothic.ttf",
            "vlgothic/VL-Gothic-Regular.ttf",
        ],
        CjkRegion::Korean => &[
            "noto-cjk/NotoSansKR-Regular.otf",
            "noto-cjk/NotoSansKR-Regular.ttf",
            "opentype/noto/NotoSansKR-Regular.otf",
            "truetype/noto/NotoSansKR-Regular.ttf",
            "noto/NotoSansKR-Regular.otf",
            "noto/NotoSansKR-Regular.ttf",
            "truetype/nanum/NanumGothic.ttf",
            "nanum/NanumGothic.ttf",
            "truetype/unfonts-core/UnDotum.ttf",
        ],
    };
    for root in &roots {
        for rel in direct_rel_paths {
            let path = root.join(rel);
            if path.is_file() && load_validated_font_data(&path, 0).is_some() {
                return Some((path, 0));
            }
        }
    }

    // 3. Generic `:lang=` fontconfig fallback, verified via `%{lang}` so a host
    //    with zero CJK fonts (where `fc-match` returns a Latin font like DejaVu)
    //    cleanly returns `None`.
    let (lang_query, required_langs): (&str, &[&str]) = match region {
        CjkRegion::SimplifiedChinese => ("sans-serif:lang=zh-cn", &["zh-cn", "zh-sg"]),
        CjkRegion::TraditionalChinese => ("sans-serif:lang=zh-tw", &["zh-tw", "zh-hk"]),
        CjkRegion::Japanese => ("sans-serif:lang=ja", &["ja"]),
        CjkRegion::Korean => ("sans-serif:lang=ko", &["ko"]),
    };
    if let Some((path, index, _families, langs)) = run_fc_match(lang_query)
        && langs.split('|').any(|l| {
            required_langs
                .iter()
                .any(|w| l.trim().eq_ignore_ascii_case(w))
        })
        && load_validated_font_data(&path, index).is_some()
    {
        return Some((path, index));
    }

    None
}

#[cfg(target_os = "windows")]
fn resolve_cjk_region_uncached(region: CjkRegion) -> Option<(PathBuf, u32)> {
    let mut dirs = Vec::with_capacity(2);
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    dirs.push(windir.join("Fonts"));
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(local_app_data)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }

    let candidates: &[(&str, u32)] = match region {
        CjkRegion::SimplifiedChinese => &[
            ("msyh.ttc", 0),
            ("msyh.ttf", 0),
            ("simhei.ttf", 0),
            ("simsun.ttc", 0),
            ("NotoSansSC-Regular.ttf", 0),
            ("NotoSansSC-Regular.otf", 0),
        ],
        CjkRegion::TraditionalChinese => &[
            ("msjh.ttc", 0),
            ("msjh.ttf", 0),
            ("mingliu.ttc", 0),
            ("NotoSansTC-Regular.ttf", 0),
            ("NotoSansTC-Regular.otf", 0),
        ],
        CjkRegion::Japanese => &[
            ("YuGothR.ttc", 1),
            ("YuGothR.ttc", 0),
            ("YuGothM.ttc", 1),
            ("YuGothM.ttc", 0),
            ("meiryo.ttc", 0),
            ("msgothic.ttc", 1),
            ("msgothic.ttc", 0),
            ("NotoSansJP-Regular.ttf", 0),
            ("NotoSansJP-Regular.otf", 0),
        ],
        CjkRegion::Korean => &[
            ("malgun.ttf", 0),
            ("gulim.ttc", 0),
            ("batang.ttc", 0),
            ("NotoSansKR-Regular.ttf", 0),
            ("NotoSansKR-Regular.otf", 0),
        ],
    };

    for &(filename, index) in candidates {
        for dir in &dirs {
            let path = dir.join(filename);
            if path.is_file() && load_validated_font_data(&path, index).is_some() {
                return Some((path, index));
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn resolve_cjk_region_uncached(region: CjkRegion) -> Option<(PathBuf, u32)> {
    let candidates: &[(&str, u32)] = match region {
        CjkRegion::SimplifiedChinese => &[
            ("/System/Library/Fonts/PingFang.ttc", 2),
            ("/System/Library/Fonts/PingFang.ttc", 0),
            ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ],
        CjkRegion::TraditionalChinese => &[
            ("/System/Library/Fonts/PingFang.ttc", 1),
            ("/System/Library/Fonts/PingFang.ttc", 0),
            ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ],
        CjkRegion::Japanese => &[
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
        ],
        CjkRegion::Korean => &[("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0)],
    };

    for &(raw_path, index) in candidates {
        let path = PathBuf::from(raw_path);
        if path.is_file() && load_validated_font_data(&path, index).is_some() {
            return Some((path, index));
        }
    }
    None
}

#[cfg(not(any(unix, target_os = "windows")))]
fn resolve_cjk_region_uncached(_region: CjkRegion) -> Option<(PathBuf, u32)> {
    None
}

fn resolve_cjk_region(region: CjkRegion) -> Option<(PathBuf, u32)> {
    if let Some(cached) = {
        let guard = cjk_resolution_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.get(&region).cloned()
    } {
        return cached;
    }

    let resolved = resolve_cjk_region_uncached(region);
    let mut guard = cjk_resolution_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard
        .entry(region)
        .or_insert_with(|| resolved.clone())
        .clone()
}

/// Resolve the best available native OS CJK font `(path, face_index)` for an
/// X4 CJK locale ID (`81` JP, `82` KR, `86` SC, `88` TC).
///
/// Returns `None` for non-CJK locales or when no valid CJK system font is
/// installed on the host.
pub fn resolve_cjk_system_font(locale_id: u32) -> Option<(PathBuf, u32)> {
    let region = CjkRegion::from_locale_id(locale_id)?;
    resolve_cjk_region(region)
}

fn load_cjk_font_data(region: CjkRegion) -> Option<egui::FontData> {
    let (path, index) = resolve_cjk_system_font(region.locale_id())?;
    load_validated_font_data(&path, index)
}

/// Map a CJK/Kana/Hangul character to the ordered `CjkRegion`s most likely to
/// contain its glyph, or `None` for non-CJK scripts.
fn cjk_regions_for_char(ch: char) -> Option<&'static [CjkRegion]> {
    let cp = ch as u32;
    // Hangul Jamo, Compatibility Jamo, Jamo Extended-A/B, Hangul Syllables
    if matches!(
        cp,
        0x1100..=0x11FF
            | 0x3130..=0x318F
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xD7B0..=0xD7FF
    ) {
        return Some(&[
            CjkRegion::Korean,
            CjkRegion::SimplifiedChinese,
            CjkRegion::Japanese,
            CjkRegion::TraditionalChinese,
        ]);
    }
    // Hiragana, Katakana, Katakana Phonetic Extensions, Halfwidth Katakana
    if matches!(
        cp,
        0x3040..=0x309F | 0x30A0..=0x30FF | 0x31F0..=0x31FF | 0xFF65..=0xFF9F
    ) {
        return Some(&[
            CjkRegion::Japanese,
            CjkRegion::SimplifiedChinese,
            CjkRegion::TraditionalChinese,
            CjkRegion::Korean,
        ]);
    }
    // CJK Radicals, Symbols & Punctuation, Bopomofo, Enclosed/Compat CJK,
    // CJK Unified Ideographs (BMP + Ext A..G), Halfwidth & Fullwidth Forms.
    if matches!(
        cp,
        0x2E80..=0x2FFF
            | 0x3000..=0x303F
            | 0x3100..=0x312F
            | 0x3190..=0x31EF
            | 0x3200..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    ) {
        return Some(&[
            CjkRegion::SimplifiedChinese,
            CjkRegion::TraditionalChinese,
            CjkRegion::Japanese,
            CjkRegion::Korean,
        ]);
    }
    None
}

/// On-demand cached CJK [`egui::FontProvider`] so CJK strings rendered in
/// non-CJK UI modes (e.g., the Settings → Language dropdown displaying `日本語`,
/// `한국어`, `中文(简体)`, `中文(繁體)` — and headless tests without `eframe`)
/// still resolve cleanly with zero tofu squares and zero startup I/O.
struct LazyCjkFontProvider;

impl egui::FontProvider for LazyCjkFontProvider {
    fn font_for(&self, request: &egui::FallbackRequest<'_>) -> Option<egui::FontInsert> {
        let base_char = request.cluster.chars().next()?;
        let regions = cjk_regions_for_char(base_char)?;
        for &region in regions {
            if let Some(font_data) = load_cjk_font_data(region) {
                let mut families = vec![
                    egui::InsertFontFamily {
                        family: FontFamily::Proportional,
                        priority: egui::FontPriority::Lowest,
                    },
                    egui::InsertFontFamily {
                        family: FontFamily::Monospace,
                        priority: egui::FontPriority::Lowest,
                    },
                ];
                if !families.iter().any(|f| f.family == *request.family) {
                    families.push(egui::InsertFontFamily {
                        family: request.family.clone(),
                        priority: egui::FontPriority::Lowest,
                    });
                }
                return Some(egui::FontInsert::new(
                    region.lazy_font_key(),
                    font_data,
                    families,
                ));
            }
        }
        None
    }
}

/// Build `egui::FontDefinitions` for `bucket`:
/// - `Proportional`: `Ubuntu-Light` → `egui-icons` → `dejavu_mono_icons` (→ regional CJK)
/// - `Monospace`: `Hack` → `Ubuntu-Light` → `egui-icons` → `dejavu_mono_icons` (→ regional CJK)
///
/// Keeping `Ubuntu-Light` / `Hack` first preserves primary line-height metrics,
/// and keeping `dejavu_mono_icons` ahead of CJK fonts ensures bundled geometric
/// UI symbols are never shadowed by wide CJK symbol glyphs.
fn build_font_definitions(bucket: FontLocaleBucket) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        DEJAVU_MONO_ICONS_KEY.into(),
        Arc::new(egui::FontData::from_static(DEJAVU_MONO_ICONS_BYTES)),
    );
    if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
        prop.push(DEJAVU_MONO_ICONS_KEY.into());
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push(DEJAVU_MONO_ICONS_KEY.into());
    }

    if let FontLocaleBucket::Cjk(region) = bucket
        && let Some(cjk_font) = load_cjk_font_data(region)
    {
        let key = region.font_key();
        fonts.font_data.insert(key.into(), Arc::new(cjk_font));
        if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
            prop.push(key.into());
        }
        if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
            mono.push(key.into());
        }
    }

    fonts
}

/// Configure fonts on `ctx` for the given X4 `locale_id`, appending a validated
/// locale-exact native OS CJK fallback face for `81` (JP), `82` (KR), `86` (SC),
/// and `88` (TC) and registering a cached on-demand [`LazyCjkFontProvider`].
///
/// Cheap and idempotent: repeated calls within the same font-locale bucket
/// (e.g. English ↔ German, or re-applying the active locale) are a no-op and
/// avoid rebuilding the glyph atlas.
pub fn apply_fonts_for_locale(ctx: &egui::Context, locale_id: u32) {
    let provider_id = egui::Id::unique(CJK_PROVIDER_INSTALLED_ID);
    let need_provider = ctx.data_mut(|d| {
        if d.get_temp::<bool>(provider_id).unwrap_or(false) {
            false
        } else {
            d.insert_temp(provider_id, true);
            true
        }
    });
    if need_provider {
        ctx.add_font_provider(Arc::new(LazyCjkFontProvider));
    }

    let bucket = FontLocaleBucket::from_locale_id(locale_id);
    let bucket_id = egui::Id::unique(ACTIVE_FONT_BUCKET_ID);
    let changed = ctx.data_mut(|d| {
        if d.get_temp::<FontLocaleBucket>(bucket_id) == Some(bucket) {
            false
        } else {
            d.insert_temp(bucket_id, bucket);
            true
        }
    });
    if !changed {
        return;
    }

    ctx.set_fonts(build_font_definitions(bucket));
}

/// Apply the global Foundations Map design system and locale-appropriate fonts
/// to the egui context.
pub fn apply_with_locale(ctx: &egui::Context, locale_id: u32) {
    apply_fonts_for_locale(ctx, locale_id);

    let mut style = Style {
        visuals: dark_visuals(),
        ..Default::default()
    };

    // Typographic hierarchy
    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(16.5, FontFamily::Proportional),
    );
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.0, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(12.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.0, FontFamily::Monospace),
    );

    // Refined modern spacing & scrollbars
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = Margin::same(10);
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.interact_size = Vec2::new(32.0, 24.0);
    style.spacing.combo_height = 280.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 6.0,
        handle_min_length: 24.0,
        bar_inner_margin: 3.0,
        bar_outer_margin: 2.0,
        ..egui::style::ScrollStyle::floating()
    };

    ctx.set_global_style(style);
}

/// Apply the global Foundations Map design system to the egui context using the
/// default (English) font configuration (tests only; runtime uses `apply_with_locale`).
#[cfg(test)]
pub fn apply(ctx: &egui::Context) {
    apply_with_locale(ctx, 44);
}

fn dark_visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = BG_PANEL;
    v.window_fill = BG_SURFACE;
    v.faint_bg_color = BG_DARK;
    v.extreme_bg_color = BG_DARK;
    v.code.bg_color = BG_DARK;
    v.override_text_color = Some(TEXT_PRIMARY);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN_AMBER;
    v.error_fg_color = DANGER_RED;

    // Noninteractive (separators, static frames)
    v.widgets.noninteractive.bg_fill = BG_SURFACE;
    v.widgets.noninteractive.weak_bg_fill = BG_DARK;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    // Inactive interactive widgets
    v.widgets.inactive.bg_fill = BG_WIDGET;
    v.widgets.inactive.weak_bg_fill = BG_WIDGET;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.inactive.corner_radius = CornerRadius::same(6);

    // Hovered widgets
    v.widgets.hovered.bg_fill = BG_HOVER;
    v.widgets.hovered.weak_bg_fill = BG_HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.hovered.corner_radius = CornerRadius::same(6);
    v.widgets.hovered.expansion = 0.0;

    // Active / pressed widgets
    v.widgets.active.bg_fill = ACCENT_DIM;
    v.widgets.active.weak_bg_fill = ACCENT_DIM;
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.active.corner_radius = CornerRadius::same(6);
    v.widgets.active.expansion = 0.0;

    // Open ComboBox / Menu trigger
    v.widgets.open.bg_fill = BG_ACTIVE;
    v.widgets.open.weak_bg_fill = BG_ACTIVE;
    v.widgets.open.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.open.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    v.widgets.open.corner_radius = CornerRadius::same(6);

    // Valid unmultiplied alpha selection fill
    v.selection.bg_fill = ACCENT_SOFT;
    v.selection.stroke = Stroke::new(1.0, ACCENT);

    v.window_corner_radius = CornerRadius::same(8);
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
    };
    v.menu_corner_radius = CornerRadius::same(8);
    v.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 130),
    };
    v.grid.striped = false;
    v.table.striped = false;
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_game_time_handles_days_hours_minutes() {
        assert_eq!(format_game_time(0.0), "0m");
        assert_eq!(format_game_time(42.0 * 60.0), "42m");
        assert_eq!(format_game_time(3.0 * 3600.0 + 7.0 * 60.0), "3h 07m");
        assert_eq!(
            format_game_time(2.0 * 86400.0 + 5.0 * 3600.0 + 9.0 * 60.0),
            "2d 05h 09m"
        );
    }

    #[test]
    fn format_credits_inserts_commas_and_cr() {
        assert_eq!(format_credits(0), "0 Cr");
        assert_eq!(format_credits(1_234_567), "1,234,567 Cr");
        assert_eq!(format_credits(-40_000), "-40,000 Cr");
    }

    #[test]
    fn format_credits_exact_handles_whole_fractional_and_negative_cents() {
        assert_eq!(format_credits_exact(0), "0 Cr");
        assert_eq!(format_credits_exact(2_200), "22 Cr");
        assert_eq!(format_credits_exact(827_900), "8,279 Cr");
        assert_eq!(format_credits_exact(1_101), "11.01 Cr");
        assert_eq!(format_credits_exact(880_784), "8,807.84 Cr");
        assert_eq!(format_credits_exact(5), "0.05 Cr");
        assert_eq!(format_credits_exact(50), "0.50 Cr");
        assert_eq!(format_credits_exact(-2_200), "-22 Cr");
        assert_eq!(format_credits_exact(-1_101), "-11.01 Cr");
        assert_eq!(format_credits_exact(-5), "-0.05 Cr");
        assert_eq!(
            format_credits_exact(i64::MIN),
            "-92,233,720,368,547,758.08 Cr"
        );
    }

    #[test]
    fn format_signed_pct_avoids_negative_zero() {
        assert_eq!(format_signed_pct_rounded(37.5), "+38%");
        assert_eq!(format_signed_pct_rounded(-31.2), "-31%");
        assert_eq!(format_signed_pct_rounded(0.0), "0%");
        assert_eq!(format_signed_pct_rounded(-0.4), "0%");
        assert_eq!(format_signed_pct_rounded(0.4), "0%");

        assert_eq!(format_signed_pct_tenths(37.5), "+37.5%");
        assert_eq!(format_signed_pct_tenths(-31.24), "-31.2%");
        assert_eq!(format_signed_pct_tenths(0.0), "0.0%");
        assert_eq!(format_signed_pct_tenths(-0.04), "0.0%");
    }

    #[test]
    fn deal_tier_helpers_and_verdict_glyphs_are_valid() {
        assert_eq!(deal_tier_color(DealTier::Great), SUCCESS_GREEN);
        assert_eq!(deal_tier_color(DealTier::Good), GATE_GREEN);
        assert_eq!(deal_tier_color(DealTier::Average), TEXT_MUTED);
        assert_eq!(deal_tier_color(DealTier::BelowAverage), WARN_AMBER);
        assert_eq!(deal_tier_color(DealTier::Poor), DANGER_RED);

        assert_eq!(deal_tier_label(DealTier::Great), "Great");
        assert_eq!(deal_tier_label(DealTier::Good), "Good");
        assert_eq!(deal_tier_label(DealTier::Average), "Avg");
        assert_eq!(deal_tier_label(DealTier::BelowAverage), "Low");
        assert_eq!(deal_tier_label(DealTier::Poor), "Poor");

        // Verify all verdict glyphs resolve to real glyphs (non-zero width, no tofu)
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = FontId::proportional(10.5);
            for tier in [
                DealTier::Great,
                DealTier::Good,
                DealTier::Average,
                DealTier::BelowAverage,
                DealTier::Poor,
            ] {
                let text = format!("{} {}", deal_tier_glyph(tier), deal_tier_label(tier));
                assert!(text.contains(deal_tier_label(tier)));
                for ch in text.chars() {
                    let w = ui.fonts_mut(|f| f.glyph_width(&font, ch));
                    assert!(
                        w.is_finite() && w > 0.0,
                        "glyph '{ch}' in '{text}' has invalid width {w}"
                    );
                }
            }
            for ch in ['⇄', '✓', '◆', '●'] {
                let w = ui.fonts_mut(|f| f.glyph_width(&font, ch));
                assert!(
                    w.is_finite() && w > 0.0,
                    "glyph '{ch}' has invalid width {w}"
                );
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn with_alpha_and_soft_constants_are_valid_premultiplied() {
        for c in [with_alpha(ACCENT, 40), ACCENT_SOFT, SELECTION_SOFT] {
            // egui stores premultiplied internally; r,g,b must never exceed a.
            assert!(c.r() <= c.a(), "r={} > a={}", c.r(), c.a());
            assert!(c.g() <= c.a(), "g={} > a={}", c.g(), c.a());
            assert!(c.b() <= c.a(), "b={} > a={}", c.b(), c.a());
        }
    }

    #[test]
    fn layout_truncated_text_no_truncation_returns_full_text() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let font = FontId::proportional(12.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.layer_painter(egui::LayerId::background());
            let full_w = painter
                .layout_no_wrap("Argon Prime".to_string(), font.clone(), TEXT_PRIMARY)
                .size()
                .x;

            let g_fit =
                layout_truncated_text(&painter, "Argon Prime", font.clone(), TEXT_PRIMARY, full_w);
            assert_eq!(g_fit.text(), "Argon Prime");

            let g_inf = layout_truncated_text(
                &painter,
                "Argon Prime",
                font.clone(),
                TEXT_PRIMARY,
                f32::INFINITY,
            );
            assert_eq!(g_inf.text(), "Argon Prime");

            let g_zero =
                layout_truncated_text(&painter, "Argon Prime", font.clone(), TEXT_PRIMARY, 0.0);
            assert_eq!(g_zero.text(), "Argon Prime");

            let g_nan = layout_truncated_text(
                &painter,
                "Argon Prime",
                font.clone(),
                TEXT_PRIMARY,
                f32::NAN,
            );
            assert_eq!(g_nan.text(), "Argon Prime");

            let g_empty = layout_truncated_text(&painter, "", font.clone(), TEXT_PRIMARY, 20.0);
            assert_eq!(g_empty.text(), "");
        });
        out.textures_delta.clear();
    }

    #[test]
    fn layout_truncated_text_exact_truncation_and_utf8_safety() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let font = FontId::proportional(12.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.layer_painter(egui::LayerId::background());

            let ascii = "Hatikvah's Choice III — Free League Headquarters";
            let full_ascii_w = painter
                .layout_no_wrap(ascii.to_string(), font.clone(), TEXT_PRIMARY)
                .size()
                .x;
            let limit = full_ascii_w * 0.45;
            let g_ascii = layout_truncated_text(&painter, ascii, font.clone(), TEXT_PRIMARY, limit);
            assert!(g_ascii.text().ends_with('…'));
            assert!(
                g_ascii.size().x <= limit,
                "truncated ascii width {} exceeded limit {}",
                g_ascii.size().x,
                limit
            );
            let prefix = g_ascii.text().strip_suffix('…').unwrap();
            assert!(!prefix.is_empty());
            assert!(ascii.starts_with(prefix));
            assert_eq!(
                truncate_text_to_width(&painter, ascii, font.clone(), limit),
                g_ascii.text()
            );

            // Multi-byte UTF-8 safety (em-dash, Greek, accented Latin, symbols)
            let unicode = "Αργόν — Étoile βγδ ★ Station Ω";
            let full_uni_w = painter
                .layout_no_wrap(unicode.to_string(), font.clone(), TEXT_PRIMARY)
                .size()
                .x;
            for frac in [0.25_f32, 0.45, 0.7] {
                let max_w = full_uni_w * frac;
                let g = layout_truncated_text(&painter, unicode, font.clone(), TEXT_PRIMARY, max_w);
                assert!(g.text().ends_with('…'));
                assert!(
                    g.size().x <= max_w,
                    "frac={frac}: truncated unicode width {} exceeded limit {}",
                    g.size().x,
                    max_w
                );
                let uni_prefix = g.text().strip_suffix('…').unwrap();
                assert!(unicode.starts_with(uni_prefix));
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn layout_truncated_text_tiny_max_width_returns_ellipsis() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let font = FontId::proportional(12.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.layer_painter(egui::LayerId::background());
            let g = layout_truncated_text(
                &painter,
                "Grand Exchange I",
                font.clone(),
                TEXT_PRIMARY,
                1.0,
            );
            assert_eq!(g.text(), "…");
            assert_eq!(
                truncate_text_to_width(&painter, "Grand Exchange I", font.clone(), 1.0),
                "…"
            );
        });
        out.textures_delta.clear();
    }

    #[test]
    fn heatmap_color_interpolates_crimson_gold_emerald_and_clamps() {
        let poor = heatmap_color(-1.0);
        let avg = heatmap_color(0.0);
        let great = heatmap_color(1.0);
        assert!(poor.r() > 200 && poor.g() < 100, "poor should be crimson");
        assert!(avg.r() > 200 && avg.g() > 170, "avg should be warm gold");
        assert!(great.g() > 210 && great.r() < 80, "great should be emerald");
        assert_eq!(heatmap_color(-99.0), poor);
        assert_eq!(heatmap_color(99.0), great);
        assert_eq!(heatmap_color(f32::NAN), avg);
    }

    const ALL_UI_SYMBOLS: &str = "°±²³·×–—…›←→↺↻⇄⇐⇒⇔−≈≥⊘⌕─═■▲▸▼▾◆◈◎●★⚙⚠✓✕";

    fn assert_all_glyphs_render(ctx: &egui::Context, samples: &[(&str, &str)], check_mono: bool) {
        ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Panic);
        let prop = FontId::proportional(13.0);
        let mono = FontId::monospace(12.0);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.layer_painter(egui::LayerId::background());
            for &(label, sample) in samples {
                let prop_ok = ui.fonts_mut(|f| f.has_glyphs(&prop, sample));
                if !prop_ok {
                    let missing: Vec<String> = sample
                        .chars()
                        .filter(|&c| !ui.fonts_mut(|f| f.has_glyphs(&prop, &c.to_string())))
                        .map(|c| format!("'{c}' (U+{:04X})", c as u32))
                        .collect();
                    panic!("Proportional missing glyphs for {label}: {missing:?}");
                }
                let _ = painter.layout_no_wrap(sample.to_string(), prop.clone(), TEXT_PRIMARY);

                if check_mono {
                    let mono_ok = ui.fonts_mut(|f| f.has_glyphs(&mono, sample));
                    if !mono_ok {
                        let missing: Vec<String> = sample
                            .chars()
                            .filter(|&c| !ui.fonts_mut(|f| f.has_glyphs(&mono, &c.to_string())))
                            .map(|c| format!("'{c}' (U+{:04X})", c as u32))
                            .collect();
                        panic!("Monospace missing glyphs for {label}: {missing:?}");
                    }
                    let _ = painter.layout_no_wrap(sample.to_string(), mono.clone(), TEXT_PRIMARY);
                }
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn european_locales_and_ui_symbols_have_100_percent_glyph_coverage() {
        let ctx = egui::Context::default();
        apply(&ctx);

        let samples: &[(&str, &str)] = &[
            ("EN (44)", "Argon Prime — Grand Exchange I (0123456789)"),
            ("DE (49)", "Argon Prime — Großer Profit, ÄÖÜäöüß"),
            (
                "FR (33)",
                "Argon Prime — Cœur de l'Empire, ÀÂÆÇÉÈÊËÎÏÔŒÙÛÜŸàâæçéèêëîïôœùûüÿ",
            ),
            (
                "ES (34)",
                "Argon Prime — Elección de Hatikvah, ÁÉÍÓÚÜÑáéíóúüñ¡¿",
            ),
            (
                "IT (39)",
                "Argon Prime — Scelta di Hatikvah, ÀÈÉÌÒÓÙàèéìòóù",
            ),
            (
                "PT-BR (55)",
                "Argon Prime — Escolha de Hatikvah, ÁÂÃÀÇÉÊÍÓÔÕÚáâãàçéêíóôõú",
            ),
            ("PL (48)", "Argon Prime — Wybór Hatikvy, ĄĆĘŁŃÓŚŹŻąćęłńóśźż"),
            (
                "CS (42)",
                "Argon Prime — Volba Hatikvy, ÁČĎÉĚÍŇÓŘŠŤÚŮÝŽáčďéěíňóřšťúůýž",
            ),
            (
                "TR (90)",
                "Argon Prime — Hatikvah'ın Seçimi, ÇĞİÖŞÜçğıöşüÂÎÛâîû₺",
            ),
            (
                "RU (7)",
                "Аргон Прайм — Великий Обмен I, АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюя₽",
            ),
            ("UK (380)", "Аргон Прайм — Вибір Гатікви, ЄєІіЇїҐґ₴ʼ"),
            (
                "BG (359)",
                "Аргон Прайм — Голям обмен, АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЬЮЯабвгдежзийклмнопрстуфхцчшщъьюя",
            ),
            ("UI symbols (all 39)", ALL_UI_SYMBOLS),
        ];

        assert_all_glyphs_render(&ctx, samples, true);

        // Verify bundled primary faces stay first and dejavu_mono_icons is appended.
        let defs = build_font_definitions(FontLocaleBucket::Default);
        let prop_chain = &defs.families[&FontFamily::Proportional];
        let mono_chain = &defs.families[&FontFamily::Monospace];
        assert_eq!(prop_chain.first().map(String::as_str), Some("Ubuntu-Light"));
        assert_eq!(mono_chain.first().map(String::as_str), Some("Hack"));
        assert_eq!(
            prop_chain.last().map(String::as_str),
            Some(DEJAVU_MONO_ICONS_KEY)
        );
        assert_eq!(
            mono_chain.last().map(String::as_str),
            Some(DEJAVU_MONO_ICONS_KEY)
        );
    }

    #[test]
    fn cjk_locale_fonts_and_lazy_provider_have_zero_tofu_when_host_has_cjk_fonts() {
        // Non-CJK locales must never trigger eager CJK resolution.
        for non_cjk in [7, 33, 34, 39, 42, 44, 48, 49, 55, 90, 359, 380] {
            assert!(
                resolve_cjk_system_font(non_cjk).is_none(),
                "non-CJK locale {non_cjk} should not resolve a CJK system font"
            );
        }

        let cjk_cases: &[(u32, &str, &str)] = &[
            (
                81,
                "JP (81)",
                "アルゴン・プライム ステーション 交易ルート エネルギーセル 造船所 採掘区域（）「」『』、。！？：；・〜ー【】",
            ),
            (
                82,
                "KR (82)",
                "아르곤 프라임 우주 정거장 무역 경로 에너지 셀 조선소 채굴 구역（）「」『』、。！？：；【】",
            ),
            (
                86,
                "SC (86)",
                "阿尔贡主星 空间站 贸易路线 能源电池 舰船船坞 采矿区（）「」『』、。！？：；【】《》",
            ),
            (
                88,
                "TC (88)",
                "阿爾貢主星 空間站 貿易路線 能源電池 艦船船塢 採礦區（）「」『』、。！？：；【】《》",
            ),
        ];

        let resolved: Vec<(u32, PathBuf, u32, &str, &str)> = cjk_cases
            .iter()
            .filter_map(|&(locale_id, label, sample)| {
                let (path, index) = resolve_cjk_system_font(locale_id)?;
                assert!(
                    path.is_file(),
                    "resolved CJK font path does not exist for {label}: {}",
                    path.display()
                );
                Some((locale_id, path, index, label, sample))
            })
            .collect();

        if resolved.is_empty() {
            // Gracefully skip on minimal hosts (e.g. bare CI images) with zero CJK fonts.
            return;
        }

        // Verify per-locale font loading, fallback order, and zero tofu in both families.
        for &(locale_id, _, _, label, sample) in &resolved {
            let region = CjkRegion::from_locale_id(locale_id).unwrap();
            let defs = build_font_definitions(FontLocaleBucket::Cjk(region));
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                let chain = &defs.families[&family];
                let icons_pos = chain
                    .iter()
                    .position(|k| k == DEJAVU_MONO_ICONS_KEY)
                    .expect("dejavu_mono_icons must be in fallback chain");
                let cjk_pos = chain
                    .iter()
                    .position(|k| k == region.font_key())
                    .expect("regional CJK font must be in fallback chain");
                assert!(
                    icons_pos < cjk_pos,
                    "dejavu_mono_icons must precede CJK font in {family:?} for {label}"
                );
            }

            let ctx = egui::Context::default();
            apply_with_locale(&ctx, locale_id);
            assert_all_glyphs_render(
                &ctx,
                &[(label, sample), ("UI symbols", ALL_UI_SYMBOLS)],
                true,
            );
        }

        // Verify zero-copy Arc blob reuse when multiple CJK regions share a .ttc collection.
        if let (Some((sc_path, sc_idx)), Some((tc_path, tc_idx))) =
            (resolve_cjk_system_font(86), resolve_cjk_system_font(88))
            && sc_path == tc_path
        {
            let sc_font = load_validated_font_data(&sc_path, sc_idx).unwrap();
            let tc_font = load_validated_font_data(&tc_path, tc_idx).unwrap();
            assert!(
                Arc::ptr_eq(&sc_font.font, &tc_font.font),
                "SC and TC from the same TTC must share one cached Arc blob"
            );
            assert_ne!(
                sc_font.index, tc_font.index,
                "SC and TC faces inside a super-TTC must use distinct face indices"
            );
        }

        // Verify live locale switching (including idempotent repeat calls) on one context.
        let switch_ctx = egui::Context::default();
        apply(&switch_ctx);
        apply_fonts_for_locale(&switch_ctx, 49); // same Default bucket -> no-op
        for &(locale_id, _, _, label, sample) in &resolved {
            apply_fonts_for_locale(&switch_ctx, locale_id);
            apply_fonts_for_locale(&switch_ctx, locale_id); // idempotent repeat
            assert_all_glyphs_render(&switch_ctx, &[(label, sample)], true);
        }
        apply_fonts_for_locale(&switch_ctx, 44);
        assert_all_glyphs_render(&switch_ctx, &[("EN after switch", "Argon Prime ★")], true);

        // Verify LazyCjkFontProvider resolves all 16 Settings -> Language dropdown names
        // even in English mode (locale 44) with no eframe SystemFontProvider attached.
        let dropdown_ctx = egui::Context::default();
        apply(&dropdown_ctx);
        let all_locales: [u32; 16] = [
            7, 33, 34, 39, 42, 44, 48, 49, 55, 81, 82, 86, 88, 90, 359, 380,
        ];
        let dropdown_samples: Vec<(String, &'static str)> = all_locales
            .into_iter()
            .filter(|&id| {
                CjkRegion::from_locale_id(id).is_none() || resolve_cjk_system_font(id).is_some()
            })
            .map(|id| {
                (
                    format!("locale_display_name({id})"),
                    map_io::game_path::locale_display_name(id),
                )
            })
            .collect();
        let dropdown_refs: Vec<(&str, &str)> = dropdown_samples
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        assert_all_glyphs_render(&dropdown_ctx, &dropdown_refs, true);
    }

    #[test]
    fn validate_font_bytes_rejects_corrupt_and_out_of_range_indices() {
        // Empty, short, and non-font payloads must be rejected cleanly.
        assert!(!validate_font_bytes(b"", 0));
        assert!(!validate_font_bytes(b"short", 0));
        assert!(!validate_font_bytes(b"not a valid font payload at all!", 0));

        // Bundled DejaVuSansMono SFNT font is valid only at face index 0.
        assert!(validate_font_bytes(DEJAVU_MONO_ICONS_BYTES, 0));
        assert!(!validate_font_bytes(DEJAVU_MONO_ICONS_BYTES, 1));
        assert!(!validate_font_bytes(&DEJAVU_MONO_ICONS_BYTES[..64], 0));

        let mut bad_magic = DEJAVU_MONO_ICONS_BYTES[..256].to_vec();
        bad_magic[0..4].copy_from_slice(b"XXXX");
        assert!(!validate_font_bytes(&bad_magic, 0));

        // Synthetic TTC: zero fonts, out-of-range index, and u32::MAX overflow guard.
        let mut ttc_zero = Vec::new();
        ttc_zero.extend_from_slice(b"ttcf");
        ttc_zero.extend_from_slice(&1u16.to_be_bytes());
        ttc_zero.extend_from_slice(&0u16.to_be_bytes());
        ttc_zero.extend_from_slice(&0u32.to_be_bytes());
        assert!(!validate_font_bytes(&ttc_zero, 0));

        let mut ttc_overflow = Vec::new();
        ttc_overflow.extend_from_slice(b"ttcf");
        ttc_overflow.extend_from_slice(&1u16.to_be_bytes());
        ttc_overflow.extend_from_slice(&0u16.to_be_bytes());
        ttc_overflow.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(!validate_font_bytes(&ttc_overflow, 0));

        // Minimal synthetic valid TTC with 1 SFNT face containing `head` + `cmap`.
        let face_offset: u32 = 16; // 12-byte TTC header + 1 * 4-byte face offset
        let table_data_offset: u32 = face_offset + 12 + 2 * 16; // header + 2 table records = 60
        let mut valid_ttc = Vec::new();
        valid_ttc.extend_from_slice(b"ttcf");
        valid_ttc.extend_from_slice(&1u16.to_be_bytes()); // major 1
        valid_ttc.extend_from_slice(&0u16.to_be_bytes()); // minor 0
        valid_ttc.extend_from_slice(&1u32.to_be_bytes()); // num_fonts = 1
        valid_ttc.extend_from_slice(&face_offset.to_be_bytes());
        // SFNT face header (OTTO, 2 tables)
        valid_ttc.extend_from_slice(b"OTTO");
        valid_ttc.extend_from_slice(&2u16.to_be_bytes());
        valid_ttc.extend_from_slice(&[0u8; 6]);
        // Table record 0: `head`
        valid_ttc.extend_from_slice(b"head");
        valid_ttc.extend_from_slice(&0u32.to_be_bytes()); // checksum
        valid_ttc.extend_from_slice(&table_data_offset.to_be_bytes());
        valid_ttc.extend_from_slice(&4u32.to_be_bytes());
        // Table record 1: `cmap`
        valid_ttc.extend_from_slice(b"cmap");
        valid_ttc.extend_from_slice(&0u32.to_be_bytes());
        valid_ttc.extend_from_slice(&(table_data_offset + 4).to_be_bytes());
        valid_ttc.extend_from_slice(&4u32.to_be_bytes());
        // Table payload bytes (8 bytes)
        valid_ttc.extend_from_slice(&[0u8; 8]);

        assert!(validate_font_bytes(&valid_ttc, 0));
        assert!(!validate_font_bytes(&valid_ttc, 1));
        assert!(!validate_font_bytes(&valid_ttc, 99));

        // Corrupt the SFNT magic inside the TTC face -> must reject.
        let mut bad_face_ttc = valid_ttc.clone();
        bad_face_ttc[face_offset as usize..face_offset as usize + 4].copy_from_slice(b"BAD!");
        assert!(!validate_font_bytes(&bad_face_ttc, 0));

        // Loading corrupt bytes from disk returns None and never panics.
        let tmp = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(tmp.path(), b"corrupt font bytes").expect("write corrupt bytes");
        assert!(load_validated_font_data(tmp.path(), 0).is_none());
    }
}
