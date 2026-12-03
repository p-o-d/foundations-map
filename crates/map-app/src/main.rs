mod app;
pub mod colors;
mod folder_picker;
mod model_preview;
mod renderer;
mod settings;
mod theme;
pub mod ui;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use map_domain::ids::{FactionId, SectorId};
use map_domain::universe::Universe;
use map_domain::world::{SnapshotMeta, World};
use map_io::game_path::{self, ResolvedPath};
use map_io::save_parser::FactionOverrides;

/// Message produced by the background save-parser thread, tagged with a
/// monotonic `generation` ID so stale results from earlier game/save/locale
/// switches are safely discarded.
#[allow(clippy::large_enum_variant)]
pub enum SnapshotMessage {
    /// Sent by `spawn_save_parse` as soon as the parse thread starts, so the UI
    /// can flip into a loading state even when the parse was triggered from a
    /// non-UI thread (file watcher).
    Loading {
        generation: u64,
    },
    Loaded {
        generation: u64,
        meta: SnapshotMeta,
        world: World,
        faction_overrides: FactionOverrides,
    },
    None {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
}

impl SnapshotMessage {
    pub fn generation(&self) -> u64 {
        match self {
            SnapshotMessage::Loading { generation }
            | SnapshotMessage::Loaded { generation, .. }
            | SnapshotMessage::None { generation }
            | SnapshotMessage::Error { generation, .. } => *generation,
        }
    }
}

/// Shared parse context read by the background save-dir watcher thread so
/// faction table updates and generation bumps propagate immediately without
/// aliasing `FactionId`s or sending stale messages.
#[derive(Clone)]
pub struct WatcherParseState {
    pub generation: u64,
    pub sector_macros: HashMap<String, SectorId>,
    pub zone_positions: HashMap<String, (f32, f32, f32)>,
    pub faction_strings: HashMap<String, FactionId>,
    pub next_faction_id: u32,
}

impl WatcherParseState {
    pub fn from_universe(universe: &Universe, generation: u64) -> Self {
        Self {
            generation,
            sector_macros: universe.sector_macros.clone(),
            zone_positions: universe.zone_positions.clone(),
            faction_strings: universe.faction_strings.clone(),
            next_faction_id: next_faction_id(universe),
        }
    }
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

    // 3. Resolve X4 save directory (manual → env → Linux native / Proton / Windows Documents)
    //    BEFORE loading the static universe so its sibling profile dir (`content.xml` / user
    //    `extensions/`) can be passed into `parse_galaxy_from_game_with_options`.
    let active_save_dir = game_path::detect_save_dir(settings.save_dir.as_deref());
    let profile_dir =
        game_path::detect_profile_dir(active_save_dir.as_ref().map(|r| r.path.as_path()));

    // 4. Load static universe if a valid game directory is available.
    let (universe, game_load_error) = match &active_game_dir {
        Some(resolved) => load_universe_from_dir_with_options(
            &resolved.path,
            settings.locale,
            profile_dir.as_deref(),
            None,
            None,
        ),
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

    // 5. Spawn initial background save parse + file watcher when universe & save dir exist.
    let (snapshot_tx, snapshot_rx) = mpsc::channel::<SnapshotMessage>();
    let initial_generation: u64 = 1;
    let watcher_state = Arc::new(Mutex::new(WatcherParseState::from_universe(
        &universe,
        initial_generation,
    )));
    let mut initial_loading = false;
    let watcher = if !universe.sectors.is_empty() {
        if let Some(ref save_res) = active_save_dir {
            initial_loading = true;
            spawn_save_parse(
                snapshot_tx.clone(),
                initial_generation,
                Some(save_res.path.clone()),
                universe.sector_macros.clone(),
                universe.zone_positions.clone(),
                universe.faction_strings.clone(),
                next_faction_id(&universe),
            );
            start_save_watcher(
                &save_res.path,
                snapshot_tx.clone(),
                Arc::clone(&watcher_state),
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
                initial_generation,
                snapshot_tx,
                snapshot_rx,
                watcher_state,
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

/// Compute the next unused `FactionId` strictly above all existing IDs in
/// `universe.faction_strings` and `universe.faction_table`.
pub fn next_faction_id(universe: &Universe) -> u32 {
    universe
        .faction_strings
        .values()
        .chain(universe.faction_table.keys())
        .map(|fid| fid.0)
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

/// Merge newly discovered savegame factions (`world.new_factions`) into
/// `universe.faction_strings` BEFORE `apply_faction_overrides` and synthesize
/// `FactionMeta` (title-cased ID + deterministic distinct HSL palette colour)
/// for any faction absent from `universe.faction_table`.
///
/// Returns `true` if `universe.faction_strings` or `universe.faction_table` was modified.
pub fn sync_world_factions(universe: &mut Universe, new_factions: &[(FactionId, String)]) -> bool {
    let mut changed = false;
    for (fid, raw_name) in new_factions {
        let key = raw_name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(e) =
            universe.faction_strings.entry(key.clone())
        {
            e.insert(*fid);
            changed = true;
        }
        if let std::collections::hash_map::Entry::Vacant(e) = universe.faction_table.entry(*fid) {
            e.insert(crate::colors::synthesize_faction_meta(&key));
            changed = true;
        }
    }
    // Also synthesize metadata for any statically-present faction string missing from `faction_table`.
    let missing: Vec<(FactionId, String)> = universe
        .faction_strings
        .iter()
        .filter(|(_, fid)| !universe.faction_table.contains_key(fid))
        .map(|(k, &fid)| (fid, k.clone()))
        .collect();
    for (fid, key) in missing {
        universe
            .faction_table
            .insert(fid, crate::colors::synthesize_faction_meta(&key));
        changed = true;
    }
    changed
}

pub fn load_universe_from_dir_with_options(
    game_dir: &Path,
    locale: u32,
    profile_dir: Option<&Path>,
    active_extensions: Option<&[String]>,
    galaxy_macro: Option<&str>,
) -> (Universe, Option<String>) {
    eprintln!(
        "[map] Loading game from: {:?} (locale={}, profile={:?}, exts={:?}, galaxy={:?})",
        game_dir,
        locale,
        profile_dir,
        active_extensions.map(|e| e.len()),
        galaxy_macro
    );
    let options = map_io::xml_parser::GalaxyLoadOptions {
        profile_dir,
        active_extensions,
        galaxy_macro,
    };
    match map_io::xml_parser::parse_galaxy_from_game_with_options(game_dir, locale, &options) {
        Ok(mut universe) => {
            sync_world_factions(&mut universe, &[]);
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
    shared_state: Arc<Mutex<WatcherParseState>>,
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
                            let state = match shared_state.lock() {
                                Ok(guard) => guard.clone(),
                                Err(poisoned) => poisoned.into_inner().clone(),
                            };
                            spawn_save_parse(
                                parse_tx.clone(),
                                state.generation,
                                Some(watched_dir.clone()),
                                state.sector_macros,
                                state.zone_positions,
                                state.faction_strings,
                                state.next_faction_id,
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
/// parse it, and produce a generation-tagged `SnapshotMessage`.
pub fn parse_latest_save(
    generation: u64,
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
                generation,
                meta,
                world,
                faction_overrides,
            })
        }
        Err(e) => {
            eprintln!("[map] save_parser error: {:?}", e);
            Some(SnapshotMessage::Error {
                generation,
                message: format!("{:?}", e),
            })
        }
    }
}

/// Apply per-sector faction overrides (sector_macro → faction-name) to the
/// universe in-place, synthesizing `FactionMeta` for any newly encountered
/// faction and allocating IDs strictly above `max(fid.0)`.
///
/// Returns `true` if any new faction entry was added to `universe.faction_strings`.
pub fn apply_faction_overrides(universe: &mut Universe, overrides: &FactionOverrides) -> bool {
    let mut next_id: u32 = next_faction_id(universe);
    let mut applied: usize = 0;
    let mut factions_changed = false;

    for (macro_key, faction_name) in overrides.iter() {
        let Some(&sector_id) = universe.sector_macros.get(macro_key) else {
            continue;
        };
        let key = faction_name.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let fid = *universe
            .faction_strings
            .entry(key.clone())
            .or_insert_with(|| {
                factions_changed = true;
                let id = FactionId(next_id);
                next_id = next_id.saturating_add(1);
                id
            });
        if let std::collections::hash_map::Entry::Vacant(e) = universe.faction_table.entry(fid) {
            e.insert(crate::colors::synthesize_faction_meta(&key));
            factions_changed = true;
        }
        if let Some(sec) = universe.sectors.iter_mut().find(|s| s.id == sector_id) {
            sec.faction = Some(fid);
            applied += 1;
        }
    }
    eprintln!("[map] Applied {} sector faction overrides", applied);
    factions_changed
}

/// Spawn a fresh background save-parse, sending its generation-tagged result down `tx`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_save_parse(
    tx: mpsc::Sender<SnapshotMessage>,
    generation: u64,
    save_dir: Option<PathBuf>,
    sector_macros: HashMap<String, SectorId>,
    zone_positions: HashMap<String, (f32, f32, f32)>,
    mut faction_strings: HashMap<String, FactionId>,
    mut next_faction_id: u32,
) {
    let _ = tx.send(SnapshotMessage::Loading { generation });
    std::thread::spawn(move || {
        let msg = parse_latest_save(
            generation,
            save_dir.as_deref(),
            &sector_macros,
            &zone_positions,
            &mut faction_strings,
            &mut next_faction_id,
        )
        .unwrap_or(SnapshotMessage::None { generation });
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

    #[test]
    fn sync_world_factions_and_overrides_avoid_id_aliasing_and_synthesize_meta() {
        use map_domain::universe::{FactionMeta, Sector};

        let mut u = Universe::default();
        // Sparse existing faction IDs (1 and 10) — len()+1 would alias to 3!
        u.faction_strings.insert("argon".into(), FactionId(1));
        u.faction_table.insert(
            FactionId(1),
            FactionMeta {
                display_name: "Argon Federation".into(),
                short_name: "ARG".into(),
                color: [60, 140, 255, 255],
            },
        );
        u.faction_strings.insert("xenon".into(), FactionId(10));
        u.sector_macros
            .insert("mod_sector_01_macro".into(), SectorId(1));
        u.sectors.push(Sector {
            id: SectorId(1),
            name: "Mod Frontier".into(),
            faction: None,
            map_position: glam::Vec2::ZERO,
            static_objects: vec![],
            cluster_id: None,
            index_in_cluster: 0,
            cluster_sector_count: 1,
        });

        assert_eq!(next_faction_id(&u), 11);

        // Save parser allocated FactionId(11) for "new_republic".
        let changed = sync_world_factions(&mut u, &[(FactionId(11), "new_republic".into())]);
        assert!(changed);
        assert_eq!(u.faction_strings.get("new_republic"), Some(&FactionId(11)));
        let nr_meta = u
            .faction_table
            .get(&FactionId(11))
            .expect("synthesized FactionMeta for new_republic");
        assert_eq!(nr_meta.display_name, "New Republic");
        assert_eq!(nr_meta.color[3], 255);
        assert!(
            crate::colors::perceptual_luminance([
                nr_meta.color[0],
                nr_meta.color[1],
                nr_meta.color[2],
            ]) >= crate::colors::MIN_FACTION_LUMINANCE
        );
        // Existing "xenon" missing from faction_table was also synthesized.
        assert_eq!(
            u.faction_table
                .get(&FactionId(10))
                .map(|m| m.display_name.as_str()),
            Some("Xenon")
        );

        // Now apply sector override for another brand-new faction: must allocate 12, never alias 11!
        let mut overrides = FactionOverrides::new();
        overrides.insert("mod_sector_01_macro".into(), "galactic_empire".into());
        let ov_changed = apply_faction_overrides(&mut u, &overrides);
        assert!(ov_changed);
        let emp_id = u
            .faction_strings
            .get("galactic_empire")
            .copied()
            .expect("galactic_empire registered");
        assert_eq!(emp_id, FactionId(12));
        assert_eq!(u.sectors[0].faction, Some(FactionId(12)));
        assert_eq!(
            u.faction_table
                .get(&FactionId(12))
                .map(|m| m.display_name.as_str()),
            Some("Galactic Empire")
        );
    }
}
