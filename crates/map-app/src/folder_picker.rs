//! Lightweight native OS folder picker with zero extra crate dependencies.
//!
//! Spawns the OS dialog on a background thread so the GPU/egui loop never
//! stalls while the user navigates folders:
//! - **Linux**:   `zenity` → `kdialog` → `yad`
//! - **Windows**: WinForms `FolderBrowserDialog` (modern Vista/Win11 style) via
//!   hidden `powershell.exe -STA` (`CREATE_NO_WINDOW`)
//! - **macOS**:   `osascript` `choose folder`

use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// Target directory slot requested by a Browse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderTarget {
    GameDir,
    SaveDir,
}

/// Spawn a non-blocking native OS folder picker. The returned receiver yields
/// `Some(path)` on selection or `None` if cancelled / unavailable.
pub fn spawn_pick_folder(
    title: impl Into<String>,
    initial_dir: Option<PathBuf>,
) -> mpsc::Receiver<Option<PathBuf>> {
    let title = title.into();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let picked = pick_folder_blocking(&title, initial_dir.as_deref());
        let _ = tx.send(picked);
    });
    rx
}

#[cfg(target_os = "linux")]
fn pick_folder_blocking(title: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    use std::process::Command;

    // 1. zenity (GNOME / GTK / widely installed on Arch/Ubuntu/Fedora)
    let mut zenity = Command::new("zenity");
    zenity
        .arg("--file-selection")
        .arg("--directory")
        .arg(format!("--title={title}"));
    if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        let mut s = dir.to_string_lossy().into_owned();
        if !s.ends_with('/') {
            s.push('/');
        }
        zenity.arg(format!("--filename={s}"));
    }
    if let Ok(out) = zenity.output() {
        return parse_stdout_path(&out);
    }

    // 2. kdialog (KDE Plasma)
    let mut kdialog = Command::new("kdialog");
    kdialog.arg("--getexistingdirectory");
    if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        kdialog.arg(dir);
    } else if let Some(home) = dirs::home_dir() {
        kdialog.arg(home);
    } else {
        kdialog.arg(".");
    }
    kdialog.arg("--title").arg(title);
    if let Ok(out) = kdialog.output() {
        return parse_stdout_path(&out);
    }

    // 3. yad (lightweight GTK fallback)
    let mut yad = Command::new("yad");
    yad.arg("--file")
        .arg("--directory")
        .arg(format!("--title={title}"));
    if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        let mut s = dir.to_string_lossy().into_owned();
        if !s.ends_with('/') {
            s.push('/');
        }
        yad.arg(format!("--filename={s}"));
    }
    if let Ok(out) = yad.output() {
        return parse_stdout_path(&out);
    }

    None
}

#[cfg(target_os = "windows")]
fn pick_folder_blocking(title: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let esc_title = title.replace('\'', "''");
    let init_line = initial_dir
        .filter(|d| d.is_dir())
        .map(|d| {
            let esc = d.to_string_lossy().replace('\'', "''");
            format!("$d.SelectedPath = '{esc}';")
        })
        .unwrap_or_default();

    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
         $d.Description = '{esc_title}'; \
         $d.UseDescriptionForTitle = $true; \
         $d.ShowNewFolderButton = $false; \
         {init_line} \
         if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
             [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             Write-Output $d.SelectedPath \
         }}"
    );

    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    parse_stdout_path(&out)
}

#[cfg(target_os = "macos")]
fn pick_folder_blocking(title: &str, initial_dir: Option<&Path>) -> Option<PathBuf> {
    use std::process::Command;
    let esc_title = title.replace('"', "\\\"");
    let script = if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        let esc_dir = dir.to_string_lossy().replace('"', "\\\"");
        format!(
            "POSIX path of (choose folder with prompt \"{esc_title}\" default location (POSIX file \"{esc_dir}\"))"
        )
    } else {
        format!("POSIX path of (choose folder with prompt \"{esc_title}\")")
    };
    let out = Command::new("osascript")
        .args(["-e", &script])
        .output()
        .ok()?;
    parse_stdout_path(&out)
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn pick_folder_blocking(_title: &str, _initial_dir: Option<&Path>) -> Option<PathBuf> {
    None
}

fn parse_stdout_path(out: &std::process::Output) -> Option<PathBuf> {
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}
