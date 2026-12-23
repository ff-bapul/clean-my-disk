# Clean My Disk

Finds duplicate files and your biggest files, and moves the ones you choose to the Trash.
Nothing moves until you confirm.

## The window

Open `Clean My Disk.app`, or run `cargo run --release`.

1. The whole drive is selected at first (`/`, or the system drive on Windows). To check
   something else, drag a folder or drive onto the window, or press **Choose folder…**.
   A new choice replaces the previous one; select several folders together to scan them all.
2. Press **Scan**. The bar shows the progress, and **Cancel** stops it.
3. Choose what goes to the Trash. One copy of every file is always kept.
   - **Safe copies only (recommended)**: copies next to the original, like `photo (1).jpg`
     beside `photo.jpg`.
   - **All duplicates**: also copies in other folders or with other names. Check the list first.
   - **Let me choose**: tick the files yourself. **Keep this instead** changes which copy stays.
4. Press **Move … to Trash** and confirm.

The **Biggest files** tab lists the 500 largest files found by the same scan, largest first.
They are not duplicates, so nothing is ticked for you and no other copy is kept.

Afterwards the window shows the disk usage before the cleanup, now, and an estimate for
when the Trash is emptied. Moving files to the Trash does not free space by itself.

## The command line

```bash
cargo run --release -- ~/Downloads            # preview
cargo run --release -- ~/Downloads --apply    # move ALL extras to the Trash
```

| Option | Meaning |
|---|---|
| `--keep oldest\|newest\|shortest` | Which copy stays (default `oldest`, by modification time) |
| `--prefer DIR` | Copies in this folder win over copies elsewhere |
| `--min-size BYTES` | Ignore smaller files (default 1, so empty files are ignored) |
| `--all` | Include hidden files, app bundles, code projects, `Library`, `node_modules` |

## What is skipped

- Operating system folders, installed programs and other drives, even with `--all`.
  To check another drive, select it directly.
- Hidden files, app bundles, `Library`, and code projects (folders holding `.git`,
  `Cargo.toml`, `package.json`, `pyproject.toml` or `go.mod`), unless `--all` is given.
- Symlinks, hard links (on macOS and Linux) and iCloud files that are not downloaded.

## System design

```mermaid
flowchart TD
    A[Folders or a whole drive] --> B[Walk the folders and skip protected ones]
    B --> C[Group files by size]
    C --> L[Biggest files: the 500 largest]
    C -->|same size| D[Hash the first 16 KB, in parallel]
    D -->|same start| E[Hash the whole file, in parallel]
    E -->|same content| F[Duplicates]
    F --> G[You choose and confirm]
    L --> G
    G --> H[Check each file again]
    H --> I[Move to the Trash]
```

Each step rules out files cheaply, so only likely duplicates are read in full. A file
with a size of its own is never opened.

| File | Job |
|---|---|
| `src/main.rs` | Opens the window, or runs as a command when given a folder |
| `src/scan.rs` | Walks the folders, finds duplicates and the biggest files |
| `src/clean.rs` | Decides which copy to keep, checks files again and moves them |
| `src/progress.rs` | Progress and cancelling, shared between threads |
| `src/system.rs` | Drives, protected folders, Trash and file manager for each system |
| `src/gui.rs` | The window, built with [egui](https://github.com/emilk/egui) |

**Threads.** The window runs on the main thread. Each scan or cleanup runs on a thread of
its own and sends its result back through a channel, so the window stays responsive. Both
sides share one `Progress`, made of atomic counters and a cancel flag.

**Safety.** Just before a duplicate is moved, it and the copy being kept are read in full
again. If either has changed or is gone, the file stays. A file from the biggest files list
is moved only if its size and modification time are unchanged.

## How Rayon helps

Reading and hashing files is the heavy part of a scan, and each file can be hashed
independently. [Rayon](https://github.com/rayon-rs/rayon) spreads that work over all
processor cores. It takes one call, in `group_by_hash` in `src/scan.rs`:

```rust
let hashed: Vec<_> = files
    .into_par_iter() // into_iter() would hash one file at a time
    .map(|f| (hash_file(&f.path, limit, progress), f))
    .collect();
```

- It runs twice per scan: for the first 16 KB of each candidate, then for whole files.
- A core that finishes early takes files from a busy one (work stealing), which evens out
  the load when file sizes differ.
- The results are grouped on one thread afterwards, so the `HashMap` needs no lock.

Median of 7 scans on an Apple M1 (8 cores), with test files where every file has one copy:

| Test files | 1 thread | 8 threads | Speedup |
|---|---|---|---|
| 200 files of 5 MB | 0.73 s | 0.23 s | 3.2x |
| 10,000 files of 20 KB | 0.75 s | 0.30 s | 2.5x |

The files had just been written, so they were probably read from memory. Expect a smaller
gain when the disk is the limit. To compare on your own files, set the thread count:

```bash
RAYON_NUM_THREADS=1 cargo run --release -- ~/Downloads
```

Walking the folders is not parallel. Moving files is one at a time on purpose, so each file
is checked right before it goes.

## Giving it to others

`packaging/macos.sh` builds `dist/Clean My Disk.app` and a zip. For an app that runs on both
Apple Silicon and Intel Macs, first run
`rustup target add aarch64-apple-darwin x86_64-apple-darwin`. macOS blocks downloaded apps that Apple has not notarized. To avoid that,
sign with an Apple Developer ID (`SIGN_ID="Developer ID Application: …" packaging/macos.sh`),
notarize the zip with `xcrun notarytool submit`, staple the app and zip it again.

The code has Windows and Linux branches, but they have not been built or tested.

Finder's "Put Back" may not work for moved files. The window lists where each came from.
