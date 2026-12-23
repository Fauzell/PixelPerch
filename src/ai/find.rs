//! A small local file search for the command tab.
//!
//! It looks in the user's usual folders, not the whole disk: that keeps a
//! keystroke's answer quick and never walks a whole drive. The panel runs it
//! on a worker thread; the pure part here is testable.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 20_000;
/// Never walked, even under a user folder: caches, builds and Windows' own.
const SKIP: &[&str] = &[
    "appdata",
    "node_modules",
    ".git",
    "target",
    "bin",
    "obj",
    "windows",
    "program files",
    "programdata",
    "$recycle.bin",
    ".cache",
];

fn push_root(roots: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_dir() && !roots.iter().any(|r| r == &path) {
        roots.push(path);
    }
}

/// The folders a search covers by default.
pub fn roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Some(home) = std::env::var_os("USERPROFILE") else {
        return out;
    };
    let home = PathBuf::from(home);
    for name in ["Desktop", "Documents", "Downloads", "Pictures", "Music"] {
        push_root(&mut out, home.join(name));
    }
    // A lot of people have moved those into OneDrive.
    for name in ["Documents", "Desktop", "Pictures"] {
        push_root(&mut out, home.join("OneDrive").join(name));
    }
    out
}

/// The files and folders whose name contains `query`, best first, at most
/// `limit` of them, for at most `budget` and `MAX_ENTRIES` directory entries.
pub fn search(query: &str, limit: usize) -> Vec<PathBuf> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    search_in(&roots(), &query, limit, Duration::from_secs(5), MAX_ENTRIES)
}

#[allow(clippy::too_many_arguments)]
pub fn search_in(
    roots: &[PathBuf],
    query: &str,
    limit: usize,
    budget: Duration,
    max_entries: usize,
) -> Vec<PathBuf> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let start = Instant::now();
    let mut entries = 0;

    'dirs: for root in roots {
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            if start.elapsed() > budget || entries >= max_entries || out.len() >= limit {
                break 'dirs;
            }
            let read = match std::fs::read_dir(&dir) {
                Ok(r) => r,
                Err(_) => continue,
            };
            for item in read.flatten() {
                entries += 1;
                let name = item.file_name().to_string_lossy().to_lowercase();
                let path = item.path();
                if name.contains(query) && seen.insert(path.clone()) {
                    out.push(path.clone());
                    if out.len() >= limit {
                        break 'dirs;
                    }
                }
                let Ok(ft) = item.file_type() else { continue };
                if ft.is_dir() && !ft.is_symlink() && !SKIP.iter().any(|s| name == *s) {
                    stack.push(path);
                }
            }
        }
    }

    out.sort_by(|a, b| rank(a, query).cmp(&rank(b, query)).then_with(|| a.cmp(b)));
    out.truncate(limit);
    out
}

/// Name starts with the query, then contains it, then the shorter path.
fn rank(path: &Path, query: &str) -> (u8, usize) {
    let name = path.file_name().map_or_else(
        || path.to_string_lossy().to_lowercase(),
        |n| n.to_string_lossy().to_lowercase(),
    );
    let starts = name.starts_with(query);
    (u8::from(!starts), name.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "pixelperch-find-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(p.join("sub")).unwrap();
        p
    }

    #[test]
    fn finds_a_file_and_a_folder_by_name() {
        let root = temp_dir("basic");
        std::fs::write(root.join("Laporan Keuangan.txt"), "x").unwrap();
        std::fs::write(root.join("sub").join("laporan-bulanan.txt"), "x").unwrap();
        std::fs::create_dir_all(root.join("Laporan")).unwrap();

        let got = search_in(&[root.clone()], "laporan", 10, Duration::from_secs(2), 1000);
        assert!(got.len() >= 2);
        assert!(got.iter().any(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .eq_ignore_ascii_case("Laporan Keuangan.txt")
        }));
        assert!(got.iter().any(|p| p.is_dir()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skips_uninteresting_folders() {
        let root = temp_dir("skip");
        std::fs::write(root.join("keep.txt"), "x").unwrap();
        std::fs::create_dir_all(root.join("AppData")).unwrap();
        std::fs::write(root.join("AppData").join("hidden.txt"), "x").unwrap();

        let got = search_in(&[root.clone()], "hidden", 10, Duration::from_secs(2), 1000);
        assert!(got.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_empty_query_finds_nothing() {
        assert!(search_in(&[PathBuf::from(".")], "", 10, Duration::from_secs(1), 100).is_empty());
    }
}
