// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

use core::num::NonZeroU16;

use alloc::rc::Rc;
use alloc::vec::Vec;
use skrifa::MetadataProvider;

use crate::PhysicalLength;
use crate::fixed::Fixed;
use i_slint_common::sharedfontique::fontique;
use i_slint_core::lengths::PhysicalPx;
use i_slint_core::textlayout::{Glyph, TextShaper};

use super::RenderableVectorGlyph;

// A length in font design space.
struct FontUnit;
type FontLength = euclid::Length<i32, FontUnit>;
type FontScaleFactor = euclid::Scale<f32, FontUnit, PhysicalPx>;

/// Cache key includes blob id, font index, pixel size, glyph id, and a hash of normalized
/// variation coordinates so that different variable font instances produce distinct cache entries.
type GlyphCacheKey = (u64, u32, PhysicalLength, core::num::NonZeroU16, u64);

struct RenderableGlyphWeightScale;

impl clru::WeightScale<GlyphCacheKey, RenderableVectorGlyph> for RenderableGlyphWeightScale {
    fn weight(&self, _: &GlyphCacheKey, value: &RenderableVectorGlyph) -> usize {
        value.alpha_map.len()
    }
}

type GlyphCache = clru::CLruCache<
    GlyphCacheKey,
    RenderableVectorGlyph,
    std::collections::hash_map::RandomState,
    RenderableGlyphWeightScale,
>;

i_slint_core::thread_local!(static GLYPH_CACHE: core::cell::RefCell<GlyphCache>  =
    core::cell::RefCell::new(
        clru::CLruCache::with_config(
            clru::CLruCacheConfig::new(core::num::NonZeroUsize::new(8 * 1024 * 1024).unwrap())
                .with_scale(RenderableGlyphWeightScale)
        )
    )
);

i_slint_core::thread_local!(static GLYPH_CACHE_TRACKED_MISSES: core::cell::Cell<usize> =
    const { core::cell::Cell::new(0) }
);

/// Borrowed record `(font_slot, font_index, pixel_size, glyph_id, left, top, width, height, alpha_map)`.
pub(crate) type BorrowedGlyphRecord<'a> = (u8, u16, i16, u16, i16, i16, u16, u16, &'a [u8]);

/// Owned record `(font_slot, font_index, pixel_size, glyph_id, left, top, width, height, alpha_map)`.
pub(crate) type OwnedGlyphRecord = (u8, u16, i16, u16, i16, i16, u16, u16, Vec<u8>);

pub(crate) fn load_cached_glyphs(
    font_blob_ids: &[u64],
    entries: &[BorrowedGlyphRecord<'_>],
) -> usize {
    let coords_hash = hash_coords(&[]);
    let mut loaded = 0usize;
    GLYPH_CACHE_TRACKED_MISSES.with(|misses| misses.set(0));
    GLYPH_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        for &(font_slot, font_index, pixel_size, glyph_id, left, top, width, height, alpha) in
            entries
        {
            let Some(&blob_id) = font_blob_ids.get(font_slot as usize) else {
                continue;
            };
            let Some(glyph_id) = NonZeroU16::new(glyph_id) else {
                continue;
            };
            if pixel_size <= 0 || width > i16::MAX as u16 || height > i16::MAX as u16 {
                continue;
            }
            let expected_len = (width as usize).saturating_mul(height as usize);
            if alpha.len() != expected_len {
                continue;
            }
            let cache_key = (
                blob_id,
                u32::from(font_index),
                PhysicalLength::new(pixel_size),
                glyph_id,
                coords_hash,
            );
            let alpha_map: Rc<[u8]> = alpha.into();
            let glyph = RenderableVectorGlyph {
                x: Fixed::from_integer(i32::from(left)),
                y: Fixed::from_integer(i32::from(top) - i32::from(height)),
                width: PhysicalLength::new(width as i16),
                height: PhysicalLength::new(height as i16),
                alpha_map,
                pixel_stride: width,
                glyph_origin_x: f32::from(left),
            };
            if cache.put_with_weight(cache_key, glyph).is_ok() {
                loaded += 1;
            }
        }
    });
    loaded
}

pub(crate) fn snapshot_cached_glyphs(
    font_blob_ids: &[u64],
    max_entries: usize,
    max_bytes: usize,
) -> (Vec<OwnedGlyphRecord>, usize) {
    let coords_hash = hash_coords(&[]);
    let misses = GLYPH_CACHE_TRACKED_MISSES.with(|m| m.get());
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    GLYPH_CACHE.with(|cache| {
        let cache = cache.borrow();
        for (&(blob_id, font_index, pixel_size, glyph_id, entry_coords_hash), glyph) in cache.iter()
        {
            if entries.len() >= max_entries {
                break;
            }
            if entry_coords_hash != coords_hash {
                continue;
            }
            let Some(font_slot) = font_blob_ids.iter().position(|&id| id == blob_id) else {
                continue;
            };
            let Ok(font_slot) = u8::try_from(font_slot) else {
                continue;
            };
            let Ok(font_index) = u16::try_from(font_index) else {
                continue;
            };
            let Ok(width) = u16::try_from(glyph.width.get()) else {
                continue;
            };
            let Ok(height) = u16::try_from(glyph.height.get()) else {
                continue;
            };
            let left_i32 = glyph.x.truncate();
            let top_i32 = glyph.y.truncate() + i32::from(height);
            let (Ok(left), Ok(top)) = (i16::try_from(left_i32), i16::try_from(top_i32)) else {
                continue;
            };
            let expected_len = (width as usize).saturating_mul(height as usize);
            if glyph.alpha_map.len() != expected_len || glyph.pixel_stride != width {
                continue;
            }
            if total_bytes.saturating_add(expected_len) > max_bytes {
                continue;
            }
            total_bytes += expected_len;
            entries.push((
                font_slot,
                font_index,
                pixel_size.get(),
                glyph_id.get(),
                left,
                top,
                width,
                height,
                glyph.alpha_map.to_vec(),
            ));
        }
    });
    (entries, misses)
}

pub struct VectorFont {
    font_index: u32,
    font_blob: fontique::Blob<u8>,
    swash_key: swash::CacheKey,
    swash_offset: u32,
    ascender: PhysicalLength,
    descender: PhysicalLength,
    height: PhysicalLength,
    pixel_size: PhysicalLength,
    x_height: PhysicalLength,
    cap_height: PhysicalLength,
    /// Normalized variation coordinates (F2Dot14, fvar axis order) for variable font rendering.
    normalized_coords: Vec<i16>,
    /// Hash of normalized_coords for use in the glyph cache key.
    coords_hash: u64,
}

fn hash_coords(coords: &[i16]) -> u64 {
    use core::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    coords.hash(&mut hasher);
    hasher.finish()
}

impl VectorFont {
    fn swash_font_ref(&self) -> swash::FontRef<'_> {
        swash::FontRef {
            data: self.font_blob.data(),
            offset: self.swash_offset,
            key: self.swash_key,
        }
    }

    pub fn new(
        font: fontique::QueryFont,
        swash_key: swash::CacheKey,
        swash_offset: u32,
        pixel_size: PhysicalLength,
    ) -> Self {
        Self::new_from_blob_and_index(font.blob, font.index, swash_key, swash_offset, pixel_size)
    }

    pub fn new_from_blob_and_index(
        font_blob: fontique::Blob<u8>,
        font_index: u32,
        swash_key: swash::CacheKey,
        swash_offset: u32,
        pixel_size: PhysicalLength,
    ) -> Self {
        Self::new_from_blob_and_index_with_coords(
            font_blob,
            font_index,
            swash_key,
            swash_offset,
            pixel_size,
            &[],
        )
    }

    pub fn new_from_blob_and_index_with_coords(
        font_blob: fontique::Blob<u8>,
        font_index: u32,
        swash_key: swash::CacheKey,
        swash_offset: u32,
        pixel_size: PhysicalLength,
        normalized_coords: &[i16],
    ) -> Self {
        let face = skrifa::FontRef::from_index(font_blob.data(), font_index).unwrap();

        let skrifa_coords: Vec<skrifa::instance::NormalizedCoord> = normalized_coords
            .iter()
            .map(|&c| skrifa::instance::NormalizedCoord::from_bits(c))
            .collect();
        let location = skrifa::instance::LocationRef::new(&skrifa_coords);

        let metrics = face.metrics(skrifa::instance::Size::unscaled(), location);

        let ascender = FontLength::new(metrics.ascent as _);
        let descender = FontLength::new(metrics.descent as _);
        let height = FontLength::new((metrics.ascent - metrics.descent) as _);
        let x_height = FontLength::new(metrics.x_height.unwrap_or_default() as _);
        let cap_height = FontLength::new(metrics.cap_height.unwrap_or_default() as _);
        let units_per_em = metrics.units_per_em;
        let scale = FontScaleFactor::new(pixel_size.get() as f32 / units_per_em as f32);
        let coords_hash = hash_coords(normalized_coords);
        Self {
            font_index,
            font_blob,
            swash_key,
            swash_offset,
            ascender: (ascender.cast() * scale).cast(),
            descender: (descender.cast() * scale).cast(),
            height: (height.cast() * scale).cast(),
            pixel_size,
            x_height: (x_height.cast() * scale).cast(),
            cap_height: (cap_height.cast() * scale).cast(),
            normalized_coords: normalized_coords.to_vec(),
            coords_hash,
        }
    }

    pub fn render_vector_glyph(
        &self,
        glyph_id: core::num::NonZeroU16,
        slint_context: &i_slint_core::SlintContext,
    ) -> Option<RenderableVectorGlyph> {
        render_vector_glyph_direct(
            &self.font_blob,
            self.font_index,
            self.swash_key,
            self.swash_offset,
            self.pixel_size,
            &self.normalized_coords,
            self.coords_hash,
            glyph_id,
            slint_context,
        )
    }
}

pub(crate) fn hash_normalized_coords(coords: &[i16]) -> u64 {
    hash_coords(coords)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_vector_glyph_direct(
    font_blob: &fontique::Blob<u8>,
    font_index: u32,
    swash_key: swash::CacheKey,
    swash_offset: u32,
    pixel_size: PhysicalLength,
    normalized_coords: &[i16],
    coords_hash: u64,
    glyph_id: core::num::NonZeroU16,
    slint_context: &i_slint_core::SlintContext,
) -> Option<RenderableVectorGlyph> {
    GLYPH_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();

        let cache_key = (font_blob.id(), font_index, pixel_size, glyph_id, coords_hash);

        if let Some(entry) = cache.get(&cache_key) {
            return Some(entry.clone());
        }

        let glyph = {
            let font_ref = swash::FontRef {
                data: font_blob.data(),
                offset: swash_offset,
                key: swash_key,
            };
            let mut ctx = slint_context.swash_scale_context().borrow_mut();
            let mut scaler = ctx
                .builder(font_ref)
                .size(pixel_size.get() as f32)
                .normalized_coords(normalized_coords)
                .build();
            let image = swash::scale::Render::new(&[swash::scale::Source::Outline])
                .format(swash::zeno::Format::Alpha)
                .render(&mut scaler, glyph_id.get())?;

            let placement = image.placement;
            let alpha_map: Rc<[u8]> = image.data.into();

            Some(RenderableVectorGlyph {
                x: Fixed::from_integer(placement.left),
                y: Fixed::from_integer(placement.top - placement.height as i32),
                width: PhysicalLength::new(placement.width.try_into().unwrap()),
                height: PhysicalLength::new(placement.height.try_into().unwrap()),
                alpha_map,
                pixel_stride: placement.width.try_into().unwrap(),
                glyph_origin_x: placement.left as f32,
            })
        };

        if let Some(ref glyph) = glyph {
            GLYPH_CACHE_TRACKED_MISSES.with(|m| m.set(m.get().saturating_add(1)));
            cache.put_with_weight(cache_key, glyph.clone()).ok();
        }
        glyph
    })
}

pub(crate) fn prewarm_text_glyphs(
    family: &str,
    weight: u16,
    physical_pixel_size: i16,
    text: &str,
    max_misses: usize,
) -> usize {
    if physical_pixel_size <= 0 || max_misses == 0 || text.is_empty() {
        return 0;
    }
    i_slint_core::context::with_global_context(
        || Err(i_slint_core::platform::PlatformError::NoPlatform),
        |slint_context| {
            let request = i_slint_core::graphics::FontRequest {
                family: Some(family.into()),
                weight: Some(i32::from(weight)),
                pixel_size: Some(i_slint_core::lengths::LogicalLength::new(
                    f32::from(physical_pixel_size),
                )),
                ..Default::default()
            };
            let font = {
                let mut font_ctx = slint_context.font_context().borrow_mut();
                let font_ctx: &mut i_slint_core::textlayout::sharedparley::parley::FontContext =
                    &mut *font_ctx;
                request.query_fontique(&mut font_ctx.collection, &mut font_ctx.source_cache)
            };
            let Some(font) = font else {
                return 0;
            };
            let (swash_key, swash_offset) =
                super::systemfonts::get_swash_font_info(&font.blob, font.index);
            let font_ref = swash::FontRef {
                data: font.blob.data(),
                offset: swash_offset,
                key: swash_key,
            };
            let charmap = font_ref.charmap();
            let pixel_size = PhysicalLength::new(physical_pixel_size);
            let coords_hash = hash_coords(&[]);
            let mut misses = 0;

            GLYPH_CACHE.with(|cache| {
                let mut cache = cache.borrow_mut();
                let mut ctx = slint_context.swash_scale_context().borrow_mut();
                for ch in text.chars() {
                    if ch.is_whitespace() {
                        continue;
                    }
                    let Some(glyph_id) = NonZeroU16::try_from(charmap.map(ch)).ok() else {
                        continue;
                    };
                    let cache_key =
                        (font.blob.id(), font.index, pixel_size, glyph_id, coords_hash);
                    if cache.peek(&cache_key).is_some() {
                        continue;
                    }
                    let mut scaler = ctx
                        .builder(font_ref)
                        .size(f32::from(physical_pixel_size))
                        .normalized_coords(&[])
                        .build();
                    if let Some(image) = swash::scale::Render::new(&[swash::scale::Source::Outline])
                        .format(swash::zeno::Format::Alpha)
                        .render(&mut scaler, glyph_id.get())
                    {
                        let placement = image.placement;
                        let alpha_map: Rc<[u8]> = image.data.into();
                        let glyph = RenderableVectorGlyph {
                            x: Fixed::from_integer(placement.left),
                            y: Fixed::from_integer(placement.top - placement.height as i32),
                            width: PhysicalLength::new(placement.width.try_into().unwrap()),
                            height: PhysicalLength::new(placement.height.try_into().unwrap()),
                            alpha_map,
                            pixel_stride: placement.width.try_into().unwrap(),
                            glyph_origin_x: placement.left as f32,
                        };
                        cache.put_with_weight(cache_key, glyph).ok();
                    }
                    misses += 1;
                    if misses >= max_misses {
                        break;
                    }
                }
            });
            misses
        },
    )
    .unwrap_or(0)
}

impl TextShaper for VectorFont {
    type LengthPrimitive = i16;
    type Length = PhysicalLength;
    fn shape_text<GlyphStorage: core::iter::Extend<Glyph<PhysicalLength>>>(
        &self,
        text: &str,
        glyphs: &mut GlyphStorage,
    ) {
        let font_ref = self.swash_font_ref();
        let charmap = font_ref.charmap();
        let gm = font_ref.glyph_metrics(&[]);
        let metrics = font_ref.metrics(&[]);
        let scale = self.pixel_size.get() as f32 / metrics.units_per_em as f32;

        glyphs.extend(text.char_indices().map(|(byte_offset, char)| {
            let glyph_id = NonZeroU16::try_from(charmap.map(char)).ok();
            let x_advance = glyph_id.map_or_else(
                || self.pixel_size.get(),
                |id| (gm.advance_width(id.get()) * scale) as _,
            );

            Glyph {
                glyph_id,
                advance: PhysicalLength::new(x_advance),
                text_byte_offset: byte_offset,
                ..Default::default()
            }
        }));
    }

    fn glyph_for_char(&self, ch: char) -> Option<Glyph<PhysicalLength>> {
        let font_ref = self.swash_font_ref();
        let charmap = font_ref.charmap();
        let gm = font_ref.glyph_metrics(&[]);
        let metrics = font_ref.metrics(&[]);
        let scale = self.pixel_size.get() as f32 / metrics.units_per_em as f32;

        NonZeroU16::try_from(charmap.map(ch)).ok().map(|glyph_id| Glyph {
            glyph_id: Some(glyph_id),
            advance: PhysicalLength::new((gm.advance_width(glyph_id.get()) * scale) as _),
            ..Default::default()
        })
    }

    fn max_lines(&self, max_height: PhysicalLength) -> usize {
        (max_height / self.height).get() as _
    }
}

impl i_slint_core::textlayout::FontMetrics<PhysicalLength> for VectorFont {
    fn ascent(&self) -> PhysicalLength {
        self.ascender
    }

    fn height(&self) -> PhysicalLength {
        self.height
    }

    fn descent(&self) -> PhysicalLength {
        self.descender
    }

    fn x_height(&self) -> PhysicalLength {
        self.x_height
    }

    fn cap_height(&self) -> PhysicalLength {
        self.cap_height
    }
}

impl super::GlyphRenderer for VectorFont {
    fn render_glyph(
        &self,
        glyph_id: core::num::NonZeroU16,
        slint_context: &i_slint_core::SlintContext,
    ) -> Option<super::RenderableGlyph> {
        self.render_vector_glyph(glyph_id, slint_context).map(|glyph| super::RenderableGlyph {
            x: glyph.x,
            y: glyph.y,
            width: glyph.width,
            height: glyph.height,
            alpha_map: glyph.alpha_map.into(),
            pixel_stride: glyph.pixel_stride,
            sdf: false,
        })
    }

    fn scale_delta(&self) -> super::Fixed<u16, 8> {
        super::Fixed::from_integer(1)
    }
}
