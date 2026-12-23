use crate::clean::{Keep, clean, is_plain_repeat, order, trash_files};
use crate::progress::Progress;
use crate::scan::{Options, Scan, find_duplicates};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

/// Write a file whose modification time is `age` seconds after the epoch.
fn write(dir: &Path, name: &str, data: &[u8], age: u64) -> PathBuf {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, data).unwrap();
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(age);
    File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    path
}

fn setup() -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    (tmp, root)
}

fn scan(roots: &[PathBuf]) -> Scan {
    find_duplicates(roots, &Options { min_size: 1, all: false }, &Progress::default()).unwrap()
}

fn rm(path: &Path) -> anyhow::Result<()> {
    Ok(fs::remove_file(path)?)
}

#[test]
fn finds_only_identical_content() {
    let (_tmp, root) = setup();
    write(&root, "a.txt", b"same", 1);
    write(&root, "sub/b.txt", b"same", 2);
    write(&root, "c.txt", b"diff", 3);
    write(&root, "empty1", b"", 4);
    write(&root, "empty2", b"", 5);
    let s = scan(&[root]);
    assert_eq!(s.groups.len(), 1);
    assert_eq!(s.groups[0].files.len(), 2);
}

#[test]
fn compares_past_the_first_block() {
    let (_tmp, root) = setup();
    let mut data = vec![7u8; 100_000];
    write(&root, "a", &data, 1);
    data[99_999] = 8;
    write(&root, "b", &data, 2);
    assert!(scan(&[root]).groups.is_empty());
}

#[test]
fn links_and_overlapping_roots_are_not_duplicates() {
    let (_tmp, root) = setup();
    let a = write(&root, "sub/a", b"data", 1);
    fs::hard_link(&a, root.join("hard")).unwrap();
    std::os::unix::fs::symlink(&a, root.join("soft")).unwrap();
    assert!(scan(&[root.clone(), root.join("sub")]).groups.is_empty());
}

#[test]
fn skips_hidden_and_managed_folders_unless_asked() {
    let (_tmp, root) = setup();
    for name in ["a", ".hidden/b", "node_modules/c", "My.app/d", "code/e"] {
        write(&root, name, b"data", 1);
    }
    write(&root, "code/package.json", b"{}", 1);
    assert!(scan(&[root.clone()]).groups.is_empty());
    let all = find_duplicates(&[root], &Options { min_size: 1, all: true }, &Progress::default()).unwrap();
    assert_eq!(all.groups[0].files.len(), 5);
}

#[test]
fn keep_rules_and_preferred_folder() {
    let (_tmp, root) = setup();
    let old = write(&root, "long-name-old", b"x", 1);
    let new = write(&root, "photos/new", b"x", 9);
    let short = write(&root, "s", b"x", 5);
    let mut files = scan(&[root.clone()]).groups.remove(0).files;
    for (keep, prefer, want) in [
        (Keep::Oldest, vec![], &old),
        (Keep::Newest, vec![], &new),
        (Keep::Shortest, vec![], &short),
        (Keep::Oldest, vec![root.join("photos")], &new),
    ] {
        order(&mut files, keep, &prefer);
        assert_eq!(&files[0].path, want);
    }
}

#[test]
fn clean_leaves_exactly_the_kept_copy() {
    let (_tmp, root) = setup();
    let paths = ["a", "b", "c"].map(|n| write(&root, n, b"data", 1));
    let s = scan(&[root]);
    let kept = s.groups[0].files[0].path.clone();
    let out = clean(&s.groups, &Progress::default(), rm);
    assert_eq!((out.removed.len(), out.bytes), (2, 8));
    let left: Vec<_> = paths.iter().filter(|p| p.exists()).collect();
    assert_eq!(left, [&kept]);
}

#[test]
fn removes_nothing_if_a_copy_changed_or_the_kept_one_is_gone() {
    let (_tmp, root) = setup();
    write(&root, "a", b"data", 1);
    write(&root, "b", b"data", 1);
    let s = scan(&[root]);
    let [kept, extra] = [0, 1].map(|i| s.groups[0].files[i].path.clone());

    fs::write(&extra, b"edit").unwrap();
    assert_eq!(clean(&s.groups, &Progress::default(), rm).errors.len(), 1);
    assert!(extra.exists());

    fs::write(&extra, b"data").unwrap();
    fs::remove_file(&kept).unwrap();
    assert_eq!(clean(&s.groups, &Progress::default(), rm).removed.len(), 0);
    assert!(extra.exists());
}

#[test]
fn plain_repeats_need_the_same_folder_and_name() {
    let same = |a: &str, b: &str| is_plain_repeat(Path::new(a), Path::new(b));
    assert!(same("/d/a.pdf", "/d/a (1).pdf"));
    assert!(same("/d/a (2).pdf", "/d/a.PDF"));
    assert!(same("/d/a.pdf", "/d/a copy 2.pdf"));
    assert!(!same("/d/a.pdf", "/d/b.pdf"));
    assert!(!same("/d/a.pdf", "/e/a.pdf"));
    assert!(!same("/d/a.pdf", "/d/a (final).pdf"));
    assert!(!same("/d/(1).pdf", "/d/(2).pdf"));
}

#[test]
fn cancelling_stops_the_scan_and_the_cleanup() {
    let (_tmp, root) = setup();
    let a = write(&root, "a", b"data", 1);
    let b = write(&root, "b", b"data", 1);
    let s = scan(&[root.clone()]);
    let p = Progress::default();
    p.cancel();
    assert!(find_duplicates(&[root], &Options { min_size: 1, all: false }, &p).is_err());
    assert!(clean(&s.groups, &p, rm).removed.is_empty());
    assert!(a.exists() && b.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn a_drive_scan_stays_out_of_system_folders() {
    use crate::system::is_protected;
    for p in ["/System", "/Library", "/Applications", "/usr", "/private", "/Volumes"] {
        assert!(is_protected(Path::new(p)), "{p}");
    }
    assert!(!is_protected(Path::new("/Users")));
    assert!(!is_protected(Path::new("/Volumes/Backup")));
}

#[test]
fn largest_files_come_first_and_changed_ones_are_left() {
    let (_tmp, root) = setup();
    let small = write(&root, "small", &[1; 10], 1);
    let big = write(&root, "big", &[1; 3000], 1);
    let middle = write(&root, "sub/middle", &[1; 200], 1);
    let largest = scan(&[root]).largest;
    let paths: Vec<_> = largest.iter().map(|f| &f.path).collect();
    assert_eq!(paths, [&big, &middle, &small]);

    fs::write(&big, b"edited").unwrap();
    let out = trash_files(&largest[..2], &Progress::default(), rm);
    assert_eq!((out.removed, out.bytes, out.errors.len()), (vec![middle], 200, 1));
    assert!(big.exists() && small.exists());
}
