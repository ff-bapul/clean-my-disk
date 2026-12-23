//! Clean My Disk — find duplicate and big files, and move the chosen ones to the Trash.

mod clean;
mod gui;
mod progress;
mod scan;
mod system;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail};
use clap::Parser;
use clean::Keep;
use progress::Progress;
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Find duplicate files and move the extra copies to the Trash",
    long_about = "Find files with identical content and move the extra copies to the Trash.\n\n\
                  With no folders, a window opens. With folders, the result is printed,\n\
                  and nothing is moved unless --apply is given."
)]
struct Cli {
    /// Folders to scan; leave out to open the window
    paths: Vec<PathBuf>,
    /// Move the extra copies to the Trash (default: preview only)
    #[arg(long, requires = "paths")]
    apply: bool,
    /// Which copy to keep
    #[arg(short, long, value_enum, default_value_t = Keep::Oldest)]
    keep: Keep,
    /// Keep copies inside this folder over copies elsewhere (repeatable)
    #[arg(short, long, value_name = "DIR")]
    prefer: Vec<PathBuf>,
    /// Ignore files smaller than this many bytes
    #[arg(short, long, value_name = "BYTES", default_value_t = 1)]
    min_size: u64,
    /// Also scan hidden files, app bundles, code projects, Library and node_modules
    #[arg(long)]
    all: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.paths.is_empty() {
        return gui::run();
    }
    let prefer = cli
        .prefer
        .iter()
        .map(|p| fs::canonicalize(p).with_context(|| format!("cannot open {}", p.display())))
        .collect::<Result<Vec<_>>>()?;

    let opts = scan::Options { min_size: cli.min_size, all: cli.all };
    let mut scan = scan::find_duplicates(&cli.paths, &opts, &Progress::default())?;
    for w in &scan.warnings {
        eprintln!("warning: {w}");
    }

    let (mut extra, mut bytes) = (0, 0);
    for group in &mut scan.groups {
        clean::order(&mut group.files, cli.keep, &prefer);
        extra += group.files.len() - 1;
        bytes += group.size * (group.files.len() as u64 - 1);
        println!("{} each", human(group.size));
        for (i, file) in group.files.iter().enumerate() {
            println!("  {}  {}", if i == 0 { "keep " } else { "extra" }, file.path.display());
        }
        println!();
    }
    println!(
        "{} files scanned, {} duplicate groups, {extra} extra copies ({})",
        scan.files_seen,
        scan.groups.len(),
        human(bytes)
    );
    if extra == 0 {
        return Ok(());
    }
    if !cli.apply {
        println!("Preview only. Add --apply to move the extra copies to the Trash.");
        return Ok(());
    }

    let out = clean::clean(&scan.groups, &Progress::default(), system::move_to_trash);
    println!("Moved {} files ({}) to the Trash", out.removed.len(), human(out.bytes));
    for e in &out.errors {
        eprintln!("error: {e}");
    }
    if !out.errors.is_empty() {
        bail!("{} files were not moved", out.errors.len());
    }
    Ok(())
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let (mut n, mut unit) = (bytes as f64, 0);
    while n >= 1000.0 && unit < UNITS.len() - 1 {
        n /= 1000.0;
        unit += 1;
    }
    if unit == 0 { format!("{bytes} B") } else { format!("{n:.1} {}", UNITS[unit]) }
}
