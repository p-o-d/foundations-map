//! Shared helper for resolving X4 translation refs into human display names.
//!
//! `x4_display_name` applies X4's display conventions uniformly:
//!   - X4 color escape sequences (`\x1bR`, `\033G`, `#RRGGBB#`, `#AARRGGBB#`)
//!     are stripped cleanly.
//!   - Text that is solely `(NAME)` preserves `NAME`.
//!   - Text starting with `(HINT)body…` prefers the substituted `body` (so
//!     localized refs win over English hints), falling back to `HINT` if `body`
//!     contains unresolved `{p,t}` refs or resolves to empty.
//!   - `{p,t}` refs are substituted recursively; an unclosed `{` before a valid
//!     `{p,t}` does not swallow the valid ref.
//!   - Inline and multiple trailing unescaped `(...)` translator comments are
//!     stripped, while `\(` and `\)` are unescaped to literal parentheses at the
//!     top level.

use std::collections::HashMap;

const MAX_RECURSION_DEPTH: u32 = 6;

/// Resolve an X4 translation entry into a clean human display name.
/// `translations` maps `(page_id, text_id)` → raw entry text.
pub fn x4_display_name(text: &str, translations: &HashMap<(u32, u32), String>) -> String {
    let raw = x4_display_name_inner(text, translations, 0);
    unescape_parens(raw.trim())
}

fn x4_display_name_inner(
    text: &str,
    translations: &HashMap<(u32, u32), String>,
    depth: u32,
) -> String {
    let no_color = strip_color_codes(text);
    let trimmed = no_color.trim();

    if let Some(rest) = trimmed.strip_prefix('(')
        && let Some(close) = find_matching_unescaped_close_paren(rest)
    {
        let inner = rest[..close].trim();
        let after = rest[close + 1..].trim();
        if after.is_empty() {
            // Pure `(NAME)` — the parenthetical itself is the display.
            return inner.to_string();
        }
        // `(HINT)body…` — the leading paren is the translator's hint for what
        // `body` resolves to. Prefer the substituted body so localized refs win,
        // but fall back to the readable hint when `body` leaves unresolved
        // `{p,t}` refs or strips to empty.
        let substituted = if depth >= MAX_RECURSION_DEPTH {
            after.to_string()
        } else {
            substitute_refs(after, translations, depth)
        };
        let stripped = strip_unescaped_parens(&substituted);
        if (stripped.is_empty() || has_unresolved_ref(&stripped)) && !inner.is_empty() {
            return inner.to_string();
        }
        return stripped;
    }

    let substituted = if depth >= MAX_RECURSION_DEPTH {
        trimmed.to_string()
    } else {
        substitute_refs(trimmed, translations, depth)
    };

    strip_unescaped_parens(&substituted)
}

/// Strip X4 color escape codes:
/// - Raw ESC sequences: `\x1b#AARRGGBB#`, `\x1b#RRGGBB#`, `\x1bR`..`\x1bX`
/// - Literal octal ESC sequences from XML text: `\033#AARRGGBB#`, `\033#RRGGBB#`, `\033R`..`\033X`
/// - Standalone hex color tags: `#RRGGBB#` (6 hex digits) and `#AARRGGBB#` (8 hex digits)
fn strip_color_codes(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;

    while i < bytes.len() {
        // Raw ESC byte (`0x1B`).
        if bytes[i] == 0x1B {
            i += 1;
            if let Some(hex_len) = match_hex_color_tag(&bytes[i..]) {
                i += hex_len;
            } else if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            continue;
        }

        // Literal `\033` sequence followed by hex tag or ASCII letter.
        if bytes[i..].starts_with(b"\\033") {
            let after = i + 4;
            if let Some(hex_len) = match_hex_color_tag(&bytes[after..]) {
                i = after + hex_len;
                continue;
            }
            if after < bytes.len() && bytes[after].is_ascii_alphabetic() {
                i = after + 1;
                continue;
            }
        }

        // Standalone `#RRGGBB#` or `#AARRGGBB#`.
        if bytes[i] == b'#'
            && let Some(hex_len) = match_hex_color_tag(&bytes[i..])
        {
            i += hex_len;
            continue;
        }

        // Copy full UTF-8 character.
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Match `#RRGGBB#` (len 8) or `#AARRGGBB#` (len 10) at the start of `bytes`.
fn match_hex_color_tag(bytes: &[u8]) -> Option<usize> {
    if bytes.first() != Some(&b'#') {
        return None;
    }
    for hex_digits in [8usize, 6usize] {
        let total = 1 + hex_digits + 1;
        if bytes.len() >= total
            && bytes[1 + hex_digits] == b'#'
            && bytes[1..1 + hex_digits]
                .iter()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Some(total);
        }
    }
    None
}

/// Parse `inner` as a strict `page,id` pair (no nested braces).
fn parse_ref_inner(inner: &str) -> Option<(u32, u32)> {
    if inner.contains('{') || inner.contains('}') {
        return None;
    }
    let (a, b) = inner.split_once(',')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// Returns `true` if `s` still contains an unresolved `{page,id}` reference.
fn has_unresolved_ref(s: &str) -> bool {
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        let after_open = &rest[open + 1..];
        let Some(close_rel) = after_open.find('}') else {
            return false;
        };
        let inner = &after_open[..close_rel];
        if parse_ref_inner(inner).is_some() {
            return true;
        }
        rest = after_open;
    }
    false
}

/// Substitute each `{page,id}` substring with the recursive display of the
/// referenced entry. Unknown refs and malformed brace groups stay verbatim;
/// an unclosed `{` before a valid `{p,t}` advances past only the first `{`.
fn substitute_refs(s: &str, translations: &HashMap<(u32, u32), String>, depth: u32) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        match rest.find('{') {
            None => {
                out.push_str(rest);
                break;
            }
            Some(open) => {
                out.push_str(&rest[..open]);
                let after_open = &rest[open + 1..];
                match after_open.find('}') {
                    None => {
                        out.push('{');
                        rest = after_open;
                    }
                    Some(close_rel) => {
                        let inner = &after_open[..close_rel];
                        if let Some((p, t)) = parse_ref_inner(inner) {
                            match translations.get(&(p, t)) {
                                Some(referenced) => {
                                    let resolved =
                                        x4_display_name_inner(referenced, translations, depth + 1);
                                    out.push_str(&resolved);
                                }
                                None => {
                                    out.push('{');
                                    out.push_str(inner);
                                    out.push('}');
                                }
                            }
                            rest = &after_open[close_rel + 1..];
                        } else {
                            // Not a valid `{p,t}` (e.g. unclosed `{` before a valid
                            // `{p,t}` or `{not,a,ref}`): advance past ONLY the first `{`.
                            out.push('{');
                            rest = after_open;
                        }
                    }
                }
            }
        }
    }
    out
}

/// Returns `true` if the byte at `idx` in `bytes` is preceded by an odd number
/// of backslashes.
fn is_escaped(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut j = idx;
    while j > 0 && bytes[j - 1] == b'\\' {
        backslashes += 1;
        j -= 1;
    }
    backslashes % 2 == 1
}

/// Given the slice immediately after an opening unescaped `(`, find the byte
/// offset of its matching balanced unescaped `)`.
fn find_matching_unescaped_close_paren(rest: &str) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut depth: i32 = 1;
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'(' && b != b')' {
            continue;
        }
        if is_escaped(bytes, i) {
            continue;
        }
        if b == b'(' {
            depth += 1;
        } else {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Strip ALL balanced unescaped `(...)` translator comment groups from `s`
/// (both inline and multiple trailing groups), preserving escaped `\(` / `\)`
/// and unbalanced `(`.
fn strip_unescaped_parens(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'('
            && !is_escaped(bytes, i)
            && let Some(close_rel) = find_matching_unescaped_close_paren(&s[i + 1..])
        {
            let after_close = i + 1 + close_rel + 1;
            // Avoid double spaces when an inline `(comment)` sat between two spaces.
            if out.ends_with(' ') && bytes.get(after_close) == Some(&b' ') {
                i = after_close + 1;
            } else {
                i = after_close;
            }
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out.trim().to_string()
}

/// Unescape `\(` → `(` and `\)` → `)`. Other backslash sequences pass through
/// verbatim (the backslash is preserved).
fn unescape_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some(&'(') | Some(&')') => {
                    out.push(chars.next().unwrap());
                }
                _ => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ship_translations() -> HashMap<(u32, u32), String> {
        let mut m = HashMap::new();
        // Plain class name.
        m.insert((20101, 10101), "Discoverer".into());
        // Ship with trailing description.
        m.insert((20101, 122701), "Wayfinder(ALI Expedition ship)".into());
        // Variant with leading paren.
        m.insert((20101, 30801), "Helios".into());
        m.insert((20111, 5462), "E".into());
        m.insert(
            (20101, 30804),
            "(Helios E){20101,30801} {20111,5462}".into(),
        );
        // Variant with escaped parens.
        m.insert((20101, 10801), "Drill".into());
        m.insert((20111, 3101), "\\(Mineral\\)".into());
        m.insert((20111, 1101), "Vanguard".into());
        m
    }

    fn sector_translations() -> HashMap<(u32, u32), String> {
        let mut m = HashMap::new();
        // Cluster name source (page 20005).
        m.insert((20005, 6002), "Большая биржа".into());
        m.insert((20005, 6055), "Пустошь возможностей".into());
        // Numeral page.
        m.insert((20402, 1), "I(speak as 1)".into());
        // Cluster page entry with composite ref + paren hint.
        m.insert((20003, 10001), "{20005,6002}(Большая биржа)".into());
        // Sector page entries with cluster ref + numeral ref + paren hint.
        m.insert(
            (20004, 10011),
            "{20003,10001} {20402,1}(Большая Биржа I)".into(),
        );
        // Cluster page entry that ONLY uses ref substitution (paren is translator-only).
        m.insert((20003, 7250001), "{20005,6055}(Void of Opportunity)".into());
        m
    }

    #[test]
    fn plain_text_returned_as_is() {
        let t = ship_translations();
        assert_eq!(x4_display_name("Discoverer", &t), "Discoverer");
    }

    #[test]
    fn empty_returns_empty() {
        let t = HashMap::new();
        assert_eq!(x4_display_name("", &t), "");
    }

    #[test]
    fn leading_paren_returns_paren_contents() {
        let t = ship_translations();
        assert_eq!(
            x4_display_name("(Helios E){20101,30801} {20111,5462}", &t),
            "Helios E"
        );
    }

    #[test]
    fn leading_paren_with_escaped_inner_parens_unescaped() {
        let t = ship_translations();
        assert_eq!(
            x4_display_name(
                "(Drill \\(Mineral\\) Vanguard){20101,10801} {20111,3101} {20111,1101}",
                &t
            ),
            "Drill (Mineral) Vanguard"
        );
    }

    #[test]
    fn trailing_paren_is_treated_as_description() {
        let t = ship_translations();
        assert_eq!(
            x4_display_name("Wayfinder(ALI Expedition ship)", &t),
            "Wayfinder"
        );
    }

    #[test]
    fn trailing_paren_with_escaped_parens_in_name_unescaped() {
        let t = HashMap::new();
        assert_eq!(
            x4_display_name("Drill \\(Mineral\\) Mk1(description)", &t),
            "Drill (Mineral) Mk1"
        );
    }

    #[test]
    fn ref_substitution_resolves_sub_refs_recursively() {
        let t = ship_translations();
        assert_eq!(x4_display_name("{20101,30804}", &t), "Helios E");
    }

    #[test]
    fn refs_substituted_then_trailing_paren_stripped() {
        let t = sector_translations();
        assert_eq!(
            x4_display_name("{20005,6055}(Void of Opportunity)", &t),
            "Пустошь возможностей"
        );
    }

    #[test]
    fn composite_sector_entry_resolves_via_recursive_substitution() {
        let t = sector_translations();
        assert_eq!(
            x4_display_name("{20003,10001} {20402,1}(Большая Биржа I)", &t),
            "Большая биржа I"
        );
    }

    #[test]
    fn cluster_entry_via_ref_extracts_correctly() {
        let t = sector_translations();
        assert_eq!(x4_display_name("{20003,10001}", &t), "Большая биржа");
    }

    #[test]
    fn unknown_ref_left_intact_inside_result() {
        let mut t = HashMap::new();
        t.insert((20101, 1), "Foo".into());
        assert_eq!(x4_display_name("{20101,1} {99999,1}", &t), "Foo {99999,1}");
    }

    #[test]
    fn self_referential_loop_terminates() {
        let mut t = HashMap::new();
        t.insert((1, 1), "{1,1}".into());
        let result = x4_display_name("{1,1}", &t);
        assert!(result.len() < 10_000);
    }

    #[test]
    fn malformed_brace_passes_through() {
        let t = HashMap::new();
        assert_eq!(x4_display_name("{not,a,ref}", &t), "{not,a,ref}");
        assert_eq!(x4_display_name("{", &t), "{");
    }

    #[test]
    fn leading_paren_hint_ignored_when_refs_follow() {
        let mut t = HashMap::new();
        t.insert((20202, 301), "Сплит".into());
        t.insert((20104, 11501), "Производство медикаментов".into());
        t.insert(
            (20104, 15001),
            "(Split Medical Supply Production){20202,301} {20104,11501}".into(),
        );
        assert_eq!(
            x4_display_name("{20104,15001}", &t),
            "Сплит Производство медикаментов"
        );
    }

    #[test]
    fn whitespace_around_comma_in_ref_tolerated() {
        let mut t = HashMap::new();
        t.insert((20101, 21603), "Buzzard".into());
        assert_eq!(x4_display_name("{20101, 21603}", &t), "Buzzard");
        assert_eq!(x4_display_name("{20101,21603}", &t), "Buzzard");
        assert_eq!(x4_display_name("{ 20101 , 21603 }", &t), "Buzzard");
    }

    #[test]
    fn unclosed_brace_before_valid_ref_does_not_swallow_ref() {
        let t = ship_translations();
        assert_eq!(
            x4_display_name("{prefix {20101,10101}", &t),
            "{prefix Discoverer"
        );
        assert_eq!(x4_display_name("{{20101,10101}", &t), "{Discoverer");
        assert_eq!(
            x4_display_name("{a {20101,10101} b}", &t),
            "{a Discoverer b}"
        );
    }

    #[test]
    fn strips_inline_and_multiple_trailing_comments_preserving_sole_name() {
        let t = HashMap::new();
        assert_eq!(x4_display_name("(Pure Name)", &t), "Pure Name");
        assert_eq!(
            x4_display_name("Wayfinder(ALI)(Expedition ship)", &t),
            "Wayfinder"
        );
        assert_eq!(
            x4_display_name("Wayfinder (note 1) (note 2)", &t),
            "Wayfinder"
        );
        assert_eq!(
            x4_display_name("Argon (faction note) Prime(sector)", &t),
            "Argon Prime"
        );
        assert_eq!(
            x4_display_name("Energy(power) Cells(ware)", &t),
            "Energy Cells"
        );
        // Unbalanced paren left intact.
        assert_eq!(x4_display_name("Ship (Mk1", &t), "Ship (Mk1");
    }

    #[test]
    fn strips_x4_color_escape_sequences() {
        let t = HashMap::new();
        assert_eq!(
            x4_display_name("\x1bRRed\x1bX \x1bGGreen\x1bX", &t),
            "Red Green"
        );
        assert_eq!(
            x4_display_name("\\033RArgon\\033X \\033YPrime\\033X", &t),
            "Argon Prime"
        );
        assert_eq!(
            x4_display_name("#FF0000#Crimson#FFFFFF# #AA112233#Fleet", &t),
            "Crimson Fleet"
        );
        assert_eq!(
            x4_display_name("\\033#FF00AA00#Emerald\\033X(comment)", &t),
            "Emerald"
        );
        // Non-hex `#` tokens stay untouched.
        assert_eq!(x4_display_name("Sector #42", &t), "Sector #42");
    }

    #[test]
    fn leading_hint_fallback_when_ref_unresolved() {
        let t = HashMap::new();
        assert_eq!(
            x4_display_name("(Readable Hint){99999,1}", &t),
            "Readable Hint"
        );
        assert_eq!(
            x4_display_name("(Drill \\(Mineral\\) Mod){99999,1} {99999,2}", &t),
            "Drill (Mineral) Mod"
        );
    }
}
