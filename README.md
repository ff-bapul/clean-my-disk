<div align="center">

<img src="packaging/icon.svg" width="120" alt="Clean My Disk icon">

# Clean My Disk

**Find duplicate files and your biggest files, and free up space on your Mac.**

![macOS 11 or later](https://img.shields.io/badge/macOS-11%20or%20later-0064b4)
![Rust 1.90 or later](https://img.shields.io/badge/Rust-1.90%20or%20later-b7410e)

[Install](#install) · [How to use it](#how-to-use-it) · [Why Rust](#why-rust) · [How it works](#how-it-works)

<img src="docs/duplicates.png" width="800" alt="The Duplicates tab, with the copy to keep in green and the extra copies ticked">

</div>

> [!NOTE]
> This app is for **macOS only**.

## What it does

- **Finds duplicates** by comparing what is inside files, not their names.
- **Shows your biggest files**, so you can see what fills the disk.
- **Always asks first.** Files go to the Trash, never straight to deletion.
- **Leaves risky places alone:** system folders, installed apps, hidden files and code projects.
- **Shows disk usage** before and after a cleanup.

<div align="center">
<img src="docs/biggest-files.png" width="800" alt="The Biggest files tab, with the largest files first">
</div>

## Why Rust?

The app reads many files, uses every processor core, and should be easy to hand to others.

| | Rust | Python | Java |
|---|---|---|---|
| **What users install** | Just the app, about 6 MB | Python, or a larger app that includes it | A Java runtime, or a larger app that includes it |
| **Starting up** | Right away | Loads an interpreter first | Loads a virtual machine first |
| **Using every core** | One extra call, and the compiler catches most mistakes | Harder: Python code normally runs on one core at a time | Good, but mistakes show up only while running |
| **Memory** | No garbage collector | More overhead per object | Garbage collector and virtual machine |

Python is quicker to write and fine for a small personal script. Java has mature tools.
Rust takes longer to learn. When the disk is the slowest part, all three wait for it, and
we have not measured this app against versions in the other two.

## Install

You build the app once from this code. After that it opens like any other Mac app.

**1. Install Apple's command line tools**

```bash
xcode-select --install
```

**2. Install Rust.** This also installs Cargo, the tool that builds Rust programs. Accept
the default options.

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

**3. Open a new Terminal window and check the version.** It should be 1.90 or later. If it
is older, run `rustup update`.

```bash
cargo --version
```

**4. Download the code and build the app.** The first time takes a few minutes.

```bash
git clone https://github.com/ff-bapul/clean-my-disk.git
cd clean-my-disk
packaging/macos.sh
```

**5. Open it.** To keep it, drag it from the `dist` folder into Applications.

```bash
open "dist/Clean My Disk.app"
```

macOS may ask whether the app can use folders such as Downloads. It can only scan the
folders you allow.

## How to use it

1. **Choose what to scan.** The whole drive is selected at first. To check something else,
   drag a folder onto the window or press **Choose folder…**.
2. **Press Scan.**
3. **Choose what goes to the Trash.** One copy of every duplicate is always kept.

   | Choice | What it ticks |
   |---|---|
   | **Safe copies only** (recommended) | Copies next to the original, like `photo (1).jpg` beside `photo.jpg` |
   | **All duplicates** | Also copies in other folders or with other names. Check the list first |
   | **Let me choose** | Whatever you tick yourself |

4. **Press Move to Trash** and confirm.
5. **Empty the Trash** when you are sure. The space is only freed then.

> [!WARNING]
> Files in the **Biggest files** tab are not duplicates. A file you move from there may be
> your only copy, so press **Show** to check it first.

To put a file back, drag it out of the Trash. Finder's "Put Back" may not work, but the app
lists where each file came from until you close it.

<details>
<summary><b>Using it from the command line</b></summary>

```bash
cargo run --release -- ~/Downloads            # only show the duplicates
cargo run --release -- ~/Downloads --apply    # move ALL extra copies to the Trash
```

| Option | Meaning |
|---|---|
| `--keep oldest\|newest\|shortest` | Which copy stays (default `oldest`, by modification time) |
| `--prefer DIR` | Keep copies in this folder over copies elsewhere |
| `--min-size BYTES` | Ignore smaller files (default 1, so empty files are ignored) |
| `--all` | Include hidden files, app bundles, code projects, `Library` and `node_modules` |

</details>

## How it works

Each step rules out files cheaply, so only likely duplicates are read in full.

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

A *hash* is a short fingerprint of a file's content. Files with the same fingerprint have
the same content. Just before a duplicate is moved, it and the copy being kept are read
again. If either has changed, nothing is moved.

### How Rayon makes it faster

Fingerprinting files is the slow part. [Rayon](https://github.com/rayon-rs/rayon) shares
that work between all processor cores with one call, in `src/scan.rs`:

```rust
let hashed: Vec<_> = files
    .into_par_iter() // into_iter() would do one file at a time
    .map(|f| (hash_file(&f.path, limit, progress), f))
    .collect();
```

A core that finishes early takes files from a busy one. On an Apple M1 with 8 cores
(median of 7 scans):

| Test files | 1 thread | 8 threads | Speedup |
|---|---|---|---|
| 200 files of 5 MB | 0.73 s | 0.23 s | **3.2x** |
| 10,000 files of 20 KB | 0.75 s | 0.30 s | **2.5x** |

These files were probably read from memory, so expect less when the disk is the limit.
Files are moved one at a time on purpose, so each is checked right before it goes.

<details>
<summary><b>What is in each source file</b></summary>

| File | Job |
|---|---|
| `src/main.rs` | Opens the window, or runs as a command when given a folder |
| `src/scan.rs` | Finds duplicates and the biggest files |
| `src/clean.rs` | Decides which copy to keep, checks files again and moves them |
| `src/progress.rs` | Progress and cancelling, shared between threads |
| `src/system.rs` | Drives, protected folders, the Trash and Finder |
| `src/gui.rs` | The window, built with [egui](https://github.com/emilk/egui) |

The window runs on the main thread. Each scan or cleanup runs on its own thread and sends
its result back through a channel, so the window never freezes.

Run the tests with `cargo test`.

</details>

<details>
<summary><b>What is skipped</b></summary>

- System folders, installed programs and other drives, even with `--all`. To check another
  drive, choose it directly.
- Hidden files, app bundles, `Library`, and code projects (folders holding `.git`,
  `Cargo.toml`, `package.json`, `pyproject.toml` or `go.mod`), unless `--all` is given.
- Symlinks, hard links, empty files, and iCloud files that are not downloaded.

</details>

<details>
<summary><b>Sharing the app with others</b></summary>

`packaging/macos.sh` also makes a zip in `dist`. It works on Macs with the same type of
processor as yours. For one app that runs on both Apple Silicon and Intel Macs, first run:

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
```

macOS blocks downloaded apps that Apple has not notarized. To avoid that, sign with an Apple
Developer ID (`SIGN_ID="Developer ID Application: …" packaging/macos.sh`), notarize the zip
with `xcrun notarytool submit`, staple the app and zip it again.

</details>
