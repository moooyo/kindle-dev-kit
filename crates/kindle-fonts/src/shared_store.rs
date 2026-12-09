//! Shared read-only font and asset store (`/var/local/kindle-shared/`).
//!
//! Allows multiple Kindle applications to share a single inode and Linux page
//! cache for large CJK OpenType fonts and read-only assets (such as Pinyin
//! dictionaries) instead of duplicating multi-megabyte blobs across separate
//! ELF binaries or per-app cache directories:
//! - Deterministic 64-bit FNV-1a content addressing (`<stem>.<hash16>.<ext>`).
//! - O(1) cross-app deduplication preserving the existing inode when the target
//!   regular file already exists with exact byte length.
//! - On-demand `OTTO` fast-startup repacking via
//!   [`crate::otf::repack_otf_for_fast_startup`].
//! - `statvfs(2)` free-space guard and atomic write (`<target>.pending.<pid>`
//!   with mode `0o644`, `sync_data()`, and `rename(2)`).
//! - Read-only `MAP_SHARED` mapping ([`MmapSharedAsset`]) with optional
//!   `MADV_RANDOM` readahead suppression for large CJK OTF fonts.

use std::borrow::Cow;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::FontBytes;

/// Default ext3 root directory shared across all Kindle applications.
pub const DEFAULT_SHARED_ROOT: &str = "/var/local/kindle-shared";

/// Default minimum free space (64 MiB) preserved on the shared filesystem.
pub const DEFAULT_MIN_FREE_BYTES: u64 = 64 * 1024 * 1024;

/// Default subdirectory for shared font files (`<root>/fonts`).
pub const FONTS_SUBDIR: &str = "fonts";

/// Dedicated stem for embedded startup-subset fallback fonts so they never
/// collide with full Noto CJK fonts in `/var/local/kindle-shared/fonts`.
pub const STARTUP_SUBSET_SANS_STEM: &str = "StartupSansSC-Regular";

/// Minimum byte length expected for a full CJK OpenType family (`256 KiB`).
/// Files smaller than this are treated as startup subsets rather than full CJK
/// fonts when resolving shared font stems.
pub const MIN_FULL_CJK_FONT_BYTES: u64 = 256 * 1024;

/// Default subdirectory for shared non-font assets (`<root>/assets`).
pub const ASSETS_SUBDIR: &str = "assets";

/// Default subdirectory for shared TLS CA certificate bundles (`<root>/certs`).
pub const CERTS_SUBDIR: &str = "certs";

/// Canonical path to the shared TLS CA bundle on Kindle.
pub const DEFAULT_CA_BUNDLE_PATH: &str = "/var/local/kindle-shared/certs/ca-bundle.pem";

/// Snapshot of which shared Kindle assets are currently present on disk.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SharedAssetStatus {
    pub has_manifest: bool,
    pub has_full_sans: bool,
    pub has_full_serif: bool,
    pub has_pinyin_dict: bool,
    pub has_ca_bundle: bool,
}

impl SharedAssetStatus {
    /// Inspect `store` (typically `/var/local/kindle-shared`) without writing or repacking.
    pub fn inspect(store: &SharedAssetStore) -> Self {
        let root = store.root();
        let has_manifest = fs::symlink_metadata(root.join("manifest.json"))
            .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
            .unwrap_or(false);
        let has_full_sans = store
            .find_existing_with_min_bytes(
                FONTS_SUBDIR,
                "NotoSansSC-Regular",
                "otf",
                MIN_FULL_CJK_FONT_BYTES,
            )
            .ok()
            .flatten()
            .is_some();
        let has_full_serif = store
            .find_existing_with_min_bytes(
                FONTS_SUBDIR,
                "NotoSerifSC-Regular",
                "otf",
                MIN_FULL_CJK_FONT_BYTES,
            )
            .ok()
            .flatten()
            .is_some();
        let has_pinyin_dict = fs::symlink_metadata(root.join("pinyin/dict.kime"))
            .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
            .unwrap_or(false)
            || fs::symlink_metadata(root.join("pinyin/dictionary.tsv"))
                .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
                .unwrap_or(false);
        let has_ca_bundle = fs::symlink_metadata(root.join("certs/ca-bundle.pem"))
            .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
            .unwrap_or(false);
        Self {
            has_manifest,
            has_full_sans,
            has_full_serif,
            has_pinyin_dict,
            has_ca_bundle,
        }
    }

    /// Returns `true` when full CJK Sans font and Pinyin dictionary are available.
    pub const fn is_complete_for_cjk(&self) -> bool {
        self.has_full_sans && self.has_pinyin_dict
    }
}

const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Compute a deterministic 64-bit FNV-1a content fingerprint for `bytes`.
pub fn content_hash64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_64_OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A_64_PRIME);
    }
    hash
}

/// Format a 64-bit fingerprint as a zero-padded lowercase 16-hex-character ID.
pub fn format_hash16(hash: u64) -> String {
    format!("{hash:016x}")
}

/// Result of installing or reusing an immutable shared asset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedAssetEntry {
    /// Full path of the versioned asset inside the shared store.
    pub path: PathBuf,
    /// Deterministic 64-bit FNV-1a content fingerprint of the stored payload.
    pub hash64: u64,
    /// Exact byte length of the stored payload.
    pub len: usize,
    /// `true` when an existing regular file with matching content hash and
    /// exact length was reused in place (preserving its inode and page cache).
    pub reused: bool,
    /// `true` when an `OTTO` OpenType CFF font was repacked for fast startup.
    pub repacked: bool,
}

impl SharedAssetEntry {
    /// Return the lowercase 16-hex-character content fingerprint ID.
    pub fn hash16(&self) -> String {
        format_hash16(self.hash64)
    }

    /// Open this entry as a read-only `MAP_SHARED` mapping.
    pub fn open_mmap(&self, advise_random: bool) -> io::Result<MmapSharedAsset> {
        MmapSharedAsset::open(&self.path, advise_random)
    }
}

/// Content-addressed read-only font and asset store shared across Kindle apps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedAssetStore {
    root: PathBuf,
    min_free_bytes: u64,
}

impl Default for SharedAssetStore {
    fn default() -> Self {
        Self::new(DEFAULT_SHARED_ROOT)
    }
}

impl SharedAssetStore {
    /// Create a store rooted at `root` with [`DEFAULT_MIN_FREE_BYTES`] free-space guard.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
        }
    }

    /// Create a store rooted at `root` with a custom `min_free_bytes` free-space guard.
    pub fn with_min_free_bytes(root: impl Into<PathBuf>, min_free_bytes: u64) -> Self {
        Self {
            root: root.into(),
            min_free_bytes,
        }
    }

    /// Root directory of the shared store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Minimum free bytes preserved on the backing filesystem before writing.
    pub const fn min_free_bytes(&self) -> u64 {
        self.min_free_bytes
    }

    /// Look up an already-installed versioned asset matching
    /// `<root>/<subdir>/<sanitized_stem>.<16hex>.<ext>` without hashing,
    /// repacking, or writing to disk.
    ///
    /// For font files (`subdir == FONTS_SUBDIR`), full-size font files
    /// (`>= MIN_FULL_CJK_FONT_BYTES`) always take precedence over small subset
    /// impostors regardless of `mtime` or hash ordering.
    ///
    /// Returns the best matching non-empty regular non-symlink file path, or
    /// `Ok(None)` when the directory or matching asset does not exist.
    pub fn find_existing(
        &self,
        subdir: &str,
        stem: &str,
        ext: &str,
    ) -> io::Result<Option<PathBuf>> {
        self.find_existing_with_min_bytes(subdir, stem, ext, 1)
    }

    /// Look up an already-installed versioned asset matching
    /// `<root>/<subdir>/<sanitized_stem>.<16hex>.<ext>` whose byte length is at
    /// least `min_bytes`.
    pub fn find_existing_with_min_bytes(
        &self,
        subdir: &str,
        stem: &str,
        ext: &str,
        min_bytes: u64,
    ) -> io::Result<Option<PathBuf>> {
        validate_root_path(&self.root)?;
        validate_segment(subdir, "subdir")?;
        let sanitized_stem = sanitize_stem(stem)?;
        validate_extension(ext)?;

        reject_symlinks_in_existing_path(&self.root)?;
        let subdir_path = self.root.join(subdir);
        match fs::symlink_metadata(&subdir_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!(
                            "shared store subdirectory must be a real directory: {}",
                            subdir_path.display()
                        ),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        }

        let floor = min_bytes.max(1);
        let prefer_full_font = subdir == FONTS_SUBDIR;
        let mut best: Option<(bool, std::time::SystemTime, PathBuf)> = None;
        for entry_res in fs::read_dir(&subdir_path)? {
            let entry = entry_res?;
            let os_name = entry.file_name();
            let Some(file_name) = os_name.to_str() else {
                continue;
            };
            if !is_versioned_asset_name(file_name, &sanitized_stem, ext) {
                continue;
            }
            let entry_path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&entry_path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() < floor {
                continue;
            }
            let is_full = !prefer_full_font || meta.len() >= MIN_FULL_CJK_FONT_BYTES;
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            let is_better = match &best {
                None => true,
                Some((best_full, best_t, best_p)) => {
                    (is_full, mtime, &entry_path) > (*best_full, *best_t, best_p)
                }
            };
            if is_better {
                best = Some((is_full, mtime, entry_path));
            }
        }
        Ok(best.map(|(_, _, path)| path))
    }

    /// Ensure a font is installed under `<root>/fonts/<sanitized_stem>.<hash16>.otf`.
    ///
    /// When `raw_bytes` starts with `b"OTTO"`, the font is repacked via
    /// [`crate::otf::repack_otf_for_fast_startup`] before hashing and storing;
    /// otherwise the raw TTF/OTF bytes are stored as-is.
    pub fn ensure_repacked_otf(
        &self,
        stem: &str,
        raw_bytes: &[u8],
    ) -> io::Result<SharedAssetEntry> {
        if raw_bytes.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "font payload must not be empty",
            ));
        }

        let (payload, repacked): (Cow<'_, [u8]>, bool) = if raw_bytes.starts_with(b"OTTO") {
            let repacked_bytes = crate::otf::repack_otf_for_fast_startup(raw_bytes)
                .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))?;
            (Cow::Owned(repacked_bytes), true)
        } else {
            (Cow::Borrowed(raw_bytes), false)
        };

        let mut entry = self.ensure_shared_blob(FONTS_SUBDIR, stem, "otf", &payload)?;
        entry.repacked = repacked;
        Ok(entry)
    }

    /// Ensure an arbitrary immutable asset blob is installed under
    /// `<root>/<subdir>/<sanitized_stem>.<hash16>.<ext>`.
    ///
    /// Performs an O(1) metadata check first: if the target already exists as a
    /// regular non-symlink file with exact length `bytes.len()`, returns
    /// immediately (`reused: true`) without rewriting so the existing inode and
    /// Linux page cache are preserved across apps.
    pub fn ensure_shared_blob(
        &self,
        subdir: &str,
        stem: &str,
        ext: &str,
        bytes: &[u8],
    ) -> io::Result<SharedAssetEntry> {
        validate_root_path(&self.root)?;
        validate_segment(subdir, "subdir")?;
        let sanitized_stem = sanitize_stem(stem)?;
        validate_extension(ext)?;

        let subdir_path = ensure_safe_subdir(&self.root, subdir)?;
        let hash64 = content_hash64(bytes);
        let hash16 = format_hash16(hash64);
        let file_name = format!("{sanitized_stem}.{hash16}.{ext}");
        let target_path = subdir_path.join(&file_name);

        match fs::symlink_metadata(&target_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("shared asset target must not be a symlink: {}", target_path.display()),
                    ));
                }
                if !meta.is_file() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("shared asset target is not a regular file: {}", target_path.display()),
                    ));
                }
                if meta.len() == bytes.len() as u64 {
                    return Ok(SharedAssetEntry {
                        path: target_path,
                        hash64,
                        len: bytes.len(),
                        reused: true,
                        repacked: false,
                    });
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }

        let required = (bytes.len() as u64).saturating_add(self.min_free_bytes);
        let avail = available_space_bytes(&subdir_path)?;
        if avail < required {
            return Err(io::Error::new(
                ErrorKind::StorageFull,
                format!(
                    "insufficient free space on shared store filesystem: {avail} bytes available, {required} bytes required"
                ),
            ));
        }

        let pending_path = subdir_path.join(format!("{file_name}.pending.{}", std::process::id()));
        if let Ok(meta) = fs::symlink_metadata(&pending_path) {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!(
                        "shared asset pending path must not be a symlink: {}",
                        pending_path.display()
                    ),
                ));
            }
        }

        write_atomic_file(&pending_path, &target_path, bytes)?;

        Ok(SharedAssetEntry {
            path: target_path,
            hash64,
            len: bytes.len(),
            reused: false,
            repacked: false,
        })
    }

    /// Remove older `<sanitized_stem>.<16hex>.<ext>` versions inside
    /// `<root>/<subdir>/` while leaving `keep_path` and unrelated files intact.
    ///
    /// Returns the number of stale files removed.
    pub fn prune_stale(
        &self,
        subdir: &str,
        stem: &str,
        ext: &str,
        keep_path: &Path,
    ) -> io::Result<usize> {
        validate_root_path(&self.root)?;
        validate_segment(subdir, "subdir")?;
        let sanitized_stem = sanitize_stem(stem)?;
        validate_extension(ext)?;

        reject_symlinks_in_existing_path(&self.root)?;
        let subdir_path = self.root.join(subdir);
        match fs::symlink_metadata(&subdir_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("shared store subdirectory must not be a symlink: {}", subdir_path.display()),
                    ));
                }
                if !meta.is_dir() {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("shared store subdirectory is not a directory: {}", subdir_path.display()),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
            Err(err) => return Err(err),
        }

        let keep_bare_name = if keep_path.components().count() == 1 {
            keep_path.file_name()
        } else {
            None
        };

        let mut removed = 0usize;
        for entry_res in fs::read_dir(&subdir_path)? {
            let entry = entry_res?;
            let entry_path = entry.path();
            if entry_path == keep_path {
                continue;
            }
            let os_name = entry.file_name();
            if keep_bare_name.is_some_and(|keep_name| keep_name == os_name.as_os_str()) {
                continue;
            }
            let Some(file_name) = os_name.to_str() else {
                continue;
            };
            if !is_versioned_asset_name(file_name, &sanitized_stem, ext) {
                continue;
            }
            let file_type = entry.file_type()?;
            if file_type.is_symlink() || !file_type.is_file() {
                continue;
            }
            match fs::remove_file(&entry_path) {
                Ok(()) => removed += 1,
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(removed)
    }
}

/// Read-only `MAP_SHARED` memory mapping of an installed shared asset.
///
/// Multiple processes mapping the same shared asset file share the exact same
/// physical Linux page-cache pages. Passing `advise_random = true` invokes
/// `madvise(MADV_RANDOM)` to suppress sequential kernel readahead for large
/// CJK OpenType fonts.
#[cfg(unix)]
pub struct MmapSharedAsset {
    ptr: *mut libc::c_void,
    len: usize,
}

#[cfg(unix)]
// SAFETY: `ptr` is an immutable `PROT_READ | MAP_SHARED` mapping of a
// content-addressed read-only asset, valid for `self.len` bytes until `Drop`.
unsafe impl Send for MmapSharedAsset {}

#[cfg(unix)]
// SAFETY: Shared read-only references to `ptr` cannot race on mutation.
unsafe impl Sync for MmapSharedAsset {}

#[cfg(unix)]
impl MmapSharedAsset {
    /// Open `path` with `O_NOFOLLOW | O_CLOEXEC`, verify no symlink traversal
    /// and that it is a non-empty regular file, and map it `PROT_READ | MAP_SHARED`.
    ///
    /// When `advise_random` is `true`, issues `libc::madvise(ptr, len, libc::MADV_RANDOM)`.
    pub fn open(path: &Path, advise_random: bool) -> io::Result<Self> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

        validate_open_path(path)?;
        reject_symlinks_in_existing_path(path)?;

        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "shared asset path must be a regular file",
            ));
        }
        let len = usize::try_from(meta.len()).map_err(|_| {
            io::Error::new(ErrorKind::InvalidData, "shared asset exceeds address space")
        })?;
        if len == 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "shared asset file is empty",
            ));
        }

        // SAFETY: `file` is a valid open regular file of exact byte length `len`.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        if advise_random {
            // SAFETY: `ptr..ptr + len` is a valid mapping returned by `mmap`.
            unsafe {
                let _ = libc::madvise(ptr, len, libc::MADV_RANDOM);
            }
        }

        Ok(Self { ptr, len })
    }

    /// Borrow the mapped asset bytes.
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `ptr` is valid for `self.len` readable bytes until `Drop`.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }

    /// Return the exact mapped byte length.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Return `true` when the mapped length is zero.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Convert into a shared [`FontBytes`] handle.
    pub fn into_font_bytes(self) -> FontBytes {
        Arc::new(self)
    }
}

#[cfg(unix)]
impl AsRef<[u8]> for MmapSharedAsset {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

#[cfg(unix)]
impl Drop for MmapSharedAsset {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` were returned by a successful `libc::mmap`.
        unsafe {
            let _ = libc::munmap(self.ptr, self.len);
        }
    }
}

#[cfg(not(unix))]
pub struct MmapSharedAsset {
    bytes: Vec<u8>,
}

#[cfg(not(unix))]
impl MmapSharedAsset {
    pub fn open(path: &Path, _advise_random: bool) -> io::Result<Self> {
        validate_open_path(path)?;
        reject_symlinks_in_existing_path(path)?;

        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "shared asset path must be a regular file",
            ));
        }
        let bytes = fs::read(path)?;
        if bytes.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "shared asset file is empty",
            ));
        }
        Ok(Self { bytes })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn into_font_bytes(self) -> FontBytes {
        Arc::new(self)
    }
}

#[cfg(not(unix))]
impl AsRef<[u8]> for MmapSharedAsset {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

fn validate_root_path(root: &Path) -> io::Result<()> {
    if root.as_os_str().is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "shared store root must not be empty",
        ));
    }
    validate_open_path(root)
}

fn validate_open_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "shared asset path must not be empty",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        if path.as_os_str().as_bytes().contains(&0) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "shared asset path must not contain NUL bytes",
            ));
        }
    }
    for component in path.components() {
        if matches!(component, Component::ParentDir) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "shared asset path must not contain parent directory traversal ('..')",
            ));
        }
    }
    Ok(())
}

fn validate_segment(name: &str, label: &str) -> io::Result<()> {
    if name.is_empty() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("shared asset {label} must not be empty"),
        ));
    }
    if name == "." || name == ".." || name.contains("..") {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("shared asset {label} must not contain path traversal"),
        ));
    }
    if name
        .bytes()
        .any(|b| b == b'/' || b == b'\\' || b == 0 || b.is_ascii_control())
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("shared asset {label} contains forbidden path or control characters"),
        ));
    }
    Ok(())
}

fn sanitize_stem(stem: &str) -> io::Result<String> {
    validate_segment(stem, "stem")?;
    if stem.starts_with('.') || stem.ends_with('.') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "shared asset stem must not start or end with '.'",
        ));
    }
    let sanitized: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() || sanitized.bytes().all(|b| b == b'_') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "shared asset stem must contain at least one safe identifier character",
        ));
    }
    Ok(sanitized)
}

fn validate_extension(ext: &str) -> io::Result<()> {
    validate_segment(ext, "extension")?;
    if ext.contains('.')
        || !ext
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "shared asset extension must contain only ASCII alphanumeric, '-', or '_' characters",
        ));
    }
    Ok(())
}

fn is_versioned_asset_name(file_name: &str, sanitized_stem: &str, ext: &str) -> bool {
    let Some(after_stem) = file_name.strip_prefix(sanitized_stem) else {
        return false;
    };
    let Some(after_dot) = after_stem.strip_prefix('.') else {
        return false;
    };
    let Some(before_ext) = after_dot.strip_suffix(ext) else {
        return false;
    };
    let Some(hash) = before_ext.strip_suffix('.') else {
        return false;
    };
    hash.len() == 16 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(target_os = "macos")]
fn is_macos_system_root_symlink(ancestor: &Path) -> bool {
    matches!(
        ancestor.to_str(),
        Some("/var") | Some("/tmp") | Some("/etc")
    ) && fs::read_link(ancestor).ok().is_some_and(|target| {
        matches!(
            target.to_str(),
            Some("private/var") | Some("private/tmp") | Some("private/etc")
        )
    })
}

#[cfg(not(target_os = "macos"))]
fn is_macos_system_root_symlink(_ancestor: &Path) -> bool {
    false
}

/// Verify that no existing component along `path` (including parent components
/// and `path` itself) is a symbolic link.
fn reject_symlinks_in_existing_path(path: &Path) -> io::Result<()> {
    let mut current = PathBuf::new();
    let components: Vec<Component<'_>> = path.components().collect();
    let last_idx = components.len().saturating_sub(1);

    for (idx, comp) in components.into_iter().enumerate() {
        current.push(comp.as_os_str());
        if matches!(comp, Component::RootDir | Component::CurDir) {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if idx < last_idx && is_macos_system_root_symlink(&current) {
                        continue;
                    }
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        format!("symbolic link component is not allowed: {}", current.display()),
                    ));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => break,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn ensure_safe_subdir(root: &Path, subdir: &str) -> io::Result<PathBuf> {
    reject_symlinks_in_existing_path(root)?;

    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("shared store root must be a real directory: {}", root.display()),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(root)?;
            reject_symlinks_in_existing_path(root)?;
        }
        Err(err) => return Err(err),
    }

    let subdir_path = root.join(subdir);
    match fs::symlink_metadata(&subdir_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!(
                        "shared store subdirectory must be a real directory: {}",
                        subdir_path.display()
                    ),
                ));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            match fs::create_dir(&subdir_path) {
                Ok(()) => {}
                Err(create_err) if create_err.kind() == ErrorKind::AlreadyExists => {}
                Err(create_err) => return Err(create_err),
            }
            let meta = fs::symlink_metadata(&subdir_path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!(
                        "shared store subdirectory must be a real directory: {}",
                        subdir_path.display()
                    ),
                ));
            }
        }
        Err(err) => return Err(err),
    }

    Ok(subdir_path)
}

#[cfg(unix)]
fn available_space_bytes(dir: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(dir.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidInput,
            "shared store directory path contains NUL byte",
        )
    })?;
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is NUL-terminated and `vfs` is valid writable storage.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut vfs) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let block_size = if vfs.f_frsize > 0 {
        vfs.f_frsize as u64
    } else {
        vfs.f_bsize as u64
    };
    Ok((vfs.f_bavail as u64).saturating_mul(block_size))
}

#[cfg(not(unix))]
fn available_space_bytes(_dir: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

fn write_atomic_file(pending: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        opts.mode(0o644);
    }

    let mut file = opts.open(pending)?;
    let write_result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o644))?;
        }
        file.sync_data()?;
        Ok(())
    })();

    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(pending);
        return Err(err);
    }

    if let Err(err) = fs::rename(pending, target) {
        let _ = fs::remove_file(pending);
        return Err(err);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otf::sfnt_table_checksum;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> io::Result<Self> {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kindle-fonts-shared-{prefix}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn assert_send_sync<T: Send + Sync>() {}

    fn read_sfnt_table_offsets(data: &[u8]) -> Vec<([u8; 4], u32, u32)> {
        let count = u16::from_be_bytes([data[4], data[5]]) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let rec = 12 + i * 16;
            let tag: [u8; 4] = data[rec..rec + 4].try_into().unwrap();
            let offset = u32::from_be_bytes([
                data[rec + 8],
                data[rec + 9],
                data[rec + 10],
                data[rec + 11],
            ]);
            let length = u32::from_be_bytes([
                data[rec + 12],
                data[rec + 13],
                data[rec + 14],
                data[rec + 15],
            ]);
            out.push((tag, offset, length));
        }
        out
    }

    #[test]
    fn fnv1a_content_hash64_matches_standard_vectors_and_formats_16_hex() {
        assert_eq!(content_hash64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(content_hash64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(content_hash64(b"foobar"), 0x8594_4171_f739_67e8);
        assert_eq!(format_hash16(0x0000_0000_0000_00ab), "00000000000000ab");
        assert_eq!(format_hash16(content_hash64(b"foobar")), "85944171f73967e8");
    }

    #[test]
    fn atomic_install_and_o1_deduplication_preserve_identical_inode() -> io::Result<()> {
        let dir = TempDir::new("dedup")?;
        let store = SharedAssetStore::with_min_free_bytes(dir.path().join("shared"), 0);
        let payload = vec![0x3Cu8; 32 * 1024];

        let first = store.ensure_shared_blob(ASSETS_SUBDIR, "pinyin-dict", "bin", &payload)?;
        assert!(!first.reused);
        assert!(!first.repacked);
        assert_eq!(first.len, payload.len());
        assert_eq!(first.hash64, content_hash64(&payload));
        assert_eq!(
            first.path.file_name().and_then(|n| n.to_str()),
            Some(format!("pinyin-dict.{}.bin", first.hash16()).as_str())
        );
        assert_eq!(fs::read(&first.path)?, payload);

        // No leftover `.pending.*` files.
        let entries: Vec<_> = fs::read_dir(store.root().join(ASSETS_SUBDIR))?
            .map(|r| r.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);

        #[cfg(unix)]
        let ino_first = {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            let meta = fs::symlink_metadata(&first.path)?;
            assert_eq!(meta.permissions().mode() & 0o777, 0o644);
            meta.ino()
        };

        // Second call must hit O(1) dedup and preserve the exact inode.
        let second = store.ensure_shared_blob(ASSETS_SUBDIR, "pinyin-dict", "bin", &payload)?;
        assert!(second.reused);
        assert_eq!(second.path, first.path);
        assert_eq!(second.hash64, first.hash64);
        assert_eq!(second.len, first.len);

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let ino_second = fs::symlink_metadata(&second.path)?.ino();
            assert_eq!(ino_first, ino_second, "O(1) dedup must preserve inode");
        }

        // A truncated/corrupted target file with mismatched length is atomically repaired.
        fs::write(&first.path, b"truncated")?;
        let repaired = store.ensure_shared_blob(ASSETS_SUBDIR, "pinyin-dict", "bin", &payload)?;
        assert!(!repaired.reused);
        assert_eq!(fs::read(&repaired.path)?, payload);

        Ok(())
    }

    #[test]
    fn ensure_repacked_otf_repacks_startup_sans_with_cff_last_and_hmtx_before_cff() -> io::Result<()> {
        let dir = TempDir::new("otf-repack")?;
        let store = SharedAssetStore::with_min_free_bytes(dir.path().join("shared"), 0);

        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/StartupSansSC.otf");
        let raw = fs::read(&fixture)?;
        assert!(raw.starts_with(b"OTTO"));

        let entry = store.ensure_repacked_otf("StartupSansSC", &raw)?;
        assert!(!entry.reused);
        assert!(entry.repacked);
        assert!(entry.path.starts_with(store.root().join(FONTS_SUBDIR)));
        assert_eq!(
            entry.path.file_name().and_then(|n| n.to_str()),
            Some(format!("StartupSansSC.{}.otf", entry.hash16()).as_str())
        );

        let mapped = MmapSharedAsset::open(&entry.path, true)?;
        assert_eq!(mapped.len(), entry.len);
        assert_eq!(sfnt_table_checksum(mapped.as_bytes()), 0xB1B0_AFBA);

        let tables = read_sfnt_table_offsets(mapped.as_bytes());
        assert!(!tables.iter().any(|(tag, _, _)| matches!(tag, b"vhea" | b"vmtx" | b"VORG")));

        let hmtx_off = tables
            .iter()
            .find(|(tag, _, _)| tag == b"hmtx")
            .expect("repacked font must contain hmtx")
            .1;
        let cff_off = tables
            .iter()
            .find(|(tag, _, _)| tag == b"CFF ")
            .expect("repacked font must contain CFF ")
            .1;
        let max_off = tables.iter().map(|(_, off, _)| *off).max().unwrap();

        assert_eq!(cff_off, max_off, "CFF table must be placed last");
        assert!(hmtx_off < cff_off, "hmtx must precede CFF");

        // Second call reuses the repacked inode without rewriting.
        #[cfg(unix)]
        let ino1 = {
            use std::os::unix::fs::MetadataExt;
            fs::symlink_metadata(&entry.path)?.ino()
        };
        let entry2 = store.ensure_repacked_otf("StartupSansSC", &raw)?;
        assert!(entry2.reused);
        assert!(entry2.repacked);
        assert_eq!(entry2.path, entry.path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::symlink_metadata(&entry2.path)?.ino(), ino1);
        }

        // Non-OTTO (TrueType) font bytes are stored as-is without repacking.
        let fake_ttf = b"\x00\x01\x00\x00fake-ttf-payload";
        let ttf_entry = store.ensure_repacked_otf("FallbackTTF", fake_ttf)?;
        assert!(!ttf_entry.repacked);
        assert_eq!(fs::read(&ttf_entry.path)?, fake_ttf);

        Ok(())
    }

    #[test]
    fn mmap_shared_asset_read_back_parity_and_advise_random() -> io::Result<()> {
        assert_send_sync::<MmapSharedAsset>();

        let dir = TempDir::new("mmap")?;
        let store = SharedAssetStore::with_min_free_bytes(dir.path().join("shared"), 0);
        let payload: Vec<u8> = (0usize..16_384)
            .map(|i| (i.wrapping_mul(31) & 0xFF) as u8)
            .collect();
        let entry = store.ensure_shared_blob(ASSETS_SUBDIR, "sample-blob", "dat", &payload)?;

        let mapped_random = MmapSharedAsset::open(&entry.path, true)?;
        assert!(!mapped_random.is_empty());
        assert_eq!(mapped_random.len(), payload.len());
        assert_eq!(mapped_random.as_bytes(), payload.as_slice());
        assert_eq!(mapped_random.as_ref(), payload.as_slice());

        let mapped_seq = entry.open_mmap(false)?;
        assert_eq!(mapped_seq.as_bytes(), payload.as_slice());
        let font_bytes = mapped_seq.into_font_bytes();
        assert_eq!((*font_bytes).as_ref(), payload.as_slice());

        // Empty file must be rejected.
        let empty_path = dir.path().join("empty.bin");
        fs::write(&empty_path, b"")?;
        let err = MmapSharedAsset::open(&empty_path, true).err().unwrap();
        assert_eq!(err.kind(), ErrorKind::InvalidData);

        Ok(())
    }

    #[test]
    fn min_free_bytes_refuses_write_when_space_insufficient() -> io::Result<()> {
        let dir = TempDir::new("space")?;
        let root = dir.path().join("shared");
        let payload = b"shared-payload-bytes";

        let strict_store = SharedAssetStore::with_min_free_bytes(&root, u64::MAX);
        let err = strict_store
            .ensure_shared_blob(ASSETS_SUBDIR, "dict", "bin", payload)
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::StorageFull);

        // Verify no target or `.pending.*` file was left behind.
        let assets_dir = root.join(ASSETS_SUBDIR);
        if assets_dir.exists() {
            assert_eq!(fs::read_dir(&assets_dir)?.count(), 0);
        }

        // Install once with 0 min_free_bytes, then verify O(1) dedup still succeeds
        // even under a store configured with `u64::MAX` min_free_bytes.
        let normal_store = SharedAssetStore::with_min_free_bytes(&root, 0);
        let installed = normal_store.ensure_shared_blob(ASSETS_SUBDIR, "dict", "bin", payload)?;
        assert!(!installed.reused);

        let reused = strict_store.ensure_shared_blob(ASSETS_SUBDIR, "dict", "bin", payload)?;
        assert!(reused.reused);
        assert_eq!(reused.path, installed.path);

        Ok(())
    }

    #[test]
    fn path_traversal_and_symlink_rejection() -> io::Result<()> {
        let dir = TempDir::new("safety")?;
        let store = SharedAssetStore::with_min_free_bytes(dir.path().join("shared"), 0);

        for bad in ["", ".", "..", "../escape", "a/b", "a\\b", "bad\0name", "foo..bar"] {
            assert_eq!(
                store
                    .ensure_shared_blob(bad, "stem", "bin", b"data")
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput,
                "subdir {bad:?} must be rejected"
            );
            assert_eq!(
                store
                    .ensure_shared_blob(ASSETS_SUBDIR, bad, "bin", b"data")
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput,
                "stem {bad:?} must be rejected"
            );
            assert_eq!(
                store
                    .ensure_shared_blob(ASSETS_SUBDIR, "stem", bad, b"data")
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput,
                "ext {bad:?} must be rejected"
            );
        }

        // Root with parent traversal is rejected.
        let bad_root_store =
            SharedAssetStore::with_min_free_bytes(dir.path().join("a/../b"), 0);
        assert_eq!(
            bad_root_store
                .ensure_shared_blob(ASSETS_SUBDIR, "stem", "bin", b"data")
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            // 1. Store root itself is a symlink.
            let real_root = dir.path().join("real-root");
            fs::create_dir_all(&real_root)?;
            let sym_root = dir.path().join("sym-root");
            symlink(&real_root, &sym_root)?;
            let sym_root_store = SharedAssetStore::with_min_free_bytes(&sym_root, 0);
            assert_eq!(
                sym_root_store
                    .ensure_shared_blob(ASSETS_SUBDIR, "stem", "bin", b"data")
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );

            // 2. Parent ancestor of store root is a symlink.
            let nested_under_sym = SharedAssetStore::with_min_free_bytes(sym_root.join("child"), 0);
            assert_eq!(
                nested_under_sym
                    .ensure_shared_blob(ASSETS_SUBDIR, "stem", "bin", b"data")
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );

            // 3. Subdirectory is a symlink.
            let root3 = dir.path().join("root3");
            fs::create_dir_all(&root3)?;
            let real_sub = dir.path().join("real-sub");
            fs::create_dir_all(&real_sub)?;
            symlink(&real_sub, root3.join(FONTS_SUBDIR))?;
            let store3 = SharedAssetStore::with_min_free_bytes(&root3, 0);
            assert_eq!(
                store3
                    .ensure_shared_blob(FONTS_SUBDIR, "font", "otf", b"data")
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );

            // 4. Target file itself is a symlink.
            let root4 = dir.path().join("root4");
            fs::create_dir_all(root4.join(ASSETS_SUBDIR))?;
            let payload = b"symlink-target-test";
            let hash16 = format_hash16(content_hash64(payload));
            let decoy = dir.path().join("decoy.bin");
            fs::write(&decoy, payload)?;
            let sym_target = root4
                .join(ASSETS_SUBDIR)
                .join(format!("item.{hash16}.bin"));
            symlink(&decoy, &sym_target)?;
            let store4 = SharedAssetStore::with_min_free_bytes(&root4, 0);
            assert_eq!(
                store4
                    .ensure_shared_blob(ASSETS_SUBDIR, "item", "bin", payload)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput
            );

            // 5. MmapSharedAsset::open rejects symlink targets and symlink parents.
            assert_eq!(
                MmapSharedAsset::open(&sym_target, true).err().unwrap().kind(),
                ErrorKind::InvalidInput
            );
            fs::write(real_sub.join("f.bin"), b"abc")?;
            assert_eq!(
                MmapSharedAsset::open(&root3.join(FONTS_SUBDIR).join("f.bin"), true)
                    .err()
                    .unwrap()
                    .kind(),
                ErrorKind::InvalidInput
            );
        }

        Ok(())
    }

    #[test]
    fn prune_stale_removes_only_older_versions_of_matching_stem_and_ext() -> io::Result<()> {
        let dir = TempDir::new("prune")?;
        let store = SharedAssetStore::with_min_free_bytes(dir.path().join("shared"), 0);

        let v1 = store.ensure_shared_blob(FONTS_SUBDIR, "NotoSansSC-Regular", "otf", b"version-1")?;
        let v2 = store.ensure_shared_blob(FONTS_SUBDIR, "NotoSansSC-Regular", "otf", b"version-2")?;
        let v3 = store.ensure_shared_blob(FONTS_SUBDIR, "NotoSansSC-Regular", "otf", b"version-3")?;

        // Unrelated stem, unrelated extension, non-versioned file, and in-flight pending file.
        let other_stem =
            store.ensure_shared_blob(FONTS_SUBDIR, "NotoSerifSC-Regular", "otf", b"serif-v1")?;
        let other_ext =
            store.ensure_shared_blob(FONTS_SUBDIR, "NotoSansSC-Regular", "ttf", b"ttf-v1")?;
        let fonts_dir = store.root().join(FONTS_SUBDIR);
        let unrelated_file = fonts_dir.join("README.txt");
        fs::write(&unrelated_file, b"keep me")?;
        let pending_file = fonts_dir.join("NotoSansSC-Regular.0123456789abcdef.otf.pending.99999");
        fs::write(&pending_file, b"in-flight")?;

        let removed =
            store.prune_stale(FONTS_SUBDIR, "NotoSansSC-Regular", "otf", &v3.path)?;
        assert_eq!(removed, 2);

        assert!(!v1.path.exists());
        assert!(!v2.path.exists());
        assert!(v3.path.is_file());
        assert!(other_stem.path.is_file());
        assert!(other_ext.path.is_file());
        assert!(unrelated_file.is_file());
        assert!(pending_file.is_file());

        // Second prune is a no-op.
        assert_eq!(
            store.prune_stale(FONTS_SUBDIR, "NotoSansSC-Regular", "otf", &v3.path)?,
            0
        );

        // Pruning a non-existent subdir succeeds with 0 removed.
        assert_eq!(
            store.prune_stale("missing", "NotoSansSC-Regular", "otf", &v3.path)?,
            0
        );

        Ok(())
    }
}
