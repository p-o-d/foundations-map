use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::vfs::{enumerate_cat_pairs, normalize_vfs_path, parse_cat_entries};

/// Read *every* archive copy of each wanted path in a single parallel pass.
///
/// Follows X4 VFS precedence within each archive root (base game `NN.cat`
/// and each extension's `ext_NN.cat`): higher-numbered `.cat` archives
/// in the same root replace earlier copies of the same internal path, while
/// copies across different roots (base + each DLC extension) are all kept in
/// load order so DLC diffs and extensions merge properly.
pub fn read_all_files(
    game_dir: &Path,
    wanted: &HashSet<String>,
) -> HashMap<String, Vec<Vec<u8>>> {
    if wanted.is_empty() {
        return HashMap::new();
    }

    // Map normalized VFS path -> original caller key(s) so case-insensitive and
    // slash-normalized lookups return entries under the caller's exact keys.
    let mut wanted_by_norm: HashMap<String, Vec<String>> = HashMap::with_capacity(wanted.len());
    for orig in wanted {
        wanted_by_norm
            .entry(normalize_vfs_path(orig))
            .or_default()
            .push(orig.clone());
    }

    // Per-archive (in load order): (archive_root, matched (orig_key, bytes) pairs).
    type ArchiveMatch = (String, Vec<u8>);
    let per_archive: Vec<(PathBuf, Vec<ArchiveMatch>)> = archive_sources(game_dir)
        .par_iter()
        .map(|(cat_path, dat_path)| {
            let root = cat_path.parent().unwrap_or(game_dir).to_path_buf();
            let mut out: Vec<(String, Vec<u8>)> = Vec::new();
            let entries = parse_cat_entries(cat_path, dat_path);
            if entries.is_empty() {
                return (root, out);
            }
            let Ok(mut dat) = std::fs::File::open(dat_path) else {
                return (root, out);
            };
            for entry in entries {
                if let Some(orig_keys) = wanted_by_norm.get(&entry.path)
                    && dat.seek(SeekFrom::Start(entry.offset)).is_ok()
                {
                    let mut buf = vec![0u8; entry.size as usize];
                    if dat.read_exact(&mut buf).is_ok() {
                        for key in orig_keys {
                            out.push((key.clone(), buf.clone()));
                        }
                    }
                }
            }
            (root, out)
        })
        .collect();

    // Deduplicate within each (archive_root, key): later (higher-numbered)
    // cat in the same root replaces earlier copies, preserving load order.
    let mut result: HashMap<String, Vec<Vec<u8>>> = HashMap::new();
    let mut slot_index: HashMap<(PathBuf, String), usize> = HashMap::new();
    for (root, archive) in per_archive {
        for (path, bytes) in archive {
            let list = result.entry(path.clone()).or_default();
            let key = (root.clone(), path);
            if let Some(&idx) = slot_index.get(&key) {
                list[idx] = bytes;
            } else {
                slot_index.insert(key, list.len());
                list.push(bytes);
            }
        }
    }
    result
}

/// Read a known set of files in a single parallel pass over the archives.
///
/// First archive root wins on duplicates (main `NN.cat` before DLC `ext_*`,
/// with higher-numbered `.cat` winning within each root), matching
/// [`read_game_file`] resolution. Thin wrapper over [`read_all_files`] that keeps
/// the first copy of each path.
pub fn read_files(game_dir: &Path, wanted: &HashSet<String>) -> HashMap<String, Vec<u8>> {
    read_all_files(game_dir, wanted)
        .into_iter()
        .filter_map(|(path, mut copies)| {
            (!copies.is_empty()).then(|| (path, copies.swap_remove(0)))
        })
        .collect()
}

/// Enumerate sorted extension subdirectories under `<game_dir>/extensions`
/// (case-insensitive check for `extensions`).
fn extension_dirs(game_dir: &Path) -> Vec<PathBuf> {
    let ext_root = {
        let direct = game_dir.join("extensions");
        if direct.is_dir() {
            Some(direct)
        } else {
            std::fs::read_dir(game_dir)
                .ok()
                .and_then(|rd| {
                    let mut dirs: Vec<PathBuf> = rd
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.is_dir()
                                && p.file_name()
                                    .and_then(|n| n.to_str())
                                    .is_some_and(|n| n.eq_ignore_ascii_case("extensions"))
                        })
                        .collect();
                    dirs.sort();
                    dirs.into_iter().next()
                })
        }
    };
    let Some(ext_root) = ext_root else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(ext_root) else {
        return Vec::new();
    };
    let mut ext_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    ext_dirs.sort();
    ext_dirs
}

/// Enumerate (cat, dat) archive pairs: main `NN.cat` then each extension's
/// `ext_NN.cat`, in load order (main first sorted numerically, extension dirs
/// sorted lexicographically with `ext_NN` sorted numerically).
fn archive_sources(game_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut sources = enumerate_cat_pairs(game_dir, "");
    for ext_dir in extension_dirs(game_dir) {
        sources.extend(enumerate_cat_pairs(&ext_dir, "ext_"));
    }
    sources
}

/// Read a file from X4's cat/dat archive pairs.
///
/// X4 stores game data in numbered pairs: `01.cat`/`01.dat`, `02.cat`/`02.dat`, etc.
/// Higher-numbered `.cat` archives override earlier ones within the base game root
/// (and similarly `ext_NN.cat` within each extension root). Base game takes
/// precedence over extension overlays if present in both.
pub fn read_game_file(game_dir: &Path, internal_path: &str) -> Option<Vec<u8>> {
    let target = normalize_vfs_path(internal_path);
    if target.is_empty() {
        return None;
    }

    // Search base cat files from highest-numbered to lowest so patched archives win.
    let base_pairs = enumerate_cat_pairs(game_dir, "");
    for (cat_path, dat_path) in base_pairs.iter().rev() {
        if let Some(data) = search_cat(cat_path, dat_path, &target) {
            return Some(data);
        }
    }

    // Fall back to extension cat files (sorted by dir, highest ext_NN wins per dir).
    for ext_dir in extension_dirs(game_dir) {
        let ext_pairs = enumerate_cat_pairs(&ext_dir, "ext_");
        for (cat_path, dat_path) in ext_pairs.iter().rev() {
            if let Some(data) = search_cat(cat_path, dat_path, &target) {
                return Some(data);
            }
        }
    }

    None
}

fn search_cat(cat_path: &Path, dat_path: &Path, normalized_target: &str) -> Option<Vec<u8>> {
    let entries = parse_cat_entries(cat_path, dat_path);
    // Reverse so if the same path appears twice in one `.cat`, the later entry wins.
    let entry = entries.iter().rev().find(|e| e.path == normalized_target)?;
    let mut dat = std::fs::File::open(dat_path).ok()?;
    dat.seek(SeekFrom::Start(entry.offset)).ok()?;
    let mut buf = vec![0u8; entry.size as usize];
    dat.read_exact(&mut buf).ok()?;
    Some(buf)
}

/// Enumerate all (path, data) pairs across main and DLC cats whose internal path
/// starts with `prefix` and ends with `suffix`. Both prefix and suffix can be empty.
///
/// Follows X4 VFS precedence per archive root: if both `02.cat` and `06.cat`
/// contain the same internal path (e.g. `maps/xu_ep2_universe/zones.xml`), the
/// higher-numbered archive replaces the earlier one, while distinct extension
/// roots keep their own diff/extension copies.
pub fn list_files_matching(game_dir: &Path, prefix: &str, suffix: &str) -> Vec<(String, Vec<u8>)> {
    let norm_prefix = if prefix.is_empty() {
        String::new()
    } else {
        normalize_vfs_path(prefix)
    };
    let norm_suffix = suffix.replace('\\', "/").to_ascii_lowercase();

    let mut results: Vec<(String, Vec<u8>)> = Vec::new();
    let mut slot_index: HashMap<(PathBuf, String), usize> = HashMap::new();
    for (cat_path, dat_path) in archive_sources(game_dir) {
        let root = cat_path.parent().unwrap_or(game_dir).to_path_buf();
        let entries = parse_cat_entries(&cat_path, &dat_path);
        if entries.is_empty() {
            continue;
        }
        let Ok(mut dat) = std::fs::File::open(&dat_path) else {
            continue;
        };
        for entry in entries {
            if entry.path.starts_with(&norm_prefix)
                && entry.path.ends_with(&norm_suffix)
                && dat.seek(SeekFrom::Start(entry.offset)).is_ok()
            {
                let mut buf = vec![0u8; entry.size as usize];
                if dat.read_exact(&mut buf).is_ok() {
                    let key = (root.clone(), entry.path.clone());
                    if let Some(&idx) = slot_index.get(&key) {
                        results[idx].1 = buf;
                    } else {
                        slot_index.insert(key, results.len());
                        results.push((entry.path, buf));
                    }
                }
            }
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_files_matching_prefers_higher_cat_within_same_root_and_keeps_dlc_copies() {
        let dir = tempfile::tempdir().unwrap();
        let dlc_dir = dir.path().join("extensions/dlc_test");
        std::fs::create_dir_all(&dlc_dir).unwrap();

        let v1 = b"old-zones-v1";
        let v2 = b"patched-zones-v2";
        let dlc = b"dlc-zones-diff";

        std::fs::write(
            dir.path().join("01.cat"),
            format!("maps/xu_ep2_universe/zones.xml {} 0 0\n", v1.len()),
        )
        .unwrap();
        std::fs::write(dir.path().join("01.dat"), v1).unwrap();

        std::fs::write(
            dir.path().join("02.cat"),
            format!("maps/xu_ep2_universe/zones.xml {} 0 0\n", v2.len()),
        )
        .unwrap();
        std::fs::write(dir.path().join("02.dat"), v2).unwrap();

        std::fs::write(
            dlc_dir.join("ext_01.cat"),
            format!("maps/xu_ep2_universe/zones.xml {} 0 0\n", dlc.len()),
        )
        .unwrap();
        std::fs::write(dlc_dir.join("ext_01.dat"), dlc).unwrap();

        let matched = list_files_matching(dir.path(), "maps/xu_ep2_universe/", ".xml");
        assert_eq!(matched.len(), 2, "base patched + 1 DLC copy");
        assert_eq!(matched[0].1, v2, "02.cat must override 01.cat");
        assert_eq!(matched[1].1, dlc, "DLC copy must be preserved");
    }

    #[test]
    fn read_game_file_prefers_higher_numbered_cat_and_handles_gaps_and_over_99() {
        let dir = tempfile::tempdir().unwrap();
        let v1 = b"version-1";
        let v3 = b"version-3";
        let v100 = b"version-100";

        std::fs::write(
            dir.path().join("01.cat"),
            format!("t/0001-l044.xml {} 0 0\n", v1.len()),
        )
        .unwrap();
        std::fs::write(dir.path().join("01.dat"), v1).unwrap();

        // Gap: 02.cat is absent, 03.cat exists.
        std::fs::write(
            dir.path().join("03.cat"),
            format!("t/0001-l044.xml {} 0 0\n", v3.len()),
        )
        .unwrap();
        std::fs::write(dir.path().join("03.dat"), v3).unwrap();

        assert_eq!(
            read_game_file(dir.path(), "t/0001-l044.xml").as_deref(),
            Some(v3.as_slice()),
            "03.cat must override 01.cat despite gap at 02.cat"
        );

        // > 99 archive overrides 03.cat.
        std::fs::write(
            dir.path().join("100.cat"),
            format!("t/0001-l044.xml {} 0 0\n", v100.len()),
        )
        .unwrap();
        std::fs::write(dir.path().join("100.dat"), v100).unwrap();

        assert_eq!(
            read_game_file(dir.path(), "t/0001-l044.xml").as_deref(),
            Some(v100.as_slice()),
            "100.cat must override 03.cat"
        );
    }

    #[test]
    fn read_game_file_handles_bom_trailing_spaces_backslashes_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let ok_bytes = b"<xml>hello</xml>";
        let mut cat = Vec::new();
        // UTF-8 BOM + trailing spaces + CRLF + backslashes + mixed case
        cat.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        cat.extend_from_slice(
            format!("Maps\\My Folder\\Test.XML {} 1700000000 deadbeef   \r\n", ok_bytes.len())
                .as_bytes(),
        );
        // Out-of-bounds entry (claims 9999 bytes when dat ends right after ok_bytes)
        cat.extend_from_slice(b"maps/truncated.xml 9999 0 0000\n");

        std::fs::write(dir.path().join("01.cat"), &cat).unwrap();
        std::fs::write(dir.path().join("01.dat"), ok_bytes).unwrap();

        assert_eq!(
            read_game_file(dir.path(), "maps/my folder/test.xml").as_deref(),
            Some(ok_bytes.as_slice())
        );
        assert!(
            read_game_file(dir.path(), "maps/truncated.xml").is_none(),
            "out-of-bounds entry must be rejected"
        );
    }

    #[test]
    fn read_game_file_and_read_all_files_prefer_higher_ext_cat() {
        let dir = tempfile::tempdir().unwrap();
        let ext = dir.path().join("extensions/my_dlc");
        std::fs::create_dir_all(&ext).unwrap();

        let ext1 = b"ext-v1";
        let ext2 = b"ext-v2-patched";
        std::fs::write(
            ext.join("ext_01.cat"),
            format!("libraries/custom.xml {} 0 0 \n", ext1.len()),
        )
        .unwrap();
        std::fs::write(ext.join("ext_01.dat"), ext1).unwrap();
        std::fs::write(
            ext.join("ext_02.cat"),
            format!("libraries/custom.xml {} 0 0\n", ext2.len()),
        )
        .unwrap();
        std::fs::write(ext.join("ext_02.dat"), ext2).unwrap();

        assert_eq!(
            read_game_file(dir.path(), "libraries/custom.xml").as_deref(),
            Some(ext2.as_slice()),
            "ext_02.cat must override ext_01.cat"
        );

        let wanted: HashSet<String> = ["libraries/custom.xml".to_string()].into_iter().collect();
        let all = read_all_files(dir.path(), &wanted);
        assert_eq!(all["libraries/custom.xml"], vec![ext2.to_vec()]);
        let first = read_files(dir.path(), &wanted);
        assert_eq!(first["libraries/custom.xml"], ext2.to_vec());
    }
}
