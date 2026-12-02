mod app;
pub mod colors;
mod folder_picker;
mod renderer;
mod settings;
mod theme;
pub mod ui;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use map_domain::ids::{FactionId, SectorId};
use map_domain::universe::Universe;
use map_domain::world::{SnapshotMeta, World};
use map_io::game_path::{self, ResolvedPath};
use map_io::save_parser::FactionOverrides;

/// Message produced by the background save-parser thread.
pub enum SnapshotMessage {
    /// Sent by `spawn_save_parse` as soon as the parse thread starts, so the UI
    /// can flip into a loading state even when the parse was triggered from a
    /// non-UI thread (file watcher).
    Loading,
    Loaded {
        meta: SnapshotMeta,
        world: World,
        faction_overrides: FactionOverrides,
    },
    None,
    Error(String),
}

fn main() -> eframe::Result<()> {
    // Profiler server (feature `profiling`). Streams scope data to a standalone
    // `puffin_viewer` over TCP. Kept alive for the whole process via the binding.
    #[cfg(feature = "profiling")]
    let _puffin_server = {
        puffin::set_scopes_on(true);
        let server =
            puffin_http::Server::new("127.0.0.1:8585").expect("failed to start puffin server");
        eprintln!(
            "[map] puffin server on 127.0.0.1:8585 — run: puffin_viewer --url 127.0.0.1:8585"
        );
        server
    };

    // 1. Load native cross-platform settings file BEFORE loading the universe so
    //    saved locale & manual directory overrides take effect on the very first load.
    let (mut settings, settings_existed) = settings::load_from_disk();
    if let Some(p) = settings::settings_file_path() {
        eprintln!(
            "[map] Settings file: {:?} ({})",
            p,
            if settings_existed {
                "loaded"
            } else {
                "first run"
            }
        );
    }

    // 2. Resolve X4 Foundations installation directory (manual → env → Steam/GOG/Heroic).
    let active_game_dir = game_path::detect_game_dir(settings.game_dir.as_deref());

    // On first run, match the player's Steam language for X4 automatically.
    if !settings_existed {
        if let Some(ref game) = active_game_dir {
            let detected_locale = game_path::detect_locale(&game.path);
            if detected_locale != settings.locale {
                eprintln!("[map] Auto-detected Steam locale: {}", detected_locale);
                settings.locale = detected_locale;
            }
        }
        if let Err(e) = settings::save_to_disk(&settings) {
            eprintln!("[map] Could not write initial settings file: {e}");
        }
    }

    // 3. Load static universe if a valid game directory is available.
    let (universe, game_load_error) = match &active_game_dir {
        Some(resolved) => load_universe_from_dir(&resolved.path, settings.locale),
        None => {
            if let Some(ref configured) = settings.game_dir {
                eprintln!(
                    "[map] Configured game directory is invalid or missing: {:?}",
                    configured
                );
                (
                    Universe::default(),
                    Some(format!(
                        "Configured game directory is missing 01.cat / 01.dat: {}",
                        configured.display()
                    )),
                )
            } else {
                eprintln!("[map] Game path not found — opening guided directory setup.");
                (Universe::default(), None)
            }
        }
    };

    // 4. Resolve X4 save directory (manual → env → Linux native / Proton / Windows Documents).
    let active_save_dir = game_path::detect_save_dir(settings.save_dir.as_deref());

    // 5. Spawn initial background save parse + file watcher when universe & save dir exist.
    let (snapshot_tx, snapshot_rx) = mpsc::channel::<SnapshotMessage>();
    let mut initial_loading = false;
    let watcher = if !universe.sectors.is_empty() {
        if let Some(ref save_res) = active_save_dir {
            initial_loading = true;
            spawn_save_parse(
                snapshot_tx.clone(),
                Some(save_res.path.clone()),
                universe.sector_macros.clone(),
                universe.zone_positions.clone(),
                universe.faction_strings.clone(),
                (universe.faction_strings.len() as u32) + 1,
            );
            start_save_watcher(
                &save_res.path,
                snapshot_tx.clone(),
                universe.sector_macros.clone(),
                universe.zone_positions.clone(),
                universe.faction_strings.clone(),
                (universe.faction_strings.len() as u32) + 1,
            )
        } else {
            eprintln!("[map] No X4 save directory found — static galaxy mode.");
            None
        }
    } else {
        None
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Foundations Map")
        .with_app_id("foundations-map")
        .with_inner_size([1400.0, 900.0])
        .with_min_inner_size([800.0, 600.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Foundations Map",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::App::new(
                cc,
                universe,
                settings,
                active_game_dir,
                active_save_dir,
                game_load_error,
                initial_loading,
                snapshot_tx,
                snapshot_rx,
                watcher,
            )))
        }),
    )
}

fn load_app_icon() -> Option<egui::IconData> {
    const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
    match eframe::icon_data::from_png_bytes(ICON_PNG) {
        Ok(icon) => Some(icon),
        Err(e) => {
            eprintln!("[map] Failed to decode embedded app icon: {e}");
            None
        }
    }
}

pub fn load_universe_from_dir(game_dir: &Path, locale: u32) -> (Universe, Option<String>) {
    eprintln!(
        "[map] Loading game from: {:?} (locale={})",
        game_dir, locale
    );
    match map_io::xml_parser::parse_galaxy_from_game(game_dir, locale) {
        Ok(universe) => {
            eprintln!("[map] Loaded {} sectors.", universe.sectors.len());
            (universe, None)
        }
        Err(e) => {
            let msg = format!(
                "Failed to parse galaxy data from {}: {e:?}",
                game_dir.display()
            );
            eprintln!("[map] {msg}");
            (Universe::default(), Some(msg))
        }
    }
}

/// Start watching `save_dir` for new or modified X4 savegames. Dropping the
/// returned watcher cleanly stops monitoring.
pub fn start_save_watcher(
    save_dir: &Path,
    parse_tx: mpsc::Sender<SnapshotMessage>,
    sector_macros: HashMap<String, SectorId>,
    zone_positions: HashMap<String, (f32, f32, f32)>,
    faction_strings: HashMap<String, FactionId>,
    next_faction_id: u32,
) -> Option<map_io::save_watcher::RecommendedWatcher> {
    let (wtx, wrx) = mpsc::channel();
    match map_io::save_watcher::watch_save_dir(save_dir, wtx) {
        Ok(watcher) => {
            eprintln!("[map] Watching save dir: {:?}", save_dir);
            let watched_dir = save_dir.to_path_buf();
            std::thread::spawn(move || {
                for event in wrx {
                    match event {
                        map_io::save_watcher::WatcherEvent::SaveChanged(path) => {
                            eprintln!("[map] Save changed: {:?}", path);
                            spawn_save_parse(
                                parse_tx.clone(),
                                Some(watched_dir.clone()),
                                sector_macros.clone(),
                                zone_positions.clone(),
                                faction_strings.clone(),
                                next_faction_id,
                            );
                        }
                    }
                }
            });
            Some(watcher)
        }
        Err(e) => {
            eprintln!("[map] Save watcher failed for {:?}: {:?}", save_dir, e);
            None
        }
    }
}

/// Locate the latest save (inside `save_dir` if provided, else auto-discovered),
/// parse it, and produce a `SnapshotMessage`.
pub fn parse_latest_save(
    save_dir: Option<&Path>,
    sector_macros: &HashMap<String, SectorId>,
    zone_positions: &HashMap<String, (f32, f32, f32)>,
    faction_strings: &mut HashMap<String, FactionId>,
    next_faction_id: &mut u32,
) -> Option<SnapshotMessage> {
    let (path, _dir) = game_path::find_latest_save(save_dir)?;
    eprintln!("[map] Loading save: {:?}", path);
    match map_io::save_parser::parse_save(
        &path,
        Some(sector_macros),
        zone_positions,
        faction_strings,
        next_faction_id,
    ) {
        Ok((meta, world, faction_overrides)) => {
            eprintln!(
                "[map] Snapshot: time={:.1}s money={} location={}",
                meta.game_time_seconds, meta.player_money, meta.player_location_name
            );
            eprintln!(
                "[map] Faction overrides: {} sectors",
                faction_overrides.len()
            );
            Some(SnapshotMessage::Loaded {
                meta,
                world,
                faction_overrides,
            })
        }
        Err(e) => {
            eprintln!("[map] save_parser error: {:?}", e);
            Some(SnapshotMessage::Error(format!("{:?}", e)))
        }
    }
}

/// Apply per-sector faction overrides (sector_macro → faction-name) to the
/// universe in-place.
pub fn apply_faction_overrides(universe: &mut Universe, overrides: &FactionOverrides) {
    let mut next_faction_id: u32 = (universe.faction_strings.len() as u32) + 1;
    let mut applied: usize = 0;

    for (macro_key, faction_name) in overrides.iter() {
        let Some(&sector_id) = universe.sector_macros.get(macro_key) else {
            continue;
        };
        let key = faction_name.to_lowercase();
        let fid = *universe.faction_strings.entry(key).or_insert_with(|| {
            let id = FactionId(next_faction_id);
            next_faction_id += 1;
            id
        });
        if let Some(sec) = universe.sectors.iter_mut().find(|s| s.id == sector_id) {
            sec.faction = Some(fid);
            applied += 1;
        }
    }
    eprintln!("[map] Applied {} sector faction overrides", applied);
}

/// Spawn a fresh background save-parse, sending its result down `tx`.
pub fn spawn_save_parse(
    tx: mpsc::Sender<SnapshotMessage>,
    save_dir: Option<PathBuf>,
    sector_macros: HashMap<String, SectorId>,
    zone_positions: HashMap<String, (f32, f32, f32)>,
    mut faction_strings: HashMap<String, FactionId>,
    mut next_faction_id: u32,
) {
    let _ = tx.send(SnapshotMessage::Loading);
    std::thread::spawn(move || {
        let msg = parse_latest_save(
            save_dir.as_deref(),
            &sector_macros,
            &zone_positions,
            &mut faction_strings,
            &mut next_faction_id,
        )
        .unwrap_or(SnapshotMessage::None);
        let _ = tx.send(msg);
    });
}

/// Convenience helper for UI display of resolved path source badges.
pub fn path_source_label(resolved: Option<&ResolvedPath>) -> (&'static str, egui::Color32) {
    match resolved.map(|r| r.source) {
        Some(game_path::PathSource::Manual) => ("CUSTOM", theme::ACCENT),
        Some(game_path::PathSource::EnvVar) => ("ENV", theme::GATE_GREEN),
        Some(game_path::PathSource::AutoDetected) => ("AUTO", theme::SUCCESS_GREEN),
        None => ("NOT FOUND", theme::WARN_AMBER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_app_icon_decodes_to_256x256_rgba() {
        let icon = load_app_icon().expect("embedded icon.png should decode cleanly");
        assert_eq!(icon.width, 256);
        assert_eq!(icon.height, 256);
        assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    }
}
