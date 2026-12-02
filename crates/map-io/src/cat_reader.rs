use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

/// Read *every* archive copy of each wanted path in a single parallel pass.
///
/// Follows X4 VFS precedence within each archive root (base game `01..09.cat`
/// and each extension's `ext_01..ext_NN.cat`): higher-numbered `.cat` archives
/// in the same root replace earlier copies of the same internal path, while
/// copies across different roots (base + each DLC extension) are all kept in
/// load order so DLC diffs and extensions merge properly.
pub fn read_all_files(
    game_dir: &Path,
    wanted: &std::collections::HashSet<String>,
) -> HashMap<String, Vec<Vec<u8>>> {
    // Per-archive (in load order): (archive_root, matched (path, bytes) pairs).
    let per_archive: Vec<(PathBuf, Vec<(String, Vec<u8>)>)> = archive_sources(game_dir)
        .par_iter()
        .map(|(cat_path, dat_path)| {
            let root = cat_path.parent().unwrap_or(game_dir).to_path_buf();
            let mut out: Vec<(String, Vec<u8>)> = Vec::new();
            let Ok(content) = std::fs::read_to_string(cat_path) else {
                return (root, out);
            };
            let Ok(mut dat) = std::fs::File::open(dat_path) else {
                return (root, out);
            };
            let mut offset: u64 = 0;
            for line in content.lines() {
                let Some((path, size)) = parse_cat_line(line) else {
                    continue;
                };
                if wanted.contains(path) && dat.seek(SeekFrom::Start(offset)).is_ok() {
                    let mut buf = vec![0u8; size as usize];
                    if dat.read_exact(&mut buf).is_ok() {
                        out.push((path.to_string(), buf));
                    }
                }
                offset += size;
            }
            (root, out)
        })
        .collect();

    // Deduplicate within each (archive_root, internal_path): later (higher-numbered)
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
/// First archive wins on duplicates (main `01..08` before DLC `ext_*`), matching
/// [`read_game_file`] resolution. Thin wrapper over [`read_all_files`] that keeps
/// the first copy of each path.
pub fn read_files(
    game_dir: &Path,
    wanted: &std::collections::HashSet<String>,
) -> HashMap<String, Vec<u8>> {
    read_all_files(game_dir, wanted)
        .into_iter()
        .filter_map(|(path, mut copies)| {
            (!copies.is_empty()).then(|| (path, copies.swap_remove(0)))
        })
        .collect()
}

/// Enumerate (cat, dat) archive pairs: main `NN.cat` then each DLC `ext_NN.cat`,
/// in load order (main first, DLC dirs sorted).
fn archive_sources(game_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut sources: Vec<(PathBuf, PathBuf)> = Vec::new();
    for n in 1..=99u32 {
        let cat = game_dir.join(format!("{:02}.cat", n));
        if !cat.exists() {
            break;
        }
        sources.push((cat, game_dir.join(format!("{:02}.dat", n))));
    }
    if let Ok(entries) = std::fs::read_dir(game_dir.join("extensions")) {
        let mut ext_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        ext_dirs.sort();
        for ext_dir in ext_dirs {
            for n in 1..=99u32 {
                let cat = ext_dir.join(format!("ext_{:02}.cat", n));
                if !cat.exists() {
                    break;
                }
                sources.push((cat, ext_dir.join(format!("ext_{:02}.dat", n))));
            }
        }
    }
    sources
}

/// Parse one cat index line `"internal/path size timestamp md5hash"` → (path, size).
/// File names may contain spaces, so split from the right. Returns `None` for
/// malformed lines.
fn parse_cat_line(line: &str) -> Option<(&str, u64)> {
    let mut parts = line.rsplitn(3, ' ');
    let _hash = parts.next();
    let _ts = parts.next();
    let rest = parts.next()?;
    let sep = rest.rfind(' ')?;
    let path = &rest[..sep];
    let size: u64 = rest[sep + 1..].parse().ok()?;
    Some((path, size))
}

/// Read a file from X4's cat/dat archive pairs.
///
/// X4 stores game data in numbered pairs: 01.cat/01.dat, 02.cat/02.dat, etc.
/// Cat file format (one entry per line): `internal/path size unix_ts md5hash`
/// Dat file: raw concatenated file data; offset = cumulative sum of previous entry sizes.
pub fn read_game_file(game_dir: &Path, internal_path: &str) -> Option<Vec<u8>> {
    // Search cat files in order: 01, 02, ... stop when none found
    for n in 1..=99u32 {
        let cat_path = game_dir.join(format!("{:02}.cat", n));
        if !cat_path.exists() {
            break;
        }
        let dat_path = game_dir.join(format!("{:02}.dat", n));

        if let Some(data) = search_cat(&cat_path, &dat_path, internal_path) {
            return Some(data);
        }
    }

    // Also check extension cat files: ext_01, ext_02, ...
    for ext_dir in std::fs::read_dir(game_dir.join("extensions"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
    {
        for n in 1..=99u32 {
            let cat_path = ext_dir.join(format!("ext_{:02}.cat", n));
            if !cat_path.exists() {
                break;
            }
            let dat_path = ext_dir.join(format!("ext_{:02}.dat", n));
            if let Some(data) = search_cat(&cat_path, &dat_path, internal_path) {
                return Some(data);
            }
        }
    }

    None
}

fn search_cat(cat_path: &Path, dat_path: &Path, target: &str) -> Option<Vec<u8>> {
    let cat_content = std::fs::read_to_string(cat_path).ok()?;
    let mut dat = std::fs::File::open(dat_path).ok()?;

    let mut offset: u64 = 0;
    for line in cat_content.lines() {
        let Some((path, size)) = parse_cat_line(line) else {
            continue;
        };
        if path == target {
            dat.seek(SeekFrom::Start(offset)).ok()?;
            let mut buf = vec![0u8; size as usize];
            dat.read_exact(&mut buf).ok()?;
            return Some(buf);
        }
        offset += size;
    }

    None
}

/// Enumerate all (path, data) pairs across main and DLC cats whose internal path
/// starts with `prefix` and ends with `suffix`. Both prefix and suffix can be empty.
///
/// Follows X4 VFS precedence per archive root: if both `02.cat` and `06.cat`
/// contain the same internal path (e.g. `maps/xu_ep2_universe/zones.xml`), the
/// higher-numbered archive replaces the earlier one, while distinct extension
/// roots keep their own diff/extension copies.
pub fn list_files_matching(game_dir: &Path, prefix: &str, suffix: &str) -> Vec<(String, Vec<u8>)> {
    let mut results: Vec<(String, Vec<u8>)> = Vec::new();
    let mut slot_index: HashMap<(PathBuf, String), usize> = HashMap::new();
    for (cat_path, dat_path) in archive_sources(game_dir) {
        let root = cat_path.parent().unwrap_or(game_dir).to_path_buf();
        let Ok(content) = std::fs::read_to_string(&cat_path) else {
            continue;
        };
        let Ok(mut dat) = std::fs::File::open(&dat_path) else {
            continue;
        };
        let mut offset: u64 = 0;
        for line in content.lines() {
            let Some((path, size)) = parse_cat_line(line) else {
                continue;
            };
            if path.starts_with(prefix)
                && path.ends_with(suffix)
                && dat.seek(SeekFrom::Start(offset)).is_ok()
            {
                let mut buf = vec![0u8; size as usize];
                if dat.read_exact(&mut buf).is_ok() {
                    let key = (root.clone(), path.to_string());
                    if let Some(&idx) = slot_index.get(&key) {
                        results[idx].1 = buf;
                    } else {
                        slot_index.insert(key, results.len());
                        results.push((path.to_string(), buf));
                    }
                }
            }
            offset += size;
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_files_matching_prefers_higher_cat_within_same_root_and_keeps_dlc_copies() {
        let dir = std::env::temp_dir().join(format!("foundations_cat_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dlc_dir = dir.join("extensions/dlc_test");
        std::fs::create_dir_all(&dlc_dir).unwrap();

        let v1 = b"old-zones-v1";
        let v2 = b"patched-zones-v2";
        let dlc = b"dlc-zones-diff";

        std::fs::write(
            dir.join("01.cat"),
            format!("maps/xu_ep2_universe/zones.xml {} 0 0\n", v1.len()),
        )
        .unwrap();
        std::fs::write(dir.join("01.dat"), v1).unwrap();

        std::fs::write(
            dir.join("02.cat"),
            format!("maps/xu_ep2_universe/zones.xml {} 0 0\n", v2.len()),
        )
        .unwrap();
        std::fs::write(dir.join("02.dat"), v2).unwrap();

        std::fs::write(
            dlc_dir.join("ext_01.cat"),
            format!("maps/xu_ep2_universe/zones.xml {} 0 0\n", dlc.len()),
        )
        .unwrap();
        std::fs::write(dlc_dir.join("ext_01.dat"), dlc).unwrap();

        let matched = list_files_matching(&dir, "maps/xu_ep2_universe/", ".xml");
        assert_eq!(matched.len(), 2, "base patched + 1 DLC copy");
        assert_eq!(matched[0].1, v2, "02.cat must override 01.cat");
        assert_eq!(matched[1].1, dlc, "DLC copy must be preserved");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
