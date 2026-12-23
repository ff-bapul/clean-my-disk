//! Choosing which copy to keep, and removing the others.

use crate::progress::Progress;
use crate::scan::{FileInfo, Group, hash_file};
use anyhow::{Result, ensure};
use clap::ValueEnum;
use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Keep {
    /// The copy modified longest ago
    Oldest,
    /// The copy modified most recently
    Newest,
    /// The copy with the shortest path
    Shortest,
}

/// Put the copy to keep first. A copy inside a `prefer` folder always wins.
pub fn order(files: &mut [FileInfo], keep: Keep, prefer: &[PathBuf]) {
    files.sort_by(|a, b| {
        let outside = |f: &FileInfo| !prefer.iter().any(|p| f.path.starts_with(p));
        let len = |f: &FileInfo| f.path.as_os_str().len();
        let by_rule = match keep {
            Keep::Oldest => a.modified.cmp(&b.modified),
            Keep::Newest => Reverse(a.modified).cmp(&Reverse(b.modified)),
            Keep::Shortest => len(a).cmp(&len(b)),
        };
        outside(a)
            .cmp(&outside(b))
            .then(by_rule)
            .then(len(a).cmp(&len(b)))
            .then_with(|| a.path.cmp(&b.path))
    });
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub removed: Vec<PathBuf>,
    pub bytes: u64,
    pub errors: Vec<String>,
}

/// Remove every file but the first of each group, using `remove`.
pub fn clean(
    groups: &[Group],
    progress: &Progress,
    remove: impl Fn(&Path) -> Result<()>,
) -> Outcome {
    // Both copies are read again before each removal.
    let work = |g: &Group| 2 * g.size;
    progress.start(
        "Checking and moving to the Trash",
        groups.iter().map(|g| work(g) * (g.files.len() as u64 - 1)).sum(),
    );
    let mut finished = 0;
    let mut out = Outcome::default();
    for group in groups {
        let kept = &group.files[0].path;
        for file in &group.files[1..] {
            // Time has passed since the scan, so check both copies again.
            let result = verify(kept, group, progress)
                .and_then(|()| verify(&file.path, group, progress))
                .and_then(|()| remove(&file.path));
            if progress.is_cancelled() && result.is_err() {
                return out;
            }
            finished += work(group);
            progress.set(finished);
            match result {
                Ok(()) => {
                    out.removed.push(file.path.clone());
                    out.bytes += group.size;
                }
                Err(e) => out.errors.push(format!("left {}: {e:#}", file.path.display())),
            }
        }
    }
    out
}

/// Remove these files themselves, whether or not another copy exists.
pub fn trash_files(
    files: &[FileInfo],
    progress: &Progress,
    remove: impl Fn(&Path) -> Result<()>,
) -> Outcome {
    let mut out = Outcome::default();
    progress.start("Moving to the Trash", files.iter().map(|f| f.size).sum());
    for file in files {
        if progress.is_cancelled() {
            break;
        }
        match unchanged(file).and_then(|()| remove(&file.path)) {
            Ok(()) => {
                out.removed.push(file.path.clone());
                out.bytes += file.size;
            }
            Err(e) => out.errors.push(format!("left {}: {e:#}", file.path.display())),
        }
        progress.add(file.size);
    }
    out
}

fn unchanged(file: &FileInfo) -> Result<()> {
    let now = fs::symlink_metadata(&file.path)?;
    ensure!(
        now.is_file() && now.len() == file.size && now.modified()? == file.modified,
        "it changed since the scan"
    );
    Ok(())
}

fn verify(path: &Path, group: &Group, progress: &Progress) -> Result<()> {
    ensure!(
        fs::symlink_metadata(path)?.is_file() && hash_file(path, None, progress)? == group.hash,
        "{} changed since the scan",
        path.display()
    );
    Ok(())
}

/// Whether `extra` is just a numbered repeat of `kept`: the same folder and the
/// same name apart from endings such as " (1)" or " copy 2".
pub fn is_plain_repeat(kept: &Path, extra: &Path) -> bool {
    let name = |p: &Path| {
        let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        (base_name(&stem).to_owned(), p.extension().map(|e| e.to_ascii_lowercase()))
    };
    kept.parent() == extra.parent() && name(kept) == name(extra)
}

fn base_name(stem: &str) -> &str {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some((base, n)) = stem.strip_suffix(')').and_then(|s| s.rsplit_once('('))
        && digits(n)
        && !base.trim_end().is_empty()
    {
        return base_name(base.trim_end());
    }
    if let Some((base, n)) = stem.rsplit_once(" copy")
        && (n.is_empty() || n.strip_prefix(' ').is_some_and(digits))
    {
        return base_name(base);
    }
    stem
}
