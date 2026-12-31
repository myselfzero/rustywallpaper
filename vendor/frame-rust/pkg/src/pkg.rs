//! Clean-room `.pkg` (`PKGV0001` / `PKGV0002`) archive reader and safe extractor
//! implemented strictly from `docs/formats/pkg.md`.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::{PkgError, Result};
use crate::reader::BinReader;

const MAX_MAGIC_LEN: usize = 32;
const MAX_PATH_LEN: usize = 4096;
const MAX_ENTRY_COUNT: u32 = 250_000;

/// Parsed `.pkg` archive format version number (from `"PKGV####"`, e.g. `PKGV0001`, `PKGV0007`, `PKGV0020`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PkgVersion(pub u32);

impl PkgVersion {
    /// Parses a `"PKGV####"` magic string (4 ASCII digits) into a [`PkgVersion`].
    #[must_use]
    pub fn parse_magic(magic: &str) -> Option<Self> {
        let digits = magic.strip_prefix("PKGV")?;
        if digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
            let num = digits.parse::<u32>().ok()?;
            if num >= 1 {
                return Some(Self(num));
            }
        }
        None
    }
}

/// Metadata for a single file packed inside a `.pkg` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkgEntry {
    /// Original path string stored in the archive.
    pub raw_path: String,
    /// Normalized forward-slash path used for virtual lookup.
    pub normalized_path: String,
    /// Offset relative to the start of the payload section.
    pub relative_offset: u32,
    /// Absolute byte offset in the `.pkg` buffer.
    pub absolute_offset: usize,
    /// Payload size in bytes.
    pub length: usize,
}

impl PkgEntry {
    /// Returns a relative path suitable for extraction to disk.
    pub fn safe_relative_path(&self) -> Result<PathBuf> {
        // Virtual lookup strips leading separators, but native extraction must reject them.
        #[cfg(target_os = "linux")]
        if self.raw_path.starts_with(['/', '\\']) {
            return Err(PkgError::UnsafeEntryPath(self.raw_path.clone()));
        }
        validate_safe_relative_path(&self.normalized_path)
    }
}

#[cfg(windows)]
mod win_mmap {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x0004;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileMappingW(
            file: *mut c_void,
            attrs: *const c_void,
            protect: u32,
            max_size_high: u32,
            max_size_low: u32,
            name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            mapping: *mut c_void,
            access: u32,
            offset_high: u32,
            offset_low: u32,
            bytes_to_map: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(base: *const c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    pub struct WinMmap {
        ptr: *const u8,
        len: usize,
        mapping: *mut c_void,
    }

    // SAFETY: The mapped view is strictly read-only and immutable for the lifetime of `WinMmap`.
    unsafe impl Send for WinMmap {}
    unsafe impl Sync for WinMmap {}

    impl std::fmt::Debug for WinMmap {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WinMmap").field("len", &self.len).finish()
        }
    }

    impl WinMmap {
        pub fn open(path: &Path) -> io::Result<Option<Self>> {
            let file = File::open(path)?;
            let meta = file.metadata()?;
            let len_u64 = meta.len();
            if len_u64 == 0 {
                return Ok(None);
            }
            let len = usize::try_from(len_u64)
                .map_err(|_| io::Error::other("file too large to map"))?;
            let mapping = unsafe {
                CreateFileMappingW(
                    file.as_raw_handle().cast(),
                    std::ptr::null(),
                    PAGE_READONLY,
                    0,
                    0,
                    std::ptr::null(),
                )
            };
            if mapping.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ptr = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
            if ptr.is_null() {
                let err = io::Error::last_os_error();
                unsafe {
                    let _ = CloseHandle(mapping);
                }
                return Err(err);
            }
            Ok(Some(Self {
                ptr: ptr.cast::<u8>(),
                len,
                mapping,
            }))
        }

        #[inline]
        pub fn as_slice(&self) -> &[u8] {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    impl Drop for WinMmap {
        fn drop(&mut self) {
            unsafe {
                let _ = UnmapViewOfFile(self.ptr.cast());
                let _ = CloseHandle(self.mapping);
            }
        }
    }
}

#[derive(Debug)]
enum PkgBacking {
    Owned(Vec<u8>),
    #[cfg(windows)]
    Mapped(win_mmap::WinMmap),
}

impl PkgBacking {
    #[inline]
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(v) => v.as_slice(),
            #[cfg(windows)]
            Self::Mapped(m) => m.as_slice(),
        }
    }
}

/// Parsed Wallpaper Engine `.pkg` archive backed by a read-only memory mapping (Windows)
/// or owned byte buffer for zero-copy slicing without loading untouched entries into RAM.
#[derive(Debug)]
pub struct PkgArchive {
    version: PkgVersion,
    magic: String,
    data_base_offset: usize,
    entries: Vec<PkgEntry>,
    index: HashMap<String, usize>,
    backing: PkgBacking,
}

impl PkgArchive {
    /// Loads and parses a `.pkg` file from disk, memory-mapping it read-only on Windows so
    /// only the small TOC header and actually accessed entries are faulted from disk.
    pub fn open(path: &Path) -> Result<Self> {
        #[cfg(windows)]
        {
            if let Ok(Some(mapped)) = win_mmap::WinMmap::open(path) {
                return Self::from_backing(PkgBacking::Mapped(mapped));
            }
        }
        let bytes = fs::read(path).map_err(|source| PkgError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_bytes(bytes)
    }

    /// Parses a `.pkg` archive from an in-memory byte vector.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        Self::from_backing(PkgBacking::Owned(bytes))
    }

    fn from_backing(backing: PkgBacking) -> Result<Self> {
        let slice = backing.as_slice();
        let total_len = slice.len();
        let mut reader = BinReader::new(slice);

        let magic = reader.read_len_prefixed_string(MAX_MAGIC_LEN, "pkg_magic")?;
        let version = PkgVersion::parse_magic(&magic)
            .ok_or_else(|| PkgError::UnsupportedPkgVersion(magic.clone()))?;

        let entry_count = reader.read_u32("pkg_entry_count")?;
        if entry_count > MAX_ENTRY_COUNT {
            return Err(PkgError::OutOfBounds {
                context: format!("pkg entry_count {entry_count} exceeds cap {MAX_ENTRY_COUNT}"),
            });
        }

        let mut raw_entries = Vec::with_capacity(entry_count as usize);
        for _ in 0..entry_count {
            let raw_path = reader.read_len_prefixed_string(MAX_PATH_LEN, "pkg_entry_path")?;
            let relative_offset = reader.read_u32("pkg_entry_offset")?;
            let length = reader.read_u32("pkg_entry_length")? as usize;
            raw_entries.push((raw_path, relative_offset, length));
        }

        let data_base_offset = reader.position();
        let mut entries = Vec::with_capacity(raw_entries.len());
        let mut index = HashMap::with_capacity(raw_entries.len());

        for (raw_path, relative_offset, length) in raw_entries {
            let abs_start = data_base_offset
                .checked_add(relative_offset as usize)
                .ok_or_else(|| PkgError::OutOfBounds {
                    context: format!("offset overflow for `{raw_path}`"),
                })?;
            let abs_end = abs_start
                .checked_add(length)
                .ok_or_else(|| PkgError::OutOfBounds {
                    context: format!("end offset overflow for `{raw_path}`"),
                })?;
            if abs_end > total_len {
                return Err(PkgError::OutOfBounds {
                    context: format!(
                        "entry `{raw_path}` range {abs_start}..{abs_end} exceeds archive size {total_len}"
                    ),
                });
            }

            let normalized_path = normalize_virtual_path(&raw_path);
            let idx = entries.len();
            index.insert(normalized_path.clone(), idx);
            entries.push(PkgEntry {
                raw_path,
                normalized_path,
                relative_offset,
                absolute_offset: abs_start,
                length,
            });
        }

        Ok(Self {
            version,
            magic,
            data_base_offset,
            entries,
            index,
            backing,
        })
    }

    /// Returns the parsed `.pkg` version enum.
    #[must_use]
    pub const fn version(&self) -> PkgVersion {
        self.version
    }

    /// Returns the raw magic string (e.g. `"PKGV0002"`).
    #[must_use]
    pub fn magic(&self) -> &str {
        &self.magic
    }

    /// Returns the byte offset where the payload data section begins.
    #[must_use]
    pub const fn data_base_offset(&self) -> usize {
        self.data_base_offset
    }

    /// Returns all entries in archive order.
    #[must_use]
    pub fn entries(&self) -> &[PkgEntry] {
        &self.entries
    }

    /// Looks up an entry's zero-copy payload bytes by virtual path (slashes normalized).
    #[must_use]
    pub fn get_bytes(&self, virtual_path: &str) -> Option<&[u8]> {
        let key = normalize_virtual_path(virtual_path);
        let &idx = self.index.get(&key)?;
        Some(self.entry_bytes(&self.entries[idx]))
    }

    /// Returns the zero-copy byte slice for a given [`PkgEntry`].
    #[must_use]
    pub fn entry_bytes(&self, entry: &PkgEntry) -> &[u8] {
        &self.backing.as_slice()[entry.absolute_offset..entry.absolute_offset + entry.length]
    }

    /// Safely extracts every entry in this archive under `dest_dir`, rejecting any path
    /// attempting directory traversal (`..`, drive letters, or rooted paths).
    pub fn extract_all(&self, dest_dir: &Path) -> Result<Vec<PathBuf>> {
        fs::create_dir_all(dest_dir).map_err(|source| PkgError::Io {
            path: dest_dir.to_path_buf(),
            source,
        })?;

        let mut written = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let safe_rel = entry.safe_relative_path()?;
            let out_path = dest_dir.join(safe_rel);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|source| PkgError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::write(&out_path, self.entry_bytes(entry)).map_err(|source| PkgError::Io {
                path: out_path.clone(),
                source,
            })?;
            written.push(out_path);
        }
        Ok(written)
    }
}

/// Normalizes backslashes to forward slashes and strips leading `./` or `/`.
#[must_use]
pub fn normalize_virtual_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

fn validate_safe_relative_path(normalized: &str) -> Result<PathBuf> {
    if normalized.is_empty() {
        return Err(PkgError::UnsafeEntryPath(normalized.to_string()));
    }
    // Unix Path::components does not recognize Windows drive prefixes.
    #[cfg(not(windows))]
    if normalized
        .as_bytes()
        .get(0..2)
        .is_some_and(|prefix| prefix[0].is_ascii_alphabetic() && prefix[1] == b':')
    {
        return Err(PkgError::UnsafeEntryPath(normalized.to_string()));
    }
    let rel = Path::new(normalized);
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PkgError::UnsafeEntryPath(normalized.to_string()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(PkgError::UnsafeEntryPath(normalized.to_string()));
    }
    Ok(clean)
}

/// Helper to build a valid synthetic `.pkg` binary buffer (used in unit/integration tests).
#[must_use]
pub fn build_synthetic_pkg(magic: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(magic.len() as u32).to_le_bytes());
    out.extend_from_slice(magic.as_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());

    let mut next_offset: u32 = 0;
    for (path, payload) in files {
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path.as_bytes());
        out.extend_from_slice(&next_offset.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        next_offset += payload.len() as u32;
    }
    for (_, payload) in files {
        out.extend_from_slice(payload);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_synthetic_pkgv0002_archive() {
        let pkg_bytes = build_synthetic_pkg(
            "PKGV0002",
            &[
                ("scene.json", br#"{"objects":[]}"#),
                (r"materials\bg.tex", b"TEXV0005\0dummy"),
            ],
        );

        let archive = PkgArchive::from_bytes(pkg_bytes).expect("valid synthetic pkg");
        assert_eq!(archive.version(), PkgVersion(2));
        assert_eq!(archive.entries().len(), 2);
        assert_eq!(
            archive.get_bytes("scene.json"),
            Some(br#"{"objects":[]}"#.as_slice())
        );
        assert_eq!(
            archive.get_bytes("materials/bg.tex"),
            Some(b"TEXV0005\0dummy".as_slice())
        );
    }

    #[test]
    fn opens_pkg_file_via_zero_copy_mapping_and_releases_handle_on_drop() {
        let pkg_bytes = build_synthetic_pkg(
            "PKGV0002",
            &[
                ("scene.json", br#"{"objects":[]}"#),
                ("materials/test.tex", b"TEXV0005\0mapped_payload"),
            ],
        );
        let path = std::env::temp_dir().join(format!(
            "frame-pkg-mmap-test-{}.pkg",
            std::process::id()
        ));
        fs::write(&path, &pkg_bytes).expect("write temp pkg");
        {
            let archive = PkgArchive::open(&path).expect("open mapped pkg");
            assert_eq!(archive.entries().len(), 2);
            assert_eq!(
                archive.get_bytes("materials/test.tex"),
                Some(b"TEXV0005\0mapped_payload".as_slice())
            );
        }
        // Deleting immediately after drop confirms the Win32 file mapping handle was released.
        fs::remove_file(&path).expect("remove temp pkg after drop");
    }

    #[test]
    fn rejects_unsupported_pkg_version_and_path_traversal() {
        let bad_ver = build_synthetic_pkg("NOTAPKG!", &[]);
        assert!(matches!(
            PkgArchive::from_bytes(bad_ver),
            Err(PkgError::UnsupportedPkgVersion(_))
        ));
        let zero_ver = build_synthetic_pkg("PKGV0000", &[]);
        assert!(matches!(
            PkgArchive::from_bytes(zero_ver),
            Err(PkgError::UnsupportedPkgVersion(_))
        ));

        assert!(validate_safe_relative_path("../escape.txt").is_err());
        assert!(validate_safe_relative_path("C:/windows/win.ini").is_err());
        assert!(validate_safe_relative_path("C:relative.txt").is_err());
        assert!(validate_safe_relative_path("materials/normal.tex").is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn extraction_rejects_unsafe_native_paths() {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = loop {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("frame-pkg-extract-{}-{n}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => break dir,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create fixture directory: {err}"),
            }
        };
        let out = root.join("out");
        for path in [
            "../escape.txt",
            r"..\escape.txt",
            "C:/escape.txt",
            "C:escape.txt",
            "/escape.txt",
            r"\server\share\escape.txt",
        ] {
            let archive =
                PkgArchive::from_bytes(build_synthetic_pkg("PKGV0002", &[(path, b"unsafe")]))
                    .unwrap();
            assert!(
                matches!(archive.extract_all(&out), Err(PkgError::UnsafeEntryPath(_))),
                "{path}"
            );
            assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        }
        let path = r"materials\Mixed Case.tex";
        let archive =
            PkgArchive::from_bytes(build_synthetic_pkg("PKGV0002", &[(path, b"safe")])).unwrap();
        assert_eq!(
            archive.extract_all(&out).unwrap(),
            vec![out.join("materials/Mixed Case.tex")]
        );
        assert_eq!(
            fs::read(out.join("materials/Mixed Case.tex")).unwrap(),
            b"safe"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
