// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

/*!
This module contains image and caching related types for the run-time library.
*/

use super::{CachedPath, Image, ImageCacheKey, ImageInner, SharedImageBuffer};
use crate::{SharedString, slice::Slice};

struct ImageWeightInBytes;

impl clru::WeightScale<ImageCacheKey, ImageInner> for ImageWeightInBytes {
    fn weight(&self, _key: &ImageCacheKey, value: &ImageInner) -> usize {
        match value {
            ImageInner::None => 0,
            ImageInner::EmbeddedImage { buffer, .. } => match buffer {
                SharedImageBuffer::RGB8(pixels) => pixels.as_bytes().len(),
                SharedImageBuffer::RGBA8(pixels) => pixels.as_bytes().len(),
                SharedImageBuffer::RGBA8Premultiplied(pixels) => pixels.as_bytes().len(),
            },
            #[cfg(feature = "svg")]
            ImageInner::Svg(_) => 512, // Don't know how to measure the size of the parsed SVG tree...
            #[cfg(target_arch = "wasm32")]
            ImageInner::HTMLImage(_) => 512, // Something... the web browser maintainers its own cache. The purpose of this cache is to reduce the amount of DOM elements.
            ImageInner::StaticTextures(_) => 0,
            ImageInner::BackendStorage(x) => vtable::VRc::borrow(x).size().area() as usize,
            #[cfg(not(target_arch = "wasm32"))]
            ImageInner::BorrowedOpenGLTexture(..) => 0, // Assume storage in GPU memory
            ImageInner::NineSlice(nine) => self.weight(_key, &nine.0),
            #[cfg(any(feature = "unstable-wgpu-28", feature = "unstable-wgpu-29"))]
            ImageInner::WGPUTexture(..) => 0, // The texture is imported from the application and will never reside in our cache.
        }
    }
}

/// Cache used to avoid repeatedly decoding images from disk.
pub(crate) struct ImageCache(
    clru::CLruCache<
        ImageCacheKey,
        ImageInner,
        std::collections::hash_map::RandomState,
        ImageWeightInBytes,
    >,
);

crate::thread_local!(pub(crate) static IMAGE_CACHE: core::cell::RefCell<ImageCache>  =
    core::cell::RefCell::new(
        ImageCache(
            clru::CLruCache::with_config(
                clru::CLruCacheConfig::new(core::num::NonZeroUsize::new(5 * 1024 * 1024).unwrap())
                    .with_scale(ImageWeightInBytes)
            )
        )
    )
);

impl ImageCache {
    // Look up the given image cache key in the image cache and upgrade the weak reference to a strong one if found,
    // otherwise a new image is created/loaded from the given callback.
    fn lookup_image_in_cache_or_create(
        &mut self,
        cache_key: ImageCacheKey,
        image_create_fn: impl Fn(ImageCacheKey) -> Option<ImageInner>,
    ) -> Option<Image> {
        Some(Image(if let Some(entry) = self.0.get(&cache_key) {
            entry.clone()
        } else {
            let new_image = image_create_fn(cache_key.clone())?;
            self.0.put_with_weight(cache_key, new_image.clone()).ok();
            new_image
        }))
    }

    pub(crate) fn load_image_from_path(
        &mut self,
        path: &SharedString,
        _gray8_bounds: Option<(u32, u32)>,
    ) -> Option<Image> {
        if path.is_empty() {
            return None;
        }
        let cache_key = ImageCacheKey::Path(CachedPath::new(path.as_str()));
        #[cfg(target_arch = "wasm32")]
        return self.lookup_image_in_cache_or_create(cache_key, |_| {
            return Some(ImageInner::HTMLImage(vtable::VRc::new(
                super::htmlimage::HTMLImage::new(&path),
            )));
        });
        #[cfg(not(target_arch = "wasm32"))]
        return self.lookup_image_in_cache_or_create(cache_key, |cache_key| {
            #[cfg(feature = "svg")]
            if path.ends_with(".svg") || path.ends_with(".svgz") {
                return Some(ImageInner::Svg(vtable::VRc::new(
                    super::svg::load_from_path(path, cache_key).map_or_else(
                        |err| {
                            crate::debug_log!("Error loading SVG from {}: {}", &path, err);
                            None
                        },
                        Some,
                    )?,
                )));
            }

            decode_raster_path(path.as_str(), _gray8_bounds)
                .map(|buffer| ImageInner::EmbeddedImage { cache_key, buffer })
        });
    }

    pub(crate) fn load_image_from_embedded_data(
        &mut self,
        data: Slice<'static, u8>,
        format: Slice<'_, u8>,
    ) -> Option<Image> {
        let cache_key = ImageCacheKey::from_embedded_image_data(data.as_slice());
        self.lookup_image_in_cache_or_create(cache_key, |cache_key| {
            ImageInner::load_from_data_with_cache_key(cache_key, data, format)
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_raw_gray8_path(path: &str, bounds: (u32, u32)) -> Option<SharedImageBuffer> {
    const MAGIC: &[u8; 4] = b"WRG8";
    const HEADER_LEN: usize = 12;

    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
        return None;
    }
    let width = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if width == 0 || height == 0 || width > bounds.0 || height > bounds.1 {
        return None;
    }
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if bytes.len() != HEADER_LEN.checked_add(pixel_count)? {
        return None;
    }
    let mut rgb = crate::graphics::SharedPixelBuffer::<crate::graphics::Rgb8Pixel>::new(width, height);
    for (dst, &luma) in rgb.make_mut_slice().iter_mut().zip(&bytes[HEADER_LEN..]) {
        *dst = crate::graphics::Rgb8Pixel {
            r: luma,
            g: luma,
            b: luma,
        };
    }
    Some(SharedImageBuffer::RGB8(rgb))
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_raster_path(path: &str, gray8_bounds: Option<(u32, u32)>) -> Option<SharedImageBuffer> {
    if path.ends_with(".g8") {
        return decode_raw_gray8_path(path, gray8_bounds.unwrap_or((2048, 2048)));
    }
    let decoded = if gray8_bounds.is_some() {
        // Read verified bounded cover thumbnails in a single pass to minimize
        // FUSE read round-trips on Kindle user storage before decoding.
        std::fs::read(path)
            .map_err(image::ImageError::IoError)
            .and_then(|bytes| image::load_from_memory(&bytes))
    } else {
        image::open(std::path::Path::new(path))
    };
    decoded.map_or_else(
        |decode_err| {
            crate::debug_log!("Error loading image from {}: {}", path, decode_err);
            None
        },
        |image| {
            let buffer = gray8_bounds
                .and_then(|bounds| super::gray8_thumbnail_rgb(&image, bounds))
                .map(SharedImageBuffer::RGB8)
                .unwrap_or_else(|| super::dynamic_image_to_shared_image_buffer(image));
            Some(buffer)
        },
    )
}

#[cfg(feature = "image-decoders")]
pub(crate) fn load_images_from_paths_batch(
    paths: &[Option<&std::path::Path>],
    bounds: (u32, u32),
) -> alloc::vec::Vec<Option<Image>> {
    #[cfg(target_arch = "wasm32")]
    {
        return paths
            .iter()
            .map(|path| path.and_then(|p| Image::load_from_gray8_thumbnail(p, bounds).ok()))
            .collect();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut results: alloc::vec::Vec<Option<Image>> = alloc::vec![None; paths.len()];
        let mut misses: alloc::vec::Vec<(alloc::vec::Vec<usize>, SharedString, Option<(u32, u32)>)> =
            alloc::vec::Vec::new();
        let mut miss_index_by_path: std::collections::HashMap<SharedString, usize> =
            std::collections::HashMap::new();
        let mut fallback_indices: alloc::vec::Vec<(usize, &std::path::Path)> = alloc::vec::Vec::new();

        IMAGE_CACHE.with(|global_cache| {
            let mut cache = global_cache.borrow_mut();
            for (index, maybe_path) in paths.iter().enumerate() {
                let Some(path) = maybe_path else {
                    continue;
                };
                let Some(path_str) = path.to_str() else {
                    continue;
                };
                if path_str.is_empty() {
                    continue;
                }
                if cfg!(feature = "svg")
                    && (path_str.ends_with(".svg") || path_str.ends_with(".svgz"))
                {
                    fallback_indices.push((index, path));
                    continue;
                }
                let shared: SharedString = path_str.into();
                let cache_key = ImageCacheKey::Path(CachedPath::new(shared.as_str()));
                if let Some(entry) = cache.0.get(&cache_key) {
                    results[index] = Some(Image(entry.clone()));
                } else if let Some(&miss_slot) = miss_index_by_path.get(&shared) {
                    misses[miss_slot].0.push(index);
                } else {
                    let gray8_bounds = (path
                        .extension()
                        .is_some_and(|ext| ext == "png" || ext == "g8"))
                    .then_some(bounds);
                    let slot = misses.len();
                    miss_index_by_path.insert(shared.clone(), slot);
                    misses.push((alloc::vec![index], shared, gray8_bounds));
                }
            }
        });

        for (index, path) in fallback_indices {
            results[index] = Image::load_from_gray8_thumbnail(path, bounds).ok();
        }

        if misses.is_empty() {
            return results;
        }

        let decoded: alloc::vec::Vec<Option<SharedImageBuffer>> = if misses.len() >= 2 {
            let mid = misses.len() / 2;
            let (left, right) = misses.split_at(mid);
            std::thread::scope(|scope| {
                let right_handle = scope.spawn(move || {
                    right
                        .iter()
                        .map(|(_, path, gbounds)| decode_raster_path(path.as_str(), *gbounds))
                        .collect::<alloc::vec::Vec<_>>()
                });
                let mut left_decoded = left
                    .iter()
                    .map(|(_, path, gbounds)| decode_raster_path(path.as_str(), *gbounds))
                    .collect::<alloc::vec::Vec<_>>();
                let right_decoded = right_handle.join().unwrap_or_else(|_| {
                    right
                        .iter()
                        .map(|(_, path, gbounds)| decode_raster_path(path.as_str(), *gbounds))
                        .collect()
                });
                left_decoded.extend(right_decoded);
                left_decoded
            })
        } else {
            misses
                .iter()
                .map(|(_, path, gbounds)| decode_raster_path(path.as_str(), *gbounds))
                .collect()
        };

        IMAGE_CACHE.with(|global_cache| {
            let mut cache = global_cache.borrow_mut();
            for ((indices, path, _), buffer) in misses.into_iter().zip(decoded) {
                let Some(buffer) = buffer else {
                    continue;
                };
                let cache_key = ImageCacheKey::Path(CachedPath::new(path.as_str()));
                let inner = ImageInner::EmbeddedImage {
                    cache_key: cache_key.clone(),
                    buffer,
                };
                let _ = cache.0.put_with_weight(cache_key, inner.clone());
                for index in indices {
                    results[index] = Some(Image(inner.clone()));
                }
            }
        });

        results
    }
}

/// Replace the cached image key with the given value
pub fn replace_cached_image(key: ImageCacheKey, value: ImageInner) {
    if key == ImageCacheKey::Invalid {
        return;
    }
    let _ =
        IMAGE_CACHE.with(|global_cache| global_cache.borrow_mut().0.put_with_weight(key, value));
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::Image;
    use crate::graphics::Rgba8Pixel;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn thumbnail_loader_preserves_the_path_cache() {
        let directory = tempfile::tempdir().unwrap();
        for fast_first in [true, false] {
            let name = if fast_first { "fast.png" } else { "normal.png" };
            let path = directory.path().join(name);
            let gray = image::GrayImage::from_raw(256, 1, (0..=255).collect()).unwrap();
            gray.save(&path).unwrap();
            let (fast, normal) = if fast_first {
                (
                    Image::load_from_gray8_thumbnail(&path, (400, 560)).unwrap(),
                    Image::load_from_path(&path).unwrap(),
                )
            } else {
                let normal = Image::load_from_path(&path).unwrap();
                (Image::load_from_gray8_thumbnail(&path, (400, 560)).unwrap(), normal)
            };
            // Image equality checks shared buffer identity, not just pixels.
            assert_eq!(fast, normal);
            assert_eq!(fast.path(), Some(path.as_path()));
            let rgb = fast.to_rgb8().unwrap();
            assert_eq!((rgb.width(), rgb.height()), (256, 1));
            for (value, pixel) in (0..=255u8).zip(rgb.as_bytes().chunks_exact(3)) {
                assert_eq!(pixel, [value; 3]);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn batch_thumbnail_loader_decodes_in_parallel_and_populates_cache() {
        let directory = tempfile::tempdir().unwrap();
        let mut paths = alloc::vec::Vec::new();
        for i in 0..6u8 {
            let path = directory.path().join(alloc::format!("batch-{i}.png"));
            let gray = image::GrayImage::from_fn(32, 48, |x, y| {
                image::Luma([((x + y) as u8).wrapping_add(i * 19)])
            });
            gray.save(&path).unwrap();
            paths.push(path);
        }
        let missing = directory.path().join("missing.png");
        let query: alloc::vec::Vec<Option<&std::path::Path>> = alloc::vec![
            Some(paths[0].as_path()),
            None,
            Some(paths[1].as_path()),
            Some(paths[0].as_path()), // duplicate path in same batch
            Some(missing.as_path()),
            Some(paths[2].as_path()),
            Some(paths[3].as_path()),
            Some(paths[4].as_path()),
            Some(paths[5].as_path()),
        ];
        let loaded = Image::load_from_gray8_thumbnails_batch(&query, (400, 560));
        assert_eq!(loaded.len(), query.len());
        assert!(loaded[1].is_none());
        assert!(loaded[4].is_none());
        assert_eq!(loaded[0], loaded[3]);
        // Subsequent single-image lookup hits the same cached entry.
        for (idx, path) in [(0, &paths[0]), (2, &paths[1]), (5, &paths[2]), (8, &paths[5])] {
            let image = loaded[idx].as_ref().unwrap();
            assert_eq!(image, &Image::load_from_gray8_thumbnail(path, (400, 560)).unwrap());
            let rgb = image.to_rgb8().unwrap();
            assert_eq!((rgb.width(), rgb.height()), (32, 48));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn thumbnail_loader_keeps_general_png_and_decode_failure_behavior() {
        let directory = tempfile::tempdir().unwrap();
        let rgba = image::RgbaImage::from_pixel(2, 3, image::Rgba([86, 20, 191, 55]));
        let fast = directory.path().join("alpha.png");
        let general = directory.path().join("general.png");
        rgba.save(&fast).unwrap();
        rgba.save(&general).unwrap();
        let fast = Image::load_from_gray8_thumbnail(&fast, (400, 560)).unwrap();
        let general = Image::load_from_path(&general).unwrap();
        let fast = fast.to_rgba8_premultiplied().unwrap();
        let general = general.to_rgba8_premultiplied().unwrap();
        assert_eq!(fast.size(), general.size());
        assert_eq!(fast.as_bytes(), general.as_bytes());

        let invalid = directory.path().join("invalid.png");
        std::fs::write(&invalid, b"not a PNG").unwrap();
        assert!(Image::load_from_gray8_thumbnail(&invalid, (400, 560)).is_err());
        assert!(Image::load_from_path(&invalid).is_err());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn raw_gray8_thumbnail_loader_batch_and_cached_rgb8_preserve_pixels_and_cache() {
        let directory = tempfile::tempdir().unwrap();
        let make_g8 = |width: u32, height: u32, pixels: &[u8]| -> alloc::vec::Vec<u8> {
            let mut out = alloc::vec::Vec::with_capacity(12 + pixels.len());
            out.extend_from_slice(b"WRG8");
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            out.extend_from_slice(pixels);
            out
        };

        let ramp: alloc::vec::Vec<u8> = (0..=255u8).collect();
        let single_path = directory.path().join("ramp.g8");
        std::fs::write(&single_path, make_g8(256, 1, &ramp)).unwrap();

        let loaded = Image::load_from_gray8_thumbnail(&single_path, (400, 560)).unwrap();
        let via_path = Image::load_from_path(&single_path).unwrap();
        assert_eq!(loaded, via_path);
        assert_eq!(loaded.path(), Some(single_path.as_path()));
        let rgb = loaded.to_rgb8().unwrap();
        assert_eq!((rgb.width(), rgb.height()), (256, 1));
        for (value, pixel) in (0..=255u8).zip(rgb.as_bytes().chunks_exact(3)) {
            assert_eq!(pixel, [value; 3]);
        }

        // Batch loading `.g8` files populates the cache and handles duplicates/invalid files.
        let mut batch_paths = alloc::vec::Vec::new();
        for i in 0..4u8 {
            let path = directory.path().join(alloc::format!("raw-{i}.g8"));
            let pixels: alloc::vec::Vec<u8> =
                (0..(16 * 24)).map(|p| ((p as u8).wrapping_add(i * 17)) & 0xf0).collect();
            std::fs::write(&path, make_g8(16, 24, &pixels)).unwrap();
            batch_paths.push(path);
        }
        let truncated = directory.path().join("truncated.g8");
        std::fs::write(&truncated, make_g8(16, 24, &[0u8; 10])).unwrap();
        let oversized = directory.path().join("oversized.g8");
        std::fs::write(&oversized, make_g8(401, 1, &[0u8; 401])).unwrap();

        let query: alloc::vec::Vec<Option<&std::path::Path>> = alloc::vec![
            Some(batch_paths[0].as_path()),
            Some(batch_paths[1].as_path()),
            Some(batch_paths[0].as_path()),
            Some(truncated.as_path()),
            Some(oversized.as_path()),
            Some(batch_paths[2].as_path()),
            Some(batch_paths[3].as_path()),
        ];
        let batch = Image::load_from_gray8_thumbnails_batch(&query, (400, 560));
        assert_eq!(batch[0], batch[2]);
        assert!(batch[3].is_none());
        assert!(batch[4].is_none());
        for (idx, path) in [(0, &batch_paths[0]), (1, &batch_paths[1]), (5, &batch_paths[2]), (6, &batch_paths[3])] {
            let img = batch[idx].as_ref().unwrap();
            assert_eq!(img, &Image::load_from_gray8_thumbnail(path, (400, 560)).unwrap());
        }

        // `from_cached_rgb8` populates IMAGE_CACHE so `load_from_path` hits RAM directly.
        let preloaded_path = directory.path().join("preloaded-only.g8");
        let mut preloaded_buf =
            crate::graphics::SharedPixelBuffer::<crate::graphics::Rgb8Pixel>::new(2, 2);
        for pixel in preloaded_buf.make_mut_slice() {
            *pixel = crate::graphics::Rgb8Pixel { r: 119, g: 119, b: 119 };
        }
        let preloaded = Image::from_cached_rgb8(&preloaded_path, preloaded_buf);
        assert_eq!(preloaded.path(), Some(preloaded_path.as_path()));
        // File does not even exist on disk; cache hit returns the exact same image.
        let hit = Image::load_from_path(&preloaded_path).unwrap();
        assert_eq!(preloaded, hit);
    }

    #[test]
    fn test_path_cache_invalidation() {
        let temp_dir = tempfile::tempdir().unwrap();

        let test_path = [temp_dir.path(), std::path::Path::new("testfile.png")]
            .iter()
            .collect::<std::path::PathBuf>();

        let red_image = image::RgbImage::from_pixel(10, 10, image::Rgb([255, 0, 0]));
        red_image.save(&test_path).unwrap();
        let red_slint_image = crate::graphics::Image::load_from_path(&test_path).unwrap();
        let buffer = red_slint_image.to_rgba8().unwrap();
        assert!(
            buffer
                .as_slice()
                .iter()
                .all(|pixel| *pixel == Rgba8Pixel { r: 255, g: 0, b: 0, a: 255 })
        );

        let green_image = image::RgbImage::from_pixel(10, 10, image::Rgb([0, 255, 0]));

        std::thread::sleep(std::time::Duration::from_secs(2));

        green_image.save(&test_path).unwrap();

        /* Can't use this until we use Rust 1.78
        let mod_time = std::fs::metadata(&test_path).unwrap().modified().unwrap();
        std::fs::File::options()
            .write(true)
            .open(&test_path)
            .unwrap()
            .set_modified(mod_time.checked_add(std::time::Duration::from_secs(2)).unwrap())
            .unwrap();
        */

        let green_slint_image = crate::graphics::Image::load_from_path(&test_path).unwrap();
        let buffer = green_slint_image.to_rgba8().unwrap();
        assert!(
            buffer
                .as_slice()
                .iter()
                .all(|pixel| *pixel == Rgba8Pixel { r: 0, g: 255, b: 0, a: 255 })
        );
    }
}
