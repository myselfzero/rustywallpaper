//! What "Clear cache" removes: everything under the state folder that the
//! studio or the engine rebuilds on demand. The library, playlists, settings,
//! looks, assignments and widget layouts stay put.
//!
//! It also sweeps the two documents the removed App Wheel wrote
//! (`radial-wheel.json`, `radial-config-payload.json`). No current code reads
//! them; the thing that can still keep the wheel on screen after an update is
//! an older engine copy left running, which the caller stops first.

use std::path::{Path, PathBuf};

/// State-folder children that are pure cache.
const CACHE_DIRS: &[&str] = &[
    "cache",
    "posters",
    "store",
    "workshop",
    "widget-previews",
    "webview-wallpaper",
];
/// Single files that are cache too.
const CACHE_FILES: &[&str] = &["widget-cache.json"];
/// Leftovers of the App Wheel.
const WHEEL_FILES: &[&str] = &["radial-wheel.json", "radial-config-payload.json"];

fn root() -> PathBuf {
    crate::diagnostics::state_dir()
}

/// The cache paths that exist right now.
pub fn targets() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = CACHE_DIRS
        .iter()
        .chain(CACHE_FILES.iter())
        .chain(WHEEL_FILES.iter())
        .map(|name| root().join(name))
        .collect();
    // Also include frame-rust's translated WGSL shader cache under %LOCALAPPDATA%.
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("frame-rust").join("shader-cache"));
    }
    paths.into_iter().filter(|path| path.exists()).collect()
}

/// Size of one cache path in bytes (files summed recursively).
pub fn bytes_of(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut sum = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            sum += bytes_of(&entry.path());
        }
    }
    sum
}

/// Size of the whole cache right now, in bytes.
pub fn size_bytes() -> u64 {
    targets().iter().map(|path| bytes_of(path)).sum()
}

/// Deletes every cache target and answers the bytes that actually went away
/// (a file held open by another process stays and is not counted).
pub fn clear() -> u64 {
    let before = size_bytes();
    for path in targets() {
        let _ = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
    before.saturating_sub(size_bytes())
}

/// A size as the UI prints it ("213 MB", "1.4 GB", "860 KB", "12 B").
pub fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KB * KB * KB {
        format!("{:.1} GB", b / (KB * KB * KB))
    } else if b >= KB * KB {
        format!("{:.0} MB", b / (KB * KB))
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::human_size;

    #[test]
    fn sizes_read_like_the_ui_shows_them() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1024), "1 KB");
        assert_eq!(human_size(861 * 1024), "861 KB");
        assert_eq!(human_size(213 * 1024 * 1024), "213 MB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }
}
