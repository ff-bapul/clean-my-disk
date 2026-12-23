//! Finding duplicates: walk -> group by size -> hash first block -> hash whole file.

use crate::progress::Progress;
use crate::system::is_protected;
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::{DirEntry, WalkDir};

/// Bytes read in the cheap first pass, which rules out most same-size files.
const HEAD_LEN: u64 = 16 * 1024;

/// How many of the biggest files are listed.
const LARGEST: usize = 500;

/// Folders whose copies belong to a program: removing one breaks a build or an app.
const SKIP_DIRS: [&str; 6] =
    ["node_modules", "target", "Library", "AppData", "__pycache__", "site-packages"];
/// A folder holding one of these is a code project, where equal files are often needed.
const PROJECT_MARKERS: [&str; 5] = [".git", "Cargo.toml", "package.json", "pyproject.toml", "go.mod"];
const SKIP_BUNDLES: [&str; 8] = [
    "app", "framework", "bundle", "photoslibrary", "musiclibrary", "tvlibrary", "imovielibrary",
    "xcodeproj",
];

#[derive(Debug, Clone)]
pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

/// Files with identical content. Always holds at least two.
#[derive(Debug, Clone)]
pub struct Group {
    pub hash: blake3::Hash,
    pub size: u64,
    pub files: Vec<FileInfo>,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub groups: Vec<Group>,
    /// The biggest files, largest first, whether or not they have duplicates.
    pub largest: Vec<FileInfo>,
    pub files_seen: usize,
    /// Paths that could not be read; they are never treated as duplicates.
    pub warnings: Vec<String>,
}

pub struct Options {
    pub min_size: u64,
    /// Also look in hidden files and the folders skipped by default.
    pub all: bool,
}

pub fn find_duplicates(roots: &[PathBuf], opts: &Options, progress: &Progress) -> Result<Scan> {
    progress.start("Looking for files", 0);
    let mut scan = Scan::default();
    let mut seen = HashSet::new();
    let mut by_size: HashMap<u64, Vec<FileInfo>> = HashMap::new();

    for root in roots {
        let root = fs::canonicalize(root)
            .with_context(|| format!("cannot open {}", root.display()))?;
        // Symlinks are not followed, so the scan stays inside the given folders.
        let walk = WalkDir::new(&root)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || !is_protected(e.path()) && (opts.all || !is_skipped(e))
            });
        for entry in walk {
            progress.check()?;
            let found = entry
                .map_err(anyhow::Error::from)
                .and_then(|e| Ok((fs::symlink_metadata(e.path())?, e)));
            let (meta, entry) = match found {
                Ok(f) => f,
                Err(e) => {
                    scan.warnings.push(e.to_string());
                    continue;
                }
            };
            if !meta.is_file() || meta.len() < opts.min_size || is_cloud_only(&meta) {
                continue;
            }
            // One inode is one file on disk: this drops hard links (removing one
            // frees nothing) and files reached twice through overlapping roots.
            if !seen.insert(file_id(&meta, entry.path())) {
                continue;
            }
            scan.files_seen += 1;
            progress.add(1);
            by_size.entry(meta.len()).or_default().push(FileInfo {
                path: entry.into_path(),
                size: meta.len(),
                modified: meta.modified()?,
            });
        }
    }

    let mut all: Vec<&FileInfo> = by_size.values().flatten().collect();
    all.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    scan.largest = all.into_iter().take(LARGEST).cloned().collect();

    let candidates: Vec<_> = by_size.into_values().filter(|v| v.len() > 1).flatten().collect();
    progress.start("Comparing file starts", candidates.iter().map(|f| f.size.min(HEAD_LEN)).sum());
    let same_head = group_by_hash(candidates, Some(HEAD_LEN), progress, &mut scan.warnings);
    let candidates: Vec<_> = same_head.into_iter().flat_map(|(_, files)| files).collect();
    progress.start("Comparing whole files", candidates.iter().map(|f| f.size).sum());
    let same_content = group_by_hash(candidates, None, progress, &mut scan.warnings);
    // A cancelled scan has skipped files, so its result would be incomplete.
    progress.check()?;
    scan.groups = same_content
        .into_iter()
        .map(|((size, hash), files)| Group { hash, size, files })
        .collect();
    // Most reclaimable space first; the path makes the order repeatable.
    scan.groups.sort_by_key(|g| {
        let wasted = g.size * (g.files.len() as u64 - 1);
        (std::cmp::Reverse(wasted), g.files.iter().map(|f| f.path.clone()).min())
    });
    Ok(scan)
}

type Key = (u64, blake3::Hash);

fn group_by_hash(
    files: Vec<FileInfo>,
    limit: Option<u64>,
    progress: &Progress,
    warnings: &mut Vec<String>,
) -> Vec<(Key, Vec<FileInfo>)> {
    let hashed: Vec<_> = files
        .into_par_iter()
        .map(|f| (hash_file(&f.path, limit, progress), f))
        .collect();
    let mut groups: HashMap<Key, Vec<FileInfo>> = HashMap::new();
    for (hash, file) in hashed {
        match hash {
            Ok(h) => groups.entry((file.size, h)).or_default().push(file),
            Err(e) => warnings.push(format!("{e:#}")),
        }
    }
    groups.into_iter().filter(|(_, v)| v.len() > 1).collect()
}

/// Hash a file, or only its first `limit` bytes, adding the bytes read to `progress`.
pub fn hash_file(path: &Path, limit: Option<u64>, progress: &Progress) -> Result<blake3::Hash> {
    let context = || format!("cannot read {}", path.display());
    progress.check()?;
    let mut file = File::open(path).with_context(context)?.take(limit.unwrap_or(u64::MAX));
    let mut buf = vec![0; if limit.is_some() { HEAD_LEN as usize } else { 1 << 20 }];
    let mut hasher = blake3::Hasher::new();
    loop {
        progress.check()?;
        let n = file.read(&mut buf).with_context(context)?;
        if n == 0 {
            return Ok(hasher.finalize());
        }
        hasher.update(&buf[..n]);
        progress.add(n as u64);
    }
}

fn is_skipped(entry: &DirEntry) -> bool {
    let name = entry.file_name().to_string_lossy();
    if name.starts_with('.') {
        return true;
    }
    entry.file_type().is_dir()
        && (SKIP_DIRS.contains(&name.as_ref())
            || name
                .rsplit_once('.')
                .is_some_and(|(_, ext)| SKIP_BUNDLES.contains(&ext.to_lowercase().as_str()))
            || PROJECT_MARKERS.iter().any(|m| entry.path().join(m).exists()))
}

#[cfg(unix)]
fn file_id(meta: &Metadata, _: &Path) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

/// Elsewhere only repeated paths are recognised, not hard links.
#[cfg(not(unix))]
fn file_id(_: &Metadata, path: &Path) -> PathBuf {
    path.to_owned()
}

/// iCloud files that are not on this disk: reading one would download it.
#[cfg(target_os = "macos")]
fn is_cloud_only(meta: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    const SF_DATALESS: u32 = 0x4000_0000;
    meta.st_flags() & SF_DATALESS != 0
}

#[cfg(not(target_os = "macos"))]
fn is_cloud_only(_: &Metadata) -> bool {
    false
}
