//! Stage 2: byte scanner.
//!
//! Walks the chunked save buffer with `memchr`. Detects `<info>`, `<game …>`,
//! `<player …>`, `<component class="sector" …>`, `<component …>`, and
//! `</component>` patterns. Produces:
//! - `SnapshotMeta` (from <info>)
//! - `FactionOverrides` (per-sector owner string)
//! - `Vec<SectorChunk>` (byte ranges of each top-level sector subtree)
//!
//! Does NOT touch ship/station entities — that happens in Stage 3.

use std::sync::mpsc::Receiver;

use map_domain::world::{SavePatch, SnapshotMeta};
use memchr::memchr;
use memchr::memmem;

use super::types::{FactionOverrides, SectorChunk};

/// Bounded fallback window when `</info>` is missing so malformed files never
/// scan hundreds of megabytes looking for `<game>`/`<player>`/`<patches>`.
const INFO_FALLBACK_WINDOW: usize = 256 * 1024;

/// Find an attribute value inside a single XML start/empty tag's bytes.
/// Returns the raw byte slice (without quotes) with zero heap allocation.
///
/// Requires ASCII whitespace immediately before `name` and walks attribute
/// tokens quote-aware so `owner` never matches `trueowner`/`originalowner`,
/// `macro` never matches `basemacro`, and attribute values containing
/// `owner="fake"` are safely skipped.
pub(crate) fn find_attr<'a>(tag: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    if tag.is_empty() || name.is_empty() {
        return None;
    }
    let mut i = 0;
    if tag[i] == b'<' {
        i += 1;
        while i < tag.len() && !tag[i].is_ascii_whitespace() && tag[i] != b'>' && tag[i] != b'/' {
            i += 1;
        }
    }
    while i < tag.len() {
        let ws_start = i;
        while i < tag.len() && tag[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= tag.len() || tag[i] == b'>' || tag[i] == b'/' {
            return None;
        }
        if i == ws_start {
            // Unexpected character without leading whitespace; advance past it.
            i += 1;
            continue;
        }
        let attr_start = i;
        while i < tag.len()
            && !tag[i].is_ascii_whitespace()
            && tag[i] != b'='
            && tag[i] != b'>'
            && tag[i] != b'/'
        {
            i += 1;
        }
        let attr_name = &tag[attr_start..i];
        while i < tag.len() && tag[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= tag.len() || tag[i] != b'=' {
            continue;
        }
        i += 1; // '='
        while i < tag.len() && tag[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= tag.len() {
            return None;
        }
        let quote = tag[i];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        i += 1;
        let val_start = i;
        let rel_end = memchr(quote, &tag[val_start..])?;
        let val_end = val_start + rel_end;
        if attr_name == name {
            return Some(&tag[val_start..val_end]);
        }
        i = val_end + 1;
    }
    None
}

/// Find the byte index of the closing `>` of an XML tag starting at `start`
/// (`bytes[start] == b'<'`), skipping any `>` inside `"..."` or `'...'`.
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => match b {
                b'"' | b'\'' => quote = Some(b),
                b'>' => return Some(i),
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// Find the next `<name` open tag starting at or after `from`, verifying the
/// byte immediately following `prefix` (`b"<name"`) is ASCII whitespace, `>`,
/// or `/` so `<component` never matches `<components>`.
fn find_next_open_tag(
    finder: &memmem::Finder<'_>,
    bytes: &[u8],
    prefix_len: usize,
    mut from: usize,
) -> Option<usize> {
    while from < bytes.len() {
        let rel = finder.find(&bytes[from..])?;
        let idx = from + rel;
        let after = idx + prefix_len;
        if let Some(&next_b) = bytes.get(after)
            && (next_b.is_ascii_whitespace() || next_b == b'>' || next_b == b'/')
        {
            return Some(idx);
        }
        from = after;
    }
    None
}

/// What Stage 2 produces.
pub struct ScanOutput {
    pub meta: SnapshotMeta,
    pub overrides: FactionOverrides,
    pub chunks: Vec<SectorChunk>,
    pub bytes: Vec<u8>,
}

/// Drain `rx` and scan all bytes. Caller passes the source path + mtime so
/// `SnapshotMeta` can be filled out completely.
pub fn run_scan(
    rx: Receiver<Vec<u8>>,
    path: std::path::PathBuf,
    mtime: std::time::SystemTime,
) -> std::io::Result<ScanOutput> {
    let mut bytes: Vec<u8> = Vec::with_capacity(128 * 1024 * 1024);
    while let Ok(chunk) = rx.recv() {
        bytes.extend_from_slice(&chunk);
    }

    let mut meta = SnapshotMeta {
        path,
        mtime,
        game_time_seconds: 0.0,
        player_money: 0,
        player_location_name: String::new(),
        game_version: String::new(),
        patches: Vec::new(),
        is_modified: false,
        galaxy_macro: None,
    };
    scan_info(&bytes, &mut meta);

    let (overrides, chunks, galaxy_macro) = scan_sectors(&bytes);
    meta.galaxy_macro = galaxy_macro;

    Ok(ScanOutput {
        meta,
        overrides,
        chunks,
        bytes,
    })
}

/// Scan only the `<info>` region for `<game>`, `<player>`, and `<patches>`.
fn scan_info(bytes: &[u8], meta: &mut SnapshotMeta) {
    let info_end =
        memmem::find(bytes, b"</info>").unwrap_or_else(|| bytes.len().min(INFO_FALLBACK_WINDOW));
    let region = &bytes[..info_end];

    if let Some(tag) = find_tag(region, b"<game") {
        let ver = find_attr(tag, b"version")
            .map(unescape_xml_bytes)
            .unwrap_or_default();
        let build = find_attr(tag, b"build")
            .map(unescape_xml_bytes)
            .unwrap_or_default();
        meta.game_version = match (ver.is_empty(), build.is_empty()) {
            (false, false) => format!("{}.{}", ver, build),
            (false, true) => ver,
            (true, false) => build,
            _ => String::new(),
        };
        if let Some(t) = find_attr(tag, b"time").and_then(parse_f64) {
            meta.game_time_seconds = t;
        }
        if let Some(m) = find_attr(tag, b"modified") {
            meta.is_modified = m == b"1" || m.eq_ignore_ascii_case(b"true");
        }
    }
    if let Some(tag) = find_tag(region, b"<player") {
        if let Some(m) = find_attr(tag, b"money").and_then(parse_u64) {
            meta.player_money = m;
        }
        if let Some(loc) = find_attr(tag, b"location").map(unescape_xml_bytes) {
            meta.player_location_name = loc;
        }
    }
    // Parse `<patches><patch extension="..." version="..." name="..."/>`
    if let Some(patches_open) = find_next_open_tag(
        &memmem::Finder::new(b"<patches"),
        region,
        b"<patches".len(),
        0,
    ) {
        let patches_body_start = find_tag_end(region, patches_open)
            .map(|i| i + 1)
            .unwrap_or(region.len());
        let patches_end = memmem::find(&region[patches_body_start..], b"</patches>")
            .map(|i| patches_body_start + i)
            .unwrap_or(region.len());
        let patches_slice = &region[patches_body_start..patches_end];

        let patch_finder = memmem::Finder::new(b"<patch");
        let mut p = 0;
        while let Some(idx) = find_next_open_tag(&patch_finder, patches_slice, b"<patch".len(), p) {
            let Some(close_gt) = find_tag_end(patches_slice, idx) else {
                break;
            };
            let tag = &patches_slice[idx..=close_gt];
            if let Some(ext) = find_attr(tag, b"extension").map(unescape_xml_bytes)
                && !ext.is_empty()
            {
                let version = find_attr(tag, b"version")
                    .map(unescape_xml_bytes)
                    .unwrap_or_default();
                let name = find_attr(tag, b"name")
                    .map(unescape_xml_bytes)
                    .unwrap_or_default();
                meta.patches.push(SavePatch {
                    extension_id: ext,
                    version,
                    name,
                });
            }
            p = close_gt + 1;
        }
    }
}

/// Walk the buffer in strict O(N) time collecting sector chunks, faction
/// overrides, and the active galaxy macro.
///
/// Strategy: scan all `<component` opens (followed by whitespace, `>`, or `/`)
/// and `</component>` closes, caching the unconsumed match offset across loop
/// iterations. Uses a quote-aware tag-end scanner so `>` inside attribute values
/// never corrupts `self_closing` or sector nesting depth.
fn scan_sectors(bytes: &[u8]) -> (FactionOverrides, Vec<SectorChunk>, Option<String>) {
    let mut overrides = FactionOverrides::new();
    let mut chunks: Vec<SectorChunk> = Vec::new();
    let mut galaxy_macro: Option<String> = None;

    // State for the currently-open sector (None == not inside any sector).
    let mut sector_start: Option<usize> = None;
    let mut sector_macro: Option<String> = None;
    // Depth within the currently-tracked sector. Only meaningful when
    // sector_start.is_some().
    let mut depth: u32 = 0;

    let open_needle: &[u8] = b"<component";
    let close_needle: &[u8] = b"</component>";
    let open_finder = memmem::Finder::new(open_needle);
    let close_finder = memmem::Finder::new(close_needle);

    let mut pos = 0;
    let mut next_open = find_next_open_tag(&open_finder, bytes, open_needle.len(), 0);
    let mut next_close = close_finder.find(bytes);

    while pos < bytes.len() {
        // Refresh any cached offset that fell behind `pos` (for instance when
        // `tag_end` skipped over a quoted attribute containing `<component` or
        // `</component>`).
        if let Some(o) = next_open
            && o < pos
        {
            next_open = find_next_open_tag(&open_finder, bytes, open_needle.len(), pos);
        }
        if let Some(c) = next_close
            && c < pos
        {
            next_close = close_finder.find(&bytes[pos..]).map(|i| i + pos);
        }

        // Pick the earlier of the two events.
        let (event_pos, is_open) = match (next_open, next_close) {
            (None, None) => break,
            (Some(o), Some(c)) => {
                if o < c {
                    (o, true)
                } else {
                    (c, false)
                }
            }
            (Some(o), None) => (o, true),
            (None, Some(c)) => (c, false),
        };

        if is_open {
            // Read the full tag quote-aware so `>` inside `"..."` or `'...'`
            // never splits the tag early.
            let close_gt = match find_tag_end(bytes, event_pos) {
                Some(i) => i,
                None => break,
            };
            let tag_end = close_gt + 1;
            let tag = &bytes[event_pos..tag_end];
            // Self-closing `<component .../>`: emits no `</component>`, so it
            // contributes zero net depth change.
            let self_closing = tag.len() >= 2 && tag[tag.len() - 2] == b'/';

            if sector_start.is_none() {
                if let Some(class) = find_attr(tag, b"class") {
                    if class.eq_ignore_ascii_case(b"galaxy") && galaxy_macro.is_none() {
                        if let Some(mac) = find_attr(tag, b"macro") {
                            let mac_lower = unescape_xml_bytes(mac).to_lowercase();
                            if !mac_lower.is_empty() {
                                galaxy_macro = Some(mac_lower);
                            }
                        }
                    } else if class.eq_ignore_ascii_case(b"sector") {
                        let mac = find_attr(tag, b"macro")
                            .map(unescape_xml_bytes)
                            .unwrap_or_default();
                        let macro_lower = mac.to_lowercase();
                        if let Some(owner) = find_attr(tag, b"owner").map(unescape_xml_bytes) {
                            let owner_lower = owner.to_lowercase();
                            if !owner_lower.is_empty() && !macro_lower.is_empty() {
                                overrides.insert(macro_lower.clone(), owner_lower);
                            }
                        }
                        if !self_closing {
                            sector_start = Some(event_pos);
                            sector_macro = Some(macro_lower);
                            depth = 1;
                        }
                    }
                }
            } else if !self_closing {
                // Already inside a sector — just count nesting depth.
                depth += 1;
            }
            pos = tag_end;
            next_open = find_next_open_tag(&open_finder, bytes, open_needle.len(), pos);
        } else {
            // Close.
            pos = event_pos + close_needle.len();
            next_close = close_finder.find(&bytes[pos..]).map(|i| i + pos);
            if sector_start.is_some() {
                depth -= 1;
                if depth == 0
                    && let (Some(start), Some(mac)) = (sector_start.take(), sector_macro.take())
                {
                    chunks.push(SectorChunk {
                        sector_macro: mac,
                        byte_range: start..pos,
                    });
                }
            }
        }
    }

    if let (Some(start), Some(mac)) = (sector_start, sector_macro) {
        eprintln!(
            "[parse] warning: unclosed sector '{}' starting at byte offset {} (depth={})",
            mac, start, depth
        );
    }

    (overrides, chunks, galaxy_macro)
}

fn find_tag<'a>(haystack: &'a [u8], needle: &[u8]) -> Option<&'a [u8]> {
    let finder = memmem::Finder::new(needle);
    let start = find_next_open_tag(&finder, haystack, needle.len(), 0)?;
    let close = find_tag_end(haystack, start)?;
    Some(&haystack[start..=close])
}

fn unescape_xml_bytes(b: &[u8]) -> String {
    let raw = String::from_utf8_lossy(b);
    match quick_xml::escape::unescape(&raw) {
        Ok(cow) => cow.into_owned(),
        Err(_) => raw.into_owned(),
    }
}

fn parse_f64(b: &[u8]) -> Option<f64> {
    std::str::from_utf8(b).ok()?.parse().ok()
}

fn parse_u64(b: &[u8]) -> Option<u64> {
    std::str::from_utf8(b).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_attr_extracts_simple_value() {
        let tag = b"<component class=\"sector\" macro=\"foo_macro\" owner=\"argon\">";
        assert_eq!(find_attr(tag, b"class"), Some(b"sector".as_ref()));
        assert_eq!(find_attr(tag, b"macro"), Some(b"foo_macro".as_ref()));
        assert_eq!(find_attr(tag, b"owner"), Some(b"argon".as_ref()));
        assert_eq!(find_attr(tag, b"missing"), None);
    }

    #[test]
    fn scan_extracts_meta_overrides_and_one_chunk() {
        let payload: &[u8] = br#"<?xml version="1.0"?>
<savegame>
  <info>
    <game version="800" build="1" time="100.0"/>
    <player money="42" location="{20004,1}"/>
  </info>
  <universe>
    <component class="galaxy" macro="g">
      <component class="cluster" macro="c">
        <component class="sector" macro="SectorAMacro" owner="argon">
          <component class="ship_s" macro="ship_arg_s" id="[0x10]">
            <offset><position x="1" y="2" z="3"/></offset>
          </component>
        </component>
      </component>
    </component>
  </universe>
</savegame>"#;

        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        tx.send(payload.to_vec()).unwrap();
        drop(tx);

        let out = run_scan(
            rx,
            std::path::PathBuf::from("/tmp/test_save.xml.gz"),
            std::time::UNIX_EPOCH,
        )
        .expect("scan ok");

        assert_eq!(out.meta.player_money, 42);
        assert_eq!(out.meta.game_version, "800.1");
        assert!((out.meta.game_time_seconds - 100.0).abs() < 1e-3);
        assert_eq!(out.meta.player_location_name, "{20004,1}");

        assert_eq!(
            out.overrides.get("sectoramacro").map(String::as_str),
            Some("argon")
        );
        assert_eq!(out.chunks.len(), 1);

        let chunk = &out.chunks[0];
        assert_eq!(chunk.sector_macro, "sectoramacro");
        let slice = &out.bytes[chunk.byte_range.clone()];
        assert!(slice.starts_with(b"<component class=\"sector\""));
        assert!(slice.ends_with(b"</component>"));
    }

    #[test]
    fn scan_finds_multiple_sectors_skips_non_sector_components() {
        let payload: &[u8] = br#"
<savegame>
  <info></info>
  <universe>
    <component class="cluster" macro="c1">
      <component class="sector" macro="MacroA" owner="argon">
        <component class="zone">
          <component class="ship_s" id="[0x1]"><offset><position x="1" y="0" z="0"/></offset></component>
        </component>
      </component>
      <component class="sector" macro="MacroB" owner="teladi">
        <component class="ship_m" id="[0x2]"><offset><position x="2" y="0" z="0"/></offset></component>
      </component>
    </component>
  </universe>
</savegame>"#;

        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        tx.send(payload.to_vec()).unwrap();
        drop(tx);

        let out = run_scan(rx, "/tmp/x.xml.gz".into(), std::time::UNIX_EPOCH).unwrap();
        assert_eq!(out.chunks.len(), 2);
        assert_eq!(out.chunks[0].sector_macro, "macroa");
        assert_eq!(out.chunks[1].sector_macro, "macrob");
        assert_eq!(out.overrides.len(), 2);
    }

    #[test]
    fn scan_handles_input_split_into_many_small_chunks() {
        let payload: &[u8] = br#"
<savegame><info></info><universe>
  <component class="sector" macro="SectorMacro" owner="argon"><component class="ship_l" id="[0x9]"><offset><position x="1" y="0" z="0"/></offset></component></component>
</universe></savegame>"#;

        // Split into 17-byte chunks.
        let (tx, rx) = std::sync::mpsc::sync_channel(payload.len() / 17 + 2);
        for slice in payload.chunks(17) {
            tx.send(slice.to_vec()).unwrap();
        }
        drop(tx);

        let out = run_scan(rx, "/tmp/x".into(), std::time::UNIX_EPOCH).unwrap();
        assert_eq!(out.chunks.len(), 1);
        assert_eq!(out.chunks[0].sector_macro, "sectormacro");
        assert_eq!(
            out.overrides.get("sectormacro").map(String::as_str),
            Some("argon")
        );
    }

    #[test]
    fn find_attr_respects_boundaries_and_skips_quoted_values() {
        let tag = br#"<component class="sector" trueowner="xenon" originalowner="khaak" owner="argon" basemacro="wrong_macro" macro="real_macro" name="foo owner='fake'">"#;
        assert_eq!(find_attr(tag, b"owner"), Some(b"argon".as_ref()));
        assert_eq!(find_attr(tag, b"trueowner"), Some(b"xenon".as_ref()));
        assert_eq!(find_attr(tag, b"macro"), Some(b"real_macro".as_ref()));
        assert_eq!(find_attr(tag, b"basemacro"), Some(b"wrong_macro".as_ref()));

        // Only `trueowner=` present -> `owner` must return None.
        let tag2 = br#"<component class="sector" trueowner="xenon" subclass="other">"#;
        assert_eq!(find_attr(tag2, b"owner"), None);
        assert_eq!(find_attr(tag2, b"class"), Some(b"sector".as_ref()));

        // `owner=` inside another attribute's value must not match.
        let tag3 = br#"<component name="ship owner='pirate'" id="[0x1]">"#;
        assert_eq!(find_attr(tag3, b"owner"), None);
    }

    #[test]
    fn scan_parses_patches_modified_galaxy_macro_and_unescapes_entities() {
        let payload: &[u8] = br#"<?xml version="1.0"?>
<savegame>
  <info>
    <game version="800" build="580735" time="4567890.125" modified="1"/>
    <player money="999" location="Hatikvah&apos;s Choice &amp; More"/>
    <patches>
      <patch version="700"/>
      <patch extension="ego_dlc_split" version="750" name="Split Vendetta"/>
      <patch extension="ws_swi" version="0.85" name="Star Wars &amp; Interworlds &quot;SWI&quot;"/>
    </patches>
  </info>
  <universe>
    <component class="galaxy" macro="SWI_Galaxy_Macro">
      <component class="sector" macro="SWI_Sector_01" owner="Empire"/>
    </component>
  </universe>
</savegame>"#;

        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        tx.send(payload.to_vec()).unwrap();
        drop(tx);

        let out = run_scan(rx, "/tmp/swi.xml.gz".into(), std::time::UNIX_EPOCH).unwrap();
        assert!(out.meta.is_modified);
        assert!((out.meta.game_time_seconds - 4_567_890.125).abs() < 1e-6);
        assert_eq!(out.meta.player_location_name, "Hatikvah's Choice & More");
        assert_eq!(out.meta.galaxy_macro.as_deref(), Some("swi_galaxy_macro"));
        assert_eq!(out.meta.patches.len(), 2);
        assert_eq!(out.meta.patches[0].extension_id, "ego_dlc_split");
        assert_eq!(out.meta.patches[0].version, "750");
        assert_eq!(out.meta.patches[0].name, "Split Vendetta");
        assert_eq!(out.meta.patches[1].extension_id, "ws_swi");
        assert_eq!(out.meta.patches[1].name, "Star Wars & Interworlds \"SWI\"");
        // Self-closing sector still records lowercased owner override!
        assert_eq!(
            out.overrides.get("swi_sector_01").map(String::as_str),
            Some("empire")
        );
        assert!(out.chunks.is_empty());
    }

    #[test]
    fn scan_handles_gt_inside_quoted_attrs_on_self_closing_tags_and_multiline_tags() {
        let payload: &[u8] = br#"<savegame>
  <info><game version="800"/></info>
  <universe>
    <component class="galaxy" macro="xu_ep2_universe_macro">
      <component
        class="sector"
        macro="SectorOne"
        trueowner="xenon"
        owner="Argon">
        <component class="ship_s" name="Trader -> HQ" id="[0x1]"/>
        <component class="ship_m" name="A /> B </component>" id="[0x2]">
          <offset><position x="1000" y="0" z="0"/></offset>
        </component>
      </component>
      <component class="sector" macro="SectorTwo" owner="Teladi">
        <component class="ship_s" id="[0x3]"><offset><position x="0" y="0" z="0"/></offset></component>
      </component>
    </component>
  </universe>
</savegame>"#;

        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        tx.send(payload.to_vec()).unwrap();
        drop(tx);

        let out = run_scan(rx, "/tmp/gt.xml".into(), std::time::UNIX_EPOCH).unwrap();
        assert_eq!(out.chunks.len(), 2, "second sector must not be lost");
        assert_eq!(out.chunks[0].sector_macro, "sectorone");
        assert_eq!(out.chunks[1].sector_macro, "sectortwo");
        assert_eq!(
            out.overrides.get("sectorone").map(String::as_str),
            Some("argon")
        );
        assert_eq!(
            out.overrides.get("sectortwo").map(String::as_str),
            Some("teladi")
        );
    }
}
