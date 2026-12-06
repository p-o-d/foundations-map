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

/// Short human-readable label for a trade deal tier.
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

/// Apply the global Foundations Map design system to the egui context.
pub fn apply(ctx: &egui::Context) {
    // Install DejaVuSansMono as a fallback font so Unicode glyphs (arrows,
    // search icon, close marks, geometric symbols) never render as tofu.
    static FONT_BYTES: &[u8] = include_bytes!("../assets/font.ttf");
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "dejavu_mono_icons".into(),
        std::sync::Arc::new(egui::FontData::from_static(FONT_BYTES)),
    );
    if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
        prop.push("dejavu_mono_icons".into());
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push("dejavu_mono_icons".into());
    }
    ctx.set_fonts(fonts);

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
}
