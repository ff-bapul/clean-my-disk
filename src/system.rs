//! Everything that depends on the operating system: drives, protected folders, file manager.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::process::Command;
use sysinfo::Disks;

/// The drive scanned by default.
pub fn main_drive() -> PathBuf {
    if cfg!(windows) {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        PathBuf::from(format!("{drive}\\"))
    } else {
        PathBuf::from("/")
    }
}

/// Folders of the operating system and installed programs, plus the places where other
/// drives appear. A scan never enters them, unless started inside one on purpose.
pub fn is_protected(path: &Path) -> bool {
    const MACOS: &[&str] = &[
        "/Applications", "/Library", "/System", "/Volumes", "/bin", "/cores", "/dev", "/etc",
        "/home", "/net", "/opt", "/private", "/sbin", "/usr",
    ];
    const LINUX: &[&str] = &[
        "/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/lost+found", "/media",
        "/mnt", "/nix", "/opt", "/proc", "/run", "/sbin", "/snap", "/srv", "/sys", "/tmp", "/usr",
        "/var",
    ];
    const WINDOWS: &[&str] = &[
        "$recycle.bin", "$windows.~bt", "$windows.~ws", "perflogs", "program files",
        "program files (x86)", "programdata", "recovery", "system volume information", "windows",
        "windows.old",
    ];
    if cfg!(windows) {
        // These sit directly under a drive, whatever its letter.
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        path.parent().is_some_and(|p| p.parent().is_none()) && WINDOWS.contains(&name.as_str())
    } else {
        let list = if cfg!(target_os = "macos") { MACOS } else { LINUX };
        list.iter().any(|p| path == Path::new(p))
    }
}

pub fn move_to_trash(path: &Path) -> Result<()> {
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        // The default drives Finder, which is slow and asks for Automation access.
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    Ok(ctx.delete(path)?)
}

/// Show a file in Finder, Explorer or the Linux file manager.
pub fn reveal(path: &Path) {
    let _ = if cfg!(target_os = "macos") {
        Command::new("open").arg("-R").arg(path).spawn()
    } else if cfg!(windows) {
        Command::new("explorer").arg("/select,").arg(path).spawn()
    } else {
        Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn()
    };
}

pub fn open_trash() {
    let _ = if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").unwrap_or_default();
        Command::new("open").arg(Path::new(&home).join(".Trash")).spawn()
    } else if cfg!(windows) {
        Command::new("explorer").arg("shell:RecycleBinFolder").spawn()
    } else {
        Command::new("xdg-open").arg("trash:///").spawn()
    };
}

/// A font that covers scripts missing from the built-in one, for file names.
pub fn fallback_font() -> Option<Vec<u8>> {
    [
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "C:\\Windows\\Fonts\\Nirmala.ttf",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ]
    .iter()
    .find_map(|p| std::fs::read(p).ok())
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiskUse {
    pub mount: PathBuf,
    pub used: u64,
    pub total: u64,
}

/// The current usage of the drive that holds `path`.
pub fn disk_use(disks: &Disks, path: &Path) -> Option<DiskUse> {
    disks
        .iter()
        .filter(|d| path.starts_with(d.mount_point()) && d.total_space() > 0)
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| DiskUse {
            mount: d.mount_point().into(),
            used: d.total_space().saturating_sub(d.available_space()),
            total: d.total_space(),
        })
}
