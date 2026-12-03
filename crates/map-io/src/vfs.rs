//! Mod-aware virtual filesystem (`VfsIndex`) for X4 Foundations.
//!
//! Builds an immutable metadata index over:
//! 1. Base game numbered `.cat`/`.dat` archives (`^(\d+)\.cat$`, sorted numerically)
//!    and optional loose base files under `maps/`, `libraries/`, `index/`, `t/`, `assets/`.
//! 2. Discovered extensions from `<game_dir>/extensions/` and `<profile_dir>/extensions/`
//!    requiring a `content.xml`, filtered by `<profile_dir>/content.xml` or explicit
//!    save-patch `active_extensions`, and topologically sorted (`ego_dlc_*` before
//!    community mods, dependencies before dependents, deterministic tie-breaking,
//!    cycle-safe).
//! 3. Per-extension layers following X4 VFS precedence:
//!    - `subst_NN.cat`/`.dat`: globally replaces base files in extension load order
//!      before extension overlays apply.
//!    - `ext_NN.cat`/`.dat`: extension overlay layer.
//!    - Loose files inside the extension directory: highest precedence within that
//!      extension (overrides `ext_NN.cat` for the same extension).
//!
//! Building the index reads only `.cat` metadata and directory entries (zero `.dat`
//! payload I/O). File contents are read on demand or in parallel via Rayon grouped
//! by `.dat` archive.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use rayon::prelude::*;

/// Subdirectories under `game_dir` scanned for optional loose base files.
const BASE_LOOSE_SUBDIRS: &[&str] = &["maps", "libraries", "index", "t", "assets"];

/// A `<dependency>` entry declared in an extension's `content.xml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionDependency {
    pub id: String,
    pub optional: bool,
}

/// Metadata for a discovered X4 extension (`content.xml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionInfo {
    /// Extension identifier from `<content id="..."/>` (falls back to folder name).
    pub id: String,
    /// Human-readable name from `<content name="..."/>` (falls back to `id`).
    pub name: String,
    /// Directory name on disk (e.g. `ego_dlc_split` or `ws_294810293`).
    pub folder_name: String,
    /// Full filesystem path to the extension directory.
    pub path: PathBuf,
    /// Effective enabled state in this `VfsIndex`.
    pub enabled: bool,
    /// Declared dependencies on other extensions.
    pub dependencies: Vec<ExtensionDependency>,
}

/// Identifies which VFS layer supplied a [`VfsLayerFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VfsLayerSource {
    /// Base game (`NN.cat` or loose base file), optionally replaced by an
    /// extension's `subst_NN.cat`.
    Base {
        /// Extension ID that replaced this base file via `subst_NN.cat`, if any.
        substituted_by: Option<String>,
    },
    /// Extension overlay (`ext_NN.cat` or loose file inside the extension dir).
    Extension {
        /// Extension ID from `content.xml`.
        id: String,
        /// Extension directory name on disk.
        folder_name: String,
    },
}

/// One layer's copy of a file read from the VFS, carrying provenance metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VfsLayerFile {
    pub data: Vec<u8>,
    pub source: VfsLayerSource,
}

impl VfsLayerFile {
    /// Returns `true` if this copy came from the base (or `subst_NN`) layer.
    pub fn is_base(&self) -> bool {
        matches!(self.source, VfsLayerSource::Base { .. })
    }

    /// Returns the extension ID if this copy came from an extension overlay layer.
    pub fn extension_id(&self) -> Option<&str> {
        match &self.source {
            VfsLayerSource::Extension { id, .. } => Some(id.as_str()),
            VfsLayerSource::Base { .. } => None,
        }
    }

    /// Returns the substituting extension ID if this is a `subst_NN`-replaced base file.
    pub fn substituted_by(&self) -> Option<&str> {
        match &self.source {
            VfsLayerSource::Base { substituted_by } => substituted_by.as_deref(),
            VfsLayerSource::Extension { .. } => None,
        }
    }
}

/// Physical location of a single VFS file entry.
#[derive(Debug, Clone)]
enum FileSource {
    CatEntry {
        dat_id: usize,
        offset: u64,
        size: u64,
    },
    LooseFile {
        path: PathBuf,
    },
}

/// Base layer entry (vanilla base or `subst_NN` replacement).
#[derive(Debug, Clone)]
struct BaseEntry {
    source: FileSource,
    substituted_by: Option<String>,
}

/// Immutable, mod-aware virtual filesystem index for an X4 installation.
#[derive(Debug, Clone)]
pub struct VfsIndex {
    game_dir: PathBuf,
    profile_dir: Option<PathBuf>,
    /// All `.dat` archive paths referenced by `FileSource::CatEntry::dat_id`.
    dat_paths: Vec<PathBuf>,
    /// Active extensions in topological load order (`ego_dlc_*` before community
    /// mods, dependencies before dependents).
    active_extensions: Vec<ExtensionInfo>,
    /// Extension IDs requested via `active_extensions: Some(...)` that are not installed.
    missing_extensions: Vec<String>,
    /// Lowercase `extension.id` -> index into `active_extensions` / `extension_layers`.
    ext_by_id: HashMap<String, usize>,
    /// Lowercase `extension.folder_name` -> index into `active_extensions` / `extension_layers`.
    ext_by_folder: HashMap<String, usize>,
    /// Base layer (`NN.cat` + loose base files + `subst_NN.cat` global replacements).
    base_files: HashMap<String, BaseEntry>,
    /// Per-extension overlay layers (`ext_NN.cat` overridden by extension loose files),
    /// aligned 1:1 with `active_extensions`.
    extension_layers: Vec<HashMap<String, FileSource>>,
    /// Sorted, deduplicated list of all normalized paths across base and active extensions.
    all_paths: Vec<String>,
}

/// Normalize an X4 internal VFS path to lowercase ASCII with `/` separators and
/// no leading `/` or `./`.
pub fn normalize_vfs_path(path: &str) -> String {
    // Fast path: already normalized (no leading `/` or `./`, no `\`, no `//`, no ASCII uppercase).
    let bytes = path.as_bytes();
    if !bytes.is_empty()
        && bytes[0] != b'/'
        && !(bytes.len() >= 2 && bytes[0] == b'.' && (bytes[1] == b'/' || bytes[1] == b'\\'))
    {
        let mut already_clean = true;
        let mut prev_slash = false;
        for &b in bytes {
            if b == b'\\' || b.is_ascii_uppercase() || (b == b'/' && prev_slash) {
                already_clean = false;
                break;
            }
            prev_slash = b == b'/';
        }
        if already_clean {
            return path.to_string();
        }
    }

    let replaced = path.replace('\\', "/");
    let mut s = replaced.as_str();
    loop {
        if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else {
            break;
        }
    }
    let mut out = String::with_capacity(s.len());
    let mut prev_slash = false;
    for ch in s.chars() {
        let c = ch.to_ascii_lowercase();
        if c == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            out.push(c);
            prev_slash = false;
        }
    }
    out
}

/// Normalize a prefix for [`VfsIndex::list_paths_matching`].
fn normalize_prefix(prefix: &str) -> String {
    if prefix.is_empty() {
        return String::new();
    }
    normalize_vfs_path(prefix)
}

/// Normalize a suffix for [`VfsIndex::list_paths_matching`] (preserving leading
/// `/` if the caller explicitly passed e.g. `"/galaxy.xml"`).
fn normalize_suffix(suffix: &str) -> String {
    suffix.replace('\\', "/").to_ascii_lowercase()
}

/// One parsed entry from a `.cat` archive index file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatIndexEntry {
    pub path: String,
    pub offset: u64,
    pub size: u64,
}

/// Zero-allocation raw byte parser for one `.cat` line:
/// `<internal/path> <size> <timestamp> <md5hash>` -> `(raw_path_bytes, size)`.
fn parse_cat_line_raw_bytes(raw_line: &[u8]) -> Option<(&[u8], u64)> {
    let trimmed = trim_end_ascii_whitespace(raw_line);
    if trimmed.is_empty() {
        return None;
    }

    // Parse 3 trailing tokens from the right: md5hash, timestamp, size.
    let (before_hash, hash_tok) = split_last_ascii_whitespace_token(trimmed)?;
    if hash_tok.is_empty() {
        return None;
    }
    let (before_ts, ts_tok) = split_last_ascii_whitespace_token(before_hash)?;
    if ts_tok.is_empty() {
        return None;
    }
    let (path_bytes, size_tok) = split_last_ascii_whitespace_token(before_ts)?;
    if path_bytes.is_empty() || size_tok.is_empty() {
        return None;
    }

    let size_str = std::str::from_utf8(size_tok).ok()?;
    let size = size_str.parse::<u64>().ok()?;
    Some((path_bytes, size))
}

fn trim_end_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some(&last) = bytes.last() {
        if last.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Split `bytes` (already trimmed of trailing ASCII whitespace) into
/// `(prefix_trimmed, last_token)` on ASCII whitespace.
fn split_last_ascii_whitespace_token(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut i = bytes.len();
    while i > 0 && !bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 || i == bytes.len() {
        return None;
    }
    let token = &bytes[i..];
    let prefix = trim_end_ascii_whitespace(&bytes[..i]);
    Some((prefix, token))
}

/// File extension filter used when building a [`VfsIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsFileFilter {
    /// Index every entry in `.cat`/`.dat` archives and loose directories.
    All,
    /// Index only `.xml` files.
    XmlOnly,
    /// Index only `.xml` files and non-collision `.xmf` files (excluding `*-collision.xmf`).
    ModelsAndXml,
}

impl VfsFileFilter {
    #[inline]
    fn matches_raw_path(self, path_bytes: &[u8]) -> bool {
        match self {
            VfsFileFilter::All => true,
            VfsFileFilter::XmlOnly => {
                path_bytes.len() >= 4
                    && path_bytes[path_bytes.len() - 4..].eq_ignore_ascii_case(b".xml")
            }
            VfsFileFilter::ModelsAndXml => {
                let len = path_bytes.len();
                if len >= 4 && path_bytes[len - 4..].eq_ignore_ascii_case(b".xml") {
                    return true;
                }
                if len >= 4 && path_bytes[len - 4..].eq_ignore_ascii_case(b".xmf") {
                    if len >= 14 && path_bytes[len - 14..].eq_ignore_ascii_case(b"-collision.xmf") {
                        return false;
                    }
                    return true;
                }
                false
            }
        }
    }

    #[inline]
    fn matches_disk_path(self, path: &Path) -> bool {
        match self {
            VfsFileFilter::All => true,
            VfsFileFilter::XmlOnly => path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("xml")),
            VfsFileFilter::ModelsAndXml => path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| self.matches_raw_path(n.as_bytes())),
        }
    }
}

/// Parse a `.cat` file against its companion `.dat` length.
///
/// Strips UTF-8 BOM, parses raw bytes line-by-line, tracks cumulative byte
/// offsets, and filters out any entry whose `offset + size > dat_len`.
pub(crate) fn parse_cat_entries(cat_path: &Path, dat_path: &Path) -> Vec<CatIndexEntry> {
    parse_cat_entries_filtered(cat_path, dat_path, VfsFileFilter::All)
}

fn parse_cat_entries_filtered(
    cat_path: &Path,
    dat_path: &Path,
    filter: VfsFileFilter,
) -> Vec<CatIndexEntry> {
    let Ok(dat_meta) = std::fs::metadata(dat_path) else {
        return Vec::new();
    };
    if !dat_meta.is_file() {
        return Vec::new();
    }
    let dat_len = dat_meta.len();

    let Ok(raw) = std::fs::read(cat_path) else {
        return Vec::new();
    };
    parse_cat_bytes_filtered(&raw, dat_len, filter)
}

/// Pure byte-slice `.cat` parser (separated for unit testing).
#[cfg(test)]
pub(crate) fn parse_cat_bytes(raw: &[u8], dat_len: u64) -> Vec<CatIndexEntry> {
    parse_cat_bytes_filtered(raw, dat_len, VfsFileFilter::All)
}

fn parse_cat_bytes_filtered(raw: &[u8], dat_len: u64, filter: VfsFileFilter) -> Vec<CatIndexEntry> {
    let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    let mut entries = Vec::new();
    let mut offset: u64 = 0;

    for line in body.split(|&b| b == b'\n') {
        let Some((path_bytes, size)) = parse_cat_line_raw_bytes(line) else {
            continue;
        };
        if filter.matches_raw_path(path_bytes)
            && let Some(end) = offset.checked_add(size)
            && end <= dat_len
        {
            let raw_path = String::from_utf8_lossy(path_bytes);
            let path = normalize_vfs_path(&raw_path);
            if !path.is_empty() {
                entries.push(CatIndexEntry { path, offset, size });
            }
        }
        offset = offset.saturating_add(size);
    }

    entries
}

/// Enumerate all `(cat_path, dat_path)` archive pairs in `dir` matching
/// `^{prefix}(\d+)\.cat$` case-insensitively, sorted numerically ascending.
///
/// Handles gaps (`01` + `03`), single digits (`1`), numbers `> 99` (`100`),
/// and case differences between `.cat` and `.dat` on Linux.
pub(crate) fn enumerate_cat_pairs(dir: &Path, prefix: &str) -> Vec<(PathBuf, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix_lc = prefix.to_ascii_lowercase();

    // Collect regular files once so companion `.dat` lookup is case-insensitive.
    let mut dat_by_name_lc: HashMap<String, PathBuf> = HashMap::new();
    let mut cats: Vec<(u64, String, PathBuf)> = Vec::new();

    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let name_lc = name.to_ascii_lowercase();
        if name_lc.ends_with(".dat") {
            dat_by_name_lc.insert(name_lc, path);
        } else if let Some(stem_lc) = name_lc.strip_suffix(".cat")
            && let Some(digits) = stem_lc.strip_prefix(&prefix_lc)
            && !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = digits.parse::<u64>()
        {
            cats.push((num, name_lc, path));
        }
    }

    cats.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut pairs = Vec::with_capacity(cats.len());
    for (_num, cat_name_lc, cat_path) in cats {
        let stem_lc = &cat_name_lc[..cat_name_lc.len() - 4];
        let dat_key = format!("{stem_lc}.dat");
        if let Some(dat_path) = dat_by_name_lc.get(&dat_key) {
            pairs.push((cat_path, dat_path.clone()));
        }
    }
    pairs
}

/// Find an immediate child directory matching `name` case-insensitively.
fn find_child_dir_ci(parent: &Path, name: &str) -> Option<PathBuf> {
    let direct = parent.join(name);
    if direct.is_dir() {
        return Some(direct);
    }
    let rd = std::fs::read_dir(parent).ok()?;
    let mut matches: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

/// Find an immediate child file matching `name` case-insensitively.
fn find_child_file_ci(parent: &Path, name: &str) -> Option<PathBuf> {
    let direct = parent.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    let rd = std::fs::read_dir(parent).ok()?;
    let mut matches: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn parse_xml_bool(val: &str, default: bool) -> bool {
    match val.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => true,
        "false" | "0" | "no" => false,
        _ => default,
    }
}

/// Parse an extension's `content.xml` into an [`ExtensionInfo`].
fn parse_extension_content_xml(ext_dir: &Path, content_xml_path: &Path) -> Option<ExtensionInfo> {
    let raw = std::fs::read(content_xml_path).ok()?;
    let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let xml_str = String::from_utf8_lossy(body);

    let folder_name = ext_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();

    let mut id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut fallback_text_name: Option<String> = None;
    let mut fallback_en_name: Option<String> = None;
    let mut enabled: bool = true;
    let mut dependencies: Vec<ExtensionDependency> = Vec::new();
    let mut saw_content_root = false;

    let mut reader = Reader::from_str(&xml_str);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let tag = e.name();
                let tag_name = tag.as_ref();
                if tag_name.eq_ignore_ascii_case("content") && !saw_content_root {
                    saw_content_root = true;
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref();
                        let val = attr
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map(|c| c.into_owned())
                            .unwrap_or_else(|_| attr.value.to_string());
                        if key.eq_ignore_ascii_case("id") {
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                id = Some(trimmed.to_string());
                            }
                        } else if key.eq_ignore_ascii_case("name") {
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                name = Some(trimmed.to_string());
                            }
                        } else if key.eq_ignore_ascii_case("enabled") {
                            enabled = parse_xml_bool(&val, true);
                        }
                    }
                } else if tag_name.eq_ignore_ascii_case("dependency") {
                    let mut dep_id: Option<String> = None;
                    let mut optional = false;
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref();
                        let val = attr
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map(|c| c.into_owned())
                            .unwrap_or_else(|_| attr.value.to_string());
                        if key.eq_ignore_ascii_case("id") {
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                dep_id = Some(trimmed.to_string());
                            }
                        } else if key.eq_ignore_ascii_case("optional") {
                            optional = parse_xml_bool(&val, false);
                        }
                    }
                    if let Some(dep_id) = dep_id {
                        dependencies.push(ExtensionDependency {
                            id: dep_id,
                            optional,
                        });
                    }
                } else if tag_name.eq_ignore_ascii_case("text") {
                    let mut lang: Option<String> = None;
                    let mut text_name: Option<String> = None;
                    for attr in e.attributes().flatten() {
                        let key = attr.key.as_ref();
                        let val = attr
                            .normalized_value(XmlVersion::Implicit1_0)
                            .map(|c| c.into_owned())
                            .unwrap_or_else(|_| attr.value.to_string());
                        if key.eq_ignore_ascii_case("language") {
                            lang = Some(val.trim().to_string());
                        } else if key.eq_ignore_ascii_case("name") {
                            let trimmed = val.trim();
                            if !trimmed.is_empty() {
                                text_name = Some(trimmed.to_string());
                            }
                        }
                    }
                    if let Some(tn) = text_name {
                        if lang.as_deref() == Some("44") {
                            fallback_en_name = Some(tn.clone());
                        }
                        if fallback_text_name.is_none() {
                            fallback_text_name = Some(tn);
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    let resolved_id = id.unwrap_or_else(|| folder_name.clone());
    if resolved_id.is_empty() {
        return None;
    }
    let resolved_name = name
        .or(fallback_en_name)
        .or(fallback_text_name)
        .unwrap_or_else(|| resolved_id.clone());

    Some(ExtensionInfo {
        id: resolved_id,
        name: resolved_name,
        folder_name,
        path: ext_dir.to_path_buf(),
        enabled,
        dependencies,
    })
}

/// Parse `<profile_dir>/content.xml` into a map of `lowercase_ext_id -> enabled`.
fn parse_profile_content_xml(profile_dir: &Path) -> HashMap<String, bool> {
    let mut toggles = HashMap::new();
    let Some(content_xml) = find_child_file_ci(profile_dir, "content.xml") else {
        return toggles;
    };
    let Ok(raw) = std::fs::read(&content_xml) else {
        return toggles;
    };
    let body = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
    let xml_str = String::from_utf8_lossy(body);

    let mut reader = Reader::from_str(&xml_str);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if e.name().as_ref().eq_ignore_ascii_case("extension") =>
            {
                let mut ext_id: Option<String> = None;
                let mut enabled: Option<bool> = None;
                for attr in e.attributes().flatten() {
                    let key = attr.key.as_ref();
                    let val = attr
                        .normalized_value(XmlVersion::Implicit1_0)
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| attr.value.to_string());
                    if key.eq_ignore_ascii_case("id") {
                        let trimmed = val.trim();
                        if !trimmed.is_empty() {
                            ext_id = Some(trimmed.to_ascii_lowercase());
                        }
                    } else if key.eq_ignore_ascii_case("enabled") {
                        enabled = Some(parse_xml_bool(&val, true));
                    }
                }
                if let (Some(id), Some(en)) = (ext_id, enabled) {
                    toggles.insert(id, en);
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    toggles
}

/// Scan `<root>/extensions/` (case-insensitively) for valid extension directories
/// containing a `content.xml`.
fn discover_extensions_in_root(root: &Path) -> Vec<ExtensionInfo> {
    let Some(ext_root) = find_child_dir_ci(root, "extensions") else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(&ext_root) else {
        return Vec::new();
    };
    let mut subdirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();

    let mut found = Vec::new();
    for ext_dir in subdirs {
        let Some(content_xml) = find_child_file_ci(&ext_dir, "content.xml") else {
            continue;
        };
        if let Some(info) = parse_extension_content_xml(&ext_dir, &content_xml) {
            found.push(info);
        }
    }
    found
}

/// Topologically sort active extensions so:
/// 1. `ego_dlc_*` load before community mods.
/// 2. Every active `<dependency id="..."/>` loads before its dependent.
/// 3. Ties are broken deterministically by `(id_lower, folder_name_lower)`.
/// 4. Cycles are broken deterministically and safely without dropping extensions.
fn sort_extensions_topologically(mut exts: Vec<ExtensionInfo>) -> Vec<ExtensionInfo> {
    let n = exts.len();
    if n <= 1 {
        return exts;
    }

    let keys: Vec<(bool, String, String)> = exts
        .iter()
        .map(|e| {
            let id_lc = e.id.to_ascii_lowercase();
            let is_community = !id_lc.starts_with("ego_dlc_");
            let folder_lc = e.folder_name.to_ascii_lowercase();
            (is_community, id_lc, folder_lc)
        })
        .collect();

    let mut id_to_idx: HashMap<String, usize> = HashMap::with_capacity(n);
    for (i, (_, id_lc, _)) in keys.iter().enumerate() {
        id_to_idx.entry(id_lc.clone()).or_insert(i);
    }

    // Directed edges: dep_idx -> dependent_idx.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indegree: Vec<usize> = vec![0; n];
    let mut seen_edges: HashSet<(usize, usize)> = HashSet::new();

    for (dep_owner_idx, ext) in exts.iter().enumerate() {
        for dep in &ext.dependencies {
            let dep_id_lc = dep.id.to_ascii_lowercase();
            if let Some(&dep_idx) = id_to_idx.get(&dep_id_lc)
                && dep_idx != dep_owner_idx
                && seen_edges.insert((dep_idx, dep_owner_idx))
            {
                adj[dep_idx].push(dep_owner_idx);
                indegree[dep_owner_idx] += 1;
            }
        }
    }

    type HeapItem = Reverse<((bool, String, String), usize)>;
    let mut heap: BinaryHeap<HeapItem> = BinaryHeap::new();
    for (i, &deg) in indegree.iter().enumerate() {
        if deg == 0 {
            heap.push(Reverse((keys[i].clone(), i)));
        }
    }

    let mut visited = vec![false; n];
    let mut order: Vec<usize> = Vec::with_capacity(n);

    while order.len() < n {
        if let Some(Reverse((_, u))) = heap.pop() {
            if visited[u] {
                continue;
            }
            visited[u] = true;
            order.push(u);
            for &v in &adj[u] {
                if !visited[v] && indegree[v] > 0 {
                    indegree[v] -= 1;
                    if indegree[v] == 0 {
                        heap.push(Reverse((keys[v].clone(), v)));
                    }
                }
            }
        } else {
            // Cycle detected among remaining unvisited extensions: pick the
            // deterministic lowest-key unvisited node to break the cycle.
            let next = (0..n)
                .filter(|&i| !visited[i])
                .min_by(|&a, &b| keys[a].cmp(&keys[b]).then_with(|| a.cmp(&b)));
            let Some(u) = next else {
                break;
            };
            visited[u] = true;
            order.push(u);
            for &v in &adj[u] {
                if !visited[v] && indegree[v] > 0 {
                    indegree[v] -= 1;
                    if indegree[v] == 0 {
                        heap.push(Reverse((keys[v].clone(), v)));
                    }
                }
            }
        }
    }

    // Reorder `exts` according to `order`.
    let mut slots: Vec<Option<ExtensionInfo>> = exts.drain(..).map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// Recursively walk `root_dir`, yielding `(normalized_relative_vfs_path, absolute_path)`
/// in deterministic sorted order. Guards against symlink cycles.
fn walk_loose_files(
    root_dir: &Path,
    prefix: &str,
    skip_cat_dat_and_root_content: bool,
    filter: VfsFileFilter,
) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    walk_loose_files_rec(
        root_dir,
        root_dir,
        prefix,
        skip_cat_dat_and_root_content,
        filter,
        &mut visited_dirs,
        &mut out,
    );
    out
}

fn walk_loose_files_rec(
    base_root: &Path,
    current_dir: &Path,
    prefix: &str,
    skip_cat_dat_and_root_content: bool,
    filter: VfsFileFilter,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
) {
    let canonical =
        std::fs::canonicalize(current_dir).unwrap_or_else(|_| current_dir.to_path_buf());
    if !visited_dirs.insert(canonical) {
        return;
    }

    let Ok(rd) = std::fs::read_dir(current_dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            walk_loose_files_rec(
                base_root,
                &path,
                prefix,
                skip_cat_dat_and_root_content,
                filter,
                visited_dirs,
                out,
            );
        } else if path.is_file() {
            if !filter.matches_disk_path(&path) {
                continue;
            }
            let Ok(rel) = path.strip_prefix(base_root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy();
            let rel_norm = normalize_vfs_path(&rel_str);
            if rel_norm.is_empty() {
                continue;
            }
            if skip_cat_dat_and_root_content
                && (rel_norm == "content.xml"
                    || rel_norm.ends_with(".cat")
                    || rel_norm.ends_with(".dat"))
            {
                continue;
            }
            let full_vfs = if prefix.is_empty() {
                rel_norm
            } else {
                format!("{prefix}/{rel_norm}")
            };
            out.push((full_vfs, path));
        }
    }
}

impl VfsIndex {
    /// Build an immutable mod-aware VFS index for an X4 installation.
    ///
    /// - `game_dir`: root X4 installation directory (`01.cat`, `extensions/`, ...).
    /// - `profile_dir`: optional user profile directory (`<Egosoft/X4/[id]>`), used
    ///   for `<profile_dir>/extensions/` and `<profile_dir>/content.xml` toggles.
    /// - `active_extensions`: when `Some(ids)` (save-patch mode), restricts active
    ///   extensions strictly to those IDs (overriding `content.xml` enabled flags)
    ///   and records any requested ID not installed in [`Self::missing_extensions`].
    pub fn build(
        game_dir: &Path,
        profile_dir: Option<&Path>,
        active_extensions: Option<&[String]>,
    ) -> Self {
        Self::build_inner(game_dir, profile_dir, active_extensions, VfsFileFilter::All)
    }

    /// Build an immutable mod-aware VFS index restricted to `.xml` files.
    ///
    /// Preserves exact byte offsets across every `.cat` entry (including non-XML
    /// payloads) while skipping String allocation, hashing, and sorting for the
    /// ~98% of X4 archive entries that are binary meshes, textures, or audio.
    pub fn build_xml_only(
        game_dir: &Path,
        profile_dir: Option<&Path>,
        active_extensions: Option<&[String]>,
    ) -> Self {
        Self::build_inner(
            game_dir,
            profile_dir,
            active_extensions,
            VfsFileFilter::XmlOnly,
        )
    }

    /// Build an immutable mod-aware VFS index restricted to `.xml` and non-collision `.xmf` files.
    ///
    /// Excludes `*-collision.xmf` and non-model binary assets (textures, audio, etc.)
    /// and skips building/sorting `all_paths` since model loading performs only
    /// exact-path lookups.
    pub fn build_for_models(
        game_dir: &Path,
        profile_dir: Option<&Path>,
        active_extensions: Option<&[String]>,
    ) -> Self {
        Self::build_inner(
            game_dir,
            profile_dir,
            active_extensions,
            VfsFileFilter::ModelsAndXml,
        )
    }

    fn build_inner(
        game_dir: &Path,
        profile_dir: Option<&Path>,
        active_extensions: Option<&[String]>,
        filter: VfsFileFilter,
    ) -> Self {
        let mut dat_paths: Vec<PathBuf> = Vec::new();
        let mut base_files: HashMap<String, BaseEntry> = HashMap::new();

        // 1. Base game numbered `.cat`/`.dat` archives (`^(\d+)\.cat$`, numeric order) —
        //    read & parse `.cat` indexes in parallel, then merge in strict numeric order.
        let base_cat_pairs = enumerate_cat_pairs(game_dir, "");
        let parsed_base_cats: Vec<(PathBuf, Vec<CatIndexEntry>)> = base_cat_pairs
            .into_par_iter()
            .map(|(cat_path, dat_path)| {
                let entries = parse_cat_entries_filtered(&cat_path, &dat_path, filter);
                (dat_path, entries)
            })
            .collect();

        for (dat_path, entries) in parsed_base_cats {
            if entries.is_empty() {
                continue;
            }
            let dat_id = dat_paths.len();
            dat_paths.push(dat_path);
            base_files.reserve(entries.len());
            for entry in entries {
                base_files.insert(
                    entry.path,
                    BaseEntry {
                        source: FileSource::CatEntry {
                            dat_id,
                            offset: entry.offset,
                            size: entry.size,
                        },
                        substituted_by: None,
                    },
                );
            }
        }

        // 2. Optional loose files in base `game_dir` subdirectories.
        for &subdir_name in BASE_LOOSE_SUBDIRS {
            if let Some(subdir) = find_child_dir_ci(game_dir, subdir_name) {
                for (vfs_path, disk_path) in walk_loose_files(&subdir, subdir_name, false, filter) {
                    base_files.insert(
                        vfs_path,
                        BaseEntry {
                            source: FileSource::LooseFile { path: disk_path },
                            substituted_by: None,
                        },
                    );
                }
            }
        }

        // 3. Discover extensions from `<game_dir>/extensions/` and `<profile_dir>/extensions/`.
        let mut discovered_by_id: HashMap<String, ExtensionInfo> = HashMap::new();
        let mut scanned_roots: HashSet<PathBuf> = HashSet::new();

        let mut scan_root = |root: &Path| {
            let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            if !scanned_roots.insert(canonical) {
                return;
            }
            for ext in discover_extensions_in_root(root) {
                discovered_by_id.insert(ext.id.to_ascii_lowercase(), ext);
            }
        };

        scan_root(game_dir);
        if let Some(pdir) = profile_dir {
            scan_root(pdir);
        }

        // 4. Filter active extensions (save-patch mode vs profile/content.xml toggles).
        let mut missing_extensions: Vec<String> = Vec::new();
        let mut active_unsorted: Vec<ExtensionInfo> = Vec::new();

        if let Some(requested_ids) = active_extensions {
            let mut seen_req: HashSet<String> = HashSet::new();
            for req in requested_ids {
                let req_trimmed = req.trim();
                if req_trimmed.is_empty() {
                    continue;
                }
                let req_lc = req_trimmed.to_ascii_lowercase();
                if !seen_req.insert(req_lc.clone()) {
                    continue;
                }
                if let Some(mut ext) = discovered_by_id.remove(&req_lc) {
                    ext.enabled = true;
                    active_unsorted.push(ext);
                } else {
                    missing_extensions.push(req_trimmed.to_string());
                }
            }
        } else {
            let profile_toggles = profile_dir
                .map(parse_profile_content_xml)
                .unwrap_or_default();
            for (id_lc, mut ext) in discovered_by_id {
                if let Some(&override_enabled) = profile_toggles.get(&id_lc) {
                    ext.enabled = override_enabled;
                }
                if ext.enabled {
                    active_unsorted.push(ext);
                }
            }
        }

        // 5. Topological load order (`ego_dlc_*` first, dependencies before dependents).
        let active_extensions = sort_extensions_topologically(active_unsorted);

        let mut ext_by_id: HashMap<String, usize> = HashMap::with_capacity(active_extensions.len());
        let mut ext_by_folder: HashMap<String, usize> =
            HashMap::with_capacity(active_extensions.len());
        for (idx, ext) in active_extensions.iter().enumerate() {
            ext_by_id.insert(ext.id.to_ascii_lowercase(), idx);
            ext_by_folder.insert(ext.folder_name.to_ascii_lowercase(), idx);
        }

        // 6. Per-extension layers parsed in parallel across active extensions, then
        //    merged in exact topological + numeric order:
        //    - `subst_NN.cat`: globally replaces base files in extension load order.
        //    - `ext_NN.cat`: extension overlay layer.
        //    - Loose files inside extension dir: overrides `ext_NN.cat` for that extension.
        struct ParsedExtAssets {
            subst_cats: Vec<(PathBuf, Vec<CatIndexEntry>)>,
            ext_cats: Vec<(PathBuf, Vec<CatIndexEntry>)>,
            loose: Vec<(String, PathBuf)>,
        }

        let parsed_exts: Vec<ParsedExtAssets> = active_extensions
            .par_iter()
            .map(|ext| {
                let subst_cats = enumerate_cat_pairs(&ext.path, "subst_")
                    .into_par_iter()
                    .map(|(cat_path, dat_path)| {
                        let entries = parse_cat_entries_filtered(&cat_path, &dat_path, filter);
                        (dat_path, entries)
                    })
                    .collect();
                let ext_cats = enumerate_cat_pairs(&ext.path, "ext_")
                    .into_par_iter()
                    .map(|(cat_path, dat_path)| {
                        let entries = parse_cat_entries_filtered(&cat_path, &dat_path, filter);
                        (dat_path, entries)
                    })
                    .collect();
                let loose = walk_loose_files(&ext.path, "", true, filter);
                ParsedExtAssets {
                    subst_cats,
                    ext_cats,
                    loose,
                }
            })
            .collect();

        let mut extension_layers: Vec<HashMap<String, FileSource>> =
            Vec::with_capacity(active_extensions.len());

        for (ext, parsed) in active_extensions.iter().zip(parsed_exts) {
            // 6a. subst_NN.cat -> base layer replacement.
            for (dat_path, entries) in parsed.subst_cats {
                if entries.is_empty() {
                    continue;
                }
                let dat_id = dat_paths.len();
                dat_paths.push(dat_path);
                for entry in entries {
                    base_files.insert(
                        entry.path,
                        BaseEntry {
                            source: FileSource::CatEntry {
                                dat_id,
                                offset: entry.offset,
                                size: entry.size,
                            },
                            substituted_by: Some(ext.id.clone()),
                        },
                    );
                }
            }

            // 6b. ext_NN.cat -> extension overlay layer.
            let total_ext_entries: usize = parsed.ext_cats.iter().map(|(_, e)| e.len()).sum();
            let mut ext_files: HashMap<String, FileSource> =
                HashMap::with_capacity(total_ext_entries + parsed.loose.len());
            for (dat_path, entries) in parsed.ext_cats {
                if entries.is_empty() {
                    continue;
                }
                let dat_id = dat_paths.len();
                dat_paths.push(dat_path);
                for entry in entries {
                    ext_files.insert(
                        entry.path,
                        FileSource::CatEntry {
                            dat_id,
                            offset: entry.offset,
                            size: entry.size,
                        },
                    );
                }
            }

            // 6c. Loose files inside extension dir -> highest precedence within this extension.
            for (vfs_path, disk_path) in parsed.loose {
                ext_files.insert(vfs_path, FileSource::LooseFile { path: disk_path });
            }

            extension_layers.push(ext_files);
        }

        // 7. Build sorted, deduplicated path catalog for O(log N + K) metadata queries.
        //    Skipped for `ModelsAndXml` since model loading only performs exact-path lookups.
        let all_paths = if filter == VfsFileFilter::ModelsAndXml {
            Vec::new()
        } else {
            let mut path_set: HashSet<String> = HashSet::with_capacity(base_files.len());
            for k in base_files.keys() {
                path_set.insert(k.clone());
            }
            for layer in &extension_layers {
                for k in layer.keys() {
                    path_set.insert(k.clone());
                }
            }
            let mut paths: Vec<String> = path_set.into_iter().collect();
            paths.sort();
            paths
        };

        VfsIndex {
            game_dir: game_dir.to_path_buf(),
            profile_dir: profile_dir.map(Path::to_path_buf),
            dat_paths,
            active_extensions,
            missing_extensions,
            ext_by_id,
            ext_by_folder,
            base_files,
            extension_layers,
            all_paths,
        }
    }

    /// Root game directory this index was built from.
    pub fn game_dir(&self) -> &Path {
        &self.game_dir
    }

    /// Profile directory this index was built with, if any.
    pub fn profile_dir(&self) -> Option<&Path> {
        self.profile_dir.as_deref()
    }

    /// Active extensions in resolved topological load order.
    pub fn active_extensions(&self) -> &[ExtensionInfo] {
        &self.active_extensions
    }

    /// Extension IDs requested in save-patch mode (`active_extensions: Some(...)`)
    /// that were not found on disk.
    pub fn missing_extensions(&self) -> &[String] {
        &self.missing_extensions
    }

    /// Metadata-only scan returning all normalized VFS paths matching `prefix`
    /// and `suffix` (case-insensitive, sorted ascending, deduplicated).
    /// Performs ZERO `.dat` I/O.
    pub fn list_paths_matching(&self, prefix: &str, suffix: &str) -> Vec<String> {
        let norm_prefix = normalize_prefix(prefix);
        let norm_suffix = normalize_suffix(suffix);

        let start = if norm_prefix.is_empty() {
            0
        } else {
            self.all_paths
                .partition_point(|p| p.as_str() < norm_prefix.as_str())
        };

        let mut out = Vec::new();
        for p in &self.all_paths[start..] {
            if !norm_prefix.is_empty() && !p.starts_with(&norm_prefix) {
                break;
            }
            if p.ends_with(&norm_suffix) {
                out.push(p.clone());
            }
        }
        out
    }

    /// Read the base layer copy of `path` (latest base `NN.cat`, overridden by
    /// loose base files, overridden by active `subst_NN.cat` replacements).
    pub fn read_base_file(&self, path: &str) -> Option<Vec<u8>> {
        let norm = normalize_vfs_path(path);
        let entry = self.base_files.get(&norm)?;
        self.read_source(&entry.source)
    }

    /// Read only the highest-precedence (winning) VFS layer copy of `path`:
    /// `ext loose > ext_NN.cat > subst_NN.cat > base loose > base NN.cat`.
    ///
    /// Ideal for opaque binary files like `.xmf` meshes: resolves layer specs
    /// purely in memory and reads only the winning layer without touching
    /// shadowed `.dat` archives.
    pub fn read_latest_file(&self, path: &str) -> Option<Vec<u8>> {
        let specs = self.resolve_layer_specs(path);
        for (src, _) in specs.into_iter().rev() {
            if let Some(data) = self.read_source(&src) {
                return Some(data);
            }
        }
        None
    }

    /// Read all ordered layer copies of `path`: base/subst copy first (if present),
    /// followed by each active extension's latest copy in topological load order.
    ///
    /// Also resolves extension-qualified paths `extensions/<id_or_folder>/<inner>`
    /// directly to that specific extension's files (preventing cross-mod collisions
    /// and supporting Steam Workshop `ws_<id>` folders vs `content.xml` IDs).
    pub fn read_layers(&self, path: &str) -> Vec<VfsLayerFile> {
        let specs = self.resolve_layer_specs(path);
        specs
            .into_iter()
            .filter_map(|(src, meta)| {
                let data = self.read_source(&src)?;
                Some(VfsLayerFile { data, source: meta })
            })
            .collect()
    }

    /// Parallel batch read of every path matching `prefix` and `suffix`, returning
    /// `(normalized_path, ordered_layers)` sorted ascending by path.
    pub fn read_all_matching(
        &self,
        prefix: &str,
        suffix: &str,
    ) -> Vec<(String, Vec<VfsLayerFile>)> {
        let paths = self.list_paths_matching(prefix, suffix);
        if paths.is_empty() {
            return Vec::new();
        }
        let specs_per_path: Vec<(String, Vec<(FileSource, VfsLayerSource)>)> = paths
            .into_iter()
            .map(|p| {
                let specs = self.resolve_layer_specs(&p);
                (p, specs)
            })
            .collect();

        let mut results = self.batch_read_layers(&specs_per_path);
        results
            .drain(..)
            .zip(specs_per_path.into_iter().map(|(p, _)| p))
            .filter_map(|(layers, p)| (!layers.is_empty()).then_some((p, layers)))
            .collect()
    }

    /// Parallel batch read of all requested paths in `wanted`, returning each
    /// matched key with its ordered [`VfsLayerFile`] stack.
    ///
    /// Resolves both unprefixed paths (base/subst + extension overlays) and
    /// extension-qualified paths (`extensions/<id_or_folder>/...`).
    pub fn read_files_with_layers(
        &self,
        wanted: &HashSet<String>,
    ) -> HashMap<String, Vec<VfsLayerFile>> {
        if wanted.is_empty() {
            return HashMap::new();
        }
        let specs_per_key: Vec<(String, Vec<(FileSource, VfsLayerSource)>)> = wanted
            .iter()
            .filter_map(|key| {
                let specs = self.resolve_layer_specs(key);
                (!specs.is_empty()).then(|| (key.clone(), specs))
            })
            .collect();

        let mut results = self.batch_read_layers(&specs_per_key);
        let mut out = HashMap::with_capacity(specs_per_key.len());
        for ((key, _), layers) in specs_per_key.into_iter().zip(results.drain(..)) {
            if !layers.is_empty() {
                out.insert(key, layers);
            }
        }
        out
    }

    /// Resolve a normalized or raw VFS path to its ordered `(FileSource, VfsLayerSource)` list.
    fn resolve_layer_specs(&self, path: &str) -> Vec<(FileSource, VfsLayerSource)> {
        let norm = normalize_vfs_path(path);
        if norm.is_empty() {
            return Vec::new();
        }

        // Check for extension-qualified path: `extensions/<id_or_folder>/<inner_path>`.
        if let Some(rest) = norm.strip_prefix("extensions/")
            && let Some(slash) = rest.find('/')
        {
            let ext_key = &rest[..slash];
            let inner_path = &rest[slash + 1..];
            if !ext_key.is_empty()
                && !inner_path.is_empty()
                && let Some(&ext_idx) = self
                    .ext_by_id
                    .get(ext_key)
                    .or_else(|| self.ext_by_folder.get(ext_key))
            {
                return self.resolve_extension_qualified(ext_idx, inner_path, &norm);
            }
        }

        // Global lookup: base/subst first, then active extensions in topological order.
        let mut layers = Vec::new();
        if let Some(base) = self.base_files.get(&norm) {
            layers.push((
                base.source.clone(),
                VfsLayerSource::Base {
                    substituted_by: base.substituted_by.clone(),
                },
            ));
        }
        for (idx, ext_map) in self.extension_layers.iter().enumerate() {
            if let Some(src) = ext_map.get(&norm) {
                let ext = &self.active_extensions[idx];
                layers.push((
                    src.clone(),
                    VfsLayerSource::Extension {
                        id: ext.id.clone(),
                        folder_name: ext.folder_name.clone(),
                    },
                ));
            }
        }
        layers
    }

    /// Resolve `extensions/<id_or_folder>/<inner_path>` specifically to `ext_idx`
    /// (preventing cross-mod collisions) while also honoring any `subst_NN`
    /// replacement or cross-mod compatibility patch targeting that extension's path.
    fn resolve_extension_qualified(
        &self,
        ext_idx: usize,
        inner_path: &str,
        full_norm: &str,
    ) -> Vec<(FileSource, VfsLayerSource)> {
        let target_ext = &self.active_extensions[ext_idx];
        let by_id_path = format!(
            "extensions/{}/{}",
            target_ext.id.to_ascii_lowercase(),
            inner_path
        );
        let by_folder_path = format!(
            "extensions/{}/{}",
            target_ext.folder_name.to_ascii_lowercase(),
            inner_path
        );

        let mut layers = Vec::new();

        // Check if a `subst_NN` replaced this extension-qualified path in base_files.
        if let Some(base) = self
            .base_files
            .get(&by_id_path)
            .or_else(|| self.base_files.get(&by_folder_path))
            .or_else(|| self.base_files.get(full_norm))
        {
            layers.push((
                base.source.clone(),
                VfsLayerSource::Base {
                    substituted_by: base.substituted_by.clone(),
                },
            ));
        }

        // Primary file from the target extension itself.
        let target_map = &self.extension_layers[ext_idx];
        if let Some(src) = target_map
            .get(inner_path)
            .or_else(|| target_map.get(&by_id_path))
            .or_else(|| target_map.get(&by_folder_path))
        {
            layers.push((
                src.clone(),
                VfsLayerSource::Extension {
                    id: target_ext.id.clone(),
                    folder_name: target_ext.folder_name.clone(),
                },
            ));
        }

        // Any cross-mod compatibility patches in other extensions targeting this extension.
        for (other_idx, other_map) in self.extension_layers.iter().enumerate() {
            if other_idx == ext_idx {
                continue;
            }
            if let Some(src) = other_map
                .get(&by_id_path)
                .or_else(|| other_map.get(&by_folder_path))
            {
                let other_ext = &self.active_extensions[other_idx];
                layers.push((
                    src.clone(),
                    VfsLayerSource::Extension {
                        id: other_ext.id.clone(),
                        folder_name: other_ext.folder_name.clone(),
                    },
                ));
            }
        }

        layers
    }

    /// Read a single [`FileSource`].
    fn read_source(&self, source: &FileSource) -> Option<Vec<u8>> {
        match source {
            FileSource::LooseFile { path } => std::fs::read(path).ok(),
            FileSource::CatEntry {
                dat_id,
                offset,
                size,
            } => {
                let dat_path = self.dat_paths.get(*dat_id)?;
                let mut file = std::fs::File::open(dat_path).ok()?;
                file.seek(SeekFrom::Start(*offset)).ok()?;
                let mut buf = vec![0u8; *size as usize];
                file.read_exact(&mut buf).ok()?;
                Some(buf)
            }
        }
    }

    /// Execute a batch of `(FileSource, VfsLayerSource)` reads in parallel using
    /// Rayon, opening each `.dat` file at most once and reading in ascending offset
    /// order.
    fn batch_read_layers(
        &self,
        items: &[(String, Vec<(FileSource, VfsLayerSource)>)],
    ) -> Vec<Vec<VfsLayerFile>> {
        // Group cat requests by `dat_id` and collect loose requests separately.
        // Each request carries `(item_idx, layer_idx)`.
        type DatReadReq = (usize, usize, u64, u64);
        let mut by_dat: HashMap<usize, Vec<DatReadReq>> = HashMap::new();
        let mut loose_reqs: Vec<(usize, usize, &Path)> = Vec::new();

        for (item_idx, (_, specs)) in items.iter().enumerate() {
            for (layer_idx, (src, _)) in specs.iter().enumerate() {
                match src {
                    FileSource::CatEntry {
                        dat_id,
                        offset,
                        size,
                    } => {
                        by_dat
                            .entry(*dat_id)
                            .or_default()
                            .push((item_idx, layer_idx, *offset, *size));
                    }
                    FileSource::LooseFile { path } => {
                        loose_reqs.push((item_idx, layer_idx, path.as_path()));
                    }
                }
            }
        }

        let dat_groups: Vec<(usize, Vec<DatReadReq>)> = by_dat.into_iter().collect();

        let cat_results: Vec<(usize, usize, Vec<u8>)> = dat_groups
            .into_par_iter()
            .flat_map(|(dat_id, mut reqs)| {
                let Some(dat_path) = self.dat_paths.get(dat_id) else {
                    return Vec::new();
                };
                let Ok(mut file) = std::fs::File::open(dat_path) else {
                    return Vec::new();
                };
                // Sort by offset for sequential I/O within each `.dat` file.
                reqs.sort_unstable_by_key(|r| r.2);
                let mut out = Vec::with_capacity(reqs.len());
                for (item_idx, layer_idx, offset, size) in reqs {
                    if file.seek(SeekFrom::Start(offset)).is_ok() {
                        let mut buf = vec![0u8; size as usize];
                        if file.read_exact(&mut buf).is_ok() {
                            out.push((item_idx, layer_idx, buf));
                        }
                    }
                }
                out
            })
            .collect();

        let loose_results: Vec<(usize, usize, Vec<u8>)> = loose_reqs
            .into_par_iter()
            .filter_map(|(item_idx, layer_idx, path)| {
                let data = std::fs::read(path).ok()?;
                Some((item_idx, layer_idx, data))
            })
            .collect();

        // Reassemble preserving exact layer order per item.
        let mut slots: Vec<Vec<Option<Vec<u8>>>> = items
            .iter()
            .map(|(_, specs)| vec![None; specs.len()])
            .collect();

        for (item_idx, layer_idx, data) in cat_results.into_iter().chain(loose_results) {
            slots[item_idx][layer_idx] = Some(data);
        }

        slots
            .into_iter()
            .enumerate()
            .map(|(item_idx, item_slots)| {
                let specs = &items[item_idx].1;
                item_slots
                    .into_iter()
                    .enumerate()
                    .filter_map(|(layer_idx, data_opt)| {
                        let data = data_opt?;
                        Some(VfsLayerFile {
                            data,
                            source: specs[layer_idx].1.clone(),
                        })
                    })
                    .collect()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to write a `.cat`/`.dat` pair from `(internal_path, bytes)` slices.
    fn write_cat_dat(dir: &Path, cat_name: &str, dat_name: &str, files: &[(&str, &[u8])]) {
        std::fs::create_dir_all(dir).unwrap();
        let mut cat = String::new();
        let mut dat = Vec::new();
        for (path, data) in files {
            cat.push_str(&format!(
                "{path} {} 1700000000 0123456789abcdef\n",
                data.len()
            ));
            dat.extend_from_slice(data);
        }
        std::fs::write(dir.join(cat_name), cat.as_bytes()).unwrap();
        std::fs::write(dir.join(dat_name), &dat).unwrap();
    }

    /// Helper to create a synthetic extension directory with `content.xml`.
    fn write_extension(ext_dir: &Path, content_xml_name: &str, content_xml: &str) {
        std::fs::create_dir_all(ext_dir).unwrap();
        std::fs::write(ext_dir.join(content_xml_name), content_xml.as_bytes()).unwrap();
    }

    #[test]
    fn normalize_vfs_path_handles_slashes_prefixes_and_case() {
        assert_eq!(
            normalize_vfs_path(r".\Maps\\XU_EP2_Universe\Galaxy.XML"),
            "maps/xu_ep2_universe/galaxy.xml"
        );
        assert_eq!(
            normalize_vfs_path("///./t/0001-L044.xml"),
            "t/0001-l044.xml"
        );
        assert_eq!(
            normalize_vfs_path("maps/my folder/sector 1.xml"),
            "maps/my folder/sector 1.xml"
        );
    }

    #[test]
    fn parse_cat_bytes_handles_bom_trailing_spaces_non_utf8_and_bounds() {
        let mut raw = Vec::new();
        // UTF-8 BOM on line 1, trailing spaces + CRLF, backslashes, spaces in path.
        raw.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        raw.extend_from_slice(b"Maps\\Sub Dir\\File One.XML 10 1700000000 abcdef   \r\n");
        // Non-UTF8 byte in filename (should decode lossily and NOT abort subsequent lines).
        raw.extend_from_slice(b"assets/bad_\xFF_name.xml 5 0 0000\n");
        // Valid line after non-UTF8 line.
        raw.extend_from_slice(b"./t/0001-L044.xml 7 0 0000 \n");
        // Out-of-bounds entry (offset 22 + size 100 > dat_len 25).
        raw.extend_from_slice(b"maps/truncated.xml 100 0 0000\n");

        let entries = parse_cat_bytes(&raw, 25);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].path, "maps/sub dir/file one.xml");
        assert_eq!(entries[0].offset, 0);
        assert_eq!(entries[0].size, 10);

        assert_eq!(entries[1].offset, 10);
        assert_eq!(entries[1].size, 5);

        assert_eq!(entries[2].path, "t/0001-l044.xml");
        assert_eq!(entries[2].offset, 15);
        assert_eq!(entries[2].size, 7);
    }

    #[test]
    fn base_layer_handles_gaps_single_digit_over_99_case_and_loose_files() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        // Single-digit 1.cat, gap at 2, uppercase 03.CAT/03.DAT, >99 at 100.cat.
        write_cat_dat(
            game,
            "1.cat",
            "1.dat",
            &[
                ("maps/a.xml", b"a-from-1"),
                ("maps/b.xml", b"b-from-1"),
                ("libraries/c.xml", b"c-from-1"),
            ],
        );
        write_cat_dat(
            game,
            "03.CAT",
            "03.DAT",
            &[("Maps\\A.XML", b"a-from-3"), ("maps/b.xml", b"b-from-3")],
        );
        write_cat_dat(game, "100.cat", "100.dat", &[("maps/a.xml", b"a-from-100")]);

        // Loose base file in game_dir/libraries/ overrides 1.cat.
        let lib_dir = game.join("Libraries");
        std::fs::create_dir_all(&lib_dir).unwrap();
        std::fs::write(lib_dir.join("C.XML"), b"c-from-loose-base").unwrap();

        let vfs = VfsIndex::build(game, None, None);
        assert_eq!(
            vfs.read_base_file("MAPS/A.XML").as_deref(),
            Some(b"a-from-100".as_slice())
        );
        assert_eq!(
            vfs.read_base_file("maps/b.xml").as_deref(),
            Some(b"b-from-3".as_slice())
        );
        assert_eq!(
            vfs.read_base_file("libraries/c.xml").as_deref(),
            Some(b"c-from-loose-base".as_slice())
        );
    }

    #[test]
    fn subst_replaces_base_before_ext_overlays_and_loose_overrides_ext_cat() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[("libraries/wares.xml", b"vanilla-wares")],
        );

        // Extension A: substitutes base wares.xml via subst_01 + subst_02 AND provides ext_01 + loose.
        let ext_a = game.join("extensions/mod_a");
        write_extension(
            &ext_a,
            "content.xml",
            r#"<content id="mod_a" name="Mod A" enabled="true"/>"#,
        );
        write_cat_dat(
            &ext_a,
            "subst_01.cat",
            "subst_01.dat",
            &[("libraries/wares.xml", b"subst-1-wares")],
        );
        write_cat_dat(
            &ext_a,
            "SUBST_02.CAT",
            "SUBST_02.DAT",
            &[("libraries/wares.xml", b"subst-2-wares")],
        );
        write_cat_dat(
            &ext_a,
            "ext_01.cat",
            "ext_01.dat",
            &[
                ("libraries/wares.xml", b"mod-a-ext-01"),
                ("libraries/only_in_cat.xml", b"cat-only"),
            ],
        );
        // Loose file in mod_a overrides mod_a's ext_01.cat for libraries/wares.xml.
        std::fs::create_dir_all(ext_a.join("libraries")).unwrap();
        std::fs::write(ext_a.join("libraries/wares.xml"), b"mod-a-loose").unwrap();

        // Extension B: depends on mod_a, provides ext_01 + ext_02 overlay.
        let ext_b = game.join("extensions/mod_b");
        write_extension(
            &ext_b,
            "Content.XML",
            r#"<content id="mod_b" name="Mod B"><dependency id="mod_a"/></content>"#,
        );
        write_cat_dat(
            &ext_b,
            "ext_01.cat",
            "ext_01.dat",
            &[("libraries/wares.xml", b"mod-b-ext-01")],
        );
        write_cat_dat(
            &ext_b,
            "EXT_02.CAT",
            "EXT_02.DAT",
            &[("libraries/wares.xml", b"mod-b-ext-02")],
        );

        // Unrelated directory without content.xml must be ignored.
        let no_content = game.join("extensions/not_a_mod");
        write_cat_dat(
            &no_content,
            "ext_01.cat",
            "ext_01.dat",
            &[("libraries/wares.xml", b"should-be-ignored")],
        );

        let vfs = VfsIndex::build(game, None, None);
        assert_eq!(vfs.active_extensions().len(), 2);

        // Base copy was replaced by mod_a's subst_02.cat!
        assert_eq!(
            vfs.read_base_file("libraries/wares.xml").as_deref(),
            Some(b"subst-2-wares".as_slice())
        );
        // ext-only file is NOT in base layer.
        assert!(vfs.read_base_file("libraries/only_in_cat.xml").is_none());

        // read_layers returns: [Base(subst_02 by mod_a), Ext(mod_a loose), Ext(mod_b ext_02)]
        let layers = vfs.read_layers("Libraries\\Wares.XML");
        assert_eq!(layers.len(), 3);
        assert!(layers[0].is_base());
        assert_eq!(layers[0].substituted_by(), Some("mod_a"));
        assert_eq!(layers[0].data, b"subst-2-wares");

        assert_eq!(layers[1].extension_id(), Some("mod_a"));
        assert_eq!(layers[1].data, b"mod-a-loose");

        assert_eq!(layers[2].extension_id(), Some("mod_b"));
        assert_eq!(layers[2].data, b"mod-b-ext-02");

        // content.xml, .cat, .dat in extension dir must NOT leak into VFS paths.
        let all = vfs.list_paths_matching("", "");
        assert!(!all.contains(&"content.xml".to_string()));
        assert!(
            !all.iter()
                .any(|p| p.ends_with(".cat") || p.ends_with(".dat"))
        );
    }

    #[test]
    fn profile_extensions_and_content_xml_toggles_and_save_patch_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let profile = tmp.path().join("profile");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&profile).unwrap();

        write_cat_dat(&game, "01.cat", "01.dat", &[("t/0001-l044.xml", b"base")]);

        // Installed in game_dir/extensions: mod_on (enabled=true), mod_off (enabled=false).
        write_extension(
            &game.join("extensions/mod_on"),
            "content.xml",
            r#"<content id="mod_on" name="On Mod" enabled="true"/>"#,
        );
        write_extension(
            &game.join("extensions/mod_off"),
            "content.xml",
            r#"<content id="mod_off" name="Off Mod" enabled="false"/>"#,
        );
        // Installed in profile_dir/extensions: profile_mod (default enabled=true).
        write_extension(
            &profile.join("extensions/profile_mod"),
            "content.xml",
            r#"<content id="profile_mod" name="Profile Mod"/>"#,
        );

        // Profile content.xml flips mod_on -> false and mod_off -> true.
        std::fs::write(
            profile.join("content.xml"),
            r#"<?xml version="1.0" encoding="utf-8"?>
<content>
  <extension id="mod_on" enabled="false"/>
  <extension id="mod_off" enabled="true"/>
</content>"#,
        )
        .unwrap();

        // 1. Standard mode (no active_extensions override): profile content.xml wins.
        let vfs = VfsIndex::build(&game, Some(&profile), None);
        let ids: Vec<&str> = vfs
            .active_extensions()
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(ids, vec!["mod_off", "profile_mod"]);
        assert!(vfs.missing_extensions().is_empty());

        // 2. Save-patch mode overrides profile/content.xml enabled flags & tracks missing IDs.
        let requested = vec![
            "mod_on".to_string(),
            "profile_mod".to_string(),
            "missing_mod_xyz".to_string(),
        ];
        let vfs_save = VfsIndex::build(&game, Some(&profile), Some(&requested));
        let save_ids: Vec<&str> = vfs_save
            .active_extensions()
            .iter()
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(save_ids, vec!["mod_on", "profile_mod"]);
        assert_eq!(vfs_save.missing_extensions(), &["missing_mod_xyz"]);

        // 3. Vanilla save (empty active_extensions): 0 extensions active.
        let vfs_vanilla = VfsIndex::build(&game, Some(&profile), Some(&[]));
        assert!(vfs_vanilla.active_extensions().is_empty());
        assert!(vfs_vanilla.missing_extensions().is_empty());
    }

    #[test]
    fn topological_sort_orders_ego_dlcs_first_respects_deps_and_handles_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        // ego_dlc_terran and ego_dlc_split (ego_dlc_terran depends on ego_dlc_split).
        write_extension(
            &game.join("extensions/ego_dlc_split"),
            "content.xml",
            r#"<content id="ego_dlc_split"><dependency version="700"/></content>"#,
        );
        write_extension(
            &game.join("extensions/ego_dlc_terran"),
            "content.xml",
            r#"<content id="ego_dlc_terran"><dependency id="ego_dlc_split"/></content>"#,
        );
        // Community mods: alpha depends on zeta; cycle_a <-> cycle_b.
        write_extension(
            &game.join("extensions/aaa_alpha"),
            "content.xml",
            r#"<content id="alpha"><dependency id="zeta" optional="true"/></content>"#,
        );
        write_extension(
            &game.join("extensions/zzz_zeta"),
            "content.xml",
            r#"<content id="zeta"/>"#,
        );
        write_extension(
            &game.join("extensions/cycle_a"),
            "content.xml",
            r#"<content id="cycle_a"><dependency id="cycle_b"/></content>"#,
        );
        write_extension(
            &game.join("extensions/cycle_b"),
            "content.xml",
            r#"<content id="cycle_b"><dependency id="cycle_a"/></content>"#,
        );

        let vfs = VfsIndex::build(game, None, None);
        let order: Vec<&str> = vfs
            .active_extensions()
            .iter()
            .map(|e| e.id.as_str())
            .collect();

        // All ego_dlc_* load before community mods.
        assert_eq!(order[0], "ego_dlc_split");
        assert_eq!(order[1], "ego_dlc_terran");
        // zeta must load before alpha (despite "alpha" < "zeta" alphabetically).
        let pos_zeta = order.iter().position(|&id| id == "zeta").unwrap();
        let pos_alpha = order.iter().position(|&id| id == "alpha").unwrap();
        assert!(
            pos_zeta < pos_alpha,
            "dependency zeta must precede alpha: {order:?}"
        );
        // Cycle nodes are both preserved deterministically.
        assert!(order.contains(&"cycle_a"));
        assert!(order.contains(&"cycle_b"));
        assert_eq!(order.len(), 6);
    }

    #[test]
    fn extension_provenance_resolves_ws_folder_and_id_without_cross_mod_collisions() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[("assets/units/vanilla_ship.xml", b"vanilla-ship")],
        );

        // Steam Workshop mod: folder is `ws_123456`, content.xml id is `cool_ships`.
        let mod_a = game.join("extensions/ws_123456");
        write_extension(
            &mod_a,
            "content.xml",
            r#"<content id="cool_ships" name="Cool Ships"/>"#,
        );
        write_cat_dat(
            &mod_a,
            "ext_01.cat",
            "ext_01.dat",
            &[("assets/units/custom_ship.xml", b"ship-from-cool-ships")],
        );

        // Second mod shipping the EXACT SAME relative path `assets/units/custom_ship.xml`.
        let mod_b = game.join("extensions/other_ships");
        write_extension(
            &mod_b,
            "content.xml",
            r#"<content id="other_ships" name="Other Ships"/>"#,
        );
        write_cat_dat(
            &mod_b,
            "ext_01.cat",
            "ext_01.dat",
            &[("assets/units/custom_ship.xml", b"ship-from-other-ships")],
        );

        // Third mod: compatibility patch targeting `cool_ships` via `extensions/cool_ships/...`.
        let mod_patch = game.join("extensions/z_compat_patch");
        write_extension(
            &mod_patch,
            "content.xml",
            r#"<content id="z_compat_patch"><dependency id="cool_ships"/></content>"#,
        );
        std::fs::create_dir_all(mod_patch.join("extensions/cool_ships/assets/units")).unwrap();
        std::fs::write(
            mod_patch.join("extensions/cool_ships/assets/units/custom_ship.xml"),
            b"compat-diff-for-cool-ships",
        )
        .unwrap();

        let vfs = VfsIndex::build(game, None, None);

        // Lookup by Steam Workshop folder name `ws_123456` resolves ONLY cool_ships (+ its compat patch),
        // never colliding with other_ships!
        let by_ws = vfs.read_layers("extensions/ws_123456/assets/units/custom_ship.xml");
        assert_eq!(by_ws.len(), 2);
        assert_eq!(by_ws[0].extension_id(), Some("cool_ships"));
        assert_eq!(by_ws[0].data, b"ship-from-cool-ships");
        assert_eq!(by_ws[1].extension_id(), Some("z_compat_patch"));
        assert_eq!(by_ws[1].data, b"compat-diff-for-cool-ships");

        // Lookup by content.xml `id` yields the identical layers.
        let by_id = vfs.read_layers("extensions/cool_ships/assets/units/custom_ship.xml");
        assert_eq!(by_id, by_ws);

        // Lookup for other_ships resolves strictly to other_ships.
        let other = vfs.read_layers("extensions/other_ships/assets/units/custom_ship.xml");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].extension_id(), Some("other_ships"));
        assert_eq!(other[0].data, b"ship-from-other-ships");

        // Batch parallel read (`read_files_with_layers`) handles mixed prefixed + unprefixed paths.
        let wanted: HashSet<String> = [
            "extensions/ws_123456/assets/units/custom_ship.xml".to_string(),
            "extensions/other_ships/assets/units/custom_ship.xml".to_string(),
            "assets/units/vanilla_ship.xml".to_string(),
            "assets/units/nonexistent.xml".to_string(),
        ]
        .into_iter()
        .collect();

        let batch = vfs.read_files_with_layers(&wanted);
        assert_eq!(batch.len(), 3);
        assert_eq!(
            batch["extensions/ws_123456/assets/units/custom_ship.xml"][0].data,
            b"ship-from-cool-ships"
        );
        assert_eq!(
            batch["extensions/other_ships/assets/units/custom_ship.xml"][0].data,
            b"ship-from-other-ships"
        );
        assert_eq!(
            batch["assets/units/vanilla_ship.xml"][0].data,
            b"vanilla-ship"
        );
    }

    #[test]
    fn list_paths_matching_and_read_all_matching_return_sorted_layered_results() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("maps/xu_ep2_universe/galaxy.xml", b"base-galaxy"),
                ("maps/xu_ep2_universe/sectors.xml", b"base-sectors"),
                ("t/0001-l044.xml", b"en"),
            ],
        );

        let dlc = game.join("extensions/ego_dlc_split");
        write_extension(&dlc, "content.xml", r#"<content id="ego_dlc_split"/>"#);
        write_cat_dat(
            &dlc,
            "ext_01.cat",
            "ext_01.dat",
            &[
                ("maps/xu_ep2_universe/galaxy.xml", b"split-galaxy-diff"),
                ("maps/xu_ep2_universe/dlc_only.xml", b"split-only"),
            ],
        );

        let vfs = VfsIndex::build(game, None, None);
        let paths = vfs.list_paths_matching("Maps\\XU_EP2_Universe/", ".XML");
        assert_eq!(
            paths,
            vec![
                "maps/xu_ep2_universe/dlc_only.xml",
                "maps/xu_ep2_universe/galaxy.xml",
                "maps/xu_ep2_universe/sectors.xml",
            ]
        );

        let all = vfs.read_all_matching("maps/xu_ep2_universe/", ".xml");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].0, "maps/xu_ep2_universe/dlc_only.xml");
        assert_eq!(all[0].1.len(), 1);
        assert_eq!(all[0].1[0].data, b"split-only");

        assert_eq!(all[1].0, "maps/xu_ep2_universe/galaxy.xml");
        assert_eq!(all[1].1.len(), 2);
        assert_eq!(all[1].1[0].data, b"base-galaxy");
        assert_eq!(all[1].1[1].data, b"split-galaxy-diff");

        assert_eq!(all[2].0, "maps/xu_ep2_universe/sectors.xml");
        assert_eq!(all[2].1.len(), 1);
        assert_eq!(all[2].1[0].data, b"base-sectors");
    }

    #[test]
    fn build_for_models_filters_assets_preserves_offsets_and_skips_all_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("assets/textures/hull.dds", b"IGNORED-DDS-PAYLOAD"),
                (
                    "assets/units/ship_data/part_main-collision.xmf",
                    b"COLLISION",
                ),
                ("assets/units/ship_data/part_main-lod1.xmf", b"BASE-LOD1"),
                ("assets/sfx/engine.ogg", b"OGG-DATA"),
                ("index/components.xml", b"<index/>"),
            ],
        );

        // Loose base files: both kept and ignored types.
        let ship_dir = game.join("assets/units/ship_data");
        std::fs::create_dir_all(&ship_dir).unwrap();
        std::fs::write(ship_dir.join("part_main-lod0.xmf"), b"LOOSE-BASE-LOD0").unwrap();
        std::fs::write(ship_dir.join("part_main-COLLISION.XMF"), b"LOOSE-COLL").unwrap();
        std::fs::write(ship_dir.join("diffuse.dds"), b"LOOSE-DDS").unwrap();

        let vfs = VfsIndex::build_for_models(game, None, None);

        // `all_paths` is intentionally empty for `ModelsAndXml`.
        assert!(vfs.list_paths_matching("", "").is_empty());

        // Kept entries read with exact byte offsets despite skipped neighbors.
        assert_eq!(
            vfs.read_latest_file("assets/units/ship_data/part_main-lod1.xmf")
                .as_deref(),
            Some(b"BASE-LOD1".as_slice())
        );
        assert_eq!(
            vfs.read_latest_file("assets/units/ship_data/part_main-lod0.xmf")
                .as_deref(),
            Some(b"LOOSE-BASE-LOD0".as_slice())
        );
        assert_eq!(
            vfs.read_latest_file("index/components.xml").as_deref(),
            Some(b"<index/>".as_slice())
        );

        // Filtered-out entries are absent.
        assert!(
            vfs.read_latest_file("assets/units/ship_data/part_main-collision.xmf")
                .is_none()
        );
        assert!(vfs.read_latest_file("assets/textures/hull.dds").is_none());
        assert!(vfs.read_latest_file("assets/sfx/engine.ogg").is_none());
        assert!(
            vfs.read_latest_file("assets/units/ship_data/diffuse.dds")
                .is_none()
        );
    }

    #[test]
    fn read_latest_file_honors_full_x4_layer_precedence() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();

        // 1. Base NN.cat
        write_cat_dat(
            game,
            "01.cat",
            "01.dat",
            &[
                ("assets/ship/a-lod1.xmf", b"base-cat"),
                ("assets/ship/b-lod1.xmf", b"base-cat"),
                ("assets/ship/c-lod1.xmf", b"base-cat"),
                ("assets/ship/d-lod1.xmf", b"base-cat"),
                ("assets/ship/e-lod1.xmf", b"base-cat"),
            ],
        );

        // 2. Base loose overrides base cat
        let base_ship = game.join("assets/ship");
        std::fs::create_dir_all(&base_ship).unwrap();
        std::fs::write(base_ship.join("b-lod1.xmf"), b"base-loose").unwrap();
        std::fs::write(base_ship.join("c-lod1.xmf"), b"base-loose").unwrap();

        // 3. Extension with subst_01, ext_01, and loose files
        let ext_a = game.join("extensions/mod_a");
        write_extension(&ext_a, "content.xml", r#"<content id="mod_a"/>"#);
        write_cat_dat(
            &ext_a,
            "subst_01.cat",
            "subst_01.dat",
            &[
                ("assets/ship/c-lod1.xmf", b"subst-cat"),
                ("assets/ship/d-lod1.xmf", b"subst-cat"),
                ("assets/ship/e-lod1.xmf", b"subst-cat"),
            ],
        );
        write_cat_dat(
            &ext_a,
            "ext_01.cat",
            "ext_01.dat",
            &[
                ("assets/ship/d-lod1.xmf", b"ext-cat"),
                ("assets/ship/e-lod1.xmf", b"ext-cat"),
            ],
        );
        std::fs::create_dir_all(ext_a.join("assets/ship")).unwrap();
        std::fs::write(ext_a.join("assets/ship/e-lod1.xmf"), b"ext-loose").unwrap();

        let vfs = VfsIndex::build_for_models(game, None, None);
        assert_eq!(
            vfs.read_latest_file("assets/ship/a-lod1.xmf").as_deref(),
            Some(b"base-cat".as_slice())
        );
        assert_eq!(
            vfs.read_latest_file("assets/ship/b-lod1.xmf").as_deref(),
            Some(b"base-loose".as_slice())
        );
        assert_eq!(
            vfs.read_latest_file("assets/ship/c-lod1.xmf").as_deref(),
            Some(b"subst-cat".as_slice())
        );
        assert_eq!(
            vfs.read_latest_file("assets/ship/d-lod1.xmf").as_deref(),
            Some(b"ext-cat".as_slice())
        );
        assert_eq!(
            vfs.read_latest_file("assets/ship/e-lod1.xmf").as_deref(),
            Some(b"ext-loose".as_slice())
        );
    }
}
