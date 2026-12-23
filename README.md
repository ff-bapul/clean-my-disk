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

Files are compared by size, then a hash of the first 16 KB, then a BLAKE3 hash of the
whole file. Both copies are hashed again just before one is moved.

## Giving it to others

`packaging/macos.sh` builds `dist/Clean My Disk.app` and a zip. For an app that runs on both
Apple Silicon and Intel Macs, first run
`rustup target add aarch64-apple-darwin x86_64-apple-darwin`. macOS blocks downloaded apps that Apple has not notarized. To avoid that,
sign with an Apple Developer ID (`SIGN_ID="Developer ID Application: …" packaging/macos.sh`),
notarize the zip with `xcrun notarytool submit`, staple the app and zip it again.

The code has Windows and Linux branches, but they have not been built or tested.

Finder's "Put Back" may not work for moved files. The window lists where each came from.
