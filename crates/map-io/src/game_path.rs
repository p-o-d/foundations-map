use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const GAME_DIR_NAME: &str = "X4 Foundations";
const X4_STEAM_APP_ID: &str = "392160";

/// How a directory path was resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathSource {
    /// Explicitly configured by the user in settings.
    Manual,
    /// Provided via `X4_GAME_DIR` or `X4_SAVE_DIR` environment variable.
    EnvVar,
    /// Automatically discovered from Steam, GOG, Heroic, or OS user folders.
    AutoDetected,
}

/// A resolved directory along with how it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    pub path: PathBuf,
    pub source: PathSource,
}

/// Check whether `dir` is a genuine X4 Foundations installation directory.
/// Every X4 installation (Steam, GOG, Linux native, Proton) contains base
/// archive pair `01.cat` and `01.dat` at its root.
pub fn is_valid_game_dir(dir: &Path) -> bool {
    dir.is_dir() && dir.join("01.cat").is_file() && dir.join("01.dat").is_file()
}

/// Attempt to detect the X4 Foundations installation directory automatically.
/// Returns `None` if not found; caller should prompt user to set path manually.
pub fn detect() -> Option<PathBuf> {
    detect_game_dir(None).map(|r| r.path)
}

/// Resolve the X4 Foundations installation directory in priority order:
/// 1. Explicit `manual_override` (from persisted user settings) if valid.
/// 2. `X4_GAME_DIR` environment variable if valid.
/// 3. Automatic cross-platform discovery (Steam `libraryfolders.vdf` across all
///    mounted drives/libraries, Windows Registry Steam & GOG keys, Flatpak/Snap
///    Steam, Heroic/GOG/Lutris, and standard install folders).
pub fn detect_game_dir(manual_override: Option<&Path>) -> Option<ResolvedPath> {
    if let Some(dir) = manual_override
        && is_valid_game_dir(dir)
    {
        return Some(ResolvedPath {
            path: dir.to_path_buf(),
            source: PathSource::Manual,
        });
    }

    if let Ok(env_dir) = std::env::var("X4_GAME_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if is_valid_game_dir(&p) {
            return Some(ResolvedPath {
                path: p,
                source: PathSource::EnvVar,
            });
        }
    }

    detect_platform().map(|path| ResolvedPath {
        path,
        source: PathSource::AutoDetected,
    })
}

/// Return true if `path` looks like an X4 savegame file (`.xml.gz` or
/// uncompressed `.xml`, excluding X4's root config/metadata XMLs).
pub fn is_save_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    is_save_filename(name)
}

fn is_save_filename(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if low.ends_with(".xml.gz") {
        return true;
    }
    if low.ends_with(".xml") {
        return !matches!(
            low.as_str(),
            "config.xml"
                | "content.xml"
                | "uidata.xml"
                | "auth.xml"
                | "progress.xml"
                | "inputmap.xml"
                | "inputmap_1.xml"
                | "pipelinecache.xml"
        );
    }
    false
}

/// Normalize a user-provided save folder so selecting any of:
/// - `.../Egosoft/X4/<id>/save` (direct save folder)
/// - `.../Egosoft/X4/<id>` (profile folder containing `save/`)
/// - `.../Egosoft/X4` (parent containing `<id>/save/` profiles)
///
/// resolves cleanly to the actual directory containing save files.
pub fn resolve_save_dir(input: &Path) -> Option<PathBuf> {
    if !input.is_dir() {
        return None;
    }

    // 1. Direct save files inside `input`? Use it directly.
    if find_latest_save_in_dir(input).is_some() {
        return Some(input.to_path_buf());
    }

    // 2. Named "save" already? Use it even if currently empty.
    if input
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("save"))
    {
        return Some(input.to_path_buf());
    }

    // 3. Direct child `save/` directory (e.g. user picked `Egosoft/X4/<steam_id>`).
    let direct_save = input.join("save");
    if direct_save.is_dir() {
        return Some(direct_save);
    }

    // 4. Nested `<profile>/save/` directories (e.g. user picked `Egosoft/X4`).
    let nested = collect_save_dirs_under_root(input);
    if !nested.is_empty() {
        if let Some((_, dir)) = newest_save_across_dirs(&nested) {
            return Some(dir);
        }
        return Some(nested[0].clone());
    }

    // 5. Any other existing directory (e.g. custom empty folder awaiting first save).
    Some(input.to_path_buf())
}

/// Resolve the active X4 save directory in priority order:
/// 1. Explicit `manual_override` (normalized via [`resolve_save_dir`]).
/// 2. `X4_SAVE_DIR` environment variable.
/// 3. Auto-discovered save directories across native Linux, Proton (all Steam
///    libraries + Flatpak/Snap), Heroic/Wine, and Windows Documents / OneDrive,
///    choosing the directory with the most recently modified save file (or the
///    first existing `save/` directory if no saves exist yet).
pub fn detect_save_dir(manual_override: Option<&Path>) -> Option<ResolvedPath> {
    if let Some(dir) = manual_override
        && let Some(resolved) = resolve_save_dir(dir)
    {
        return Some(ResolvedPath {
            path: resolved,
            source: PathSource::Manual,
        });
    }

    if let Ok(env_dir) = std::env::var("X4_SAVE_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if let Some(resolved) = resolve_save_dir(&p) {
            return Some(ResolvedPath {
                path: resolved,
                source: PathSource::EnvVar,
            });
        }
    }

    let candidates = candidate_save_dirs();
    if let Some((_, dir)) = newest_save_across_dirs(&candidates) {
        return Some(ResolvedPath {
            path: dir,
            source: PathSource::AutoDetected,
        });
    }
    candidates.into_iter().next().map(|path| ResolvedPath {
        path,
        source: PathSource::AutoDetected,
    })
}

/// Resolve the X4 user profile directory (`<Egosoft/X4/[id]>` or `<Egosoft/X4>`
/// for DRM-free/GOG installs) containing `content.xml` and user `extensions/`.
///
/// When `save_dir` is `Some`:
/// - `.../Egosoft/X4/<id>/save` (or `.../save`) -> parent `<Egosoft/X4/<id>>`
/// - `.../Egosoft/X4/<id>` (containing `save/`, `content.xml`, or `config.xml`) -> itself
/// - `.../Egosoft/X4` (parent of `<id>/save/`) -> active `<id>` profile dir
///
/// When `save_dir` is `None`, auto-detects via [`detect_save_dir`].
pub fn detect_profile_dir(save_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = save_dir {
        return profile_dir_from_path(dir);
    }
    let detected = detect_save_dir(None)?;
    profile_dir_from_path(&detected.path)
}

fn profile_dir_from_path(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }

    // 1. Direct `.../save` folder -> sibling profile dir is its parent.
    if dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("save"))
    {
        return dir.parent().filter(|p| p.is_dir()).map(Path::to_path_buf);
    }

    // 2. Already the profile folder (contains `save/`, `content.xml`, or `config.xml`).
    if dir.join("save").is_dir()
        || has_child_file_ci(dir, "content.xml")
        || has_child_file_ci(dir, "config.xml")
    {
        return Some(dir.to_path_buf());
    }

    // 3. Parent root like `Egosoft/X4` containing `<id>/save/`.
    let nested = collect_save_dirs_under_root(dir);
    if !nested.is_empty() {
        let save = newest_save_across_dirs(&nested)
            .map(|(_, d)| d)
            .unwrap_or_else(|| nested[0].clone());
        return save.parent().filter(|p| p.is_dir()).map(Path::to_path_buf);
    }

    // 4. Custom save subfolder whose parent holds profile metadata.
    if let Some(parent) = dir.parent()
        && (has_child_file_ci(parent, "content.xml") || has_child_file_ci(parent, "config.xml"))
    {
        return Some(parent.to_path_buf());
    }

    None
}

fn has_child_file_ci(dir: &Path, filename: &str) -> bool {
    if dir.join(filename).is_file() {
        return true;
    }
    std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(filename))
        })
}

/// Find the newest X4 savegame file inside a specific directory.
pub fn find_latest_save_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let rd = std::fs::read_dir(dir).ok()?;
    for entry in rd.filter_map(Result::ok) {
        let p = entry.path();
        if !p.is_file() || !is_save_file(&p) {
            continue;
        }
        let mtime = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
            best = Some((mtime, p));
        }
    }
    best.map(|(_, p)| p)
}

/// Locate the newest X4 savegame file and its containing save directory.
/// When `manual_override` is `Some`, searches strictly within that resolved
/// directory; otherwise searches all auto-discovered save directories (or
/// `X4_SAVE_DIR` if set).
pub fn find_latest_save(manual_override: Option<&Path>) -> Option<(PathBuf, PathBuf)> {
    if let Some(dir) = manual_override {
        let resolved = resolve_save_dir(dir)?;
        let file = find_latest_save_in_dir(&resolved)?;
        return Some((file, resolved));
    }

    if let Ok(env_dir) = std::env::var("X4_SAVE_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if let Some(resolved) = resolve_save_dir(&p)
            && let Some(file) = find_latest_save_in_dir(&resolved)
        {
            return Some((file, resolved));
        }
    }

    newest_save_across_dirs(&candidate_save_dirs())
}

fn newest_save_across_dirs(dirs: &[PathBuf]) -> Option<(PathBuf, PathBuf)> {
    let mut best: Option<(SystemTime, PathBuf, PathBuf)> = None;
    for dir in dirs {
        let Some(file) = find_latest_save_in_dir(dir) else {
            continue;
        };
        let mtime = std::fs::metadata(&file)
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _, _)| mtime > *t) {
            best = Some((mtime, file, dir.clone()));
        }
    }
    best.map(|(_, f, d)| (f, d))
}

/// Enumerate all auto-discovered X4 save directories on this system, deduped
/// by canonical path. Covers:
/// - **Linux native**: `$XDG_CONFIG_HOME/EgoSoft/X4/<id>/save` & `.../X4/save`
/// - **Linux Steam Proton** (across ALL Steam libraries from `libraryfolders.vdf`,
///   plus Flatpak & Snap Steam): `<lib>/steamapps/compatdata/392160/pfx/drive_c/users/steamuser/Documents/Egosoft/X4/{<id>/,}save`
/// - **Linux Heroic / Wine**: `~/Games/Heroic/Prefixes/.../Documents/Egosoft/X4`
/// - **Windows native**: `<Documents>\Egosoft\X4\{<id>\,}save` (including Known
///   Folder / OneDrive redirected Documents)
pub fn candidate_save_dirs() -> Vec<PathBuf> {
    let mut x4_roots: Vec<PathBuf> = Vec::new();

    // Native Linux (~/.config/EgoSoft/X4) & case variant
    if let Some(cfg) = dirs::config_dir() {
        x4_roots.push(cfg.join("EgoSoft").join("X4"));
        x4_roots.push(cfg.join("Egosoft").join("X4"));
    }

    // Native Windows (<Documents>\Egosoft\X4) & macOS/Linux Documents
    if let Some(doc) = dirs::document_dir() {
        x4_roots.push(doc.join("Egosoft").join("X4"));
    }

    if let Some(home) = dirs::home_dir() {
        #[cfg(target_os = "windows")]
        {
            // Fallbacks when OneDrive redirects Documents or KnownFolder differs
            x4_roots.push(home.join("Documents").join("Egosoft").join("X4"));
            x4_roots.push(
                home.join("OneDrive")
                    .join("Documents")
                    .join("Egosoft")
                    .join("X4"),
            );
        }

        #[cfg(target_os = "linux")]
        {
            // Proton compatdata across EVERY Steam library (including secondary disks, Flatpak, Snap)
            for lib in all_steam_libraries() {
                x4_roots.push(
                    lib.path
                        .join("steamapps/compatdata")
                        .join(X4_STEAM_APP_ID)
                        .join("pfx/drive_c/users/steamuser/Documents/Egosoft/X4"),
                );
            }
            // Fallback classic Proton path even if libraryfolders.vdf is missing
            x4_roots.push(
                home.join(".local/share/Steam/steamapps/compatdata")
                    .join(X4_STEAM_APP_ID)
                    .join("pfx/drive_c/users/steamuser/Documents/Egosoft/X4"),
            );
            x4_roots.push(
                home.join(".steam/steam/steamapps/compatdata")
                    .join(X4_STEAM_APP_ID)
                    .join("pfx/drive_c/users/steamuser/Documents/Egosoft/X4"),
            );
            // Heroic / Wine default prefixes
            for prefix_name in ["X4 Foundations", "x4-foundations", "default"] {
                let pfx = home.join("Games/Heroic/Prefixes").join(prefix_name);
                for user in ["steamuser", "user"] {
                    x4_roots.push(
                        pfx.join("pfx/drive_c/users")
                            .join(user)
                            .join("Documents/Egosoft/X4"),
                    );
                    x4_roots.push(
                        pfx.join("drive_c/users")
                            .join(user)
                            .join("Documents/Egosoft/X4"),
                    );
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for root in x4_roots {
        for save_dir in collect_save_dirs_under_root(&root) {
            let key = std::fs::canonicalize(&save_dir).unwrap_or_else(|_| save_dir.clone());
            if seen.insert(key) {
                out.push(save_dir);
            }
        }
    }
    out
}

/// Given an `Egosoft/X4` root directory, collect both `<root>/save` (GOG /
/// DRM-free) and `<root>/<profile_id>/save` (Steam account IDs).
fn collect_save_dirs_under_root(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let direct = root.join("save");
    if direct.is_dir() {
        out.push(direct);
    }
    if let Ok(rd) = std::fs::read_dir(root) {
        for entry in rd.filter_map(Result::ok) {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let save = p.join("save");
            if save.is_dir() {
                out.push(save);
            }
        }
    }
    out
}

// ── Steam libraryfolders.vdf & appmanifest parser ──────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct SteamLibrary {
    path: PathBuf,
    has_x4_app: bool,
}

/// Parse Steam's `libraryfolders.vdf` (both modern nested format with `"path"` +
/// `"apps"` and legacy flat numeric-key format). Libraries that explicitly list
/// X4's Steam AppID (`392160`) are marked `has_x4_app = true` so callers can
/// prioritize them first.
fn parse_library_folders_vdf(content: &str) -> Vec<SteamLibrary> {
    let mut libs: Vec<SteamLibrary> = Vec::new();
    let mut depth: i32 = 0;
    let mut pending_apps_block = false;
    let mut in_apps_block = false;
    let mut current_path: Option<PathBuf> = None;
    let mut current_has_x4 = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line == "{" {
            depth += 1;
            if depth == 2 {
                current_path = None;
                current_has_x4 = false;
                in_apps_block = false;
                pending_apps_block = false;
            } else if depth == 3 && pending_apps_block {
                in_apps_block = true;
                pending_apps_block = false;
            }
            continue;
        }
        if line == "}" {
            if depth == 3 {
                in_apps_block = false;
            } else if depth == 2 {
                if let Some(path) = current_path.take() {
                    libs.push(SteamLibrary {
                        path,
                        has_x4_app: current_has_x4,
                    });
                }
                current_has_x4 = false;
                pending_apps_block = false;
            }
            depth = (depth - 1).max(0);
            continue;
        }

        let tokens = extract_vdf_quoted_tokens(line);
        if tokens.is_empty() {
            continue;
        }

        if depth == 1 && tokens.len() >= 2 {
            // Legacy format: "1" "/mnt/games/SteamLibrary"
            let key = tokens[0].as_str();
            if key.chars().all(|c| c.is_ascii_digit()) {
                let p = PathBuf::from(unescape_vdf_string(&tokens[1]));
                if !p.as_os_str().is_empty() {
                    libs.push(SteamLibrary {
                        path: p,
                        has_x4_app: false,
                    });
                }
            }
        } else if depth == 2 {
            if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("path") {
                let p = PathBuf::from(unescape_vdf_string(&tokens[1]));
                if !p.as_os_str().is_empty() {
                    current_path = Some(p);
                }
            } else if tokens.len() == 1 && tokens[0].eq_ignore_ascii_case("apps") {
                pending_apps_block = true;
            }
        } else if depth == 3 && in_apps_block && tokens[0] == X4_STEAM_APP_ID {
            current_has_x4 = true;
        }
    }

    // Prioritize libraries explicitly declaring X4 (392160) in their "apps" table.
    libs.sort_by_key(|lib| !lib.has_x4_app);
    libs
}

/// Extract `"installdir"` from a Steam `appmanifest_392160.acf` file.
fn parse_appmanifest_installdir(content: &str) -> Option<String> {
    for raw_line in content.lines() {
        let tokens = extract_vdf_quoted_tokens(raw_line.trim());
        if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("installdir") {
            let val = unescape_vdf_string(&tokens[1]);
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

/// Extract quoted strings from one VDF line (respecting `\"` and `\\` escapes).
fn extract_vdf_quoted_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut buf = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(next) = chars.next() {
                        buf.push('\\');
                        buf.push(next);
                    }
                } else if ch == '"' {
                    break;
                } else {
                    buf.push(ch);
                }
            }
            out.push(buf);
        } else if c == '/' && chars.peek() == Some(&'/') {
            break;
        }
    }
    out
}

fn unescape_vdf_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Enumerate all candidate Steam root installations on this OS.
fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".steam/steam"));
            roots.push(home.join(".steam/root"));
            roots.push(home.join(".local/share/Steam"));
            roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
            roots.push(home.join(".var/app/com.valvesoftware.Steam/.steam/steam"));
            roots.push(home.join("snap/steam/common/.local/share/Steam"));
        }
        roots.push(PathBuf::from("/usr/share/Steam"));
    }

    #[cfg(target_os = "windows")]
    {
        roots.extend(windows_steam_registry_roots());
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        roots.push(PathBuf::from(r"C:\Program Files\Steam"));
        roots.push(PathBuf::from(r"D:\Steam"));
        roots.push(PathBuf::from(r"E:\Steam"));
    }

    // Deduplicate existing Steam roots by canonical path.
    let mut deduped = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let key = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        if seen.insert(key) {
            deduped.push(root);
        }
    }
    deduped
}

/// Collect every Steam library folder across all Steam roots (including secondary
/// drives/mounts declared in `libraryfolders.vdf`), prioritizing libraries that
/// list X4 (`392160`).
fn all_steam_libraries() -> Vec<SteamLibrary> {
    let mut libs: Vec<SteamLibrary> = Vec::new();
    for root in steam_roots() {
        for rel in ["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"] {
            let vdf_path = root.join(rel);
            if let Ok(text) = std::fs::read_to_string(&vdf_path) {
                libs.extend(parse_library_folders_vdf(&text));
            }
        }
        // Always include the Steam root itself as a library fallback.
        libs.push(SteamLibrary {
            path: root,
            has_x4_app: false,
        });
    }

    // Sort so libraries declaring X4 come first, then deduplicate by canonical path.
    libs.sort_by_key(|lib| !lib.has_x4_app);
    let mut deduped = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for lib in libs {
        let key = std::fs::canonicalize(&lib.path).unwrap_or_else(|_| lib.path.clone());
        if seen.insert(key) {
            deduped.push(lib);
        }
    }
    deduped
}

/// Search every Steam library for X4 using `appmanifest_392160.acf` (exact
/// `installdir`) and the canonical `steamapps/common/X4 Foundations` path.
fn detect_via_steam_libraries() -> Option<PathBuf> {
    for lib in all_steam_libraries() {
        let steamapps = lib.path.join("steamapps");
        let manifest = steamapps.join(format!("appmanifest_{X4_STEAM_APP_ID}.acf"));
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && let Some(install_dir) = parse_appmanifest_installdir(&text)
        {
            let p = steamapps.join("common").join(install_dir);
            if is_valid_game_dir(&p) {
                return Some(p);
            }
        }
        let default_p = steamapps.join("common").join(GAME_DIR_NAME);
        if is_valid_game_dir(&default_p) {
            return Some(default_p);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn detect_platform() -> Option<PathBuf> {
    if let Some(p) = detect_via_steam_libraries() {
        return Some(p);
    }
    if let Some(p) = detect_linux_heroic_gog() {
        return Some(p);
    }
    linux_fallback_game_paths()
        .into_iter()
        .find(|p| is_valid_game_dir(p))
}

#[cfg(target_os = "linux")]
fn linux_steam_paths() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return vec![];
    };
    vec![
        home.join(".steam/steam/steamapps/common")
            .join(GAME_DIR_NAME),
        home.join(".local/share/Steam/steamapps/common")
            .join(GAME_DIR_NAME),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common")
            .join(GAME_DIR_NAME),
        home.join("snap/steam/common/.local/share/Steam/steamapps/common")
            .join(GAME_DIR_NAME),
        PathBuf::from("/usr/share/Steam/steamapps/common").join(GAME_DIR_NAME),
    ]
}

#[cfg(target_os = "linux")]
fn linux_fallback_game_paths() -> Vec<PathBuf> {
    let mut paths = linux_steam_paths();
    if let Some(home) = dirs::home_dir() {
        paths.push(home.join("GOG Games").join(GAME_DIR_NAME));
        paths.push(home.join("Games").join(GAME_DIR_NAME));
        paths.push(home.join("Games/x4-foundations"));
    }
    paths
}

/// Lightweight scan of Heroic Games Launcher's `gog_store/installed.json`
/// without pulling in a JSON dependency in `map-io`.
#[cfg(target_os = "linux")]
fn detect_linux_heroic_gog() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let candidates = [
        home.join(".config/heroic/gog_store/installed.json"),
        home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/gog_store/installed.json"),
    ];
    for file in candidates {
        let Ok(content) = std::fs::read_to_string(&file) else {
            continue;
        };
        if let Some(path) = extract_heroic_install_path(&content)
            && is_valid_game_dir(&path)
        {
            return Some(path);
        }
    }
    None
}

/// Extract `"install_path"` values from a Heroic `installed.json` snippet.
///
/// Prefers the first path that passes [`is_valid_game_dir`]; if none exists on
/// disk, falls back to the first path whose directory name references `"x4"`.
/// Never aborts early on a false-positive `"x4"` substring when a valid X4
/// directory appears later in the JSON.
#[cfg(any(target_os = "linux", test))]
fn extract_heroic_install_path(json_text: &str) -> Option<PathBuf> {
    let key = "\"install_path\"";
    let mut rest = json_text;
    let mut fallback_x4: Option<PathBuf> = None;

    while let Some(idx) = rest.find(key) {
        rest = &rest[idx + key.len()..];
        let Some(after_colon) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let Some(after_quote) = after_colon.trim_start().strip_prefix('"') else {
            continue;
        };
        let Some(end) = find_unescaped_quote(after_quote) else {
            break;
        };
        let raw = unescape_vdf_string(&after_quote[..end]);
        let p = PathBuf::from(&raw);
        if is_valid_game_dir(&p) {
            return Some(p);
        }
        if fallback_x4.is_none() && raw.to_ascii_lowercase().contains("x4") {
            fallback_x4 = Some(p);
        }
        rest = &after_quote[end + 1..];
    }

    fallback_x4
}

#[cfg(any(target_os = "linux", test))]
fn find_unescaped_quote(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(target_os = "windows")]
fn detect_platform() -> Option<PathBuf> {
    // 1. Steam libraryfolders.vdf across all drives (reads SteamPath from registry)
    if let Some(p) = detect_via_steam_libraries() {
        return Some(p);
    }
    // 2. Direct Windows Uninstall & GOG Galaxy registry entries
    for p in windows_registry_game_paths() {
        if is_valid_game_dir(&p) {
            return Some(p);
        }
    }
    // 3. Common Steam / GOG install locations across primary & secondary drives
    for base in [
        r"C:\Program Files (x86)\Steam\steamapps\common",
        r"C:\Program Files\Steam\steamapps\common",
        r"D:\SteamLibrary\steamapps\common",
        r"E:\SteamLibrary\steamapps\common",
        r"C:\GOG Games",
        r"D:\GOG Games",
        r"E:\GOG Games",
        r"C:\Games",
        r"D:\Games",
    ] {
        let p = PathBuf::from(base).join(GAME_DIR_NAME);
        if is_valid_game_dir(&p) {
            return Some(p);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_steam_registry_roots() -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::*;
    let mut out = Vec::new();
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey(r"Software\Valve\Steam") {
        if let Ok(p) = key.get_value::<String, _>("SteamPath") {
            out.push(PathBuf::from(p));
        }
    }
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    for sub in [r"SOFTWARE\WOW6432Node\Valve\Steam", r"SOFTWARE\Valve\Steam"] {
        if let Ok(key) = hklm.open_subkey(sub) {
            if let Ok(p) = key.get_value::<String, _>("InstallPath") {
                out.push(PathBuf::from(p));
            }
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn windows_registry_game_paths() -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::*;
    let mut out = Vec::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);

    // Steam Uninstall keys (both 64-bit and WOW6432Node)
    for sub in [
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Steam App 392160",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Steam App 392160",
    ] {
        if let Ok(key) = hklm.open_subkey(sub) {
            if let Ok(loc) = key.get_value::<String, _>("InstallLocation") {
                out.push(PathBuf::from(loc));
            }
        }
    }

    // GOG Galaxy registry entries (known X4 IDs + general scan for X4)
    for games_root in [
        r"SOFTWARE\WOW6432Node\GOG.com\Games",
        r"SOFTWARE\GOG.com\Games",
    ] {
        let Ok(root_key) = hklm.open_subkey(games_root) else {
            continue;
        };
        for sub_name in root_key.enum_keys().filter_map(Result::ok) {
            let Ok(sub_key) = root_key.open_subkey(&sub_name) else {
                continue;
            };
            let is_known_id = matches!(sub_name.as_str(), "1298921744" | "1451727430");
            let name_matches = sub_key
                .get_value::<String, _>("gameName")
                .is_ok_and(|n| n.to_ascii_lowercase().contains("x4"));
            if (is_known_id || name_matches)
                && let Ok(p) = sub_key.get_value::<String, _>("path")
            {
                out.push(PathBuf::from(p));
            }
        }
    }

    out
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn detect_platform() -> Option<PathBuf> {
    None
}

// ── Locale detection & listing ─────────────────────────────────────────────

/// Detect the X4 locale ID used by the active Steam account for this game.
/// Returns a 3-digit locale ID (e.g. 44 = English, 7 = Russian, 49 = German).
/// Falls back to 44 (English) on any failure.
pub fn detect_locale(game_dir: &Path) -> u32 {
    detect_locale_inner(game_dir).unwrap_or(44)
}

fn detect_locale_inner(game_dir: &Path) -> Option<u32> {
    // 1. Direct parent Steam root (<steam_root>/steamapps/common/X4 Foundations).
    if let Some(root) = game_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        && root.join("userdata").exists()
        && let Some(id) = detect_locale_in_steam_root(root)
    {
        return Some(id);
    }

    // 2. GOG / DRM-free <game_dir>/lang.dat fallback (also checked before
    //    unrelated system Steam roots so GOG installs are not hijacked by Steam).
    if let Some(id) = read_lang_dat(game_dir) {
        return Some(id);
    }

    // 3. Secondary Steam library: search known Steam roots for userdata.
    for root in steam_roots() {
        if root.join("userdata").exists()
            && let Some(id) = detect_locale_in_steam_root(&root)
        {
            return Some(id);
        }
    }

    None
}

fn detect_locale_in_steam_root(steam_root: &Path) -> Option<u32> {
    let userdata = steam_root.join("userdata");
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&userdata)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for entry in entries {
        let localconfig = entry.join("config").join("localconfig.vdf");
        let Ok(content) = std::fs::read_to_string(&localconfig) else {
            continue;
        };
        if let Some(lang) = extract_x4_language_from_vdf(&content) {
            return Some(steam_language_to_locale_id(&lang));
        }
    }
    None
}

/// Read GOG / DRM-free `<game_dir>/lang.dat` (case-insensitive) containing a
/// numeric X4 locale ID (e.g. `49` for German, `44` for English).
fn read_lang_dat(game_dir: &Path) -> Option<u32> {
    let direct = game_dir.join("lang.dat");
    let path = if direct.is_file() {
        direct
    } else {
        std::fs::read_dir(game_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("lang.dat"))
            })?
    };
    let raw = std::fs::read(&path).ok()?;
    let stripped = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let text = std::str::from_utf8(stripped).ok()?.trim();
    let id = text.parse::<u32>().ok()?;
    (id > 0).then_some(id)
}

/// Scan localconfig.vdf text for the X4 (app 392160) language hex blob.
fn extract_x4_language_from_vdf(content: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if !trimmed.contains(X4_STEAM_APP_ID) {
            continue;
        }
        // Looking for: "392160"<tabs>"<hexblob>"
        let mut parts = trimmed.splitn(3, '"');
        parts.next(); // leading empty
        let key = parts.next().unwrap_or("");
        if key != X4_STEAM_APP_ID {
            continue;
        }
        let rest = parts.next().unwrap_or("");
        // rest is: <whitespace>"<hexblob>"
        let blob_str = rest.trim().trim_matches('"');
        if blob_str.len() < 20 || !blob_str.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        if let Some(bytes) = decode_hex(blob_str)
            && let Some(lang) = extract_language_from_binary_vdf(&bytes)
        {
            return Some(lang);
        }
    }
    None
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// In binary VDF, type 0x01 = string. Find key "language" and return its value.
fn extract_language_from_binary_vdf(data: &[u8]) -> Option<String> {
    let key = b"language\x00";
    let pos = data.windows(key.len()).position(|w| w == key)?;
    if pos == 0 || data[pos - 1] != 0x01 {
        return None;
    }
    let val_start = pos + key.len();
    let val_end = data[val_start..].iter().position(|&b| b == 0)? + val_start;
    std::str::from_utf8(&data[val_start..val_end])
        .ok()
        .map(str::to_string)
}

fn steam_language_to_locale_id(lang: &str) -> u32 {
    match lang {
        "english" => 44,
        "german" => 49,
        "french" => 33,
        "spanish" => 34,
        "italian" => 39,
        "russian" => 7,
        "czech" => 42,
        "polish" => 48,
        "portuguese" | "brazilian" => 55,
        "japanese" => 81,
        "koreana" => 82,
        "schinese" => 86,
        "tchinese" => 88,
        "turkish" => 90,
        "bulgarian" => 359,
        "ukrainian" => 380,
        _ => 44,
    }
}

/// Enumerate locale IDs the installed game ships, using metadata-only VFS
/// indexing (`t/0001-lNNN.xml`, case-insensitive, ZERO `.dat` payload I/O).
/// Returns IDs sorted ascending, deduped.
/// Empty Vec if the game dir has no locale files or cannot be read.
pub fn list_available_locales(game_dir: &Path) -> Vec<u32> {
    let vfs = crate::vfs::VfsIndex::build_xml_only(game_dir, None, None);
    let paths = vfs.list_paths_matching("t/", ".xml");
    let mut ids: Vec<u32> = Vec::new();
    for path in paths {
        // Normalized path is lowercase, e.g. "t/0001-l044.xml" -> extract digits after `t/0001-l`.
        if let Some(rest) = path.strip_prefix("t/0001-l")
            && let Some(num) = rest.strip_suffix(".xml")
            && !num.is_empty()
            && num.bytes().all(|b| b.is_ascii_digit())
            && let Ok(id) = num.parse::<u32>()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    ids.sort_unstable();
    ids
}

/// Human-friendly native name for a locale ID, used in the language dropdown.
/// Unknown IDs render as `l<NNN>` so the user can at least identify the file.
pub fn locale_display_name(id: u32) -> &'static str {
    match id {
        7 => "Русский",
        33 => "Français",
        34 => "Español",
        39 => "Italiano",
        42 => "Čeština",
        44 => "English",
        48 => "Polski",
        49 => "Deutsch",
        55 => "Português (Brasil)",
        81 => "日本語",
        82 => "한국어",
        86 => "中文(简体)",
        88 => "中文(繁體)",
        90 => "Türkçe",
        359 => "Български",
        380 => "Українська",
        _ => locale_unknown_label(id),
    }
}

fn locale_unknown_label(id: u32) -> &'static str {
    use std::sync::Mutex;
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<std::collections::HashMap<u32, &'static str>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut guard = map.lock().unwrap();
    if let Some(s) = guard.get(&id) {
        return s;
    }
    let leaked: &'static str = Box::leak(format!("l{id}").into_boxed_str());
    guard.insert(id, leaked);
    leaked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_valid_game_dir_if_detected() {
        if let Some(path) = detect() {
            assert!(
                is_valid_game_dir(&path),
                "Detected path must contain 01.cat and 01.dat: {:?}",
                path
            );
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_paths_are_absolute() {
        let paths = linux_steam_paths();
        assert!(!paths.is_empty());
        for p in &paths {
            assert!(p.is_absolute(), "Path must be absolute: {:?}", p);
            assert!(p.to_string_lossy().contains(GAME_DIR_NAME));
        }
    }

    #[test]
    fn parse_modern_library_folders_vdf_prioritizes_x4_library() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "C:\\Program Files (x86)\\Steam"
        "apps"
        {
            "730"   "1000"
        }
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
        "apps"
        {
            "392160"    "25000000000"
        }
    }
}
"#;
        let libs = parse_library_folders_vdf(vdf);
        assert_eq!(libs.len(), 2);
        assert!(libs[0].has_x4_app);
        assert_eq!(libs[0].path, PathBuf::from(r"D:\SteamLibrary"));
        assert!(!libs[1].has_x4_app);
        assert_eq!(libs[1].path, PathBuf::from(r"C:\Program Files (x86)\Steam"));
    }

    #[test]
    fn parse_legacy_library_folders_vdf_extracts_paths() {
        let vdf = r#"
"LibraryFolders"
{
    "TimeNextStatsReport"   "1600000000"
    "1"                     "/mnt/ssd/SteamLibrary"
}
"#;
        let libs = parse_library_folders_vdf(vdf);
        assert_eq!(libs.len(), 1);
        assert_eq!(libs[0].path, PathBuf::from("/mnt/ssd/SteamLibrary"));
    }

    #[test]
    fn parse_appmanifest_extracts_installdir() {
        let acf = r#"
"AppState"
{
    "appid"         "392160"
    "name"          "X4: Foundations"
    "installdir"    "X4 Foundations"
}
"#;
        assert_eq!(
            parse_appmanifest_installdir(acf).as_deref(),
            Some("X4 Foundations")
        );
    }

    #[test]
    fn is_valid_game_dir_checks_base_archives() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_valid_game_dir(dir.path()));
        std::fs::write(dir.path().join("01.cat"), b"").unwrap();
        assert!(!is_valid_game_dir(dir.path()));
        std::fs::write(dir.path().join("01.dat"), b"").unwrap();
        assert!(is_valid_game_dir(dir.path()));

        let resolved = detect_game_dir(Some(dir.path())).unwrap();
        assert_eq!(resolved.source, PathSource::Manual);
        assert_eq!(resolved.path, dir.path());
    }

    #[test]
    fn resolve_save_dir_normalizes_root_profile_and_direct_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let x4_root = tmp.path().join("Egosoft").join("X4");
        let profile = x4_root.join("41248652");
        let save = profile.join("save");
        std::fs::create_dir_all(&save).unwrap();
        std::fs::write(save.join("quicksave.xml.gz"), b"fake").unwrap();

        assert_eq!(resolve_save_dir(&save).as_deref(), Some(save.as_path()));
        assert_eq!(resolve_save_dir(&profile).as_deref(), Some(save.as_path()));
        assert_eq!(resolve_save_dir(&x4_root).as_deref(), Some(save.as_path()));

        let (latest_file, latest_dir) = find_latest_save(Some(&x4_root)).unwrap();
        assert_eq!(latest_file, save.join("quicksave.xml.gz"));
        assert_eq!(latest_dir, save);
    }

    #[test]
    fn is_save_filename_accepts_compressed_and_uncompressed_saves_and_rejects_configs() {
        assert!(is_save_filename("quicksave.xml.gz"));
        assert!(is_save_filename("save_001.xml"));
        assert!(is_save_filename("autosave_02.XML.GZ"));
        assert!(!is_save_filename("config.xml"));
        assert!(!is_save_filename("uidata.xml"));
        assert!(!is_save_filename("content.xml"));
        assert!(!is_save_filename("readme.txt"));
    }

    #[test]
    fn extract_heroic_install_path_finds_x4_entry() {
        let json = r#"{ "installed": [{ "appName": "1298921744", "install_path": "/home/user/Games/Heroic/X4 Foundations" }] }"#;
        assert_eq!(
            extract_heroic_install_path(json),
            Some(PathBuf::from("/home/user/Games/Heroic/X4 Foundations"))
        );
    }

    #[test]
    fn extract_heroic_install_path_does_not_abort_on_invalid_x4_substring() {
        let tmp = tempfile::tempdir().unwrap();
        let valid_dir = tmp.path().join("RealGameDir");
        std::fs::create_dir_all(&valid_dir).unwrap();
        std::fs::write(valid_dir.join("01.cat"), b"").unwrap();
        std::fs::write(valid_dir.join("01.dat"), b"").unwrap();

        let valid_str = valid_dir.to_string_lossy().replace('\\', "\\\\");
        let json = format!(
            r#"{{ "installed": [
                {{ "appName": "999", "install_path": "/nonexistent/Hex4-Demo" }},
                {{ "appName": "1298921744", "install_path": "{valid_str}" }}
            ] }}"#
        );
        assert_eq!(extract_heroic_install_path(&json), Some(valid_dir));
    }

    #[test]
    fn detect_profile_dir_resolves_save_profile_and_root_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let x4_root = tmp.path().join("Egosoft").join("X4");
        let profile = x4_root.join("41248652");
        let save = profile.join("save");
        std::fs::create_dir_all(&save).unwrap();
        std::fs::write(profile.join("content.xml"), b"<content/>").unwrap();
        std::fs::write(save.join("quicksave.xml.gz"), b"fake").unwrap();

        assert_eq!(
            detect_profile_dir(Some(&save)).as_deref(),
            Some(profile.as_path())
        );
        assert_eq!(
            detect_profile_dir(Some(&profile)).as_deref(),
            Some(profile.as_path())
        );
        assert_eq!(
            detect_profile_dir(Some(&x4_root)).as_deref(),
            Some(profile.as_path())
        );
        assert!(detect_profile_dir(Some(&tmp.path().join("does_not_exist"))).is_none());

        // GOG / DRM-free layout: Egosoft/X4/save -> Egosoft/X4.
        let gog_root = tmp.path().join("GogProfile").join("X4");
        let gog_save = gog_root.join("save");
        std::fs::create_dir_all(&gog_save).unwrap();
        assert_eq!(
            detect_profile_dir(Some(&gog_save)).as_deref(),
            Some(gog_root.as_path())
        );
    }

    #[test]
    fn list_available_locales_uses_vfs_metadata_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        // Mixed-case cat entries + unrelated t/0002 file.
        let cat = "T/0001-L049.XML 4 0 0\nt/0001-l044.xml 4 0 0\nt/0002-l033.xml 4 0 0\n";
        std::fs::write(game.join("01.cat"), cat).unwrap();
        std::fs::write(game.join("01.dat"), b"0123456789ab").unwrap();

        // Loose locale file in game_dir/t/.
        std::fs::create_dir_all(game.join("t")).unwrap();
        std::fs::write(game.join("t/0001-l380.xml"), b"<language/>").unwrap();

        // Locale added by an active extension.
        let ext = game.join("extensions/ru_patch");
        std::fs::create_dir_all(&ext).unwrap();
        std::fs::write(ext.join("content.xml"), r#"<content id="ru_patch"/>"#).unwrap();
        std::fs::write(ext.join("ext_01.cat"), "t/0001-l007.xml 2 0 0\n").unwrap();
        std::fs::write(ext.join("ext_01.dat"), b"ok").unwrap();

        assert_eq!(list_available_locales(game), vec![7, 44, 49, 380]);
    }

    #[test]
    fn detect_locale_supports_gog_lang_dat_and_sorted_steam_userdata() {
        // 1. GOG <game_dir>/lang.dat fallback (with UTF-8 BOM + whitespace).
        let gog_tmp = tempfile::tempdir().unwrap();
        let mut lang_dat = vec![0xEF, 0xBB, 0xBF];
        lang_dat.extend_from_slice(b" 49 \r\n");
        std::fs::write(gog_tmp.path().join("LANG.DAT"), &lang_dat).unwrap();
        assert_eq!(detect_locale(gog_tmp.path()), 49);

        // 2. Steam userdata entries sorted deterministically.
        let steam_tmp = tempfile::tempdir().unwrap();
        let game_dir = steam_tmp.path().join("steamapps/common/X4 Foundations");
        std::fs::create_dir_all(&game_dir).unwrap();

        // Binary VDF helper: 0x01 + "language\0" + "<lang>\0"
        let make_vdf = |lang: &str| {
            let mut blob = vec![0x00, 0x01];
            blob.extend_from_slice(b"language\x00");
            blob.extend_from_slice(lang.as_bytes());
            blob.push(0x00);
            let hex: String = blob.iter().map(|b| format!("{b:02x}")).collect();
            format!("\"392160\"\t\"{hex}\"\n")
        };

        // Account "100" has German (49), account "200" has Russian (7).
        // Sorting ensures "100" is always checked before "200".
        let acc1 = steam_tmp.path().join("userdata/100/config");
        let acc2 = steam_tmp.path().join("userdata/200/config");
        std::fs::create_dir_all(&acc1).unwrap();
        std::fs::create_dir_all(&acc2).unwrap();
        std::fs::write(acc1.join("localconfig.vdf"), make_vdf("german")).unwrap();
        std::fs::write(acc2.join("localconfig.vdf"), make_vdf("russian")).unwrap();

        assert_eq!(detect_locale(&game_dir), 49);
    }

    #[test]
    fn locale_display_name_known_ids() {
        assert_eq!(locale_display_name(44), "English");
        assert_eq!(locale_display_name(49), "Deutsch");
        assert_eq!(locale_display_name(7), "Русский");
        assert_eq!(locale_display_name(86), "中文(简体)");
        assert_eq!(locale_display_name(380), "Українська");
    }

    #[test]
    fn locale_display_name_unknown_falls_back_to_id() {
        assert_eq!(locale_display_name(999), "l999");
    }
}
