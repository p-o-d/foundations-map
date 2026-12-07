//! Compile-time-checked internationalization (i18n) framework for Foundations Map.
//!
//! Architecture:
//! - [`UiLang`] enumerates all 16 X4: Foundations locales with their Egosoft
//!   locale IDs, native display names, and CLDR-accurate 3-form cardinal plural
//!   rules ([`PluralForm`]).
//! - [`Strings`] holds every translatable UI string as a `&'static str` field
//!   (plus localized vault search keywords). There is intentionally NO `Default`
//!   impl: every locale table (`en.rs`, `de.rs`, …) constructs a `pub const STRINGS: Strings`,
//!   so missing any key is a hard compile error with zero runtime hash-map lookups.
//! - [`Tr`] is a lightweight `Copy` handle (`{ lang, s }`) passed by value into
//!   UI renderers, offering non-panicking positional formatters ([`fmt1`],
//!   [`fmt2`], [`fmt3`]), plural helpers, and exhaustive domain/atlas/static
//!   object label lookups.

// Wave 2A lands the core framework ahead of Wave 2B UI callsites.
#![allow(dead_code)]

mod bg;
mod cs;
mod de;
mod en;
mod es;
mod fr;
mod it;
mod ja;
mod ko;
mod pl;
mod pt_br;
mod ru;
mod tr;
mod uk;
mod zh_cn;
mod zh_tw;

use std::fmt::Display;
use std::ops::Deref;
use std::time::Duration;

use map_domain::filter::MapFilterMode;
use map_domain::objects::StaticObjectKind;
use map_domain::resources::ResourceTier;
use map_domain::world::{DealTier, LiveObjectKind, StorageClass, TradeDirection, VaultKind};
use map_io::game_path::PathSource;

use crate::renderer::atlas::IconId;

/// Supported interface languages, matching all 16 X4: Foundations locale IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UiLang {
    /// English (`l044`)
    En,
    /// German / Deutsch (`l049`)
    De,
    /// French / Français (`l033`)
    Fr,
    /// Spanish / Español (`l034`)
    Es,
    /// Italian / Italiano (`l039`)
    It,
    /// Brazilian Portuguese / Português (Brasil) (`l055`)
    PtBr,
    /// Russian / Русский (`l007`)
    Ru,
    /// Polish / Polski (`l048`)
    Pl,
    /// Czech / Čeština (`l042`)
    Cs,
    /// Ukrainian / Українська (`l380`)
    Uk,
    /// Bulgarian / Български (`l359`)
    Bg,
    /// Turkish / Türkçe (`l090`)
    Tr,
    /// Simplified Chinese / 中文(简体) (`l086`)
    ZhCn,
    /// Traditional Chinese / 中文(繁體) (`l088`)
    ZhTw,
    /// Japanese / 日本語 (`l081`)
    Ja,
    /// Korean / 한국어 (`l082`)
    Ko,
}

/// 3-form cardinal plural category covering Germanic, Romance, Slavic, Turkic,
/// and CJK languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluralForm {
    One,
    Few,
    Many,
}

const ALL_UI_LANGS: &[UiLang] = &[
    UiLang::En,
    UiLang::De,
    UiLang::Fr,
    UiLang::Es,
    UiLang::It,
    UiLang::PtBr,
    UiLang::Ru,
    UiLang::Pl,
    UiLang::Cs,
    UiLang::Uk,
    UiLang::Bg,
    UiLang::Tr,
    UiLang::ZhCn,
    UiLang::ZhTw,
    UiLang::Ja,
    UiLang::Ko,
];

impl UiLang {
    /// Map an X4 numeric locale ID (e.g. `44`, `49`, `86`, `380`) to a [`UiLang`].
    /// Unknown IDs safely fall back to [`UiLang::En`].
    pub const fn from_locale_id(id: u32) -> Self {
        match id {
            44 => Self::En,
            49 => Self::De,
            33 => Self::Fr,
            34 => Self::Es,
            39 => Self::It,
            55 => Self::PtBr,
            7 => Self::Ru,
            48 => Self::Pl,
            42 => Self::Cs,
            380 => Self::Uk,
            359 => Self::Bg,
            90 => Self::Tr,
            86 => Self::ZhCn,
            88 => Self::ZhTw,
            81 => Self::Ja,
            82 => Self::Ko,
            _ => Self::En,
        }
    }

    /// Return the canonical X4 numeric locale ID for this language.
    pub const fn locale_id(self) -> u32 {
        match self {
            Self::En => 44,
            Self::De => 49,
            Self::Fr => 33,
            Self::Es => 34,
            Self::It => 39,
            Self::PtBr => 55,
            Self::Ru => 7,
            Self::Pl => 48,
            Self::Cs => 42,
            Self::Uk => 380,
            Self::Bg => 359,
            Self::Tr => 90,
            Self::ZhCn => 86,
            Self::ZhTw => 88,
            Self::Ja => 81,
            Self::Ko => 82,
        }
    }

    /// Native display name shown in the Interface Language dropdown.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::De => "Deutsch",
            Self::Fr => "Français",
            Self::Es => "Español",
            Self::It => "Italiano",
            Self::PtBr => "Português (Brasil)",
            Self::Ru => "Русский",
            Self::Pl => "Polski",
            Self::Cs => "Čeština",
            Self::Uk => "Українська",
            Self::Bg => "Български",
            Self::Tr => "Türkçe",
            Self::ZhCn => "中文(简体)",
            Self::ZhTw => "中文(繁體)",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
        }
    }

    /// Ordered slice of all 16 supported UI languages.
    pub const fn all() -> &'static [UiLang] {
        ALL_UI_LANGS
    }

    /// CLDR cardinal plural form for integer count `n`.
    pub const fn plural(self, n: u64) -> PluralForm {
        match self {
            // CJK: no grammatical plural inflection.
            Self::ZhCn | Self::ZhTw | Self::Ja | Self::Ko => PluralForm::Many,

            // East Slavic (Russian, Ukrainian): 1/21/31.. (not 11) -> One;
            // 2..4/22..24.. (not 12..14) -> Few; everything else -> Many.
            Self::Ru | Self::Uk => {
                let m10 = n % 10;
                let m100 = n % 100;
                if m10 == 1 && m100 != 11 {
                    PluralForm::One
                } else if m10 >= 2 && m10 <= 4 && !(m100 >= 12 && m100 <= 14) {
                    PluralForm::Few
                } else {
                    PluralForm::Many
                }
            }

            // Polish: exact 1 -> One; 2..4/22..24.. (not 12..14) -> Few; else Many.
            Self::Pl => {
                let m10 = n % 10;
                let m100 = n % 100;
                if n == 1 {
                    PluralForm::One
                } else if m10 >= 2 && m10 <= 4 && !(m100 >= 12 && m100 <= 14) {
                    PluralForm::Few
                } else {
                    PluralForm::Many
                }
            }

            // Czech: exact 1 -> One; exact 2..=4 -> Few; else Many.
            Self::Cs => {
                if n == 1 {
                    PluralForm::One
                } else if n >= 2 && n <= 4 {
                    PluralForm::Few
                } else {
                    PluralForm::Many
                }
            }

            // French: 0 and 1 take singular; 2+ take plural.
            Self::Fr => {
                if n <= 1 {
                    PluralForm::One
                } else {
                    PluralForm::Many
                }
            }

            // Germanic, Romance (ES/IT/PT-BR), Bulgarian, Turkish: 1 -> One; 0 & 2+ -> Many.
            Self::En | Self::De | Self::Es | Self::It | Self::PtBr | Self::Bg | Self::Tr => {
                if n == 1 {
                    PluralForm::One
                } else {
                    PluralForm::Many
                }
            }
        }
    }
}

/// Complete compile-time-checked UI string table.
///
/// Every locale file (`en.rs`, `de.rs`, …) must initialize every field verbatim.
/// Parameterized strings use positional `{0}`, `{1}`, `{2}` tokens so languages
/// with different word order (e.g. DE, JA, KO, TR) can freely reorder arguments.
pub struct Strings {
    // ── 1. Startup, Path Badges, Folder Pickers & Errors ─────────────────
    /// Compact uppercase path source badge (Settings → Directories): manual override.
    pub path_source_custom: &'static str,
    /// Compact uppercase path source badge (Settings → Directories): environment variable.
    pub path_source_env: &'static str,
    /// Compact uppercase path source badge (Settings → Directories): auto-detected.
    pub path_source_auto: &'static str,
    /// Compact uppercase path source badge (Settings → Directories): directory missing.
    pub path_source_not_found: &'static str,
    /// Native OS folder picker dialog title for X4 game directory.
    pub picker_title_game_dir: &'static str,
    /// Native OS folder picker dialog title for X4 save directory.
    pub picker_title_save_dir: &'static str,
    /// Error banner when persisted `game_dir` lacks `01.cat` / `01.dat`. `{0}` = path.
    pub err_configured_game_dir_missing: &'static str,
    /// Error banner when newly chosen directory lacks `01.cat` / `01.dat`. `{0}` = path.
    pub err_selected_dir_missing_archives: &'static str,
    /// Error banner when galaxy XML parsing fails. `{0}` = path, `{1}` = error message.
    pub err_parse_galaxy_failed: &'static str,
    /// Top bar error detail when switching game language fails. `{0}` = error message.
    pub err_locale_reload_failed: &'static str,
    /// Guided onboarding card heading when X4 install is not detected.
    pub setup_title: &'static str,
    /// Guided onboarding card explanatory paragraph.
    pub setup_description: &'static str,
    /// Uppercase section label for required X4 game directory input.
    pub setup_game_dir_section: &'static str,
    /// Placeholder hint inside the setup game directory input.
    pub setup_game_dir_hint: &'static str,
    /// Compact button label to open native folder browser (setup card & Settings).
    pub setup_browse: &'static str,
    /// Green validation status when `01.cat` & `01.dat` are present.
    pub setup_game_dir_valid: &'static str,
    /// Amber validation warning when game folder lacks `01.cat` & `01.dat`.
    pub setup_game_dir_invalid: &'static str,
    /// Uppercase section label for optional X4 save directory input.
    pub setup_save_dir_section: &'static str,
    /// Placeholder hint inside the setup save directory input.
    pub setup_save_dir_hint: &'static str,
    /// Green validation status when a save file is found. `{0}` = save filename.
    pub setup_save_found: &'static str,
    /// Amber validation warning when entered folder path does not exist (setup & Settings).
    pub setup_folder_not_exist: &'static str,
    /// Muted helper note under optional save directory field.
    pub setup_save_optional_hint: &'static str,
    /// Secondary button on setup card to re-run Steam/GOG auto-detection.
    pub setup_retry_autodetect: &'static str,
    /// Primary CTA button on setup card to load the selected X4 universe.
    pub setup_load_universe: &'static str,
    /// Monospace footer on setup card showing config file path. `{0}` = path.
    pub setup_settings_saved_to: &'static str,
    /// Fallback 2D map overlay heading when universe has zero sectors.
    pub empty_universe_title: &'static str,
    /// Fallback 2D map overlay description paragraph.
    pub empty_universe_body: &'static str,
    /// Fallback 2D map overlay bottom hint.
    pub empty_universe_hint: &'static str,
    /// Dismissible top-center banner when static galaxy loaded but no savegame was found.
    pub banner_no_save_message: &'static str,
    /// Button inside missing-save banner to pick save folder.
    pub banner_select_save_folder: &'static str,
    /// Hover tooltip on missing-save banner close button.
    pub banner_dismiss_notice: &'static str,
    /// Mod warning banner fragment listing missing extensions. `{0}` = comma-joined preview (+ optional more suffix).
    pub banner_mod_missing_exts: &'static str,
    /// Suffix appended when more than 3 extensions are missing. `{0}` = extra count.
    pub banner_mod_more_suffix: &'static str,
    /// Hover tooltip on mod warning banner listing all missing extensions. `{0}` = comma-joined list.
    pub banner_mod_missing_exts_hover: &'static str,
    /// Mod warning banner fragment for skipped entities in unmapped sectors (plural One). `{0}` = entity count, `{1}` = sector count.
    pub banner_mod_unmapped_skipped_one: &'static str,
    /// Mod warning banner fragment for skipped entities in unmapped sectors (plural Few). `{0}` = entity count, `{1}` = sector count.
    pub banner_mod_unmapped_skipped_few: &'static str,
    /// Mod warning banner fragment for skipped entities in unmapped sectors (plural Many). `{0}` = entity count, `{1}` = sector count.
    pub banner_mod_unmapped_skipped_many: &'static str,
    /// Hover tooltip on mod warning banner listing unmapped sector macros. `{0}` = comma-joined macros.
    pub banner_mod_unmapped_hover: &'static str,
    /// Hover tooltip on mod warning banner close button.
    pub banner_dismiss_mod_warning: &'static str,

    // ── 2. Top Command Bar & Omni-Search ─────────────────────────────────
    /// View switcher button (wide) for 2D Galaxy Map. Keep compact.
    pub top_2d_map: &'static str,
    /// View switcher button (narrow) for 2D Galaxy Map. Keep ultra-short (2–4 chars).
    pub top_2d_short: &'static str,
    /// Hover tooltip on 2D Map switcher button.
    pub top_2d_tip: &'static str,
    /// View switcher button (wide) for 3D Sector Holotable. Keep compact.
    pub top_3d_sector: &'static str,
    /// View switcher button (narrow) for 3D Sector Holotable. Keep ultra-short (2–4 chars).
    pub top_3d_short: &'static str,
    /// Hover tooltip on 3D Sector switcher button when enabled.
    pub top_3d_tip: &'static str,
    /// Hover tooltip on 3D Sector switcher button when disabled (no sector selected).
    pub top_3d_disabled_tip: &'static str,
    /// Omni-search placeholder text (wide toolbar).
    pub search_hint_wide: &'static str,
    /// Omni-search placeholder text (compact toolbar).
    pub search_hint_compact: &'static str,
    /// Hover tooltip on search clear (`✕`) button.
    pub search_clear_tip: &'static str,
    /// Empty state message in omni-search results popover.
    pub search_no_results: &'static str,
    /// Compact uppercase search result badge for a sector.
    pub search_badge_sector: &'static str,
    /// Compact uppercase search result badge for a live station.
    pub search_badge_station: &'static str,
    /// Compact uppercase search result badge for a live ship.
    pub search_badge_ship: &'static str,
    /// Compact uppercase search result badge for a docked player ship.
    pub search_badge_docked: &'static str,
    /// Compact uppercase badge for a wrecked ship or station (search, 3D hover, inspector).
    pub search_badge_wreck: &'static str,
    /// Compact uppercase search result badge for a vault landmark.
    pub search_badge_vault: &'static str,
    /// Compact uppercase search result badge for a deployed satellite.
    pub search_badge_satellite: &'static str,
    /// Compact uppercase search result badge for a static object (gate, anomaly, etc.).
    pub search_badge_object: &'static str,
    /// Compact uppercase search result badge for a ware Buy heat map (stations selling).
    pub search_badge_buy_map: &'static str,
    /// Compact uppercase search result badge for a ware Sell heat map (stations buying).
    pub search_badge_sell_map: &'static str,
    /// Compact uppercase search result badge for a station selling a ware.
    pub search_badge_sells: &'static str,
    /// Compact uppercase search result badge for a station buying a ware.
    pub search_badge_buys: &'static str,
    /// Search result title for opening a ware Buy heat map. `{0}` = ware name.
    pub search_buy_heatmap_title: &'static str,
    /// Search result title for opening a ware Sell heat map. `{0}` = ware name.
    pub search_sell_heatmap_title: &'static str,
    /// Search result subtitle for ware Buy heat map with sellers. `{0}` = pluralized sectors, `{1}` = best price.
    pub search_stations_selling_best: &'static str,
    /// Search result subtitle for ware Buy heat map when no station sells it.
    pub search_stations_selling_none: &'static str,
    /// Search result subtitle for ware Sell heat map with buyers. `{0}` = pluralized sectors, `{1}` = best price.
    pub search_stations_buying_best: &'static str,
    /// Search result subtitle for ware Sell heat map when no station buys it.
    pub search_stations_buying_none: &'static str,
    /// Fallback sector name in search subtitles when a sector ID is unresolved.
    pub search_unknown_sector: &'static str,
    /// Search subtitle tag for a docked player ship.
    pub search_sub_docked: &'static str,
    /// Search subtitle tag for an opened vault.
    pub search_sub_opened: &'static str,
    /// Search subtitle tag for a closed vault.
    pub search_sub_closed: &'static str,
    /// Hover tooltip on the 2D map filter clear (`✕`) button.
    pub top_clear_filter_tip: &'static str,
    /// Hover tooltip on the keyboard shortcuts (`?`) toolbar button.
    pub top_shortcuts_tip: &'static str,
    /// Hover tooltip on the settings (`⚙`) toolbar button.
    pub top_settings_tip: &'static str,
    /// Toolbar button label (wide) to reload the latest savegame.
    pub top_refresh: &'static str,
    /// Hover tooltip on the refresh button.
    pub top_refresh_tip: &'static str,
    /// Status badge text while refreshing an already-loaded savegame.
    pub top_reloading_save: &'static str,
    /// Status badge text during the initial savegame parse.
    pub top_loading_save: &'static str,
    /// Error badge text in top bar when save parsing failed.
    pub top_save_load_failed: &'static str,
    /// Multi-line hover tooltip on the compact live status dot. `{0}` = save age, `{1}` = credits, `{2}` = playtime.
    pub top_telemetry_hover: &'static str,
    /// Hover tooltip on the player location button. `{0}` = player sector name.
    pub top_jump_player_sector_tip: &'static str,
    /// Top bar button (wide) shown when no savegame is found.
    pub top_no_save_wide: &'static str,
    /// Top bar button (compact) shown when no savegame is found.
    pub top_no_save_compact: &'static str,
    /// Hover tooltip on the missing-save top bar button.
    pub top_no_save_tip: &'static str,
    /// Relative save age for 0..=4 seconds elapsed.
    pub age_just_now: &'static str,
    /// Relative save age in seconds (5..=59s). `{0}` = seconds.
    pub age_seconds_ago: &'static str,
    /// Relative save age in minutes (1..=59m). `{0}` = minutes.
    pub age_minutes_ago: &'static str,
    /// Relative save age in hours (1..=23h). `{0}` = hours.
    pub age_hours_ago: &'static str,
    /// Relative save age in days (>= 1d). `{0}` = days.
    pub age_days_ago: &'static str,

    // ── 3. Settings & Keyboard Shortcuts Popovers ────────────────────────
    /// Settings popover title.
    pub settings_title: &'static str,
    /// Settings uppercase section header: directories.
    pub settings_section_directories: &'static str,
    /// Settings label for X4 game installation directory.
    pub settings_game_folder: &'static str,
    /// Settings placeholder hint for X4 game folder text input.
    pub settings_game_folder_hint: &'static str,
    /// Settings label for X4 save directory.
    pub settings_save_folder: &'static str,
    /// Settings placeholder hint for X4 save folder text input.
    pub settings_save_folder_hint: &'static str,
    /// Compact button label to apply edited directory path.
    pub settings_apply: &'static str,
    /// Short amber hint when typed game folder lacks `01.cat` & `01.dat`.
    pub settings_needs_archives: &'static str,
    /// Compact button label to clear manual directory override back to auto-detect.
    pub settings_reset_auto: &'static str,
    /// Settings uppercase section header: game & UI languages.
    pub settings_section_language: &'static str,
    /// Settings label above Game Language dropdown (reloads X4 XML translations).
    pub settings_game_language: &'static str,
    /// Settings label above Interface Language dropdown (instant UI switch).
    pub settings_ui_language: &'static str,
    /// First option in Interface Language dropdown (`ui_locale = None`). `{0}` = current game language native name.
    pub settings_ui_language_match_game: &'static str,
    /// Settings uppercase section header: 2D Universe Map options.
    pub settings_section_2d_map: &'static str,
    /// Settings checkbox: show entity count badges on 2D hexes.
    pub settings_show_map_badges: &'static str,
    /// Settings checkbox: show cluster titles on 2D map.
    pub settings_show_cluster_labels: &'static str,
    /// Settings checkbox: animate one-way superhighway chevrons.
    pub settings_animate_highways: &'static str,
    /// Settings uppercase section header: 3D Sector Holotable options.
    pub settings_section_3d_view: &'static str,
    /// Settings checkbox: render 3D starfield and faction nebula.
    pub settings_show_3d_starfield: &'static str,
    /// Settings checkbox: render 3D ecliptic grid and sector boundary hex.
    pub settings_show_3d_grid: &'static str,
    /// Settings checkbox: render 3D vertical elevation drop-lines.
    pub settings_show_3d_stems: &'static str,
    /// Settings checkbox: render persistent 3D gate destination pill tags.
    pub settings_show_3d_gate_labels: &'static str,
    /// Settings checkbox: render deployed satellites in 3D sector view.
    pub settings_show_3d_satellites: &'static str,
    /// Settings checkbox: show floating 3D selected object model preview card.
    pub settings_show_3d_model_preview: &'static str,
    /// Settings footer line showing X4 savegame version. `{0}` = version string.
    pub settings_save_version: &'static str,
    /// Settings footer line showing config path. `{0}` = file path.
    pub settings_config_path: &'static str,
    /// Keyboard shortcuts popover title.
    pub shortcuts_title: &'static str,
    /// Shortcut description for `Ctrl+F / /`.
    pub shortcut_desc_search: &'static str,
    /// Shortcut description for `Esc`.
    pub shortcut_desc_escape: &'static str,
    /// Shortcut description for `Enter`.
    pub shortcut_desc_enter: &'static str,
    /// Shortcut description for `F / 0`.
    pub shortcut_desc_fit: &'static str,
    /// Shortcut description for `T`.
    pub shortcut_desc_top_down: &'static str,
    /// Shortcut description for `R / F5`.
    pub shortcut_desc_refresh: &'static str,
    /// Shortcut description for `1 – 7`.
    pub shortcut_desc_filter: &'static str,
    /// Shortcut description for `+ / -`.
    pub shortcut_desc_zoom: &'static str,
    /// Shortcut key label for left mouse drag in 3D view.
    pub shortcut_key_l_drag: &'static str,
    /// Shortcut description for left mouse drag in 3D view.
    pub shortcut_desc_orbit: &'static str,
    /// Shortcut key label for right mouse drag in 3D view.
    pub shortcut_key_r_drag: &'static str,
    /// Shortcut description for right mouse drag in 3D view.
    pub shortcut_desc_pan: &'static str,
    /// Shortcut key label for double-clicking a gate.
    pub shortcut_key_dbl_click_gate: &'static str,
    /// Shortcut description for double-clicking a gate.
    pub shortcut_desc_gate_jump: &'static str,

    // ── 4. 2D Galaxy Map ─────────────────────────────────────────────────
    /// Ultra-short uppercase badge next to the player's current sector name.
    pub map_badge_you: &'static str,
    /// Sector tooltip subtitle when a sector has no owning faction.
    pub map_unclaimed_space: &'static str,
    /// Sector summary line (2D tooltip & 3D header) without player assets. `{0}` = stations, `{1}` = ships.
    pub map_sector_counts: &'static str,
    /// Sector summary line (2D tooltip) with player assets. `{0}` = stations, `{1}` = ships, `{2}` = player count.
    pub map_sector_counts_with_player: &'static str,
    /// Compact facility pill badge for Shipyard.
    pub map_badge_shipyard: &'static str,
    /// Compact facility pill badge for Wharf.
    pub map_badge_wharf: &'static str,
    /// Compact facility pill badge for Trade Station (2D tooltip).
    pub map_badge_trade: &'static str,
    /// Compact pill badge for opened vault count (2D tooltip & inspector). `{0}` = count.
    pub map_badge_opened_count: &'static str,
    /// Compact pill badge for remaining pickups in opened vaults. `{0}` = pluralized pickups.
    pub map_badge_pickups_left: &'static str,
    /// Muted bottom hint in normal 2D sector tooltip.
    pub map_dblclick_3d_hint: &'static str,
    /// Overflow line in 2D filter tooltip when a sector has > 12 hits. `{0}` = extra match count.
    pub map_filter_more_matches: &'static str,
    /// Trade heat map tooltip when sector has no stations selling the ware. `{0}` = ware name.
    pub map_heatmap_no_sellers: &'static str,
    /// Trade heat map tooltip when sector has no stations buying the ware. `{0}` = ware name.
    pub map_heatmap_no_buyers: &'static str,
    /// Trade heat map tooltip best-price prefix. `{0}` = ware name.
    pub map_heatmap_best_ware: &'static str,
    /// Trade heat map tooltip reference price band. `{0}` = min, `{1}` = avg, `{2}` = max.
    pub map_heatmap_ref_prices: &'static str,
    /// Trade heat map tooltip total available volume. `{0}` = formatted amount, `{1}` = pluralized offers.
    pub map_heatmap_avail_across: &'static str,
    /// Trade heat map tooltip total required volume. `{0}` = formatted amount, `{1}` = pluralized offers.
    pub map_heatmap_req_across: &'static str,
    /// Trade heat map tooltip overflow line (plural One). `{0}` = remaining count.
    pub map_heatmap_more_offers_one: &'static str,
    /// Trade heat map tooltip overflow line (plural Few). `{0}` = remaining count.
    pub map_heatmap_more_offers_few: &'static str,
    /// Trade heat map tooltip overflow line (plural Many). `{0}` = remaining count.
    pub map_heatmap_more_offers_many: &'static str,
    /// Short uppercase mode pill in trade heat map banner when player wants to BUY (stations sell).
    pub map_heatmap_badge_buy: &'static str,
    /// Short uppercase mode pill in trade heat map banner when player wants to SELL (stations buy).
    pub map_heatmap_badge_sell: &'static str,
    /// Compact button in trade heat map banner to switch from Buy to Sell mode.
    pub map_heatmap_switch_to_sell: &'static str,
    /// Compact button in trade heat map banner to switch from Sell to Buy mode.
    pub map_heatmap_switch_to_buy: &'static str,
    /// Hover tooltip on trade heat map Buy/Sell toggle button.
    pub map_heatmap_toggle_tip: &'static str,
    /// Trade heat map banner stats segment with best price. `{0}` = pluralized sectors, `{1}` = best credits.
    pub map_heatmap_stats_best: &'static str,
    /// Compact Clear button on 2D filter & trade heat map top banners.
    pub map_clear: &'static str,
    /// Hover tooltip on trade heat map Clear button.
    pub map_heatmap_exit_tip: &'static str,
    /// Vaults filter top banner closed count. `{0}` = closed count.
    pub map_vault_banner_closed: &'static str,
    /// Vaults filter top banner opened count. `{0}` = opened count.
    pub map_vault_banner_opened: &'static str,
    /// Non-vault filter top banner text (plural One). `{0}` = filter label, `{1}` = matching sector count.
    pub map_filter_banner_one: &'static str,
    /// Non-vault filter top banner text (plural Few). `{0}` = filter label, `{1}` = matching sector count.
    pub map_filter_banner_few: &'static str,
    /// Non-vault filter top banner text (plural Many). `{0}` = filter label, `{1}` = matching sector count.
    pub map_filter_banner_many: &'static str,
    /// Hover tooltip on 2D zoom-out (`−`) button.
    pub map_zoom_out_tip: &'static str,
    /// Hover tooltip on 2D zoom-in (`+`) button.
    pub map_zoom_in_tip: &'static str,
    /// Compact Fit button label (2D zoom HUD & 3D bottom HUD).
    pub map_fit: &'static str,
    /// Hover tooltip on 2D Fit button.
    pub map_fit_galaxy_tip: &'static str,
    /// 2D bottom-right legend item: jumpgate.
    pub map_legend_gate: &'static str,
    /// 2D bottom-right legend item (wide): superhighway.
    pub map_legend_highway: &'static str,
    /// 2D bottom-right legend item (compact): superhighway.
    pub map_legend_hwy_short: &'static str,
    /// 2D bottom-right legend item: one-way superhighway.
    pub map_legend_oneway: &'static str,
    /// 2D bottom-right legend item: player ships/assets.
    pub map_legend_player: &'static str,
    /// 2D bottom-right legend item: sector asset count.
    pub map_legend_assets: &'static str,

    // ── 5. 3D Sector Holotable & Model Preview ───────────────────────────
    /// Compact back button to 2D map (narrow 3D header & 3D inspector header).
    pub sector3d_back_map: &'static str,
    /// Wide back button to 2D universe map (3D viewport header).
    pub sector3d_back_universe: &'static str,
    /// Hover tooltip on 3D header back button.
    pub sector3d_back_tip: &'static str,
    /// Hover tooltip on 3D header close (`✕`) button.
    pub sector3d_close_tip: &'static str,
    /// Compact 3D header pill for opened vaults. `{0}` = opened count.
    pub sector3d_header_opened: &'static str,
    /// Top-right viewport controls hint (wide 3D viewport).
    pub sector3d_controls_wide: &'static str,
    /// Top-right viewport controls hint (compact 3D viewport).
    pub sector3d_controls_compact: &'static str,
    /// Hover tooltip on bottom-left 3D orientation compass.
    pub sector3d_compass_tip: &'static str,
    /// Hover tooltip on 3D HUD Fit button.
    pub sector3d_hud_fit_tip: &'static str,
    /// Compact 3D HUD camera preset button: Top-Down.
    pub sector3d_hud_top: &'static str,
    /// Hover tooltip on 3D HUD Top button.
    pub sector3d_hud_top_tip: &'static str,
    /// Compact 3D HUD camera preset button: Isometric.
    pub sector3d_hud_iso: &'static str,
    /// Hover tooltip on 3D HUD Iso button.
    pub sector3d_hud_iso_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Grid.
    pub sector3d_hud_grid: &'static str,
    /// Hover tooltip on 3D HUD Grid toggle.
    pub sector3d_hud_grid_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Stems.
    pub sector3d_hud_stems: &'static str,
    /// Hover tooltip on 3D HUD Stems toggle.
    pub sector3d_hud_stems_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Gates.
    pub sector3d_hud_gates: &'static str,
    /// Hover tooltip on 3D HUD Gates toggle.
    pub sector3d_hud_gates_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Labels.
    pub sector3d_hud_labels: &'static str,
    /// Hover tooltip on 3D HUD Labels toggle.
    pub sector3d_hud_labels_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Stations.
    pub sector3d_hud_stations: &'static str,
    /// Hover tooltip on 3D HUD Stations toggle.
    pub sector3d_hud_stations_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Ships.
    pub sector3d_hud_ships: &'static str,
    /// Hover tooltip on 3D HUD Ships toggle.
    pub sector3d_hud_ships_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Wrecks.
    pub sector3d_hud_wrecks: &'static str,
    /// Hover tooltip on 3D HUD Wrecks toggle.
    pub sector3d_hud_wrecks_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Vaults.
    pub sector3d_hud_vaults: &'static str,
    /// Hover tooltip on 3D HUD Vaults toggle.
    pub sector3d_hud_vaults_tip: &'static str,
    /// Compact 3D HUD layer toggle button: Satellites.
    pub sector3d_hud_satellites: &'static str,
    /// Hover tooltip on 3D HUD Satellites toggle.
    pub sector3d_hud_satellites_tip: &'static str,
    /// 3D hover card status line for an inactive gate with known destination. `{0}` = destination sector name.
    pub sector3d_hover_inactive_dest: &'static str,
    /// 3D hover card status line for an inactive gate with no destination.
    pub sector3d_hover_inactive_dormant: &'static str,
    /// 3D hover card jump hint for an active gate/superhighway. `{0}` = destination sector name.
    pub sector3d_hover_gate_jump: &'static str,
    /// 3D persistent gate destination pill fallback for an unlinked inactive gate.
    pub sector3d_gate_pill_inactive: &'static str,
    /// 3D hover card vault line when opened with no remaining items/leaks.
    pub sector3d_hover_vault_looted: &'static str,
    /// 3D hover card trade offer count (plural One). `{0}` = count.
    pub sector3d_hover_trade_offers_one: &'static str,
    /// 3D hover card trade offer count (plural Few). `{0}` = count.
    pub sector3d_hover_trade_offers_few: &'static str,
    /// 3D hover card trade offer count (plural Many). `{0}` = count.
    pub sector3d_hover_trade_offers_many: &'static str,
    /// 3D hover card docked ship count. `{0}` = count.
    pub sector3d_hover_docked: &'static str,
    /// Model preview card header tooltip: expand collapsed card.
    pub preview_expand_tip: &'static str,
    /// Model preview card header tooltip: collapse expanded card.
    pub preview_collapse_tip: &'static str,
    /// Model preview card header tooltip: restore default card size.
    pub preview_restore_size_tip: &'static str,
    /// Model preview card header tooltip: enlarge preview card.
    pub preview_enlarge_tip: &'static str,
    /// Model preview card header tooltip: resume turntable spin.
    pub preview_resume_spin_tip: &'static str,
    /// Model preview card header tooltip: pause turntable spin.
    pub preview_pause_spin_tip: &'static str,
    /// Model preview card header tooltip: reset orbit camera.
    pub preview_reset_view_tip: &'static str,
    /// Subtle bottom hint shown when hovering the 3D model preview viewport.
    pub preview_orbit_hint: &'static str,
    /// Hover tooltip on the 3D model preview corner resize grips.
    pub preview_resize_grip_tip: &'static str,
    /// Status text under the animated spinner while decoding a 3D model.
    pub preview_loading: &'static str,
    /// Heading inside the unavailable 3D model preview stub.
    pub preview_unavailable_title: &'static str,
    /// Subtitle inside the unavailable 3D model preview stub.
    pub preview_unavailable_subtitle: &'static str,

    // ── 6. Sector Inspector Panel ────────────────────────────────────────
    /// Empty inspector heading when no sector is selected.
    pub panel_no_sector_title: &'static str,
    /// Empty inspector hint when no sector is selected.
    pub panel_no_sector_hint: &'static str,
    /// Hover tooltip on 2D inspector close (`✕`) button.
    pub panel_close_inspector_tip: &'static str,
    /// Hover tooltip on 3D inspector `← Map` button.
    pub panel_back_to_map_tip: &'static str,
    /// Compact pill/subtitle for a sector with no owning faction.
    pub panel_unclaimed: &'static str,
    /// Primary CTA button in 2D sector inspector to enter 3D Sector View.
    pub panel_open_3d_cta: &'static str,
    /// Hover tooltip on the Open 3D Sector View CTA button.
    pub panel_open_3d_tip: &'static str,
    /// Uppercase KPI tile label for station count.
    pub panel_kpi_stations: &'static str,
    /// Uppercase KPI tile label for ship count.
    pub panel_kpi_ships: &'static str,
    /// Uppercase KPI tile label for player asset count.
    pub panel_kpi_player: &'static str,
    /// Facility pill badge for Trade Station in 2D inspector dashboard.
    pub panel_badge_trade_station: &'static str,
    /// Uppercase card/group header for Vaults with count. `{0}` = count.
    pub panel_section_vaults: &'static str,
    /// Uppercase card header for sector natural resources.
    pub panel_section_resources: &'static str,
    /// Uppercase card header for neighbour connections. `{0}` = count.
    pub panel_section_connections: &'static str,
    /// Empty state message inside Connections card.
    pub panel_no_connections: &'static str,
    /// Ultra-compact uppercase row tag for an active jumpgate (connections & 3D static list).
    pub panel_conn_gate: &'static str,
    /// Compact uppercase row tag & badge for an inactive jumpgate.
    pub panel_conn_inactive: &'static str,
    /// Ultra-compact uppercase row tag for a bidirectional superhighway (connections & 3D static list).
    pub panel_conn_hwy: &'static str,
    /// Compact uppercase row tag for an outbound one-way superhighway.
    pub panel_conn_hwy_out: &'static str,
    /// Compact uppercase row tag for an inbound one-way superhighway.
    pub panel_conn_hwy_in: &'static str,
    /// Quick-filter input placeholder inside 3D sector object browser.
    pub panel_filter_placeholder: &'static str,
    /// Hover tooltip on 3D object browser filter clear (`✕`) button.
    pub panel_clear_filter_tip: &'static str,
    /// Compact toggle button in 3D object browser to filter player-owned assets.
    pub panel_player_toggle: &'static str,
    /// Hover tooltip on Player toggle button.
    pub panel_player_toggle_tip: &'static str,
    /// Uppercase collapsible group header for static landmarks & gates. `{0}` = count.
    pub panel_group_landmarks: &'static str,
    /// Uppercase collapsible group header for live stations. `{0}` = count.
    pub panel_group_stations: &'static str,
    /// Uppercase collapsible group header for L/XL capital ships. `{0}` = count.
    pub panel_group_capitals: &'static str,
    /// Uppercase collapsible group header for M-class ships. `{0}` = count.
    pub panel_group_medium_ships: &'static str,
    /// Uppercase collapsible group header for S/XS ships. `{0}` = count.
    pub panel_group_small_ships: &'static str,
    /// Uppercase collapsible group header for deployed satellites. `{0}` = count.
    pub panel_group_satellites: &'static str,
    /// Uppercase collapsible group header for wrecks. `{0}` = count.
    pub panel_group_wrecks: &'static str,
    /// Ultra-compact (~5 chars) static row tag for inactive gate.
    pub panel_tag_inact: &'static str,
    /// Ultra-compact (~4 chars) static row tag for anomaly.
    pub panel_tag_anom: &'static str,
    /// Ultra-compact (~3 chars) static row tag for resource zone.
    pub panel_tag_res: &'static str,
    /// Ultra-compact (~3 chars) static row tag for static station.
    pub panel_tag_stn: &'static str,
    /// Uppercase card header for selected live entity.
    pub panel_selected_target: &'static str,
    /// Uppercase card header for selected static object.
    pub panel_selected_object: &'static str,
    /// Hover tooltip on selected card clear (`✕`) button.
    pub panel_clear_selection_tip: &'static str,
    /// Back-to-parent button label for a docked ship. `{0}` = parent station/ship name.
    pub panel_docked_at: &'static str,
    /// Monospace gate orientation readout. `{0}` = pitch, `{1}` = yaw, `{2}` = roll.
    pub panel_rotation: &'static str,
    /// Uppercase integrity bar label for shield.
    pub panel_shield: &'static str,
    /// Hover tooltip on shield integrity bar. `{0}` = current MJ, `{1}` = max MJ, `{2}` = percent.
    pub panel_shield_tip: &'static str,
    /// Uppercase integrity bar label for hull.
    pub panel_hull: &'static str,
    /// Hover tooltip on hull integrity bar. `{0}` = current HP, `{1}` = max HP, `{2}` = percent.
    pub panel_hull_tip: &'static str,
    /// Uppercase section header for vault details card.
    pub panel_vault_status: &'static str,
    /// Fallback text when vault live state is absent.
    pub panel_vault_no_details: &'static str,
    /// Vault status row label: State.
    pub panel_vault_field_state: &'static str,
    /// Vault status value: Opened (Unlocked).
    pub panel_vault_state_unlocked: &'static str,
    /// Vault status value: Opened (Cleared).
    pub panel_vault_state_cleared: &'static str,
    /// Vault status value: Closed (Sealed).
    pub panel_vault_state_sealed: &'static str,
    /// Vault status row label: Pickups.
    pub panel_vault_field_pickups: &'static str,
    /// Vault pickups value when 0 remaining.
    pub panel_vault_pickups_none: &'static str,
    /// Vault pickups value when > 0 remaining. `{0}` = count.
    pub panel_vault_pickups_remaining: &'static str,
    /// Vault status row label & tooltip tag: Data leak.
    pub panel_vault_field_data_leak: &'static str,
    /// Vault data leak value when still active.
    pub panel_vault_leak_active: &'static str,
    /// Vault data leak value when already scanned/cleared.
    pub panel_vault_leak_cleared: &'static str,
    /// Uppercase sub-header for unlooted vault blueprints. `{0}` = count.
    pub panel_vault_blueprints: &'static str,
    /// Compact uppercase vault badge: OPENED.
    pub vault_badge_opened: &'static str,
    /// Compact uppercase vault badge: CLOSED.
    pub vault_badge_closed: &'static str,
    /// Vault discovery badge/status: Discovered.
    pub vault_discovered: &'static str,
    /// Vault discovery badge/status: Undiscovered.
    pub vault_undiscovered: &'static str,
    /// Uppercase section header for wreck salvageable scrap.
    pub panel_section_scrap: &'static str,
    /// Compact uppercase badge for S/M wrecks towable by Manticore.
    pub panel_scrap_towable: &'static str,
    /// Tooltip explaining S/M wreck towing with Manticore.
    pub panel_scrap_towable_tip: &'static str,
    /// Compact uppercase badge for L/XL/Station wrecks requiring Teuta dismantling.
    pub panel_scrap_dismantle: &'static str,
    /// Tooltip explaining L/XL/Station wreck dismantling with Teuta.
    pub panel_scrap_dismantle_tip: &'static str,
    /// Empty state message when wreck has zero salvageable scrap.
    pub panel_scrap_none: &'static str,
    /// Scrap row hover tooltip body (shown below ware name). `{0}` = formatted amount, `{1}` = formatted volume.
    pub panel_scrap_hover_body: &'static str,
    /// Estimated average credit value line in scrap & cargo tooltips. `{0}` = formatted credits.
    pub panel_est_value_avg: &'static str,
    /// Uppercase section header for empty ship cargo hold.
    pub panel_section_cargo: &'static str,
    /// Uppercase section header for non-empty ship cargo hold. `{0}` = ware stack count.
    pub panel_section_cargo_count: &'static str,
    /// Hover tooltip on cargo fill bar. `{0}` = used m³, `{1}` = max m³, `{2}` = percent.
    pub panel_cargo_space_tip: &'static str,
    /// Empty state message when ship cargo hold has no items.
    pub panel_cargo_empty: &'static str,
    /// Cargo row hover tooltip body (shown below ware name). `{0}` = qty, `{1}` = total m³, `{2}` = unit m³.
    pub panel_cargo_hover_body: &'static str,
    /// Uppercase section header for station/ship trade offers. `{0}` = total offer count.
    pub panel_section_trade_offers: &'static str,
    /// Uppercase collapsible header for station Buy offers. `{0}` = count.
    pub panel_trade_buys: &'static str,
    /// Uppercase collapsible header for station Sell offers. `{0}` = count.
    pub panel_trade_sells: &'static str,
    /// Ultra-compact supply offer badge (e.g. `SUP` / `[SUP]`).
    pub panel_trade_sup: &'static str,
    /// Compact required quantity suffix (search & offer row). `{0}` = formatted amount.
    pub panel_trade_req_short: &'static str,
    /// Compact available quantity suffix (search & offer row). `{0}` = formatted amount.
    pub panel_trade_avail_short: &'static str,
    /// Trade offer tooltip title when offer is a supply buy. `{0}` = ware name.
    pub panel_trade_supply_title: &'static str,
    /// Trade offer tooltip label: Unit price.
    pub panel_trade_unit_price: &'static str,
    /// Trade offer tooltip reference price band. `{0}` = min, `{1}` = avg, `{2}` = max.
    pub panel_trade_price_range: &'static str,
    /// Trade offer tooltip price delta vs average. `{0}` = signed percentage.
    pub panel_trade_vs_avg: &'static str,
    /// Trade offer tooltip price delta when station pays shortage bonus above max. `{0}` = signed percentage.
    pub panel_trade_vs_avg_shortage: &'static str,
    /// Trade offer tooltip required quantity + total value. `{0}` = amount, `{1}` = formatted total credits.
    pub panel_trade_required_total: &'static str,
    /// Trade offer tooltip available quantity + total value. `{0}` = amount, `{1}` = formatted total credits.
    pub panel_trade_available_total: &'static str,
    /// Uppercase collapsible header for docked ships. `{0}` = count.
    pub panel_section_docked_ships: &'static str,

    // ── 7. Trade Deal Verdict Sentences (10) ─────────────────────────────
    /// Player sells to buying station — Great deal.
    pub verdict_buy_great: &'static str,
    /// Player sells to buying station — Good deal.
    pub verdict_buy_good: &'static str,
    /// Player sells to buying station — Average deal.
    pub verdict_buy_average: &'static str,
    /// Player sells to buying station — Below-average deal.
    pub verdict_buy_below_average: &'static str,
    /// Player sells to buying station — Poor deal.
    pub verdict_buy_poor: &'static str,
    /// Player buys from selling station — Great deal.
    pub verdict_sell_great: &'static str,
    /// Player buys from selling station — Good deal.
    pub verdict_sell_good: &'static str,
    /// Player buys from selling station — Average deal.
    pub verdict_sell_average: &'static str,
    /// Player buys from selling station — Below-average deal.
    pub verdict_sell_below_average: &'static str,
    /// Player buys from selling station — Poor deal.
    pub verdict_sell_poor: &'static str,

    // ── 8. Domain & Atlas Enum Labels ────────────────────────────────────
    /// `MapFilterMode::Normal`
    pub filter_normal: &'static str,
    /// `MapFilterMode::Wharfs`
    pub filter_wharfs: &'static str,
    /// `MapFilterMode::Shipyards`
    pub filter_shipyards: &'static str,
    /// `MapFilterMode::TradeStations`
    pub filter_trade_stations: &'static str,
    /// `MapFilterMode::Resources`
    pub filter_resources: &'static str,
    /// `MapFilterMode::FreeShips`
    pub filter_free_ships: &'static str,
    /// `MapFilterMode::Vaults`
    pub filter_vaults: &'static str,

    /// `ResourceTier::VeryLow`
    pub resource_very_low: &'static str,
    /// `ResourceTier::Low`
    pub resource_low: &'static str,
    /// `ResourceTier::Medium`
    pub resource_medium: &'static str,
    /// `ResourceTier::High`
    pub resource_high: &'static str,
    /// `ResourceTier::VeryHigh`
    pub resource_very_high: &'static str,

    /// `DealTier::Great` (compact badge & legend label)
    pub deal_great: &'static str,
    /// `DealTier::Good` (compact badge)
    pub deal_good: &'static str,
    /// `DealTier::Average` (compact badge)
    pub deal_average: &'static str,
    /// `DealTier::BelowAverage` (compact badge)
    pub deal_below_average: &'static str,
    /// `DealTier::Poor` (compact badge & legend label)
    pub deal_poor: &'static str,

    /// `VaultKind::DataVault`
    pub vault_data: &'static str,
    /// `VaultKind::ErlkingVault`
    pub vault_erlking: &'static str,
    /// `VaultKind::TimelinesVault`
    pub vault_timelines: &'static str,

    /// `StorageClass::Universal`
    pub storage_universal: &'static str,
    /// `StorageClass::Container`
    pub storage_container: &'static str,
    /// `StorageClass::Solid`
    pub storage_solid: &'static str,
    /// `StorageClass::Liquid`
    pub storage_liquid: &'static str,

    /// `LiveObjectKind::Station`
    pub live_station: &'static str,
    /// `LiveObjectKind::Vault`
    pub live_vault: &'static str,
    /// `LiveObjectKind::Satellite` (Standard Satellite fallback)
    pub live_satellite: &'static str,
    /// `LiveObjectKind::Satellite` (Advanced Satellite fallback)
    pub live_satellite_adv: &'static str,
    /// `LiveObjectKind::ShipExtraLarge`
    pub live_ship_xl: &'static str,
    /// `LiveObjectKind::ShipLarge`
    pub live_ship_l: &'static str,
    /// `LiveObjectKind::ShipMedium`
    pub live_ship_m: &'static str,
    /// `LiveObjectKind::ShipSmall`
    pub live_ship_s: &'static str,
    /// `LiveObjectKind::ShipExtraSmall`
    pub live_ship_xs: &'static str,

    /// `StaticObjectKind::Station`
    pub static_station: &'static str,
    /// `StaticObjectKind::Gate`
    pub static_gate: &'static str,
    /// `StaticObjectKind::ResourceZone`
    pub static_resource_zone: &'static str,
    /// `StaticObjectKind::Anomaly`
    pub static_anomaly: &'static str,
    /// `StaticObjectKind::Highway`
    pub static_highway: &'static str,

    /// `IconId::Factory`
    pub role_factory: &'static str,
    /// `IconId::WharfShipyard`
    pub role_wharf_shipyard: &'static str,
    /// `IconId::Defense`
    pub role_defense: &'static str,
    /// `IconId::Trading`
    pub role_trading: &'static str,
    /// `IconId::EquipDock`
    pub role_equip_dock: &'static str,
    /// `IconId::HQ`
    pub role_hq: &'static str,
    /// `IconId::PlayerStation`
    pub role_player_station: &'static str,
    /// `IconId::GenericStation`
    pub role_generic_station: &'static str,
    /// `IconId::XlCombat`
    pub role_xl_combat: &'static str,
    /// `IconId::XlNonCombat`
    pub role_xl_non_combat: &'static str,
    /// `IconId::LargeCombat`
    pub role_large_combat: &'static str,
    /// `IconId::LargeNonCombat`
    pub role_large_non_combat: &'static str,
    /// `IconId::Medium`
    pub role_medium: &'static str,
    /// `IconId::Small`
    pub role_small: &'static str,
    /// `IconId::Transport`
    pub role_transport: &'static str,
    /// `IconId::Drone`
    pub role_drone: &'static str,
    /// `IconId::Turret`
    pub role_turret: &'static str,
    /// `IconId::Satellite`
    pub role_satellite: &'static str,
    /// `IconId::Anomaly`
    pub role_anomaly: &'static str,
    /// `IconId::ResourceZone`
    pub role_resource_zone: &'static str,
    /// `IconId::VaultClosed`
    pub role_vault_closed: &'static str,
    /// `IconId::VaultOpened`
    pub role_vault_opened: &'static str,

    // ── 9. Fallbacks, Static Object Metadata & Canonical Name Prefixes ───
    /// Fallback faction/entity name when lookup fails.
    pub fallback_unknown: &'static str,
    /// Fallback display name for X4's `"ownerless"` faction sentinel.
    pub fallback_ownerless: &'static str,
    /// Fallback display title in 3D preview card when selected entity has empty label.
    pub fallback_selected_object: &'static str,
    /// Fallback kind label in 3D hover card when entity kind is missing.
    pub fallback_object: &'static str,

    /// `StaticObject.details` key: `"Type"`
    pub detail_key_type: &'static str,
    /// `StaticObject.details` key: `"Destination"`
    pub detail_key_destination: &'static str,
    /// `StaticObject.details` key: `"Direction"`
    pub detail_key_direction: &'static str,
    /// `StaticObject.details` key: `"Status"`
    pub detail_key_status: &'static str,
    /// `StaticObject.details` key: `"Source"`
    pub detail_key_source: &'static str,
    /// `StaticObject.details` key: `"Macro"`
    pub detail_key_macro: &'static str,

    /// `StaticObject.details` value: `"Standard gate"`
    pub detail_val_standard_gate: &'static str,
    /// `StaticObject.details` value: `"Superhighway connection"`
    pub detail_val_superhighway_connection: &'static str,
    /// `StaticObject.details` value: `"Outbound"`
    pub detail_val_outbound: &'static str,
    /// `StaticObject.details` value: `"Inbound"`
    pub detail_val_inbound: &'static str,
    /// `StaticObject.details` value: `"Inactive"`
    pub detail_val_inactive: &'static str,
    /// `StaticObject.details` value: `"Active"`
    pub detail_val_active: &'static str,
    /// `StaticObject.details` value: `"Dynamic"`
    pub detail_val_dynamic: &'static str,

    /// Formatted static gate name prefix `"Gate → {0}"`. `{0}` = destination sector name.
    pub static_name_gate_to: &'static str,
    /// Formatted static unlinked gate name `"Inactive Gate"`.
    pub static_name_inactive_gate: &'static str,
    /// Formatted superhighway entry name `"Superhighway Entry → {0}"`. `{0}` = destination sector name.
    pub static_name_superhighway_entry: &'static str,
    /// Formatted superhighway exit name `"Superhighway Exit ← {0}"`. `{0}` = source sector name.
    pub static_name_superhighway_exit: &'static str,

    // ── 10. Pluralized Nouns (One / Few / Many) & Search Keywords ────────
    /// Pluralized sector count (One). `{0}` = count.
    pub plural_sector_one: &'static str,
    /// Pluralized sector count (Few). `{0}` = count.
    pub plural_sector_few: &'static str,
    /// Pluralized sector count (Many). `{0}` = count.
    pub plural_sector_many: &'static str,

    /// Pluralized vault pickup count (One). `{0}` = count.
    pub plural_pickup_one: &'static str,
    /// Pluralized vault pickup count (Few). `{0}` = count.
    pub plural_pickup_few: &'static str,
    /// Pluralized vault pickup count (Many). `{0}` = count.
    pub plural_pickup_many: &'static str,

    /// Pluralized vault blueprint count (One). `{0}` = count.
    pub plural_blueprint_one: &'static str,
    /// Pluralized vault blueprint count (Few). `{0}` = count.
    pub plural_blueprint_few: &'static str,
    /// Pluralized vault blueprint count (Many). `{0}` = count.
    pub plural_blueprint_many: &'static str,

    /// Pluralized vault count in title/pill case (One), e.g. `"1 Vault"`. `{0}` = count.
    pub plural_vault_one: &'static str,
    /// Pluralized vault count in title/pill case (Few), e.g. `"2 Vaults"`. `{0}` = count.
    pub plural_vault_few: &'static str,
    /// Pluralized vault count in title/pill case (Many), e.g. `"5 Vaults"`. `{0}` = count.
    pub plural_vault_many: &'static str,

    /// Pluralized vault count in lowercase (One), e.g. `"1 vault"`. `{0}` = count.
    pub plural_vault_lower_one: &'static str,
    /// Pluralized vault count in lowercase (Few), e.g. `"2 vaults"`. `{0}` = count.
    pub plural_vault_lower_few: &'static str,
    /// Pluralized vault count in lowercase (Many), e.g. `"5 vaults"`. `{0}` = count.
    pub plural_vault_lower_many: &'static str,

    /// Pluralized trade offer count (One). `{0}` = count.
    pub plural_offer_one: &'static str,
    /// Pluralized trade offer count (Few). `{0}` = count.
    pub plural_offer_few: &'static str,
    /// Pluralized trade offer count (Many). `{0}` = count.
    pub plural_offer_many: &'static str,

    /// Lowercase localized search keywords matching vaults in omni-search and 3D quick filter.
    pub search_keywords_vault: &'static [&'static str],
}

/// Lightweight `Copy` translator handle passed by value into UI renderers.
#[derive(Clone, Copy)]
pub struct Tr {
    lang: UiLang,
    s: &'static Strings,
}

impl Deref for Tr {
    type Target = Strings;

    #[inline]
    fn deref(&self) -> &Self::Target {
        self.s
    }
}

impl Tr {
    /// Construct a translator for a [`UiLang`].
    pub const fn for_lang(lang: UiLang) -> Self {
        let s = match lang {
            UiLang::En => &en::STRINGS,
            UiLang::De => &de::STRINGS,
            UiLang::Fr => &fr::STRINGS,
            UiLang::Es => &es::STRINGS,
            UiLang::It => &it::STRINGS,
            UiLang::PtBr => &pt_br::STRINGS,
            UiLang::Ru => &ru::STRINGS,
            UiLang::Pl => &pl::STRINGS,
            UiLang::Cs => &cs::STRINGS,
            UiLang::Uk => &uk::STRINGS,
            UiLang::Bg => &bg::STRINGS,
            UiLang::Tr => &tr::STRINGS,
            UiLang::ZhCn => &zh_cn::STRINGS,
            UiLang::ZhTw => &zh_tw::STRINGS,
            UiLang::Ja => &ja::STRINGS,
            UiLang::Ko => &ko::STRINGS,
        };
        Self { lang, s }
    }

    /// Construct a translator from an X4 numeric locale ID (unknown IDs default to English).
    pub const fn for_locale(id: u32) -> Self {
        Self::for_lang(UiLang::from_locale_id(id))
    }

    /// Active [`UiLang`].
    #[inline]
    pub const fn lang(self) -> UiLang {
        self.lang
    }

    /// Underlying static [`Strings`] table.
    #[inline]
    pub const fn s(self) -> &'static Strings {
        self.s
    }

    // ── Positional formatting convenience wrappers ───────────────────────

    #[inline]
    pub fn fmt1(self, tpl: &str, a: impl Display) -> String {
        fmt1(tpl, a)
    }

    #[inline]
    pub fn fmt2(self, tpl: &str, a: impl Display, b: impl Display) -> String {
        fmt2(tpl, a, b)
    }

    #[inline]
    pub fn fmt3(self, tpl: &str, a: impl Display, b: impl Display, c: impl Display) -> String {
        fmt3(tpl, a, b, c)
    }

    // ── Plural helpers ───────────────────────────────────────────────────

    /// Select the appropriate template for `n` according to [`UiLang::plural`].
    #[inline]
    pub const fn select_plural(
        self,
        n: u64,
        one: &'static str,
        few: &'static str,
        many: &'static str,
    ) -> &'static str {
        match self.lang.plural(n) {
            PluralForm::One => one,
            PluralForm::Few => few,
            PluralForm::Many => many,
        }
    }

    pub fn plural_sectors(self, n: usize) -> String {
        let tpl = self.select_plural(
            n as u64,
            self.s.plural_sector_one,
            self.s.plural_sector_few,
            self.s.plural_sector_many,
        );
        fmt1(tpl, n)
    }

    pub fn plural_pickups(self, n: u64) -> String {
        let tpl = self.select_plural(
            n,
            self.s.plural_pickup_one,
            self.s.plural_pickup_few,
            self.s.plural_pickup_many,
        );
        fmt1(tpl, n)
    }

    pub fn plural_blueprints(self, n: usize) -> String {
        let tpl = self.select_plural(
            n as u64,
            self.s.plural_blueprint_one,
            self.s.plural_blueprint_few,
            self.s.plural_blueprint_many,
        );
        fmt1(tpl, n)
    }

    /// Title/pill case vault count (e.g. `"1 Vault"`, `"2 Vaults"`).
    pub fn plural_vaults(self, n: usize) -> String {
        let tpl = self.select_plural(
            n as u64,
            self.s.plural_vault_one,
            self.s.plural_vault_few,
            self.s.plural_vault_many,
        );
        fmt1(tpl, n)
    }

    /// Lowercase vault count (e.g. `"1 vault"`, `"2 vaults"`).
    pub fn plural_vaults_lower(self, n: usize) -> String {
        let tpl = self.select_plural(
            n as u64,
            self.s.plural_vault_lower_one,
            self.s.plural_vault_lower_few,
            self.s.plural_vault_lower_many,
        );
        fmt1(tpl, n)
    }

    pub fn plural_offers(self, n: usize) -> String {
        let tpl = self.select_plural(
            n as u64,
            self.s.plural_offer_one,
            self.s.plural_offer_few,
            self.s.plural_offer_many,
        );
        fmt1(tpl, n)
    }

    pub fn plural_trade_offers(self, n: usize) -> String {
        let tpl = self.select_plural(
            n as u64,
            self.s.sector3d_hover_trade_offers_one,
            self.s.sector3d_hover_trade_offers_few,
            self.s.sector3d_hover_trade_offers_many,
        );
        fmt1(tpl, n)
    }

    pub fn format_filter_banner(self, mode: &MapFilterMode, sector_count: usize) -> String {
        let tpl = self.select_plural(
            sector_count as u64,
            self.s.map_filter_banner_one,
            self.s.map_filter_banner_few,
            self.s.map_filter_banner_many,
        );
        fmt2(tpl, self.filter_mode(mode), sector_count)
    }

    pub fn format_more_offers_in_sector(self, remaining: usize) -> String {
        let tpl = self.select_plural(
            remaining as u64,
            self.s.map_heatmap_more_offers_one,
            self.s.map_heatmap_more_offers_few,
            self.s.map_heatmap_more_offers_many,
        );
        fmt1(tpl, remaining)
    }

    pub fn format_unmapped_skipped(
        self,
        entity_count: impl Display,
        sector_count: usize,
    ) -> String {
        let tpl = self.select_plural(
            sector_count as u64,
            self.s.banner_mod_unmapped_skipped_one,
            self.s.banner_mod_unmapped_skipped_few,
            self.s.banner_mod_unmapped_skipped_many,
        );
        fmt2(tpl, entity_count, sector_count)
    }

    // ── Exhaustive domain / atlas / path / time helpers ──────────────────

    pub const fn filter_mode(self, mode: &MapFilterMode) -> &'static str {
        match mode {
            MapFilterMode::Normal => self.s.filter_normal,
            MapFilterMode::Wharfs => self.s.filter_wharfs,
            MapFilterMode::Shipyards => self.s.filter_shipyards,
            MapFilterMode::TradeStations => self.s.filter_trade_stations,
            MapFilterMode::Resources => self.s.filter_resources,
            MapFilterMode::FreeShips => self.s.filter_free_ships,
            MapFilterMode::Vaults => self.s.filter_vaults,
        }
    }

    pub const fn resource_tier(self, tier: &ResourceTier) -> &'static str {
        match tier {
            ResourceTier::VeryLow => self.s.resource_very_low,
            ResourceTier::Low => self.s.resource_low,
            ResourceTier::Medium => self.s.resource_medium,
            ResourceTier::High => self.s.resource_high,
            ResourceTier::VeryHigh => self.s.resource_very_high,
        }
    }

    pub const fn deal_tier(self, tier: &DealTier) -> &'static str {
        match tier {
            DealTier::Great => self.s.deal_great,
            DealTier::Good => self.s.deal_good,
            DealTier::Average => self.s.deal_average,
            DealTier::BelowAverage => self.s.deal_below_average,
            DealTier::Poor => self.s.deal_poor,
        }
    }

    pub const fn deal_verdict(self, direction: TradeDirection, tier: DealTier) -> &'static str {
        match (direction, tier) {
            (TradeDirection::Buy, DealTier::Great) => self.s.verdict_buy_great,
            (TradeDirection::Buy, DealTier::Good) => self.s.verdict_buy_good,
            (TradeDirection::Buy, DealTier::Average) => self.s.verdict_buy_average,
            (TradeDirection::Buy, DealTier::BelowAverage) => self.s.verdict_buy_below_average,
            (TradeDirection::Buy, DealTier::Poor) => self.s.verdict_buy_poor,
            (TradeDirection::Sell, DealTier::Great) => self.s.verdict_sell_great,
            (TradeDirection::Sell, DealTier::Good) => self.s.verdict_sell_good,
            (TradeDirection::Sell, DealTier::Average) => self.s.verdict_sell_average,
            (TradeDirection::Sell, DealTier::BelowAverage) => self.s.verdict_sell_below_average,
            (TradeDirection::Sell, DealTier::Poor) => self.s.verdict_sell_poor,
        }
    }

    pub const fn vault_kind(self, kind: &VaultKind) -> &'static str {
        match kind {
            VaultKind::DataVault => self.s.vault_data,
            VaultKind::ErlkingVault => self.s.vault_erlking,
            VaultKind::TimelinesVault => self.s.vault_timelines,
        }
    }

    pub const fn live_kind(self, kind: &LiveObjectKind) -> &'static str {
        match kind {
            LiveObjectKind::Station => self.s.live_station,
            LiveObjectKind::Vault => self.s.live_vault,
            LiveObjectKind::Satellite => self.s.live_satellite,
            LiveObjectKind::ShipExtraLarge => self.s.live_ship_xl,
            LiveObjectKind::ShipLarge => self.s.live_ship_l,
            LiveObjectKind::ShipMedium => self.s.live_ship_m,
            LiveObjectKind::ShipSmall => self.s.live_ship_s,
            LiveObjectKind::ShipExtraSmall => self.s.live_ship_xs,
        }
    }

    pub const fn static_kind(self, kind: &StaticObjectKind) -> &'static str {
        match kind {
            StaticObjectKind::Station => self.s.static_station,
            StaticObjectKind::Gate => self.s.static_gate,
            StaticObjectKind::ResourceZone => self.s.static_resource_zone,
            StaticObjectKind::Anomaly => self.s.static_anomaly,
            StaticObjectKind::Highway => self.s.static_highway,
        }
    }

    pub const fn storage_class(self, class: StorageClass) -> &'static str {
        match class {
            StorageClass::Universal => self.s.storage_universal,
            StorageClass::Container => self.s.storage_container,
            StorageClass::Solid => self.s.storage_solid,
            StorageClass::Liquid => self.s.storage_liquid,
        }
    }

    pub const fn icon_role(self, icon: IconId) -> &'static str {
        match icon {
            IconId::Factory => self.s.role_factory,
            IconId::WharfShipyard => self.s.role_wharf_shipyard,
            IconId::Defense => self.s.role_defense,
            IconId::Trading => self.s.role_trading,
            IconId::EquipDock => self.s.role_equip_dock,
            IconId::HQ => self.s.role_hq,
            IconId::PlayerStation => self.s.role_player_station,
            IconId::GenericStation => self.s.role_generic_station,
            IconId::XlCombat => self.s.role_xl_combat,
            IconId::XlNonCombat => self.s.role_xl_non_combat,
            IconId::LargeCombat => self.s.role_large_combat,
            IconId::LargeNonCombat => self.s.role_large_non_combat,
            IconId::Medium => self.s.role_medium,
            IconId::Small => self.s.role_small,
            IconId::Transport => self.s.role_transport,
            IconId::Drone => self.s.role_drone,
            IconId::Turret => self.s.role_turret,
            IconId::Satellite => self.s.role_satellite,
            IconId::Anomaly => self.s.role_anomaly,
            IconId::ResourceZone => self.s.role_resource_zone,
            IconId::VaultClosed => self.s.role_vault_closed,
            IconId::VaultOpened => self.s.role_vault_opened,
        }
    }

    pub const fn path_source(self, source: PathSource) -> &'static str {
        match source {
            PathSource::Manual => self.s.path_source_custom,
            PathSource::EnvVar => self.s.path_source_env,
            PathSource::AutoDetected => self.s.path_source_auto,
        }
    }

    pub const fn path_source_opt(self, source: Option<PathSource>) -> &'static str {
        match source {
            Some(s) => self.path_source(s),
            None => self.s.path_source_not_found,
        }
    }

    /// Format elapsed duration since last save into a localized relative age string.
    pub fn relative_age(self, elapsed: Duration) -> String {
        let secs = elapsed.as_secs();
        match secs {
            0..=4 => self.s.age_just_now.to_string(),
            5..=59 => fmt1(self.s.age_seconds_ago, secs),
            60..=3599 => fmt1(self.s.age_minutes_ago, secs / 60),
            3600..=86399 => fmt1(self.s.age_hours_ago, secs / 3600),
            _ => fmt1(self.s.age_days_ago, secs / 86400),
        }
    }

    /// Localize canonical `StaticObject.details` keys on the fly. Unknown keys pass through unchanged.
    pub fn static_detail_key(self, key: &str) -> &str {
        if key.eq_ignore_ascii_case("Type") {
            self.s.detail_key_type
        } else if key.eq_ignore_ascii_case("Destination") {
            self.s.detail_key_destination
        } else if key.eq_ignore_ascii_case("Direction") {
            self.s.detail_key_direction
        } else if key.eq_ignore_ascii_case("Status") {
            self.s.detail_key_status
        } else if key.eq_ignore_ascii_case("Source") {
            self.s.detail_key_source
        } else if key.eq_ignore_ascii_case("Macro") {
            self.s.detail_key_macro
        } else {
            key
        }
    }

    /// Localize canonical `StaticObject.details` values on the fly. Sector names & macro IDs pass through unchanged.
    pub fn static_detail_value(self, val: &str) -> &str {
        if val.eq_ignore_ascii_case("Standard gate") {
            self.s.detail_val_standard_gate
        } else if val.eq_ignore_ascii_case("Superhighway connection") {
            self.s.detail_val_superhighway_connection
        } else if val.eq_ignore_ascii_case("Outbound") {
            self.s.detail_val_outbound
        } else if val.eq_ignore_ascii_case("Inbound") {
            self.s.detail_val_inbound
        } else if val.eq_ignore_ascii_case("Inactive") {
            self.s.detail_val_inactive
        } else if val.eq_ignore_ascii_case("Active") {
            self.s.detail_val_active
        } else if val.eq_ignore_ascii_case("Dynamic") {
            self.s.detail_val_dynamic
        } else {
            val
        }
    }

    /// Localize canonical gate and superhighway `StaticObject.name` prefixes on the fly
    /// while preserving localized destination sector names verbatim.
    pub fn format_static_object_name(self, raw_name: &str) -> String {
        if let Some(dest) = raw_name.strip_prefix("Gate → ") {
            fmt1(self.s.static_name_gate_to, dest)
        } else if raw_name == "Inactive Gate" {
            self.s.static_name_inactive_gate.to_string()
        } else if let Some(dest) = raw_name.strip_prefix("Superhighway Entry → ") {
            fmt1(self.s.static_name_superhighway_entry, dest)
        } else if let Some(src) = raw_name.strip_prefix("Superhighway Exit ← ") {
            fmt1(self.s.static_name_superhighway_exit, src)
        } else {
            raw_name.to_string()
        }
    }

    /// Lowercase localized search keywords matching vaults for omni-search and 3D quick filter.
    #[inline]
    pub const fn search_keywords_vault(self) -> &'static [&'static str] {
        self.s.search_keywords_vault
    }
}

/// Non-panicking single-pass positional formatter substituting `{0}`, `{1}`, `{2}`.
///
/// Arguments are never re-scanned after insertion, so literal `{1}` inside user-renamed
/// ships or paths is preserved safely. Unknown or malformed braces pass through verbatim.
fn format_positional(tpl: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(tpl.len() + args.iter().map(|s| s.len()).sum::<usize>());
    let bytes = tpl.as_bytes();
    let mut i = 0usize;
    let mut last = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 2] == b'}' && bytes[i + 1].is_ascii_digit() {
            let idx = (bytes[i + 1] - b'0') as usize;
            if let Some(&replacement) = args.get(idx) {
                out.push_str(&tpl[last..i]);
                out.push_str(replacement);
                i += 3;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&tpl[last..]);
    out
}

/// Non-panicking 1-argument positional formatter replacing `{0}`.
pub fn fmt1(tpl: &str, a: impl Display) -> String {
    let a_s = a.to_string();
    format_positional(tpl, &[&a_s])
}

/// Non-panicking 2-argument positional formatter replacing `{0}` and `{1}` in any order.
pub fn fmt2(tpl: &str, a: impl Display, b: impl Display) -> String {
    let a_s = a.to_string();
    let b_s = b.to_string();
    format_positional(tpl, &[&a_s, &b_s])
}

/// Non-panicking 3-argument positional formatter replacing `{0}`, `{1}`, and `{2}` in any order.
pub fn fmt3(tpl: &str, a: impl Display, b: impl Display, c: impl Display) -> String {
    let a_s = a.to_string();
    let b_s = b.to_string();
    let c_s = c.to_string();
    format_positional(tpl, &[&a_s, &b_s, &c_s])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Exhaustive compile-time destructure of every `&'static str` field in `Strings`
    /// so adding a field automatically includes it in completeness & placeholder tests.
    fn all_str_fields(s: &'static Strings) -> Vec<(&'static str, &'static str)> {
        let Strings {
            path_source_custom,
            path_source_env,
            path_source_auto,
            path_source_not_found,
            picker_title_game_dir,
            picker_title_save_dir,
            err_configured_game_dir_missing,
            err_selected_dir_missing_archives,
            err_parse_galaxy_failed,
            err_locale_reload_failed,
            setup_title,
            setup_description,
            setup_game_dir_section,
            setup_game_dir_hint,
            setup_browse,
            setup_game_dir_valid,
            setup_game_dir_invalid,
            setup_save_dir_section,
            setup_save_dir_hint,
            setup_save_found,
            setup_folder_not_exist,
            setup_save_optional_hint,
            setup_retry_autodetect,
            setup_load_universe,
            setup_settings_saved_to,
            empty_universe_title,
            empty_universe_body,
            empty_universe_hint,
            banner_no_save_message,
            banner_select_save_folder,
            banner_dismiss_notice,
            banner_mod_missing_exts,
            banner_mod_more_suffix,
            banner_mod_missing_exts_hover,
            banner_mod_unmapped_skipped_one,
            banner_mod_unmapped_skipped_few,
            banner_mod_unmapped_skipped_many,
            banner_mod_unmapped_hover,
            banner_dismiss_mod_warning,
            top_2d_map,
            top_2d_short,
            top_2d_tip,
            top_3d_sector,
            top_3d_short,
            top_3d_tip,
            top_3d_disabled_tip,
            search_hint_wide,
            search_hint_compact,
            search_clear_tip,
            search_no_results,
            search_badge_sector,
            search_badge_station,
            search_badge_ship,
            search_badge_docked,
            search_badge_wreck,
            search_badge_vault,
            search_badge_satellite,
            search_badge_object,
            search_badge_buy_map,
            search_badge_sell_map,
            search_badge_sells,
            search_badge_buys,
            search_buy_heatmap_title,
            search_sell_heatmap_title,
            search_stations_selling_best,
            search_stations_selling_none,
            search_stations_buying_best,
            search_stations_buying_none,
            search_unknown_sector,
            search_sub_docked,
            search_sub_opened,
            search_sub_closed,
            top_clear_filter_tip,
            top_shortcuts_tip,
            top_settings_tip,
            top_refresh,
            top_refresh_tip,
            top_reloading_save,
            top_loading_save,
            top_save_load_failed,
            top_telemetry_hover,
            top_jump_player_sector_tip,
            top_no_save_wide,
            top_no_save_compact,
            top_no_save_tip,
            age_just_now,
            age_seconds_ago,
            age_minutes_ago,
            age_hours_ago,
            age_days_ago,
            settings_title,
            settings_section_directories,
            settings_game_folder,
            settings_game_folder_hint,
            settings_save_folder,
            settings_save_folder_hint,
            settings_apply,
            settings_needs_archives,
            settings_reset_auto,
            settings_section_language,
            settings_game_language,
            settings_ui_language,
            settings_ui_language_match_game,
            settings_section_2d_map,
            settings_show_map_badges,
            settings_show_cluster_labels,
            settings_animate_highways,
            settings_section_3d_view,
            settings_show_3d_starfield,
            settings_show_3d_grid,
            settings_show_3d_stems,
            settings_show_3d_gate_labels,
            settings_show_3d_satellites,
            settings_show_3d_model_preview,
            settings_save_version,
            settings_config_path,
            shortcuts_title,
            shortcut_desc_search,
            shortcut_desc_escape,
            shortcut_desc_enter,
            shortcut_desc_fit,
            shortcut_desc_top_down,
            shortcut_desc_refresh,
            shortcut_desc_filter,
            shortcut_desc_zoom,
            shortcut_key_l_drag,
            shortcut_desc_orbit,
            shortcut_key_r_drag,
            shortcut_desc_pan,
            shortcut_key_dbl_click_gate,
            shortcut_desc_gate_jump,
            map_badge_you,
            map_unclaimed_space,
            map_sector_counts,
            map_sector_counts_with_player,
            map_badge_shipyard,
            map_badge_wharf,
            map_badge_trade,
            map_badge_opened_count,
            map_badge_pickups_left,
            map_dblclick_3d_hint,
            map_filter_more_matches,
            map_heatmap_no_sellers,
            map_heatmap_no_buyers,
            map_heatmap_best_ware,
            map_heatmap_ref_prices,
            map_heatmap_avail_across,
            map_heatmap_req_across,
            map_heatmap_more_offers_one,
            map_heatmap_more_offers_few,
            map_heatmap_more_offers_many,
            map_heatmap_badge_buy,
            map_heatmap_badge_sell,
            map_heatmap_switch_to_sell,
            map_heatmap_switch_to_buy,
            map_heatmap_toggle_tip,
            map_heatmap_stats_best,
            map_clear,
            map_heatmap_exit_tip,
            map_vault_banner_closed,
            map_vault_banner_opened,
            map_filter_banner_one,
            map_filter_banner_few,
            map_filter_banner_many,
            map_zoom_out_tip,
            map_zoom_in_tip,
            map_fit,
            map_fit_galaxy_tip,
            map_legend_gate,
            map_legend_highway,
            map_legend_hwy_short,
            map_legend_oneway,
            map_legend_player,
            map_legend_assets,
            sector3d_back_map,
            sector3d_back_universe,
            sector3d_back_tip,
            sector3d_close_tip,
            sector3d_header_opened,
            sector3d_controls_wide,
            sector3d_controls_compact,
            sector3d_compass_tip,
            sector3d_hud_fit_tip,
            sector3d_hud_top,
            sector3d_hud_top_tip,
            sector3d_hud_iso,
            sector3d_hud_iso_tip,
            sector3d_hud_grid,
            sector3d_hud_grid_tip,
            sector3d_hud_stems,
            sector3d_hud_stems_tip,
            sector3d_hud_gates,
            sector3d_hud_gates_tip,
            sector3d_hud_labels,
            sector3d_hud_labels_tip,
            sector3d_hud_stations,
            sector3d_hud_stations_tip,
            sector3d_hud_ships,
            sector3d_hud_ships_tip,
            sector3d_hud_wrecks,
            sector3d_hud_wrecks_tip,
            sector3d_hud_vaults,
            sector3d_hud_vaults_tip,
            sector3d_hud_satellites,
            sector3d_hud_satellites_tip,
            sector3d_hover_inactive_dest,
            sector3d_hover_inactive_dormant,
            sector3d_hover_gate_jump,
            sector3d_gate_pill_inactive,
            sector3d_hover_vault_looted,
            sector3d_hover_trade_offers_one,
            sector3d_hover_trade_offers_few,
            sector3d_hover_trade_offers_many,
            sector3d_hover_docked,
            preview_expand_tip,
            preview_collapse_tip,
            preview_restore_size_tip,
            preview_enlarge_tip,
            preview_resume_spin_tip,
            preview_pause_spin_tip,
            preview_reset_view_tip,
            preview_orbit_hint,
            preview_resize_grip_tip,
            preview_loading,
            preview_unavailable_title,
            preview_unavailable_subtitle,
            panel_no_sector_title,
            panel_no_sector_hint,
            panel_close_inspector_tip,
            panel_back_to_map_tip,
            panel_unclaimed,
            panel_open_3d_cta,
            panel_open_3d_tip,
            panel_kpi_stations,
            panel_kpi_ships,
            panel_kpi_player,
            panel_badge_trade_station,
            panel_section_vaults,
            panel_section_resources,
            panel_section_connections,
            panel_no_connections,
            panel_conn_gate,
            panel_conn_inactive,
            panel_conn_hwy,
            panel_conn_hwy_out,
            panel_conn_hwy_in,
            panel_filter_placeholder,
            panel_clear_filter_tip,
            panel_player_toggle,
            panel_player_toggle_tip,
            panel_group_landmarks,
            panel_group_stations,
            panel_group_capitals,
            panel_group_medium_ships,
            panel_group_small_ships,
            panel_group_satellites,
            panel_group_wrecks,
            panel_tag_inact,
            panel_tag_anom,
            panel_tag_res,
            panel_tag_stn,
            panel_selected_target,
            panel_selected_object,
            panel_clear_selection_tip,
            panel_docked_at,
            panel_rotation,
            panel_shield,
            panel_shield_tip,
            panel_hull,
            panel_hull_tip,
            panel_vault_status,
            panel_vault_no_details,
            panel_vault_field_state,
            panel_vault_state_unlocked,
            panel_vault_state_cleared,
            panel_vault_state_sealed,
            panel_vault_field_pickups,
            panel_vault_pickups_none,
            panel_vault_pickups_remaining,
            panel_vault_field_data_leak,
            panel_vault_leak_active,
            panel_vault_leak_cleared,
            panel_vault_blueprints,
            vault_badge_opened,
            vault_badge_closed,
            vault_discovered,
            vault_undiscovered,
            panel_section_scrap,
            panel_scrap_towable,
            panel_scrap_towable_tip,
            panel_scrap_dismantle,
            panel_scrap_dismantle_tip,
            panel_scrap_none,
            panel_scrap_hover_body,
            panel_est_value_avg,
            panel_section_cargo,
            panel_section_cargo_count,
            panel_cargo_space_tip,
            panel_cargo_empty,
            panel_cargo_hover_body,
            panel_section_trade_offers,
            panel_trade_buys,
            panel_trade_sells,
            panel_trade_sup,
            panel_trade_req_short,
            panel_trade_avail_short,
            panel_trade_supply_title,
            panel_trade_unit_price,
            panel_trade_price_range,
            panel_trade_vs_avg,
            panel_trade_vs_avg_shortage,
            panel_trade_required_total,
            panel_trade_available_total,
            panel_section_docked_ships,
            verdict_buy_great,
            verdict_buy_good,
            verdict_buy_average,
            verdict_buy_below_average,
            verdict_buy_poor,
            verdict_sell_great,
            verdict_sell_good,
            verdict_sell_average,
            verdict_sell_below_average,
            verdict_sell_poor,
            filter_normal,
            filter_wharfs,
            filter_shipyards,
            filter_trade_stations,
            filter_resources,
            filter_free_ships,
            filter_vaults,
            resource_very_low,
            resource_low,
            resource_medium,
            resource_high,
            resource_very_high,
            deal_great,
            deal_good,
            deal_average,
            deal_below_average,
            deal_poor,
            vault_data,
            vault_erlking,
            vault_timelines,
            storage_universal,
            storage_container,
            storage_solid,
            storage_liquid,
            live_station,
            live_vault,
            live_satellite,
            live_satellite_adv,
            live_ship_xl,
            live_ship_l,
            live_ship_m,
            live_ship_s,
            live_ship_xs,
            static_station,
            static_gate,
            static_resource_zone,
            static_anomaly,
            static_highway,
            role_factory,
            role_wharf_shipyard,
            role_defense,
            role_trading,
            role_equip_dock,
            role_hq,
            role_player_station,
            role_generic_station,
            role_xl_combat,
            role_xl_non_combat,
            role_large_combat,
            role_large_non_combat,
            role_medium,
            role_small,
            role_transport,
            role_drone,
            role_turret,
            role_satellite,
            role_anomaly,
            role_resource_zone,
            role_vault_closed,
            role_vault_opened,
            fallback_unknown,
            fallback_ownerless,
            fallback_selected_object,
            fallback_object,
            detail_key_type,
            detail_key_destination,
            detail_key_direction,
            detail_key_status,
            detail_key_source,
            detail_key_macro,
            detail_val_standard_gate,
            detail_val_superhighway_connection,
            detail_val_outbound,
            detail_val_inbound,
            detail_val_inactive,
            detail_val_active,
            detail_val_dynamic,
            static_name_gate_to,
            static_name_inactive_gate,
            static_name_superhighway_entry,
            static_name_superhighway_exit,
            plural_sector_one,
            plural_sector_few,
            plural_sector_many,
            plural_pickup_one,
            plural_pickup_few,
            plural_pickup_many,
            plural_blueprint_one,
            plural_blueprint_few,
            plural_blueprint_many,
            plural_vault_one,
            plural_vault_few,
            plural_vault_many,
            plural_vault_lower_one,
            plural_vault_lower_few,
            plural_vault_lower_many,
            plural_offer_one,
            plural_offer_few,
            plural_offer_many,
            search_keywords_vault: _,
        } = *s;

        vec![
            ("path_source_custom", path_source_custom),
            ("path_source_env", path_source_env),
            ("path_source_auto", path_source_auto),
            ("path_source_not_found", path_source_not_found),
            ("picker_title_game_dir", picker_title_game_dir),
            ("picker_title_save_dir", picker_title_save_dir),
            (
                "err_configured_game_dir_missing",
                err_configured_game_dir_missing,
            ),
            (
                "err_selected_dir_missing_archives",
                err_selected_dir_missing_archives,
            ),
            ("err_parse_galaxy_failed", err_parse_galaxy_failed),
            ("err_locale_reload_failed", err_locale_reload_failed),
            ("setup_title", setup_title),
            ("setup_description", setup_description),
            ("setup_game_dir_section", setup_game_dir_section),
            ("setup_game_dir_hint", setup_game_dir_hint),
            ("setup_browse", setup_browse),
            ("setup_game_dir_valid", setup_game_dir_valid),
            ("setup_game_dir_invalid", setup_game_dir_invalid),
            ("setup_save_dir_section", setup_save_dir_section),
            ("setup_save_dir_hint", setup_save_dir_hint),
            ("setup_save_found", setup_save_found),
            ("setup_folder_not_exist", setup_folder_not_exist),
            ("setup_save_optional_hint", setup_save_optional_hint),
            ("setup_retry_autodetect", setup_retry_autodetect),
            ("setup_load_universe", setup_load_universe),
            ("setup_settings_saved_to", setup_settings_saved_to),
            ("empty_universe_title", empty_universe_title),
            ("empty_universe_body", empty_universe_body),
            ("empty_universe_hint", empty_universe_hint),
            ("banner_no_save_message", banner_no_save_message),
            ("banner_select_save_folder", banner_select_save_folder),
            ("banner_dismiss_notice", banner_dismiss_notice),
            ("banner_mod_missing_exts", banner_mod_missing_exts),
            ("banner_mod_more_suffix", banner_mod_more_suffix),
            (
                "banner_mod_missing_exts_hover",
                banner_mod_missing_exts_hover,
            ),
            (
                "banner_mod_unmapped_skipped_one",
                banner_mod_unmapped_skipped_one,
            ),
            (
                "banner_mod_unmapped_skipped_few",
                banner_mod_unmapped_skipped_few,
            ),
            (
                "banner_mod_unmapped_skipped_many",
                banner_mod_unmapped_skipped_many,
            ),
            ("banner_mod_unmapped_hover", banner_mod_unmapped_hover),
            ("banner_dismiss_mod_warning", banner_dismiss_mod_warning),
            ("top_2d_map", top_2d_map),
            ("top_2d_short", top_2d_short),
            ("top_2d_tip", top_2d_tip),
            ("top_3d_sector", top_3d_sector),
            ("top_3d_short", top_3d_short),
            ("top_3d_tip", top_3d_tip),
            ("top_3d_disabled_tip", top_3d_disabled_tip),
            ("search_hint_wide", search_hint_wide),
            ("search_hint_compact", search_hint_compact),
            ("search_clear_tip", search_clear_tip),
            ("search_no_results", search_no_results),
            ("search_badge_sector", search_badge_sector),
            ("search_badge_station", search_badge_station),
            ("search_badge_ship", search_badge_ship),
            ("search_badge_docked", search_badge_docked),
            ("search_badge_wreck", search_badge_wreck),
            ("search_badge_vault", search_badge_vault),
            ("search_badge_satellite", search_badge_satellite),
            ("search_badge_object", search_badge_object),
            ("search_badge_buy_map", search_badge_buy_map),
            ("search_badge_sell_map", search_badge_sell_map),
            ("search_badge_sells", search_badge_sells),
            ("search_badge_buys", search_badge_buys),
            ("search_buy_heatmap_title", search_buy_heatmap_title),
            ("search_sell_heatmap_title", search_sell_heatmap_title),
            ("search_stations_selling_best", search_stations_selling_best),
            ("search_stations_selling_none", search_stations_selling_none),
            ("search_stations_buying_best", search_stations_buying_best),
            ("search_stations_buying_none", search_stations_buying_none),
            ("search_unknown_sector", search_unknown_sector),
            ("search_sub_docked", search_sub_docked),
            ("search_sub_opened", search_sub_opened),
            ("search_sub_closed", search_sub_closed),
            ("top_clear_filter_tip", top_clear_filter_tip),
            ("top_shortcuts_tip", top_shortcuts_tip),
            ("top_settings_tip", top_settings_tip),
            ("top_refresh", top_refresh),
            ("top_refresh_tip", top_refresh_tip),
            ("top_reloading_save", top_reloading_save),
            ("top_loading_save", top_loading_save),
            ("top_save_load_failed", top_save_load_failed),
            ("top_telemetry_hover", top_telemetry_hover),
            ("top_jump_player_sector_tip", top_jump_player_sector_tip),
            ("top_no_save_wide", top_no_save_wide),
            ("top_no_save_compact", top_no_save_compact),
            ("top_no_save_tip", top_no_save_tip),
            ("age_just_now", age_just_now),
            ("age_seconds_ago", age_seconds_ago),
            ("age_minutes_ago", age_minutes_ago),
            ("age_hours_ago", age_hours_ago),
            ("age_days_ago", age_days_ago),
            ("settings_title", settings_title),
            ("settings_section_directories", settings_section_directories),
            ("settings_game_folder", settings_game_folder),
            ("settings_game_folder_hint", settings_game_folder_hint),
            ("settings_save_folder", settings_save_folder),
            ("settings_save_folder_hint", settings_save_folder_hint),
            ("settings_apply", settings_apply),
            ("settings_needs_archives", settings_needs_archives),
            ("settings_reset_auto", settings_reset_auto),
            ("settings_section_language", settings_section_language),
            ("settings_game_language", settings_game_language),
            ("settings_ui_language", settings_ui_language),
            (
                "settings_ui_language_match_game",
                settings_ui_language_match_game,
            ),
            ("settings_section_2d_map", settings_section_2d_map),
            ("settings_show_map_badges", settings_show_map_badges),
            ("settings_show_cluster_labels", settings_show_cluster_labels),
            ("settings_animate_highways", settings_animate_highways),
            ("settings_section_3d_view", settings_section_3d_view),
            ("settings_show_3d_starfield", settings_show_3d_starfield),
            ("settings_show_3d_grid", settings_show_3d_grid),
            ("settings_show_3d_stems", settings_show_3d_stems),
            ("settings_show_3d_gate_labels", settings_show_3d_gate_labels),
            ("settings_show_3d_satellites", settings_show_3d_satellites),
            (
                "settings_show_3d_model_preview",
                settings_show_3d_model_preview,
            ),
            ("settings_save_version", settings_save_version),
            ("settings_config_path", settings_config_path),
            ("shortcuts_title", shortcuts_title),
            ("shortcut_desc_search", shortcut_desc_search),
            ("shortcut_desc_escape", shortcut_desc_escape),
            ("shortcut_desc_enter", shortcut_desc_enter),
            ("shortcut_desc_fit", shortcut_desc_fit),
            ("shortcut_desc_top_down", shortcut_desc_top_down),
            ("shortcut_desc_refresh", shortcut_desc_refresh),
            ("shortcut_desc_filter", shortcut_desc_filter),
            ("shortcut_desc_zoom", shortcut_desc_zoom),
            ("shortcut_key_l_drag", shortcut_key_l_drag),
            ("shortcut_desc_orbit", shortcut_desc_orbit),
            ("shortcut_key_r_drag", shortcut_key_r_drag),
            ("shortcut_desc_pan", shortcut_desc_pan),
            ("shortcut_key_dbl_click_gate", shortcut_key_dbl_click_gate),
            ("shortcut_desc_gate_jump", shortcut_desc_gate_jump),
            ("map_badge_you", map_badge_you),
            ("map_unclaimed_space", map_unclaimed_space),
            ("map_sector_counts", map_sector_counts),
            (
                "map_sector_counts_with_player",
                map_sector_counts_with_player,
            ),
            ("map_badge_shipyard", map_badge_shipyard),
            ("map_badge_wharf", map_badge_wharf),
            ("map_badge_trade", map_badge_trade),
            ("map_badge_opened_count", map_badge_opened_count),
            ("map_badge_pickups_left", map_badge_pickups_left),
            ("map_dblclick_3d_hint", map_dblclick_3d_hint),
            ("map_filter_more_matches", map_filter_more_matches),
            ("map_heatmap_no_sellers", map_heatmap_no_sellers),
            ("map_heatmap_no_buyers", map_heatmap_no_buyers),
            ("map_heatmap_best_ware", map_heatmap_best_ware),
            ("map_heatmap_ref_prices", map_heatmap_ref_prices),
            ("map_heatmap_avail_across", map_heatmap_avail_across),
            ("map_heatmap_req_across", map_heatmap_req_across),
            ("map_heatmap_more_offers_one", map_heatmap_more_offers_one),
            ("map_heatmap_more_offers_few", map_heatmap_more_offers_few),
            ("map_heatmap_more_offers_many", map_heatmap_more_offers_many),
            ("map_heatmap_badge_buy", map_heatmap_badge_buy),
            ("map_heatmap_badge_sell", map_heatmap_badge_sell),
            ("map_heatmap_switch_to_sell", map_heatmap_switch_to_sell),
            ("map_heatmap_switch_to_buy", map_heatmap_switch_to_buy),
            ("map_heatmap_toggle_tip", map_heatmap_toggle_tip),
            ("map_heatmap_stats_best", map_heatmap_stats_best),
            ("map_clear", map_clear),
            ("map_heatmap_exit_tip", map_heatmap_exit_tip),
            ("map_vault_banner_closed", map_vault_banner_closed),
            ("map_vault_banner_opened", map_vault_banner_opened),
            ("map_filter_banner_one", map_filter_banner_one),
            ("map_filter_banner_few", map_filter_banner_few),
            ("map_filter_banner_many", map_filter_banner_many),
            ("map_zoom_out_tip", map_zoom_out_tip),
            ("map_zoom_in_tip", map_zoom_in_tip),
            ("map_fit", map_fit),
            ("map_fit_galaxy_tip", map_fit_galaxy_tip),
            ("map_legend_gate", map_legend_gate),
            ("map_legend_highway", map_legend_highway),
            ("map_legend_hwy_short", map_legend_hwy_short),
            ("map_legend_oneway", map_legend_oneway),
            ("map_legend_player", map_legend_player),
            ("map_legend_assets", map_legend_assets),
            ("sector3d_back_map", sector3d_back_map),
            ("sector3d_back_universe", sector3d_back_universe),
            ("sector3d_back_tip", sector3d_back_tip),
            ("sector3d_close_tip", sector3d_close_tip),
            ("sector3d_header_opened", sector3d_header_opened),
            ("sector3d_controls_wide", sector3d_controls_wide),
            ("sector3d_controls_compact", sector3d_controls_compact),
            ("sector3d_compass_tip", sector3d_compass_tip),
            ("sector3d_hud_fit_tip", sector3d_hud_fit_tip),
            ("sector3d_hud_top", sector3d_hud_top),
            ("sector3d_hud_top_tip", sector3d_hud_top_tip),
            ("sector3d_hud_iso", sector3d_hud_iso),
            ("sector3d_hud_iso_tip", sector3d_hud_iso_tip),
            ("sector3d_hud_grid", sector3d_hud_grid),
            ("sector3d_hud_grid_tip", sector3d_hud_grid_tip),
            ("sector3d_hud_stems", sector3d_hud_stems),
            ("sector3d_hud_stems_tip", sector3d_hud_stems_tip),
            ("sector3d_hud_gates", sector3d_hud_gates),
            ("sector3d_hud_gates_tip", sector3d_hud_gates_tip),
            ("sector3d_hud_labels", sector3d_hud_labels),
            ("sector3d_hud_labels_tip", sector3d_hud_labels_tip),
            ("sector3d_hud_stations", sector3d_hud_stations),
            ("sector3d_hud_stations_tip", sector3d_hud_stations_tip),
            ("sector3d_hud_ships", sector3d_hud_ships),
            ("sector3d_hud_ships_tip", sector3d_hud_ships_tip),
            ("sector3d_hud_wrecks", sector3d_hud_wrecks),
            ("sector3d_hud_wrecks_tip", sector3d_hud_wrecks_tip),
            ("sector3d_hud_vaults", sector3d_hud_vaults),
            ("sector3d_hud_vaults_tip", sector3d_hud_vaults_tip),
            ("sector3d_hud_satellites", sector3d_hud_satellites),
            ("sector3d_hud_satellites_tip", sector3d_hud_satellites_tip),
            ("sector3d_hover_inactive_dest", sector3d_hover_inactive_dest),
            (
                "sector3d_hover_inactive_dormant",
                sector3d_hover_inactive_dormant,
            ),
            ("sector3d_hover_gate_jump", sector3d_hover_gate_jump),
            ("sector3d_gate_pill_inactive", sector3d_gate_pill_inactive),
            ("sector3d_hover_vault_looted", sector3d_hover_vault_looted),
            (
                "sector3d_hover_trade_offers_one",
                sector3d_hover_trade_offers_one,
            ),
            (
                "sector3d_hover_trade_offers_few",
                sector3d_hover_trade_offers_few,
            ),
            (
                "sector3d_hover_trade_offers_many",
                sector3d_hover_trade_offers_many,
            ),
            ("sector3d_hover_docked", sector3d_hover_docked),
            ("preview_expand_tip", preview_expand_tip),
            ("preview_collapse_tip", preview_collapse_tip),
            ("preview_restore_size_tip", preview_restore_size_tip),
            ("preview_enlarge_tip", preview_enlarge_tip),
            ("preview_resume_spin_tip", preview_resume_spin_tip),
            ("preview_pause_spin_tip", preview_pause_spin_tip),
            ("preview_reset_view_tip", preview_reset_view_tip),
            ("preview_orbit_hint", preview_orbit_hint),
            ("preview_resize_grip_tip", preview_resize_grip_tip),
            ("preview_loading", preview_loading),
            ("preview_unavailable_title", preview_unavailable_title),
            ("preview_unavailable_subtitle", preview_unavailable_subtitle),
            ("panel_no_sector_title", panel_no_sector_title),
            ("panel_no_sector_hint", panel_no_sector_hint),
            ("panel_close_inspector_tip", panel_close_inspector_tip),
            ("panel_back_to_map_tip", panel_back_to_map_tip),
            ("panel_unclaimed", panel_unclaimed),
            ("panel_open_3d_cta", panel_open_3d_cta),
            ("panel_open_3d_tip", panel_open_3d_tip),
            ("panel_kpi_stations", panel_kpi_stations),
            ("panel_kpi_ships", panel_kpi_ships),
            ("panel_kpi_player", panel_kpi_player),
            ("panel_badge_trade_station", panel_badge_trade_station),
            ("panel_section_vaults", panel_section_vaults),
            ("panel_section_resources", panel_section_resources),
            ("panel_section_connections", panel_section_connections),
            ("panel_no_connections", panel_no_connections),
            ("panel_conn_gate", panel_conn_gate),
            ("panel_conn_inactive", panel_conn_inactive),
            ("panel_conn_hwy", panel_conn_hwy),
            ("panel_conn_hwy_out", panel_conn_hwy_out),
            ("panel_conn_hwy_in", panel_conn_hwy_in),
            ("panel_filter_placeholder", panel_filter_placeholder),
            ("panel_clear_filter_tip", panel_clear_filter_tip),
            ("panel_player_toggle", panel_player_toggle),
            ("panel_player_toggle_tip", panel_player_toggle_tip),
            ("panel_group_landmarks", panel_group_landmarks),
            ("panel_group_stations", panel_group_stations),
            ("panel_group_capitals", panel_group_capitals),
            ("panel_group_medium_ships", panel_group_medium_ships),
            ("panel_group_small_ships", panel_group_small_ships),
            ("panel_group_satellites", panel_group_satellites),
            ("panel_group_wrecks", panel_group_wrecks),
            ("panel_tag_inact", panel_tag_inact),
            ("panel_tag_anom", panel_tag_anom),
            ("panel_tag_res", panel_tag_res),
            ("panel_tag_stn", panel_tag_stn),
            ("panel_selected_target", panel_selected_target),
            ("panel_selected_object", panel_selected_object),
            ("panel_clear_selection_tip", panel_clear_selection_tip),
            ("panel_docked_at", panel_docked_at),
            ("panel_rotation", panel_rotation),
            ("panel_shield", panel_shield),
            ("panel_shield_tip", panel_shield_tip),
            ("panel_hull", panel_hull),
            ("panel_hull_tip", panel_hull_tip),
            ("panel_vault_status", panel_vault_status),
            ("panel_vault_no_details", panel_vault_no_details),
            ("panel_vault_field_state", panel_vault_field_state),
            ("panel_vault_state_unlocked", panel_vault_state_unlocked),
            ("panel_vault_state_cleared", panel_vault_state_cleared),
            ("panel_vault_state_sealed", panel_vault_state_sealed),
            ("panel_vault_field_pickups", panel_vault_field_pickups),
            ("panel_vault_pickups_none", panel_vault_pickups_none),
            (
                "panel_vault_pickups_remaining",
                panel_vault_pickups_remaining,
            ),
            ("panel_vault_field_data_leak", panel_vault_field_data_leak),
            ("panel_vault_leak_active", panel_vault_leak_active),
            ("panel_vault_leak_cleared", panel_vault_leak_cleared),
            ("panel_vault_blueprints", panel_vault_blueprints),
            ("vault_badge_opened", vault_badge_opened),
            ("vault_badge_closed", vault_badge_closed),
            ("vault_discovered", vault_discovered),
            ("vault_undiscovered", vault_undiscovered),
            ("panel_section_scrap", panel_section_scrap),
            ("panel_scrap_towable", panel_scrap_towable),
            ("panel_scrap_towable_tip", panel_scrap_towable_tip),
            ("panel_scrap_dismantle", panel_scrap_dismantle),
            ("panel_scrap_dismantle_tip", panel_scrap_dismantle_tip),
            ("panel_scrap_none", panel_scrap_none),
            ("panel_scrap_hover_body", panel_scrap_hover_body),
            ("panel_est_value_avg", panel_est_value_avg),
            ("panel_section_cargo", panel_section_cargo),
            ("panel_section_cargo_count", panel_section_cargo_count),
            ("panel_cargo_space_tip", panel_cargo_space_tip),
            ("panel_cargo_empty", panel_cargo_empty),
            ("panel_cargo_hover_body", panel_cargo_hover_body),
            ("panel_section_trade_offers", panel_section_trade_offers),
            ("panel_trade_buys", panel_trade_buys),
            ("panel_trade_sells", panel_trade_sells),
            ("panel_trade_sup", panel_trade_sup),
            ("panel_trade_req_short", panel_trade_req_short),
            ("panel_trade_avail_short", panel_trade_avail_short),
            ("panel_trade_supply_title", panel_trade_supply_title),
            ("panel_trade_unit_price", panel_trade_unit_price),
            ("panel_trade_price_range", panel_trade_price_range),
            ("panel_trade_vs_avg", panel_trade_vs_avg),
            ("panel_trade_vs_avg_shortage", panel_trade_vs_avg_shortage),
            ("panel_trade_required_total", panel_trade_required_total),
            ("panel_trade_available_total", panel_trade_available_total),
            ("panel_section_docked_ships", panel_section_docked_ships),
            ("verdict_buy_great", verdict_buy_great),
            ("verdict_buy_good", verdict_buy_good),
            ("verdict_buy_average", verdict_buy_average),
            ("verdict_buy_below_average", verdict_buy_below_average),
            ("verdict_buy_poor", verdict_buy_poor),
            ("verdict_sell_great", verdict_sell_great),
            ("verdict_sell_good", verdict_sell_good),
            ("verdict_sell_average", verdict_sell_average),
            ("verdict_sell_below_average", verdict_sell_below_average),
            ("verdict_sell_poor", verdict_sell_poor),
            ("filter_normal", filter_normal),
            ("filter_wharfs", filter_wharfs),
            ("filter_shipyards", filter_shipyards),
            ("filter_trade_stations", filter_trade_stations),
            ("filter_resources", filter_resources),
            ("filter_free_ships", filter_free_ships),
            ("filter_vaults", filter_vaults),
            ("resource_very_low", resource_very_low),
            ("resource_low", resource_low),
            ("resource_medium", resource_medium),
            ("resource_high", resource_high),
            ("resource_very_high", resource_very_high),
            ("deal_great", deal_great),
            ("deal_good", deal_good),
            ("deal_average", deal_average),
            ("deal_below_average", deal_below_average),
            ("deal_poor", deal_poor),
            ("vault_data", vault_data),
            ("vault_erlking", vault_erlking),
            ("vault_timelines", vault_timelines),
            ("storage_universal", storage_universal),
            ("storage_container", storage_container),
            ("storage_solid", storage_solid),
            ("storage_liquid", storage_liquid),
            ("live_station", live_station),
            ("live_vault", live_vault),
            ("live_satellite", live_satellite),
            ("live_satellite_adv", live_satellite_adv),
            ("live_ship_xl", live_ship_xl),
            ("live_ship_l", live_ship_l),
            ("live_ship_m", live_ship_m),
            ("live_ship_s", live_ship_s),
            ("live_ship_xs", live_ship_xs),
            ("static_station", static_station),
            ("static_gate", static_gate),
            ("static_resource_zone", static_resource_zone),
            ("static_anomaly", static_anomaly),
            ("static_highway", static_highway),
            ("role_factory", role_factory),
            ("role_wharf_shipyard", role_wharf_shipyard),
            ("role_defense", role_defense),
            ("role_trading", role_trading),
            ("role_equip_dock", role_equip_dock),
            ("role_hq", role_hq),
            ("role_player_station", role_player_station),
            ("role_generic_station", role_generic_station),
            ("role_xl_combat", role_xl_combat),
            ("role_xl_non_combat", role_xl_non_combat),
            ("role_large_combat", role_large_combat),
            ("role_large_non_combat", role_large_non_combat),
            ("role_medium", role_medium),
            ("role_small", role_small),
            ("role_transport", role_transport),
            ("role_drone", role_drone),
            ("role_turret", role_turret),
            ("role_satellite", role_satellite),
            ("role_anomaly", role_anomaly),
            ("role_resource_zone", role_resource_zone),
            ("role_vault_closed", role_vault_closed),
            ("role_vault_opened", role_vault_opened),
            ("fallback_unknown", fallback_unknown),
            ("fallback_ownerless", fallback_ownerless),
            ("fallback_selected_object", fallback_selected_object),
            ("fallback_object", fallback_object),
            ("detail_key_type", detail_key_type),
            ("detail_key_destination", detail_key_destination),
            ("detail_key_direction", detail_key_direction),
            ("detail_key_status", detail_key_status),
            ("detail_key_source", detail_key_source),
            ("detail_key_macro", detail_key_macro),
            ("detail_val_standard_gate", detail_val_standard_gate),
            (
                "detail_val_superhighway_connection",
                detail_val_superhighway_connection,
            ),
            ("detail_val_outbound", detail_val_outbound),
            ("detail_val_inbound", detail_val_inbound),
            ("detail_val_inactive", detail_val_inactive),
            ("detail_val_active", detail_val_active),
            ("detail_val_dynamic", detail_val_dynamic),
            ("static_name_gate_to", static_name_gate_to),
            ("static_name_inactive_gate", static_name_inactive_gate),
            (
                "static_name_superhighway_entry",
                static_name_superhighway_entry,
            ),
            (
                "static_name_superhighway_exit",
                static_name_superhighway_exit,
            ),
            ("plural_sector_one", plural_sector_one),
            ("plural_sector_few", plural_sector_few),
            ("plural_sector_many", plural_sector_many),
            ("plural_pickup_one", plural_pickup_one),
            ("plural_pickup_few", plural_pickup_few),
            ("plural_pickup_many", plural_pickup_many),
            ("plural_blueprint_one", plural_blueprint_one),
            ("plural_blueprint_few", plural_blueprint_few),
            ("plural_blueprint_many", plural_blueprint_many),
            ("plural_vault_one", plural_vault_one),
            ("plural_vault_few", plural_vault_few),
            ("plural_vault_many", plural_vault_many),
            ("plural_vault_lower_one", plural_vault_lower_one),
            ("plural_vault_lower_few", plural_vault_lower_few),
            ("plural_vault_lower_many", plural_vault_lower_many),
            ("plural_offer_one", plural_offer_one),
            ("plural_offer_few", plural_offer_few),
            ("plural_offer_many", plural_offer_many),
        ]
    }

    fn extract_placeholders(s: &str) -> BTreeSet<u8> {
        let mut out = BTreeSet::new();
        let b = s.as_bytes();
        for i in 0..b.len().saturating_sub(2) {
            if b[i] == b'{' && b[i + 2] == b'}' && b[i + 1].is_ascii_digit() {
                out.insert(b[i + 1] - b'0');
            }
        }
        out
    }

    #[test]
    fn all_16_ui_langs_roundtrip_locale_id_and_native_names() {
        assert_eq!(UiLang::all().len(), 16);
        let mut seen_ids = BTreeSet::new();
        for &lang in UiLang::all() {
            let id = lang.locale_id();
            assert!(seen_ids.insert(id), "duplicate locale_id {id}");
            assert_eq!(UiLang::from_locale_id(id), lang);
            assert_eq!(Tr::for_locale(id).lang(), lang);
            assert!(!lang.native_name().is_empty());
            assert_eq!(
                lang.native_name(),
                map_io::game_path::locale_display_name(id),
                "UiLang::native_name must match map_io::game_path::locale_display_name for {lang:?}"
            );
        }
        // Unknown locale IDs safely fall back to English.
        assert_eq!(UiLang::from_locale_id(0), UiLang::En);
        assert_eq!(UiLang::from_locale_id(999), UiLang::En);
        assert_eq!(Tr::for_locale(999).lang(), UiLang::En);
    }

    #[test]
    fn plural_rules_match_cldr_for_en_fr_ru_uk_pl_cs_and_cjk() {
        // English
        assert_eq!(UiLang::En.plural(0), PluralForm::Many);
        assert_eq!(UiLang::En.plural(1), PluralForm::One);
        assert_eq!(UiLang::En.plural(2), PluralForm::Many);
        assert_eq!(UiLang::En.plural(21), PluralForm::Many);

        // French (0 and 1 singular)
        assert_eq!(UiLang::Fr.plural(0), PluralForm::One);
        assert_eq!(UiLang::Fr.plural(1), PluralForm::One);
        assert_eq!(UiLang::Fr.plural(2), PluralForm::Many);

        // Russian & Ukrainian (East Slavic)
        for lang in [UiLang::Ru, UiLang::Uk] {
            assert_eq!(lang.plural(0), PluralForm::Many);
            assert_eq!(lang.plural(1), PluralForm::One);
            assert_eq!(lang.plural(2), PluralForm::Few);
            assert_eq!(lang.plural(4), PluralForm::Few);
            assert_eq!(lang.plural(5), PluralForm::Many);
            assert_eq!(lang.plural(11), PluralForm::Many);
            assert_eq!(lang.plural(12), PluralForm::Many);
            assert_eq!(lang.plural(14), PluralForm::Many);
            assert_eq!(lang.plural(21), PluralForm::One);
            assert_eq!(lang.plural(22), PluralForm::Few);
            assert_eq!(lang.plural(25), PluralForm::Many);
            assert_eq!(lang.plural(111), PluralForm::Many);
            assert_eq!(lang.plural(121), PluralForm::One);
        }

        // Polish (only exact 1 is One; 21 is Many; 2..4, 22..24 are Few)
        assert_eq!(UiLang::Pl.plural(0), PluralForm::Many);
        assert_eq!(UiLang::Pl.plural(1), PluralForm::One);
        assert_eq!(UiLang::Pl.plural(2), PluralForm::Few);
        assert_eq!(UiLang::Pl.plural(4), PluralForm::Few);
        assert_eq!(UiLang::Pl.plural(5), PluralForm::Many);
        assert_eq!(UiLang::Pl.plural(12), PluralForm::Many);
        assert_eq!(UiLang::Pl.plural(21), PluralForm::Many);
        assert_eq!(UiLang::Pl.plural(22), PluralForm::Few);

        // Czech (only exact 1 is One; only exact 2..=4 is Few; 22 is Many)
        assert_eq!(UiLang::Cs.plural(0), PluralForm::Many);
        assert_eq!(UiLang::Cs.plural(1), PluralForm::One);
        assert_eq!(UiLang::Cs.plural(2), PluralForm::Few);
        assert_eq!(UiLang::Cs.plural(4), PluralForm::Few);
        assert_eq!(UiLang::Cs.plural(5), PluralForm::Many);
        assert_eq!(UiLang::Cs.plural(21), PluralForm::Many);
        assert_eq!(UiLang::Cs.plural(22), PluralForm::Many);

        // CJK (always Many)
        for lang in [UiLang::Ja, UiLang::Ko, UiLang::ZhCn, UiLang::ZhTw] {
            assert_eq!(lang.plural(0), PluralForm::Many);
            assert_eq!(lang.plural(1), PluralForm::Many);
            assert_eq!(lang.plural(2), PluralForm::Many);
            assert_eq!(lang.plural(21), PluralForm::Many);
        }
    }

    #[test]
    fn positional_formatters_handle_reordering_and_never_panic_or_double_substitute() {
        assert_eq!(fmt1("Hello {0}!", "Argon"), "Hello Argon!");
        assert_eq!(fmt2("{1} -> {0}", "First", "Second"), "Second -> First");
        assert_eq!(fmt3("{2}/{0}/{1} ({0})", "A", "B", "C"), "C/A/B (A)");
        // Argument containing literal `{1}` must NOT be substituted by arg 1.
        assert_eq!(fmt2("{0} :: {1}", "Ship {1}", "B"), "Ship {1} :: B");
        // Missing/unknown/malformed braces never panic.
        assert_eq!(fmt1("plain text {9} {", "x"), "plain text {9} {");
    }

    #[test]
    fn all_strings_for_every_lang_are_non_empty_and_preserve_placeholders() {
        let en_fields = all_str_fields(&en::STRINGS);
        assert!(
            en_fields.len() >= 270,
            "expected full ~300-key UI inventory, found {}",
            en_fields.len()
        );
        for &lang in UiLang::all() {
            let tr = Tr::for_lang(lang);
            let fields = all_str_fields(tr.s());
            assert_eq!(fields.len(), en_fields.len());
            for ((name, en_val), (_, val)) in en_fields.iter().zip(fields.iter()) {
                assert!(
                    !val.trim().is_empty(),
                    "{lang:?} field `{name}` must not be empty"
                );
                let expected_ph = extract_placeholders(en_val);
                let actual_ph = extract_placeholders(val);
                assert_eq!(
                    actual_ph, expected_ph,
                    "{lang:?} field `{name}` placeholder mismatch: expected {expected_ph:?} (from {en_val:?}), got {actual_ph:?} (in {val:?})"
                );
                for &idx in &actual_ph {
                    assert!(
                        idx <= 2,
                        "{lang:?} field `{name}` uses placeholder {{{idx}}} > {{2}}"
                    );
                }
            }
            assert!(
                !tr.search_keywords_vault().is_empty(),
                "{lang:?} search_keywords_vault must not be empty"
            );
            for kw in tr.search_keywords_vault() {
                assert!(!kw.trim().is_empty(), "{lang:?} empty vault search keyword");
                assert_eq!(
                    *kw,
                    kw.to_lowercase(),
                    "{lang:?} vault search keyword `{kw}` must be lowercase"
                );
            }
        }
    }

    #[test]
    fn tr_helpers_cover_domain_enums_age_and_static_metadata() {
        let tr = Tr::for_lang(UiLang::En);
        assert_eq!(tr.filter_mode(&MapFilterMode::Vaults), "Vaults");
        assert_eq!(tr.resource_tier(&ResourceTier::VeryHigh), "Very High");
        assert_eq!(tr.deal_tier(&DealTier::BelowAverage), "Low");
        assert_eq!(
            tr.deal_verdict(TradeDirection::Buy, DealTier::Great),
            "Great sell — station pays well above average"
        );
        assert_eq!(tr.vault_kind(&VaultKind::ErlkingVault), "Erlking Vault");
        assert_eq!(
            tr.live_kind(&LiveObjectKind::ShipExtraLarge),
            "XL Capital Ship"
        );
        assert_eq!(tr.live_kind(&LiveObjectKind::Satellite), "Satellite");
        assert_eq!(tr.static_kind(&StaticObjectKind::Gate), "Jumpgate");
        assert_eq!(tr.storage_class(StorageClass::Universal), "Universal");
        assert_eq!(tr.icon_role(IconId::WharfShipyard), "Wharf / Shipyard");
        assert_eq!(tr.icon_role(IconId::XlCombat), "XL Warship");
        assert_eq!(tr.icon_role(IconId::XlNonCombat), "XL Utility Ship");
        assert_eq!(tr.icon_role(IconId::LargeCombat), "L Warship");
        assert_eq!(tr.icon_role(IconId::LargeNonCombat), "L Utility Ship");
        assert_eq!(tr.icon_role(IconId::Drone), "Drone");
        assert_eq!(tr.icon_role(IconId::Turret), "Laser Tower");
        assert_eq!(tr.icon_role(IconId::Satellite), "Satellite");
        assert_eq!(tr.path_source(PathSource::Manual), "CUSTOM");
        assert_eq!(tr.path_source_opt(None), "NOT FOUND");

        assert_eq!(tr.relative_age(Duration::from_secs(2)), "just now");
        assert_eq!(tr.relative_age(Duration::from_secs(42)), "42s ago");
        assert_eq!(tr.relative_age(Duration::from_secs(180)), "3m ago");
        assert_eq!(tr.relative_age(Duration::from_secs(7200)), "2h ago");
        assert_eq!(tr.relative_age(Duration::from_secs(172_800)), "2d ago");

        assert_eq!(tr.plural_sectors(1), "1 sector");
        assert_eq!(tr.plural_sectors(3), "3 sectors");
        assert_eq!(tr.plural_pickups(1), "1 pickup");
        assert_eq!(tr.plural_pickups(4), "4 pickups");
        assert_eq!(tr.plural_blueprints(1), "1 blueprint");
        assert_eq!(tr.plural_blueprints(2), "2 blueprints");
        assert_eq!(tr.plural_vaults(1), "1 Vault");
        assert_eq!(tr.plural_vaults(2), "2 Vaults");
        assert_eq!(tr.plural_offers(1), "1 offer");
        assert_eq!(tr.plural_offers(5), "5 offers");

        assert_eq!(tr.static_detail_key("Destination"), "Destination");
        assert_eq!(tr.static_detail_key("CustomModKey"), "CustomModKey");
        assert_eq!(tr.static_detail_value("Standard gate"), "Standard gate");
        assert_eq!(tr.static_detail_value("Argon Prime"), "Argon Prime");

        assert_eq!(
            tr.format_static_object_name("Gate → Argon Prime"),
            "Gate → Argon Prime"
        );
        assert_eq!(
            tr.format_static_object_name("Inactive Gate"),
            "Inactive Gate"
        );
        assert_eq!(
            tr.format_static_object_name("Superhighway Entry → Grand Exchange I"),
            "Superhighway Entry → Grand Exchange I"
        );
        assert_eq!(
            tr.format_static_object_name("Superhighway Exit ← Nopileos' Fortune VI"),
            "Superhighway Exit ← Nopileos' Fortune VI"
        );
        assert_eq!(
            tr.format_static_object_name("Custom Anomaly"),
            "Custom Anomaly"
        );
    }

    #[test]
    fn every_non_english_lang_uses_distinct_localized_table() {
        let en_fields = all_str_fields(&en::STRINGS);
        let mut seen_tables: BTreeSet<Vec<&'static str>> = BTreeSet::new();

        for &lang in UiLang::all() {
            let tr = Tr::for_lang(lang);
            let s = tr.s();
            let fields = all_str_fields(s);
            let values: Vec<&'static str> = fields.iter().map(|(_, v)| *v).collect();
            assert!(
                seen_tables.insert(values),
                "{lang:?} has an identical Strings table to another locale"
            );

            if lang == UiLang::En {
                assert_eq!(fields, en_fields);
                continue;
            }

            assert_ne!(
                s.settings_title,
                en::STRINGS.settings_title,
                "{lang:?} settings_title matches EN"
            );
            assert_ne!(
                s.top_2d_map,
                en::STRINGS.top_2d_map,
                "{lang:?} top_2d_map matches EN"
            );
            assert_ne!(
                s.top_refresh,
                en::STRINGS.top_refresh,
                "{lang:?} top_refresh matches EN"
            );
            assert_ne!(
                s.shortcuts_title,
                en::STRINGS.shortcuts_title,
                "{lang:?} shortcuts_title matches EN"
            );
            assert_ne!(
                s.setup_load_universe,
                en::STRINGS.setup_load_universe,
                "{lang:?} setup_load_universe matches EN"
            );
            assert_ne!(
                s.panel_open_3d_cta,
                en::STRINGS.panel_open_3d_cta,
                "{lang:?} panel_open_3d_cta matches EN"
            );

            // Confirm the table is genuinely localized across the bulk of keys, not a stub.
            let translated = en_fields
                .iter()
                .zip(fields.iter())
                .filter(|((_, en_val), (_, val))| en_val != val)
                .count();
            let min_translated = en_fields.len() * 4 / 5;
            assert!(
                translated >= min_translated,
                "{lang:?} only translated {translated}/{} fields (expected at least {min_translated})",
                en_fields.len()
            );
        }
        assert_eq!(seen_tables.len(), 16);
    }

    fn verify_locale_zero_missing_glyphs(lang: UiLang, ctx: &egui::Context) {
        ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Panic);
        let tr = Tr::for_lang(lang);
        let fields = all_str_fields(tr.s());
        let vault_keywords = tr.search_keywords_vault();

        let prop = egui::FontId::proportional(13.0);
        let mono = egui::FontId::monospace(12.0);
        let mut missing_report: Vec<String> = Vec::new();

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.layer_painter(egui::LayerId::background());
            let mut check_text = |field_label: &str, text: &str| {
                for (family_name, font) in [("Proportional", &prop), ("Monospace", &mono)] {
                    for line in text.split('\n') {
                        if !ui.fonts_mut(|f| f.has_glyphs(font, line)) {
                            let missing: Vec<String> = line
                                .chars()
                                .filter(|&c| {
                                    !ui.fonts_mut(|f| f.has_glyphs(font, &c.to_string()))
                                })
                                .map(|c| format!("'{c}' (U+{:04X})", c as u32))
                                .collect();
                            missing_report.push(format!(
                                "{lang:?} [{family_name}] `{field_label}` = {text:?} -> missing {missing:?}"
                            ));
                        }
                    }
                }
            };

            for &(name, val) in &fields {
                check_text(name, val);
            }
            for (idx, kw) in vault_keywords.iter().enumerate() {
                check_text(&format!("search_keywords_vault[{idx}]"), kw);
            }

            assert!(
                missing_report.is_empty(),
                "Missing glyphs detected for {lang:?}:\n{}",
                missing_report.join("\n")
            );

            // Shape every string under MissingGlyphPolicy::Panic in both families.
            for &(_, val) in &fields {
                let _ = painter.layout_no_wrap(
                    val.to_string(),
                    prop.clone(),
                    crate::theme::TEXT_PRIMARY,
                );
                let _ = painter.layout_no_wrap(
                    val.to_string(),
                    mono.clone(),
                    crate::theme::TEXT_PRIMARY,
                );
            }
            for &kw in vault_keywords {
                let _ = painter.layout_no_wrap(
                    kw.to_string(),
                    prop.clone(),
                    crate::theme::TEXT_PRIMARY,
                );
                let _ = painter.layout_no_wrap(
                    kw.to_string(),
                    mono.clone(),
                    crate::theme::TEXT_PRIMARY,
                );
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn all_16_locales_have_zero_missing_glyphs() {
        let european_langs = [
            UiLang::En,
            UiLang::De,
            UiLang::Fr,
            UiLang::Es,
            UiLang::It,
            UiLang::PtBr,
            UiLang::Ru,
            UiLang::Pl,
            UiLang::Cs,
            UiLang::Uk,
            UiLang::Bg,
            UiLang::Tr,
        ];
        let euro_ctx = egui::Context::default();
        crate::theme::apply_with_locale(&euro_ctx, UiLang::En.locale_id());
        for lang in european_langs {
            verify_locale_zero_missing_glyphs(lang, &euro_ctx);
        }

        let cjk_langs = [UiLang::ZhCn, UiLang::ZhTw, UiLang::Ja, UiLang::Ko];
        for lang in cjk_langs {
            if crate::theme::resolve_cjk_system_font(lang.locale_id()).is_some() {
                let cjk_ctx = egui::Context::default();
                crate::theme::apply_with_locale(&cjk_ctx, lang.locale_id());
                verify_locale_zero_missing_glyphs(lang, &cjk_ctx);
            }
        }
    }
}
