//! Unified `KTHM` `.g8` pre-resized cover thumbnail disk + RAM store
//! (`CoverThumbStore`) with bounded RAM LRU ([`WeightedLru`]) and bounded disk
//! LRU eviction ([`DiskCache`]).
//!
//! Every returned [`GrayImageRef`] is strictly tagged with
//! [`SurfaceClass::PhotoRaw`] so E-ink waveform arbitration always uses `>= GC16`
//! / 4px-aligned `GL16` and never corrupts covers with binary `DU` updates.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use kindle_eink_ui::types::{GrayImageRef, SurfaceClass};
use kindle_hw::disk_cache::{DiskCache, DiskCacheConfig, MaintenanceRequest, MaintenanceResult};
use kindle_hw::weighted_lru::{OversizePolicy, WeightedLru};
use kindle_imaging::{
    FitMode, FitOptions, SourceRect, SpatialDither, apply_spatial_dither, plan_image_fit,
    resize_gray_triangle_q15,
};

/// 4-byte file header magic for pre-resized Gray8 Kindle cover thumbnails.
pub const KTHM_MAGIC: &[u8; 4] = b"KTHM";
const KTHM_VERSION: u16 = 1;
const KTHM_HEADER_BYTES: usize = 16;
const MAX_THUMB_SIDE: u32 = 2048;

pub const DEFAULT_THUMB_RAM_BUDGET_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_THUMB_DISK_BUDGET_BYTES: u64 = 32 * 1024 * 1024;
pub const DEFAULT_THUMB_DISK_FILE_LIMIT: usize = 512;
pub const DEFAULT_THUMB_MAX_OBJECT_BYTES: u64 = 2 * 1024 * 1024;

/// Configuration for [`CoverThumbStore`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverThumbConfig {
    pub ram_budget_bytes: usize,
    pub ram_max_entries: Option<usize>,
    pub disk_budget_bytes: u64,
    pub disk_file_limit: usize,
    pub max_thumb_bytes: u64,
    /// Trigger automatic bounded disk LRU maintenance after this many writes.
    pub maintenance_every_writes: usize,
}

impl Default for CoverThumbConfig {
    fn default() -> Self {
        Self {
            ram_budget_bytes: DEFAULT_THUMB_RAM_BUDGET_BYTES,
            ram_max_entries: Some(128),
            disk_budget_bytes: DEFAULT_THUMB_DISK_BUDGET_BYTES,
            disk_file_limit: DEFAULT_THUMB_DISK_FILE_LIMIT,
            max_thumb_bytes: DEFAULT_THUMB_MAX_OBJECT_BYTES,
            maintenance_every_writes: 16,
        }
    }
}

impl CoverThumbConfig {
    /// Conservative RAM/disk thumbnail budgets tuned for Kindle Paperwhite 6.
    pub fn for_kpw6() -> Self {
        Self {
            ram_budget_bytes: 6 * 1024 * 1024,
            ram_max_entries: Some(96),
            disk_budget_bytes: 24 * 1024 * 1024,
            disk_file_limit: 384,
            ..Self::default()
        }
    }

    /// Expanded RAM/disk thumbnail budgets tuned for Kindle Scribe.
    pub fn for_scribe() -> Self {
        Self {
            ram_budget_bytes: 12 * 1024 * 1024,
            ram_max_entries: Some(192),
            disk_budget_bytes: 48 * 1024 * 1024,
            disk_file_limit: 768,
            ..Self::default()
        }
    }
}

/// Errors returned when encoding or decoding `KTHM` `.g8` payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThumbError {
    TruncatedHeader,
    InvalidMagic,
    UnsupportedVersion(u16),
    InvalidDimensions,
    PayloadSizeMismatch,
}

impl fmt::Display for ThumbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => f.write_str("KTHM thumbnail shorter than 16-byte header"),
            Self::InvalidMagic => f.write_str("invalid KTHM thumbnail magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported KTHM version: {v}"),
            Self::InvalidDimensions => f.write_str("invalid KTHM thumbnail dimensions"),
            Self::PayloadSizeMismatch => {
                f.write_str("KTHM pixel payload length does not match width * height")
            }
        }
    }
}

impl std::error::Error for ThumbError {}

/// Encode canonical Gray8 pixels into the 16-byte-header `KTHM` `.g8` format.
pub fn encode_kthm(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, ThumbError> {
    if width == 0 || height == 0 || width > MAX_THUMB_SIDE || height > MAX_THUMB_SIDE {
        return Err(ThumbError::InvalidDimensions);
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ThumbError::InvalidDimensions)?;
    if pixels.len() != expected {
        return Err(ThumbError::PayloadSizeMismatch);
    }
    let mut out = Vec::with_capacity(KTHM_HEADER_BYTES + expected);
    out.extend_from_slice(KTHM_MAGIC);
    out.extend_from_slice(&KTHM_VERSION.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(pixels);
    Ok(out)
}

/// Decode a `KTHM` `.g8` payload back into `(width, height, gray8_pixels)`.
pub fn decode_kthm(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), ThumbError> {
    if bytes.len() < KTHM_HEADER_BYTES {
        return Err(ThumbError::TruncatedHeader);
    }
    if &bytes[0..4] != KTHM_MAGIC {
        return Err(ThumbError::InvalidMagic);
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != KTHM_VERSION {
        return Err(ThumbError::UnsupportedVersion(version));
    }
    let width = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let height = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    if width == 0 || height == 0 || width > MAX_THUMB_SIDE || height > MAX_THUMB_SIDE {
        return Err(ThumbError::InvalidDimensions);
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ThumbError::InvalidDimensions)?;
    if bytes.len() != KTHM_HEADER_BYTES + expected {
        return Err(ThumbError::PayloadSizeMismatch);
    }
    Ok((width, height, bytes[KTHM_HEADER_BYTES..].to_vec()))
}

/// Deterministic content-addressed `.g8` filename (`<64-lower-hex>.g8`) for a
/// logical `(cover_key, target_w, target_h)` tuple.
pub fn thumb_cache_filename(cover_key: &str, target_w: u32, target_h: u32) -> String {
    let mut input = Vec::with_capacity(cover_key.len() + 16);
    input.extend_from_slice(b"kthm-v1:");
    input.extend_from_slice(&target_w.to_le_bytes());
    input.extend_from_slice(&target_h.to_le_bytes());
    input.extend_from_slice(cover_key.as_bytes());
    let digest = sha256(&input);
    let mut name = String::with_capacity(67);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 0x0f) as usize] as char);
    }
    name.push_str(".g8");
    name
}

/// Two-tier RAM + disk cover thumbnail cache storing pre-resized `KTHM` `.g8`
/// files with strict RAM LRU and FAT32-safe bounded disk LRU eviction.
pub struct CoverThumbStore {
    ram: WeightedLru<String, GrayImageRef>,
    disk: DiskCache,
    config: CoverThumbConfig,
    pending_touches: BTreeMap<String, SystemTime>,
    writes_since_maintenance: usize,
    next_generation: u64,
}

impl CoverThumbStore {
    pub fn new(cache_dir: impl Into<PathBuf>, config: CoverThumbConfig) -> Self {
        let disk_cfg = DiskCacheConfig {
            extension: ".g8".to_owned(),
            temp_prefix: ".kthm-".to_owned(),
            budget_bytes: config.disk_budget_bytes,
            file_limit: config.disk_file_limit,
            max_object_bytes: config.max_thumb_bytes,
        };
        Self {
            ram: WeightedLru::new(config.ram_budget_bytes, config.ram_max_entries),
            disk: DiskCache::new(cache_dir, disk_cfg),
            config,
            pending_touches: BTreeMap::new(),
            writes_since_maintenance: 0,
            next_generation: 1,
        }
    }

    pub fn cache_dir(&self) -> &Path {
        self.disk.root()
    }

    pub fn ram_bytes(&self) -> usize {
        self.ram.total_bytes()
    }

    pub fn ram_entries(&self) -> usize {
        self.ram.len()
    }

    pub fn clear_ram(&mut self) {
        self.ram.clear();
    }

    /// Look up a pre-resized cover thumbnail in RAM first, then on disk.
    /// Returned [`GrayImageRef`] is always tagged [`SurfaceClass::PhotoRaw`].
    pub fn get(
        &mut self,
        cover_key: &str,
        target_w: u32,
        target_h: u32,
    ) -> io::Result<Option<GrayImageRef>> {
        let filename = thumb_cache_filename(cover_key, target_w, target_h);
        if let Some(cached) = self.ram.get(&filename).cloned() {
            return Ok(Some(cached));
        }

        let Some(raw) = self.disk.read_bytes(&filename)? else {
            return Ok(None);
        };
        let Ok((width, height, pixels)) = decode_kthm(&raw) else {
            // Silently ignore corrupt on-disk entries so caller can re-generate.
            return Ok(None);
        };
        self.pending_touches.insert(filename.clone(), SystemTime::now());
        let img = self.wrap_photo_ref(pixels, width, height);
        let weight = img.pixels.len();
        self.ram
            .insert(filename, img.clone(), weight, OversizePolicy::RemoveExisting);
        Ok(Some(img))
    }

    /// Store an already-sized canonical Gray8 cover thumbnail in both RAM LRU
    /// and bounded disk cache, always tagged [`SurfaceClass::PhotoRaw`].
    pub fn put_gray8(
        &mut self,
        cover_key: &str,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> io::Result<GrayImageRef> {
        let filename = thumb_cache_filename(cover_key, width, height);
        let encoded = encode_kthm(width, height, &pixels)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
        self.disk.write_bytes(&filename, &encoded)?;

        let img = self.wrap_photo_ref(pixels, width, height);
        let weight = img.pixels.len();
        self.ram
            .insert(filename, img.clone(), weight, OversizePolicy::RemoveExisting);

        self.writes_since_maintenance = self.writes_since_maintenance.saturating_add(1);
        if self.config.maintenance_every_writes > 0
            && self.writes_since_maintenance >= self.config.maintenance_every_writes
        {
            let _ = self.run_disk_maintenance(&[]);
        }
        Ok(img)
    }

    /// Center-crop (`FitMode::Cover`), Q15-Triangle-resize, spatially dither,
    /// and store a source Gray8 cover image into the `.g8` disk + RAM cache.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_and_put(
        &mut self,
        cover_key: &str,
        src_gray: &[u8],
        src_w: u32,
        src_h: u32,
        target_w: u32,
        target_h: u32,
        dither: SpatialDither,
    ) -> io::Result<GrayImageRef> {
        let plan = plan_image_fit(
            src_w,
            src_h,
            target_w,
            target_h,
            FitMode::Cover,
            FitOptions {
                allow_upscale: true,
            },
        )
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "zero cover dimension"))?;

        let crop = SourceRect {
            x: plan.src_crop.x,
            y: plan.src_crop.y,
            width: plan.src_crop.width,
            height: plan.src_crop.height,
        };
        let mut resized =
            resize_gray_triangle_q15(src_gray, src_w, src_h, crop, plan.dst_width, plan.dst_height)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
        apply_spatial_dither(
            &mut resized,
            plan.dst_width as usize,
            plan.dst_height as usize,
            dither,
        )
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;

        // Key the cache entry by caller's requested `(target_w, target_h)` so
        // `get(cover_key, target_w, target_h)` always hits cleanly.
        let filename = thumb_cache_filename(cover_key, target_w, target_h);
        let encoded = encode_kthm(plan.dst_width, plan.dst_height, &resized)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
        self.disk.write_bytes(&filename, &encoded)?;

        let img = self.wrap_photo_ref(resized, plan.dst_width, plan.dst_height);
        let weight = img.pixels.len();
        self.ram
            .insert(filename, img.clone(), weight, OversizePolicy::RemoveExisting);

        self.writes_since_maintenance = self.writes_since_maintenance.saturating_add(1);
        if self.config.maintenance_every_writes > 0
            && self.writes_since_maintenance >= self.config.maintenance_every_writes
        {
            let _ = self.run_disk_maintenance(&[]);
        }
        Ok(img)
    }

    /// Flush batched disk mtime touches and evict oldest `.g8` files whenever
    /// disk usage exceeds `disk_budget_bytes` or `disk_file_limit`.
    pub fn run_disk_maintenance(
        &mut self,
        protected_keys: &[(&str, u32, u32)],
    ) -> io::Result<MaintenanceResult> {
        let mut protected = BTreeSet::new();
        for &(key, w, h) in protected_keys {
            protected.insert(thumb_cache_filename(key, w, h));
        }
        let request = MaintenanceRequest {
            touches: std::mem::take(&mut self.pending_touches),
            protected,
        };
        let result = self.disk.maintain(&request)?;
        self.writes_since_maintenance = 0;
        Ok(result)
    }

    fn wrap_photo_ref(&mut self, pixels: Vec<u8>, width: u32, height: u32) -> GrayImageRef {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        GrayImageRef::new(
            Arc::from(pixels),
            width,
            height,
            generation,
            SurfaceClass::PhotoRaw,
        )
    }
}

/// Pure-std FIPS 180-4 SHA-256 for deterministic 64-hex `DiskCache` filenames.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).next_multiple_of(64));
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn temp_cache_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "kindle-comic-kit-{tag}-{}-{stamp}",
            std::process::id()
        ))
    }

    #[test]
    fn kthm_codec_roundtrip_and_photo_raw_surface_class() {
        let pixels: Vec<u8> = (0..(16 * 24)).map(|i| (i & 0xFF) as u8).collect();
        let encoded = encode_kthm(16, 24, &pixels).expect("encode kthm");
        assert_eq!(&encoded[..4], KTHM_MAGIC);
        let (w, h, decoded) = decode_kthm(&encoded).expect("decode kthm");
        assert_eq!((w, h), (16, 24));
        assert_eq!(decoded, pixels);

        assert_eq!(decode_kthm(b"NOPE012345678901"), Err(ThumbError::InvalidMagic));
    }

    #[test]
    fn thumb_store_enforces_ram_lru_disk_lru_and_tags_photo_raw() {
        let dir = temp_cache_dir("thumbs");
        let cfg = CoverThumbConfig {
            ram_budget_bytes: 2 * 32 * 32, // room for exactly 2 thumbnails in RAM
            ram_max_entries: Some(2),
            disk_budget_bytes: 2 * (KTHM_HEADER_BYTES as u64 + 32 * 32), // room for 2 files on disk
            disk_file_limit: 2,
            max_thumb_bytes: 64 * 1024,
            maintenance_every_writes: 0, // invoke explicitly to verify eviction deterministically
        };
        let mut store = CoverThumbStore::new(&dir, cfg);

        let img_a = store
            .put_gray8("comic-a", 32, 32, vec![17u8; 32 * 32])
            .expect("put a");
        assert_eq!(img_a.class, SurfaceClass::PhotoRaw);

        std::thread::sleep(Duration::from_millis(15));
        let img_b = store
            .put_gray8("comic-b", 32, 32, vec![51u8; 32 * 32])
            .expect("put b");
        assert_eq!(img_b.class, SurfaceClass::PhotoRaw);

        std::thread::sleep(Duration::from_millis(15));
        let img_c = store
            .put_gray8("comic-c", 32, 32, vec![102u8; 32 * 32])
            .expect("put c");
        assert_eq!(img_c.class, SurfaceClass::PhotoRaw);

        // RAM LRU evicted oldest entry (`comic-a`).
        assert_eq!(store.ram_entries(), 2);
        assert!(store.ram_bytes() <= 2 * 32 * 32);

        // Disk LRU maintenance evicts oldest file (`comic-a`) when protecting `comic-c`.
        let maint = store
            .run_disk_maintenance(&[("comic-c", 32, 32)])
            .expect("run maintenance");
        assert_eq!(maint.evicted.len(), 1);
        assert_eq!(maint.evicted[0], thumb_cache_filename("comic-a", 32, 32));

        // Clear RAM and verify disk hit still loads with `SurfaceClass::PhotoRaw`.
        store.clear_ram();
        assert_eq!(store.ram_entries(), 0);
        let reloaded = store
            .get("comic-c", 32, 32)
            .expect("read from disk")
            .expect("comic-c present");
        assert_eq!(reloaded.class, SurfaceClass::PhotoRaw);
        assert_eq!(reloaded.pixels[0], 102);

        // `prepare_and_put` resizes, dithers, and tags PhotoRaw.
        let src = vec![120u8; 64 * 96];
        let prepared = store
            .prepare_and_put("comic-d", &src, 64, 96, 24, 36, SpatialDither::Bayer8)
            .expect("prepare_and_put");
        assert_eq!(prepared.class, SurfaceClass::PhotoRaw);
        assert_eq!((prepared.width, prepared.height), (24, 36));
        assert!(prepared.pixels.iter().all(|&p| p % 17 == 0));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
