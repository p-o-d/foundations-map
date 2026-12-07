use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=FOUNDATIONS_MAP_VERSION");

    emit_git_rerun_hints();
    let app_version = resolve_app_version();
    println!("cargo:rustc-env=APP_VERSION={app_version}");

    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/icon.ico");
            res.set("ProductName", "Foundations Map");
            res.set("ProductVersion", &app_version);
            res.set(
                "FileDescription",
                "Foundations Map - Live 2D Galaxy Map & 3D Sector Holotable for X4: Foundations",
            );
            res.set("OriginalFilename", "foundations-map.exe");
            res.set("InternalName", "foundations-map");
            res.set("CompanyName", "Foundations Map Contributors");
            res.set(
                "LegalCopyright",
                "Copyright (c) Foundations Map Contributors (MIT License)",
            );
            res.compile().expect("failed to compile Windows resource");
        }
    }
}

/// Resolve the display app version:
/// 1. Explicit `FOUNDATIONS_MAP_VERSION` override (leading `v` stripped).
/// 2. Latest `v*` release tag + commit offset/hash via `git describe --tags --match v* --dirty`:
///    - Exact clean tag `v0.6.0` -> `0.6.0`
///    - Intermediate commit -> `0.6.0-2-g839b971` (with `-dirty` if tracked files are modified)
/// 3. Fallback when tags are unavailable: `<CARGO_PKG_VERSION>-g<short-sha>` (plus `-dirty`).
/// 4. Final fallback (no git): `CARGO_PKG_VERSION`.
fn resolve_app_version() -> String {
    if let Ok(explicit) = std::env::var("FOUNDATIONS_MAP_VERSION") {
        let trimmed = explicit.trim().trim_start_matches('v');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    if let Some(described) = run_git(&["describe", "--tags", "--match", "v*", "--dirty"]) {
        let stripped = described.trim_start_matches('v');
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }

    let pkg_version = env!("CARGO_PKG_VERSION");
    if let Some(sha) = run_git(&["rev-parse", "--short", "HEAD"]) {
        let dirty = run_git(&["status", "--porcelain", "--untracked-files=no"])
            .is_some_and(|out| !out.is_empty());
        return if dirty {
            format!("{pkg_version}-g{sha}-dirty")
        } else {
            format!("{pkg_version}-g{sha}")
        };
    }

    pkg_version.to_string()
}

fn run_git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn emit_git_rerun_hints() {
    let Some(git_dir) = run_git(&["rev-parse", "--git-dir"]).map(PathBuf::from) else {
        return;
    };
    let common_dir = run_git(&["rev-parse", "--git-common-dir"])
        .map(PathBuf::from)
        .unwrap_or_else(|| git_dir.clone());

    let head = git_dir.join("HEAD");
    emit_rerun_if_exists(&head);
    if let Ok(contents) = std::fs::read_to_string(&head)
        && let Some(symref) = contents.trim().strip_prefix("ref: ")
    {
        emit_rerun_if_exists(&common_dir.join(symref.trim()));
    }
    emit_rerun_if_exists(&common_dir.join("packed-refs"));
    emit_rerun_if_exists(&common_dir.join("refs").join("tags"));
}

fn emit_rerun_if_exists(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}
